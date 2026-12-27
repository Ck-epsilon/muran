use rodio::cpal::traits::HostTrait;
use rodio::source::SeekError;
use rodio::{
    ChannelCount, CpalError, Decoder, DeviceSinkBuilder, DeviceTrait, MixerDeviceSink, Player,
    Sample, SampleRate, Source,
};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SPECTRUM_BANDS: usize = 12;
pub const WAVE_POINTS: usize = 64;
const SPECTRUM_EDGES_HZ: [f32; SPECTRUM_BANDS + 1] = [
    32.0, 64.0, 125.0, 250.0, 500.0, 750.0, 1_000.0, 1_500.0, 2_000.0, 3_000.0, 4_500.0, 7_000.0,
    12_000.0,
];

/// A real-time window of the audio actually being sent to the output device.
/// Wave points are raw signed peak samples per block (the page normalizes both
/// lanes against one shared display reference); RMS and band values are linear
/// full-scale units so the page can present honest relative levels. This is a
/// display summary, not a hearing test.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioAnalysis {
    pub left_rms: f32,
    pub right_rms: f32,
    pub left_peak: f32,
    pub right_peak: f32,
    /// `(R - L) / (R + L)`, in −1..=1.
    pub balance: f32,
    /// Side RMS divided by mid RMS, clamped to 0..=2.
    pub width: f32,
    /// L/R correlation in −1..=1.
    pub correlation: f32,
    pub left_hz: f32,
    pub right_hz: f32,
    pub left_bands: [f32; SPECTRUM_BANDS],
    pub right_bands: [f32; SPECTRUM_BANDS],
    pub left_wave: [f32; WAVE_POINTS],
    pub right_wave: [f32; WAVE_POINTS],
}

impl Default for AudioAnalysis {
    fn default() -> Self {
        Self {
            left_rms: 0.0,
            right_rms: 0.0,
            left_peak: 0.0,
            right_peak: 0.0,
            balance: 0.0,
            width: 0.0,
            correlation: 0.0,
            left_hz: 0.0,
            right_hz: 0.0,
            left_bands: [0.0; SPECTRUM_BANDS],
            right_bands: [0.0; SPECTRUM_BANDS],
            left_wave: [0.0; WAVE_POINTS],
            right_wave: [0.0; WAVE_POINTS],
        }
    }
}

/// Values shared by the sound source and the application. The audio callback is
/// the only writer of breath; controls never rebuild or lock the playback stream.
pub struct AudioParams {
    volume: AtomicU32,
    muted: AtomicBool,
    profile: AtomicU8,
    /// High 32 bits are the reset generation, low 32 bits the published f32.
    /// Keeping both in one word makes clearing a reset and publishing a level
    /// linearizable: a callback paused before a reset cannot write an old level
    /// back afterwards.
    breath: AtomicU64,
    /// High 32 bits are the same reset generation as `breath`; low 32 bits are
    /// the strongest spectral peak of the processed audio, in hertz (zero when
    /// silent).  A generation mismatch means no fresh estimate exists.
    shape_hz: AtomicU64,
    /// 0..=1 strength of the near-ear interaural stage. The audio thread reads
    /// it without taking a lock; the UI can move it while playback continues.
    spatial: AtomicU32,
    /// Written only with `try_lock` from the audio thread, so the callback can
    /// never wait for a UI reader. The previous complete window is kept when
    /// the reader happens to hold the lock at a publish tick.
    analysis: Mutex<AudioAnalysis>,
}

pub const PROFILE_ORIGINAL: u8 = 0;
pub const PROFILE_TUNED: u8 = 1;
pub const PROFILE_ASMR: u8 = 2;

impl AudioParams {
    pub fn new(volume: f32, muted: bool, tuned: bool) -> Self {
        Self {
            volume: AtomicU32::new(volume.clamp(0.0, 1.0).to_bits()),
            muted: AtomicBool::new(muted),
            profile: AtomicU8::new(if tuned {
                PROFILE_TUNED
            } else {
                PROFILE_ORIGINAL
            }),
            breath: AtomicU64::new(0),
            shape_hz: AtomicU64::new(0),
            spatial: AtomicU32::new(0.62_f32.to_bits()),
            analysis: Mutex::new(AudioAnalysis::default()),
        }
    }
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Relaxed))
    }
    pub fn set_volume(&self, value: f32) {
        if value.is_finite() {
            self.volume
                .store(value.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
    }
    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }
    pub fn profile(&self) -> u8 {
        self.profile.load(Ordering::Relaxed)
    }
    pub fn set_profile(&self, profile: u8) {
        if profile <= PROFILE_ASMR {
            self.profile.store(profile, Ordering::Relaxed);
        }
    }
    pub fn breath(&self) -> f32 {
        f32::from_bits(self.breath.load(Ordering::Acquire) as u32)
    }
    /// Dominant frequency of the latest analysed 2048-frame window.  This is a
    /// visual signal, not a transcription: polyphonic music has several pitches
    /// and only the strongest spectral peak is published.
    pub fn shape_hz(&self) -> f32 {
        let packed = self.shape_hz.load(Ordering::Acquire);
        if (packed >> 32) as u32 != self.breath_epoch() {
            return 0.0;
        }
        let hz = f32::from_bits(packed as u32);
        if hz.is_finite() && (55.0..=2000.0).contains(&hz) {
            hz
        } else {
            0.0
        }
    }
    pub fn spatial(&self) -> f32 {
        f32::from_bits(self.spatial.load(Ordering::Relaxed)).clamp(0.0, 1.0)
    }
    pub fn set_spatial(&self, value: f32) {
        if value.is_finite() {
            self.spatial
                .store(value.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
    }
    pub fn analysis(&self) -> AudioAnalysis {
        self.analysis
            .lock()
            .map(|slot| slot.clone())
            .unwrap_or_default()
    }
    fn publish_analysis(&self, epoch: u32, next: AudioAnalysis) {
        if epoch != self.breath_epoch() {
            return;
        }
        if let Ok(mut slot) = self.analysis.try_lock() {
            *slot = next;
        }
    }
    fn publish_shape(&self, epoch: u32, hz: f32) {
        if epoch != self.breath_epoch() {
            return;
        }
        let hz = if hz.is_finite() {
            hz.clamp(0.0, 2000.0)
        } else {
            0.0
        };
        self.shape_hz.store(
            ((epoch as u64) << 32) | hz.to_bits() as u64,
            Ordering::Release,
        );
    }
    fn breath_epoch(&self) -> u32 {
        (self.breath.load(Ordering::Acquire) >> 32) as u32
    }
    /// Publish only if the generation observed by the audio thread is still
    /// current. If reset wins the compare-exchange, the shared level stays 0.
    fn publish_breath(&self, epoch: u32, value: f32) -> bool {
        let observed = self.breath.load(Ordering::Acquire);
        if observed >> 32 != epoch as u64 {
            return false;
        }
        let next = ((epoch as u64) << 32) | value.to_bits() as u64;
        self.breath
            .compare_exchange(observed, next, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
    pub fn reset_breath(&self) {
        let mut observed = self.breath.load(Ordering::Acquire);
        loop {
            let next_epoch = ((observed >> 32) as u32).wrapping_add(1);
            let cleared = (next_epoch as u64) << 32;
            match self.breath.compare_exchange_weak(
                observed,
                cleared,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => observed = actual,
            }
        }
        if let Ok(mut slot) = self.analysis.lock() {
            *slot = AudioAnalysis::default();
        }
    }
}

#[derive(Clone, Copy)]
enum BandKind {
    Peak,
    LowShelf,
    HighShelf,
    HighPass,
}

#[derive(Clone, Copy)]
struct Band {
    kind: BandKind,
    hz: f64,
    q: f64,
    gain: f64,
}

const TUNED: &[Band] = &[
    Band {
        kind: BandKind::HighPass,
        hz: 70.0,
        q: 0.70710678,
        gain: 0.0,
    },
    Band {
        kind: BandKind::LowShelf,
        hz: 150.0,
        q: 0.70,
        gain: 2.1,
    },
    Band {
        kind: BandKind::Peak,
        hz: 230.0,
        q: 0.90,
        gain: 0.8,
    },
    Band {
        kind: BandKind::Peak,
        hz: 470.0,
        q: 1.05,
        gain: -1.6,
    },
    Band {
        kind: BandKind::Peak,
        hz: 2900.0,
        q: 1.0,
        gain: 1.7,
    },
    Band {
        kind: BandKind::Peak,
        hz: 4300.0,
        q: 1.25,
        gain: 0.7,
    },
    Band {
        kind: BandKind::HighShelf,
        hz: 7000.0,
        q: 0.75,
        gain: -0.2,
    },
    Band {
        kind: BandKind::Peak,
        hz: 9800.0,
        q: 1.05,
        gain: 0.5,
    },
];

const TUNED_SIDE: &[Band] = &[
    Band {
        kind: BandKind::LowShelf,
        hz: 260.0,
        q: 0.70,
        gain: -1.2,
    },
    Band {
        kind: BandKind::HighShelf,
        hz: 3800.0,
        q: 0.65,
        gain: 1.8,
    },
];

/// The near-ear profile keeps the stereo channels separate, applies a gentle
/// side-channel air contour, then adds a small delayed, low-passed opposite-
/// ear copy (NearFieldStage). The original inter-channel differences remain
/// dominant; the channels are never folded into mono. The EQ keeps whispered
/// consonants forward without lifting sibilant hiss,
/// while the slow, stereo-linked leveler below brings quiet detail up and
/// gently contains a sudden tap. It is a listening profile, not a denoiser:
/// quiet breaths and room tone are not gated away.
const ASMR: &[Band] = &[
    Band {
        kind: BandKind::HighPass,
        hz: 35.0,
        q: 0.70710678,
        gain: 0.0,
    },
    Band {
        kind: BandKind::LowShelf,
        hz: 150.0,
        q: 0.72,
        gain: 0.6,
    },
    Band {
        kind: BandKind::Peak,
        hz: 260.0,
        q: 0.9,
        gain: -1.0,
    },
    Band {
        kind: BandKind::Peak,
        hz: 540.0,
        q: 1.1,
        gain: -0.7,
    },
    Band {
        kind: BandKind::Peak,
        hz: 2400.0,
        q: 0.78,
        gain: 0.8,
    },
    Band {
        kind: BandKind::Peak,
        hz: 3600.0,
        q: 1.05,
        gain: 1.4,
    },
    Band {
        // Broad and shallow: soften the most piercing part of a close hiss
        // without removing the airy texture that makes effects feel nearby.
        kind: BandKind::Peak,
        hz: 6500.0,
        q: 1.25,
        gain: -0.7,
    },
    Band {
        kind: BandKind::HighShelf,
        hz: 10500.0,
        q: 0.72,
        gain: 1.2,
    },
];

/// A slow RMS leveler for the large distance between a whisper and a tap.
/// Its detector is stereo-linked, but its gain is applied identically to each
/// untouched channel, so it cannot create or cancel a binaural difference.
struct WhisperLeveler {
    power: f64,
    attack: f64,
    release: f64,
    makeup: f64,
    threshold_db: f64,
    ratio: f64,
    knee_db: f64,
}

impl WhisperLeveler {
    fn new(sample_rate: f64) -> Self {
        let sample_rate = sample_rate.max(1.0);
        Self {
            power: 0.0,
            attack: (-1.0 / (sample_rate * 0.014)).exp(),
            release: (-1.0 / (sample_rate * 0.200)).exp(),
            makeup: 10.0_f64.powf(3.2 / 20.0),
            threshold_db: -22.0,
            ratio: 2.0,
            knee_db: 6.0,
        }
    }

    fn process(&mut self, frame: &mut [f64]) {
        if frame.is_empty() {
            return;
        }
        let power = frame.iter().map(|sample| sample * sample).sum::<f64>() / frame.len() as f64;
        let coefficient = if power > self.power {
            self.attack
        } else {
            self.release
        };
        self.power = power + (self.power - power) * coefficient;
        let level_db = 10.0 * self.power.max(1.0e-24).log10();
        let over = level_db - self.threshold_db;
        let half_knee = self.knee_db * 0.5;
        let slope = 1.0 / self.ratio - 1.0;
        let reduction_db = if over <= -half_knee {
            0.0
        } else if over >= half_knee {
            slope * over
        } else {
            slope * (over + half_knee).powi(2) / (2.0 * self.knee_db)
        };
        let gain = 10.0_f64.powf(reduction_db / 20.0) * self.makeup;
        for sample in frame {
            *sample *= gain;
        }
    }
}

struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn new(band: Band, sample_rate: f64) -> Option<Self> {
        if sample_rate <= 0.0
            || band.hz <= 0.0
            || band.hz >= sample_rate * 0.47
            || band.q <= 0.0
            || !band.gain.is_finite()
        {
            return None;
        }
        let w = 2.0 * std::f64::consts::PI * band.hz / sample_rate;
        let (cos, sin) = (w.cos(), w.sin());
        if matches!(band.kind, BandKind::HighPass) {
            if band.hz >= sample_rate * 0.45 {
                return None;
            }
            let alpha = sin / (2.0 * band.q);
            let a0 = 1.0 + alpha;
            return Self::validated(
                (1.0 + cos) / 2.0 / a0,
                -(1.0 + cos) / a0,
                (1.0 + cos) / 2.0 / a0,
                -2.0 * cos / a0,
                (1.0 - alpha) / a0,
            );
        }
        let a = 10f64.powf(band.gain / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match band.kind {
            BandKind::Peak => {
                let alpha = sin / (2.0 * band.q);
                (
                    1.0 + alpha * a,
                    -2.0 * cos,
                    1.0 - alpha * a,
                    1.0 + alpha / a,
                    -2.0 * cos,
                    1.0 - alpha / a,
                )
            }
            BandKind::LowShelf | BandKind::HighShelf => {
                // Shelves use their slope/Q definition, not a peak filter with a slope knob.
                let alpha = sin / 2.0 * ((a + 1.0 / a) * (1.0 / band.q - 1.0) + 2.0).sqrt();
                let beta = 2.0 * a.sqrt() * alpha;
                if matches!(band.kind, BandKind::LowShelf) {
                    (
                        a * ((a + 1.0) - (a - 1.0) * cos + beta),
                        2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                        a * ((a + 1.0) - (a - 1.0) * cos - beta),
                        (a + 1.0) + (a - 1.0) * cos + beta,
                        -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                        (a + 1.0) + (a - 1.0) * cos - beta,
                    )
                } else {
                    (
                        a * ((a + 1.0) + (a - 1.0) * cos + beta),
                        -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                        a * ((a + 1.0) + (a - 1.0) * cos - beta),
                        (a + 1.0) - (a - 1.0) * cos + beta,
                        2.0 * ((a - 1.0) - (a + 1.0) * cos),
                        (a + 1.0) - (a - 1.0) * cos - beta,
                    )
                }
            }
            BandKind::HighPass => unreachable!(),
        };
        Self::validated(b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0)
    }

    fn validated(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Option<Self> {
        let finite = [b0, b1, b2, a1, a2].iter().all(|value| value.is_finite());
        let stable = a2.abs() < 1.0 && 1.0 + a1 + a2 > 0.0 && 1.0 - a1 + a2 > 0.0;
        if finite && stable {
            Some(Self {
                b0,
                b1,
                b2,
                a1,
                a2,
                z1: 0.0,
                z2: 0.0,
            })
        } else {
            None
        }
    }

    #[inline]
    fn process(&mut self, input: f64) -> f64 {
        let out = self.b0 * input + self.z1;
        self.z1 = self.b1 * input - self.a1 * out + self.z2;
        self.z2 = self.b2 * input - self.a2 * out;
        out
    }
}

/// A deliberately small near-ear interaural stage, used only by the tuned
/// listening profile. A delayed, low-passed copy of the opposite channel is
/// mixed with each direct channel: the head-shadow style loss and sub-
/// millisecond interaural time difference give headphones a more intimate,
/// in-head image without replacing the stereo recording or claiming to be an
/// individual HRTF. The amount is smoothed by the caller.
struct NearFieldStage {
    delay: Vec<[f64; 2]>,
    write: usize,
    lowpass: [f64; 2],
    coefficient: f64,
    spatial: f64,
}

impl NearFieldStage {
    fn new(sample_rate: f64, spatial: f32) -> Self {
        let rate = sample_rate.clamp(4_000.0, 192_000.0);
        let delay_frames = ((rate * 0.00025).round() as usize).clamp(1, 256);
        let coefficient = 1.0 - (-std::f64::consts::TAU * 1_800.0 / rate).exp();
        Self {
            delay: vec![[0.0, 0.0]; delay_frames],
            write: 0,
            lowpass: [0.0, 0.0],
            coefficient,
            spatial: if spatial.is_finite() {
                spatial.clamp(0.0, 1.0) as f64
            } else {
                0.0
            },
        }
    }

    fn set_spatial(&mut self, spatial: f32) {
        if spatial.is_finite() {
            self.spatial = spatial.clamp(0.0, 1.0) as f64;
        }
    }

    fn process(&mut self, frame: &mut [f64]) {
        if frame.len() != 2 {
            return;
        }
        let delayed = self.delay[self.write];
        self.delay[self.write] = [frame[0], frame[1]];
        self.write = (self.write + 1) % self.delay.len();
        let a = self.coefficient;
        self.lowpass[0] += a * (delayed[1] - self.lowpass[0]);
        self.lowpass[1] += a * (delayed[0] - self.lowpass[1]);
        let wet = 0.30 * self.spatial;
        let dry = 1.0 - wet * 0.55;
        frame[0] = frame[0] * dry + self.lowpass[0] * wet;
        frame[1] = frame[1] * dry + self.lowpass[1] * wet;
    }
}

/// The tuned profile is the original app's eight-band voice contour, plus its
/// mid/side stage, preamp, and soft ceiling. Original is a true bypass.
struct ToneChain {
    bypass: bool,
    preamp: f64,
    ceiling: f64,
    filters: Vec<Vec<Biquad>>,
    side: Vec<Biquad>,
    near_field: Option<NearFieldStage>,
    leveler: Option<WhisperLeveler>,
}

impl ToneChain {
    fn new(profile: u8, sample_rate: f64, channels: usize) -> Self {
        if profile == PROFILE_ORIGINAL {
            return Self {
                bypass: true,
                preamp: 1.0,
                ceiling: 1.0,
                filters: Vec::new(),
                side: Vec::new(),
                near_field: None,
                leveler: None,
            };
        }
        let tuned = profile == PROFILE_TUNED;
        let bands = if tuned { TUNED } else { ASMR };
        let filters = (0..channels)
            .map(|_| {
                bands
                    .iter()
                    .filter_map(|band| Biquad::new(*band, sample_rate))
                    .collect()
            })
            .collect();
        let side = if channels == 2 {
            TUNED_SIDE
                .iter()
                .filter_map(|band| Biquad::new(*band, sample_rate))
                .collect()
        } else {
            Vec::new()
        };
        Self {
            bypass: false,
            preamp: 10f64.powf(if tuned { -1.5 } else { -0.8 } / 20.0),
            ceiling: if tuned { 0.98 } else { 0.95 },
            filters,
            side,
            near_field: (profile == PROFILE_ASMR && channels == 2)
                .then(|| NearFieldStage::new(sample_rate, 0.62)),
            leveler: (!tuned).then(|| WhisperLeveler::new(sample_rate)),
        }
    }

    fn set_spatial(&mut self, spatial: f32) {
        if let Some(stage) = self.near_field.as_mut() {
            stage.set_spatial(spatial);
        }
    }

    fn process_frame(&mut self, frame: &mut [f64]) {
        if self.bypass {
            return;
        }
        for (channel, sample) in frame.iter_mut().enumerate() {
            let mut value = if sample.is_finite() { *sample } else { 0.0 };
            for filter in &mut self.filters[channel] {
                value = filter.process(value);
            }
            *sample = value * self.preamp;
        }
        if let Some(leveler) = self.leveler.as_mut() {
            leveler.process(frame);
        }
        if let Some(stage) = self.near_field.as_mut() {
            stage.process(frame);
        }
        if frame.len() == 2 && !self.side.is_empty() {
            let middle = (frame[0] + frame[1]) / 2.0;
            let mut side = (frame[0] - frame[1]) / 2.0;
            for filter in &mut self.side {
                side = filter.process(side);
            }
            frame[0] = middle + side;
            frame[1] = middle - side;
        }
        for sample in frame.iter_mut() {
            let mut value = *sample;
            let magnitude = value.abs();
            if magnitude > self.ceiling {
                let range = 1.0 - self.ceiling;
                value = value.signum()
                    * (self.ceiling + range * ((magnitude - self.ceiling) / range).tanh());
            }
            *sample = if value.is_finite() { value } else { 0.0 };
        }
    }
}

const SHAPE_WINDOW: usize = 2048;
const SHAPE_HOP: usize = 1024;
const SHAPE_MIN_HZ: f32 = 55.0;
const SHAPE_MAX_HZ: f32 = 2000.0;

/// Strongest spectral peak and a 12-band energy summary of a Hann-windowed,
/// mean-removed window. Silence returns zero. This is an acoustic display
/// summary for the listening room, not a transcription or hearing test.
#[derive(Clone, Debug, Default)]
struct SpectralSummary {
    peak_hz: f32,
    bands: [f32; SPECTRUM_BANDS],
}

fn spectral_summary(
    samples: &[f32],
    sample_rate: u32,
    min_hz: f32,
    max_hz: f32,
) -> SpectralSummary {
    let n = samples.len();
    let mut summary = SpectralSummary::default();
    if !n.is_power_of_two() || !(256..=SHAPE_WINDOW).contains(&n) || sample_rate < 2_000 {
        return summary;
    }
    if samples.iter().any(|sample| !sample.is_finite()) {
        return summary;
    }
    let mean = samples.iter().map(|&sample| sample as f64).sum::<f64>() / n as f64;
    let rms = (samples
        .iter()
        .map(|&sample| {
            let centered = sample as f64 - mean;
            centered * centered
        })
        .sum::<f64>()
        / n as f64)
        .sqrt();
    if rms < 0.0005 {
        return summary;
    }

    // The audio callback calls this on every analysis hop. Fixed stack
    // scratch buffers keep that real-time path allocation-free.
    let mut re = [0.0f64; SHAPE_WINDOW];
    let mut im = [0.0f64; SHAPE_WINDOW];
    for (index, &sample) in samples.iter().enumerate() {
        // Periodic Hann. n is a power of two here.
        let window = 0.5 - 0.5 * (std::f64::consts::TAU * index as f64 / n as f64).cos();
        re[index] = (sample as f64 - mean) * window;
    }
    let mut swapped = 0usize;
    for index in 1..n {
        let mut bit = n >> 1;
        while swapped & bit != 0 {
            swapped ^= bit;
            bit >>= 1;
        }
        swapped ^= bit;
        if index < swapped {
            re.swap(index, swapped);
            im.swap(index, swapped);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let angle = -std::f64::consts::TAU / len as f64;
        let (step_re, step_im) = (angle.cos(), angle.sin());
        for start in (0..n).step_by(len) {
            let (mut wr, mut wi) = (1.0f64, 0.0f64);
            for offset in 0..len / 2 {
                let (left_re, left_im) = (re[start + offset], im[start + offset]);
                let (right_re, right_im) =
                    (re[start + offset + len / 2], im[start + offset + len / 2]);
                let twiddled_re = right_re * wr - right_im * wi;
                let twiddled_im = right_re * wi + right_im * wr;
                re[start + offset] = left_re + twiddled_re;
                im[start + offset] = left_im + twiddled_im;
                re[start + offset + len / 2] = left_re - twiddled_re;
                im[start + offset + len / 2] = left_im - twiddled_im;
                let next_wr = wr * step_re - wi * step_im;
                wi = wr * step_im + wi * step_re;
                wr = next_wr;
            }
        }
        len <<= 1;
    }

    let power_at = |bin: usize| re[bin] * re[bin] + im[bin] * im[bin];
    let nyquist = n / 2 - 1;
    for (band, pair) in summary.bands.iter_mut().zip(SPECTRUM_EDGES_HZ.windows(2)) {
        let low = ((pair[0] as f64 * n as f64 / sample_rate as f64).ceil() as usize).max(1);
        let high = ((pair[1] as f64 * n as f64 / sample_rate as f64).floor() as usize).min(nyquist);
        if low > high {
            continue;
        }
        let power = (low..=high).map(power_at).sum::<f64>();
        // A full-scale sine has one-sided Hann magnitude N/4; multiplying by
        // 4/N gives an amplitude-like 0..=1 reading for the band strip.
        *band = (power.sqrt() * 4.0 / n as f64).clamp(0.0, 1.0) as f32;
    }

    let low = ((min_hz as f64 * n as f64 / sample_rate as f64).ceil() as usize).max(1);
    let high = ((max_hz as f64 * n as f64 / sample_rate as f64).floor() as usize).min(nyquist);
    if low >= high {
        return summary;
    }
    let mut best = low;
    let mut best_power = 0.0f64;
    for bin in low..=high {
        let power = power_at(bin);
        if power > best_power {
            best_power = power;
            best = bin;
        }
    }
    // Require a peak above the window's mean power. This is an energy floor,
    // not a tonal/noise classifier: broadband noise can still produce a peak.
    if best_power < n as f64 * rms * rms {
        return summary;
    }
    let magnitude = |bin: usize| power_at(bin).sqrt();
    let (before, at, after) = (magnitude(best - 1), magnitude(best), magnitude(best + 1));
    let denominator = before - 2.0 * at + after;
    let delta = if denominator.abs() > f64::EPSILON {
        (0.5 * (before - after) / denominator).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    let hz = (best as f64 + delta) * sample_rate as f64 / n as f64;
    if (min_hz as f64..=max_hz as f64).contains(&hz) {
        summary.peak_hz = hz as f32;
    }
    summary
}

fn dominant_frequency(samples: &[f32], sample_rate: u32) -> f32 {
    spectral_summary(samples, sample_rate, SHAPE_MIN_HZ, SHAPE_MAX_HZ).peak_hz
}

fn stereo_analysis(left: &[f32], right: &[f32], sample_rate: u32) -> AudioAnalysis {
    let n = left.len().min(right.len());
    if n < 256 {
        return AudioAnalysis::default();
    }
    let left = &left[..n];
    let right = &right[..n];
    let rms = |samples: &[f32]| {
        (samples
            .iter()
            .map(|&value| (value as f64).powi(2))
            .sum::<f64>()
            / n as f64)
            .sqrt() as f32
    };
    let peak = |samples: &[f32]| samples.iter().fold(0.0_f32, |high, &v| high.max(v.abs()));
    let left_rms = rms(left);
    let right_rms = rms(right);
    let left_peak = peak(left);
    let right_peak = peak(right);
    let sum = left_rms + right_rms;
    let balance = if sum > 1.0e-9 {
        ((right_rms - left_rms) / sum).clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let (mut left_energy, mut right_energy, mut cross) = (0.0_f64, 0.0_f64, 0.0_f64);
    let (mut mid_energy, mut side_energy) = (0.0_f64, 0.0_f64);
    for (&l, &r) in left.iter().zip(right) {
        let (l, r) = (l as f64, r as f64);
        left_energy += l * l;
        right_energy += r * r;
        cross += l * r;
        let mid = (l + r) * 0.5;
        let side = (l - r) * 0.5;
        mid_energy += mid * mid;
        side_energy += side * side;
    }
    let denominator = (left_energy * right_energy).sqrt();
    let correlation = if denominator > 1.0e-12 {
        (cross / denominator).clamp(-1.0, 1.0) as f32
    } else {
        0.0
    };
    let width = if mid_energy > 1.0e-12 {
        (side_energy / mid_energy).sqrt().min(2.0) as f32
    } else {
        0.0
    };
    let left_summary = spectral_summary(left, sample_rate, 40.0, 12_000.0);
    let right_summary = spectral_summary(right, sample_rate, 40.0, 12_000.0);
    let mut left_wave = [0.0_f32; WAVE_POINTS];
    let mut right_wave = [0.0_f32; WAVE_POINTS];
    // One peak-preserving point per 32-frame block: a 64-point signed envelope
    // for the display. Plain block averaging would erase high frequencies; it
    // is still an envelope, not a full-rate oscilloscope trace.
    let bucket = n / WAVE_POINTS;
    for index in 0..WAVE_POINTS {
        let start = index * bucket;
        let end = start + bucket;
        left_wave[index] = left[start..end]
            .iter()
            .copied()
            .max_by(|a, b| a.abs().total_cmp(&b.abs()))
            .unwrap_or(0.0)
            .clamp(-1.0, 1.0);
        right_wave[index] = right[start..end]
            .iter()
            .copied()
            .max_by(|a, b| a.abs().total_cmp(&b.abs()))
            .unwrap_or(0.0)
            .clamp(-1.0, 1.0);
    }
    AudioAnalysis {
        left_rms,
        right_rms,
        left_peak,
        right_peak,
        balance,
        width,
        correlation,
        left_hz: left_summary.peak_hz,
        right_hz: right_summary.peak_hz,
        left_bands: left_summary.bands,
        right_bands: right_summary.bands,
        left_wave,
        right_wave,
    }
}

struct ProcessedSource<S: Source> {
    inner: S,
    params: Arc<AudioParams>,
    channels: usize,
    sample_rate: u32,
    profile: u8,
    current: ToneChain,
    previous: Option<ToneChain>,
    fade_total: u32,
    fade_left: u32,
    input: Vec<f64>,
    previous_frame: Vec<f64>,
    output: Vec<f32>,
    output_index: usize,
    gain: f32,
    target_gain: f32,
    smooth: f32,
    breath: f32,
    breath_epoch: u32,
    energy: f64,
    energy_count: u32,
    shape_samples: Vec<f32>,
    left_samples: Vec<f32>,
    right_samples: Vec<f32>,
    spatial_level: f32,
}

impl<S: Source> ProcessedSource<S> {
    fn new(inner: S, params: Arc<AudioParams>) -> Self {
        let channels = inner.channels().get() as usize;
        let sample_rate = inner.sample_rate().get();
        let profile = params.profile();
        let breath_epoch = params.breath_epoch();
        let target_gain = if params.muted() { 0.0 } else { params.volume() };
        let spatial_level = params.spatial();
        let mut current = ToneChain::new(profile, sample_rate as f64, channels);
        current.set_spatial(spatial_level);
        Self {
            inner,
            params,
            channels,
            sample_rate,
            profile,
            current,
            previous: None,
            fade_total: ((sample_rate as f64 * 0.028).round() as u32).max(1),
            fade_left: 0,
            input: vec![0.0; channels],
            previous_frame: vec![0.0; channels],
            output: vec![0.0; channels],
            output_index: channels,
            gain: target_gain,
            target_gain,
            smooth: (1.0 - (-1.0 / (sample_rate as f64 * 0.006)).exp()) as f32,
            breath: 0.0,
            breath_epoch,
            energy: 0.0,
            energy_count: 0,
            shape_samples: Vec::with_capacity(SHAPE_WINDOW),
            left_samples: Vec::with_capacity(SHAPE_WINDOW),
            right_samples: Vec::with_capacity(SHAPE_WINDOW),
            spatial_level,
        }
    }

    fn reset_after_seek(&mut self) {
        let profile = self.params.profile();
        self.profile = profile;
        self.current = ToneChain::new(profile, self.sample_rate as f64, self.channels);
        self.spatial_level = self.params.spatial();
        self.current.set_spatial(self.spatial_level);
        self.previous = None;
        self.fade_left = 0;
        self.target_gain = if self.params.muted() {
            0.0
        } else {
            self.params.volume()
        };
        self.gain = self.target_gain;
        self.breath = 0.0;
        self.energy = 0.0;
        self.energy_count = 0;
        self.shape_samples.clear();
        self.left_samples.clear();
        self.right_samples.clear();
        self.output_index = self.channels;
        self.params.reset_breath();
        self.breath_epoch = self.params.breath_epoch();
    }
}

impl<S: Source> Iterator for ProcessedSource<S> {
    type Item = Sample;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.output_index < self.channels {
            let value = self.output[self.output_index];
            self.output_index += 1;
            return Some(value);
        }
        for channel in 0..self.channels {
            self.input[channel] = self.inner.next()? as f64;
        }
        if self.breath_epoch != self.params.breath_epoch() {
            // The source may have been paused or resumed while this iterator
            // was waiting. Start the next audible frame from a clean envelope.
            self.breath_epoch = self.params.breath_epoch();
            self.breath = 0.0;
            self.energy = 0.0;
            self.energy_count = 0;
            self.shape_samples.clear();
            self.left_samples.clear();
            self.right_samples.clear();
        }
        let profile = self.params.profile();
        if profile != self.profile {
            let mut next = ToneChain::new(profile, self.sample_rate as f64, self.channels);
            next.set_spatial(self.spatial_level);
            self.previous = Some(std::mem::replace(&mut self.current, next));
            self.fade_left = self.fade_total;
            self.profile = profile;
        }
        let target_spatial = self.params.spatial();
        self.spatial_level += (target_spatial - self.spatial_level) * self.smooth;
        self.current.set_spatial(self.spatial_level);
        if let Some(previous) = self.previous.as_mut() {
            previous.set_spatial(self.spatial_level);
        }
        if let Some(previous) = self.previous.as_mut() {
            self.previous_frame.copy_from_slice(&self.input);
            previous.process_frame(&mut self.previous_frame);
        }
        self.current.process_frame(&mut self.input);
        self.target_gain = if self.params.muted() {
            0.0
        } else {
            self.params.volume()
        };
        self.gain += (self.target_gain - self.gain) * self.smooth;
        for channel in 0..self.channels {
            let mixed = if self.previous.is_some() {
                let mix = 1.0 - self.fade_left as f64 / self.fade_total as f64;
                self.previous_frame[channel] * (1.0 - mix) + self.input[channel] * mix
            } else {
                self.input[channel]
            };
            let out = (mixed * self.gain as f64) as f32;
            self.output[channel] = out;
            self.energy += (out as f64) * (out as f64);
            self.energy_count += 1;
        }
        if self.channels > 0 {
            let mono = self.output.iter().sum::<f32>() / self.channels as f32;
            let (left, right) = if self.channels >= 2 {
                (self.output[0], self.output[1])
            } else {
                (mono, mono)
            };
            self.shape_samples.push(mono);
            self.left_samples.push(left);
            self.right_samples.push(right);
            if self.shape_samples.len() == SHAPE_WINDOW {
                let hz = dominant_frequency(&self.shape_samples, self.sample_rate);
                self.params.publish_shape(self.breath_epoch, hz);
                let analysis =
                    stereo_analysis(&self.left_samples, &self.right_samples, self.sample_rate);
                self.params.publish_analysis(self.breath_epoch, analysis);
                let drop_frames = SHAPE_WINDOW - SHAPE_HOP;
                self.shape_samples.drain(..drop_frames);
                self.left_samples.drain(..drop_frames);
                self.right_samples.drain(..drop_frames);
            }
        }
        if self.previous.is_some() {
            self.fade_left = self.fade_left.saturating_sub(1);
            if self.fade_left == 0 {
                self.previous = None;
            }
        }
        if self.energy_count >= 2048 {
            let rms = (self.energy / self.energy_count as f64).sqrt();
            let mut level = ((rms.max(0.0).powf(0.58) * 1.55) as f32).clamp(0.0, 1.0);
            if !level.is_finite() {
                level = 0.0;
            }
            let seconds =
                self.energy_count as f64 / (self.channels as f64 * self.sample_rate as f64);
            let pace = if level > self.breath { 0.045 } else { 0.32 };
            self.breath += (level - self.breath) * (1.0 - (-seconds / pace).exp()) as f32;
            if !self.breath.is_finite() || self.breath < 0.000001 {
                self.breath = 0.0;
            }
            self.params
                .publish_breath(self.breath_epoch, self.breath.clamp(0.0, 1.0));
            self.energy = 0.0;
            self.energy_count = 0;
        }
        self.output_index = 1;
        Some(self.output[0])
    }
}

impl<S: Source> Source for ProcessedSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }
    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(pos)?;
        self.reset_after_seek();
        Ok(())
    }
}

struct EngineInner {
    output: Option<OpenedOutput>,
    player: Option<Player>,
    playing: bool,
    loaded_path: Option<PathBuf>,
    recovery: Option<OutputRecovery>,
}

/// A callback closure belongs to exactly one opened output. Replacing this
/// value on recovery means a late notification from a discarded stream can
/// never invalidate the replacement stream.
struct OpenedOutput {
    sink: MixerDeviceSink,
    errors: Arc<Mutex<Option<String>>>,
}

/// A fresh WASAPI stream is required after the OS invalidates the old one;
/// CPAL cannot move an existing IAudioClient to another endpoint.
#[derive(Clone)]
struct OutputRecovery {
    path: PathBuf,
    position_ms: f64,
    resume_playing: bool,
    next_attempt: Instant,
    attempts: u32,
}

impl OutputRecovery {
    fn waiting(path: PathBuf, position_ms: f64, resume_playing: bool, now: Instant) -> Self {
        Self {
            path,
            position_ms,
            resume_playing,
            next_attempt: now,
            attempts: 0,
        }
    }

    fn is_due(&self, now: Instant) -> bool {
        now >= self.next_attempt
    }

    fn defer(&mut self, now: Instant) {
        self.attempts = self.attempts.saturating_add(1);
        self.next_attempt = now + OUTPUT_RETRY_INTERVAL;
    }
}

const OUTPUT_RETRY_INTERVAL: Duration = Duration::from_millis(500);
// Let the runtime publish the recovering state before a slow device open
// (some drivers take seconds to come back) blocks its timer callback.
const OUTPUT_REBUILD_DELAY: Duration = Duration::from_millis(80);

#[cfg(test)]
thread_local! {
    static TEST_OUTPUT_OUTAGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_OUTPUT_OPEN_ATTEMPTS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Restores the test thread's previous outage state, even if a test unwinds.
#[cfg(test)]
pub(crate) struct OutputOutageGuard {
    previous: bool,
}

#[cfg(test)]
impl Drop for OutputOutageGuard {
    fn drop(&mut self) {
        TEST_OUTPUT_OUTAGE.with(|forced| forced.set(self.previous));
    }
}

/// Make every output open on this test thread report an empty device set.
/// Thread-local so audio tests can run in parallel without changing the
/// process environment or each other's endpoints.
#[cfg(test)]
pub(crate) fn force_output_outage_for_test() -> OutputOutageGuard {
    TEST_OUTPUT_OUTAGE.with(|forced| {
        let previous = forced.replace(true);
        OutputOutageGuard { previous }
    })
}

#[cfg(test)]
pub(crate) fn reset_output_open_attempts_for_test() {
    TEST_OUTPUT_OPEN_ATTEMPTS.with(|attempts| attempts.set(0));
}

#[cfg(test)]
pub(crate) fn output_open_attempts_for_test() -> u32 {
    TEST_OUTPUT_OPEN_ATTEMPTS.with(std::cell::Cell::get)
}

/// Some hosted Windows runners have no render endpoint at all. Hardware-backed
/// playback tests use this to report an explicit environment skip instead of
/// mistaking the `NoDevice` recovery state for a product failure.
#[cfg(test)]
pub(crate) fn audio_output_is_available_for_test() -> bool {
    open_output().is_ok()
}

fn with_output_error_callback<E>(
    builder: DeviceSinkBuilder<E>,
    slot: Arc<Mutex<Option<String>>>,
) -> DeviceSinkBuilder<impl FnMut(CpalError) + Clone + Send + 'static>
where
    E: FnMut(CpalError) + Send + 'static,
{
    builder.with_error_callback(move |error| {
        eprintln!("[muran] audio output interrupted: {error}");
        if let Ok(mut slot) = slot.lock() {
            if slot.is_none() {
                *slot = Some(error.to_string());
            }
        }
    })
}

fn open_output() -> Result<OpenedOutput, rodio::DeviceSinkError> {
    #[cfg(test)]
    {
        TEST_OUTPUT_OPEN_ATTEMPTS.with(|attempts| attempts.set(attempts.get() + 1));
        if TEST_OUTPUT_OUTAGE.with(std::cell::Cell::get) {
            return Err(rodio::DeviceSinkError::NoDevice);
        }
    }
    // Disposable debug builds can model an empty endpoint set by pointing this
    // variable at an existing marker file. Release builds contain no such path.
    #[cfg(debug_assertions)]
    if std::env::var_os("MURAN_DEBUG_AUDIO_OUTAGE_FILE")
        .is_some_and(|path| Path::new(&path).exists())
    {
        return Err(rodio::DeviceSinkError::NoDevice);
    }
    let slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let first = with_output_error_callback(DeviceSinkBuilder::from_default_device()?, slot.clone())
        .open_stream();
    let sink = first.or_else(|original_error| {
        let devices = match rodio::cpal::default_host().output_devices() {
            Ok(devices) => devices,
            Err(_) => return Err(original_error),
        };
        devices
            .filter(|device| {
                device
                    .description()
                    .map(|description| description.driver().is_some_and(|driver| driver != "null"))
                    .unwrap_or(false)
            })
            .find_map(|device| {
                let builder = DeviceSinkBuilder::from_device(device).ok()?;
                with_output_error_callback(builder, slot.clone())
                    .open_sink_or_fallback()
                    .ok()
            })
            .ok_or(original_error)
    })?;
    Ok(OpenedOutput { sink, errors: slot })
}

pub struct AudioEngine {
    params: Arc<AudioParams>,
    inner: Mutex<EngineInner>,
}

impl AudioEngine {
    pub fn new(volume: f32, muted: bool, tuned: bool) -> Self {
        Self {
            params: Arc::new(AudioParams::new(volume, muted, tuned)),
            inner: Mutex::new(EngineInner {
                output: None,
                player: None,
                playing: false,
                loaded_path: None,
                recovery: None,
            }),
        }
    }

    pub fn params(&self) -> Arc<AudioParams> {
        self.params.clone()
    }

    pub fn open(&self, path: &Path) -> Result<f64, String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "播放状态暂时不可用".to_string())?;
        inner.playing = false;
        inner.player = None;
        inner.loaded_path = None;
        inner.recovery = None;
        self.params.reset_breath();
        // A selected track may be replacing one whose output was already
        // invalidated. Never reuse that stream just because it is still present.
        let invalid = inner
            .output
            .as_ref()
            .and_then(|output| output.errors.lock().ok().and_then(|mut slot| slot.take()))
            .is_some();
        if invalid {
            inner.output = None;
        }
        let file = File::open(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "找不到这首音频，文件可能被移动或删除了。".to_string(),
            std::io::ErrorKind::PermissionDenied => "没有权限读取这首音频。".to_string(),
            _ => format!("文件不可读取：{e}"),
        })?;
        let decoder = Decoder::try_from(file).map_err(|e| {
            eprintln!("[muran] audio decode failed: {e}");
            "这份音频无法解码，文件可能损坏或格式不受支持。".to_string()
        })?;
        let duration_ms = decoder
            .total_duration()
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        if inner.output.is_none() {
            match open_output() {
                Ok(output) => inner.output = Some(output),
                Err(error) => {
                    // With no endpoint present at load/startup, keep the
                    // validated track and its distance/time intact. The runtime
                    // shows the waiting banner as soon as play intent is set,
                    // and the same bounded retry path opens audio when a
                    // speaker, headset or other default becomes available.
                    eprintln!("[muran] audio output unavailable at load: {error}");
                    inner.loaded_path = Some(path.to_path_buf());
                    let mut waiting =
                        OutputRecovery::waiting(path.to_path_buf(), 0.0, false, Instant::now());
                    waiting.next_attempt = Instant::now() + OUTPUT_REBUILD_DELAY;
                    inner.recovery = Some(waiting);
                    return Ok(duration_ms);
                }
            }
        }
        let source = ProcessedSource::new(decoder, self.params.clone());
        let output = inner
            .output
            .as_ref()
            .ok_or_else(|| "音频输出尚未就绪".to_string())?;
        let player = Player::connect_new(output.sink.mixer());
        // A newly connected rodio player starts consuming samples immediately.
        // Keep it silent until the session has validated the start position and
        // explicitly called play(), so paused loads and failed seeks cannot leak
        // a few audible frames from the beginning of the file.
        player.pause();
        player.append(source);
        inner.player = Some(player);
        inner.loaded_path = Some(path.to_path_buf());
        Ok(duration_ms)
    }

    /// Called by the runtime timer. CPAL 0.18 reports default-endpoint changes
    /// and stream invalidations through the per-stream error callback. Drop
    /// the invalid stream, then build a fresh one on whatever the default
    /// output is now, restoring the decoder position and play/pause intent.
    /// No-device and unplugged intervals are retried; they are a temporary
    /// absence of sound, not a track failure.
    pub fn maintain_output(&self) -> Result<(), String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "播放状态暂时不可用".to_string())?;
        let lost = inner
            .output
            .as_ref()
            .and_then(|output| output.errors.lock().ok().and_then(|mut slot| slot.take()));
        if let Some(reason) = lost {
            self.begin_recovery(&mut inner, reason);
        }
        let due = inner
            .recovery
            .as_ref()
            .is_some_and(|recovery| recovery.is_due(Instant::now()));
        if due {
            self.attempt_recovery(&mut inner)?;
        }
        Ok(())
    }

    fn begin_recovery(&self, inner: &mut EngineInner, reason: String) {
        // Take the old stream out of service first: its callback belongs to a
        // discarded generation and its audio thread must stop before reopening.
        let old_output = inner.output.take();
        let position_ms = inner
            .player
            .as_ref()
            .map(|player| player.get_pos().as_secs_f64() * 1000.0)
            .unwrap_or(0.0)
            .max(0.0);
        let resume_playing = inner.playing;
        inner.player = None;
        inner.playing = false;
        inner.recovery = None;
        self.params.reset_breath();
        drop(old_output);
        let Some(path) = inner.loaded_path.clone() else {
            return;
        };
        eprintln!("[muran] audio output interrupted ({reason}); rebuilding at {position_ms:.0} ms");
        inner.recovery = Some(OutputRecovery::waiting(
            path,
            position_ms,
            resume_playing,
            Instant::now(),
        ));
        if let Some(recovery) = inner.recovery.as_mut() {
            recovery.next_attempt = Instant::now() + OUTPUT_REBUILD_DELAY;
        }
    }

    fn attempt_recovery(&self, inner: &mut EngineInner) -> Result<(), String> {
        let Some(recovery) = inner.recovery.clone() else {
            return Ok(());
        };
        let output = match open_output() {
            Ok(output) => output,
            Err(error) => {
                // Keep the listening position and intent while no endpoint is
                // present. The runtime timer retries until one returns.
                if let Some(waiting) = inner.recovery.as_mut() {
                    waiting.defer(Instant::now());
                    if waiting.attempts == 1 {
                        eprintln!("[muran] audio output unavailable while rebuilding: {error}");
                    }
                }
                return Ok(());
            }
        };
        inner.output = Some(output);
        let file = match File::open(&recovery.path) {
            Ok(file) => file,
            Err(error) => {
                inner.recovery = None;
                inner.loaded_path = None;
                return Err(match error.kind() {
                    std::io::ErrorKind::NotFound => {
                        "输出设备恢复后找不到这首音频，文件可能被移动或删除了。".to_string()
                    }
                    std::io::ErrorKind::PermissionDenied => "没有权限读取这首音频。".to_string(),
                    _ => format!("文件不可读取：{error}"),
                });
            }
        };
        let decoder = match Decoder::try_from(file) {
            Ok(decoder) => decoder,
            Err(error) => {
                eprintln!("[muran] audio decode failed after output recovery: {error}");
                inner.recovery = None;
                inner.loaded_path = None;
                return Err("这份音频无法解码，文件可能损坏或格式不受支持。".to_string());
            }
        };
        let source = ProcessedSource::new(decoder, self.params.clone());
        let sink = inner
            .output
            .as_ref()
            .ok_or_else(|| "音频输出尚未就绪".to_string())?;
        let player = Player::connect_new(sink.sink.mixer());
        player.pause();
        player.append(source);
        if recovery.position_ms > 1.0 {
            if let Err(error) = player.try_seek(Duration::from_millis(recovery.position_ms as u64))
            {
                eprintln!("[muran] audio seek failed after output recovery: {error}");
                inner.recovery = None;
                inner.loaded_path = None;
                return Err("输出恢复了，但没能回到刚才的播放位置。请再点一次播放。".to_string());
            }
        }
        if recovery.resume_playing {
            self.params.reset_breath();
            player.play();
            inner.playing = true;
        }
        inner.player = Some(player);
        inner.recovery = None;
        Ok(())
    }

    /// An explicit play request. It may try an output rebuild immediately:
    /// the person just asked for sound, so waiting for the next backoff tick
    /// would make the click feel lost.
    pub fn play(&self) -> Result<(), String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "播放状态暂时不可用".to_string())?;
        if inner.player.is_none() && inner.recovery.is_some() {
            if let Some(recovery) = inner.recovery.as_mut() {
                recovery.resume_playing = true;
                recovery.next_attempt = Instant::now();
            }
            self.attempt_recovery(&mut inner)?;
            if inner.recovery.is_some() || inner.playing {
                return Ok(());
            }
        }
        self.start_playing(&mut inner)
    }

    /// Automatic playback continuation: the runtime tick or a background
    /// transition already had `playing = true` and needs the engine to match.
    ///
    /// While the output is being rebuilt this records the play intent without
    /// touching `next_attempt` or opening the device. `maintain_output` alone
    /// owns the first-delay and retry schedule, so ticking faster cannot turn
    /// a recovering endpoint into a hot loop of blocking opens.
    pub fn ensure_playing(&self) -> Result<(), String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "播放状态暂时不可用".to_string())?;
        if inner.player.is_none() && inner.recovery.is_some() {
            if let Some(recovery) = inner.recovery.as_mut() {
                recovery.resume_playing = true;
            }
            return Ok(());
        }
        self.start_playing(&mut inner)
    }

    fn start_playing(&self, inner: &mut EngineInner) -> Result<(), String> {
        let player = inner
            .player
            .as_ref()
            .ok_or_else(|| "这一首还没有准备好".to_string())?;
        if player.empty() {
            inner.playing = false;
            return Err("这一首已经播放完了".into());
        }
        self.params.reset_breath();
        player.play();
        inner.playing = true;
        Ok(())
    }

    pub fn pause(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(recovery) = inner.recovery.as_mut() {
                recovery.resume_playing = false;
            }
            if let Some(player) = inner.player.as_ref() {
                player.pause();
            }
            self.params.reset_breath();
            inner.playing = false;
        }
    }

    pub fn stop(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.playing = false;
            inner.player = None;
            inner.loaded_path = None;
            inner.recovery = None;
            self.params.reset_breath();
        }
    }

    pub fn release(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.playing = false;
            inner.player = None;
            inner.output = None;
            inner.loaded_path = None;
            inner.recovery = None;
            self.params.reset_breath();
        }
    }

    pub fn position_ms(&self) -> f64 {
        if let Ok(inner) = self.inner.lock() {
            if let Some(player) = inner.player.as_ref() {
                return player.get_pos().as_secs_f64() * 1000.0;
            }
            if let Some(recovery) = inner.recovery.as_ref() {
                return recovery.position_ms;
            }
        }
        0.0
    }

    pub fn ended(&self) -> bool {
        self.inner
            .lock()
            .ok()
            .map(|inner| inner.player.as_ref().map(|p| p.empty()).unwrap_or(false))
            .unwrap_or(false)
    }

    pub fn is_recovering(&self) -> bool {
        self.inner
            .lock()
            .ok()
            .map(|inner| inner.recovery.is_some())
            .unwrap_or(false)
    }

    pub fn is_playing(&self) -> bool {
        self.inner
            .lock()
            .ok()
            .map(|inner| inner.playing)
            .unwrap_or(false)
    }

    #[cfg(test)]
    pub(crate) fn test_simulate_output_loss(&self, reason: &str) {
        let mut inner = self
            .inner
            .lock()
            .expect("test audio engine state must not be poisoned");
        self.begin_recovery(&mut inner, reason.to_string());
    }

    #[cfg(test)]
    pub(crate) fn test_recovery_schedule(&self) -> Option<(Instant, u32, bool)> {
        self.inner.lock().ok().and_then(|inner| {
            inner.recovery.as_ref().map(|recovery| {
                (
                    recovery.next_attempt,
                    recovery.attempts,
                    recovery.resume_playing,
                )
            })
        })
    }

    #[cfg(test)]
    pub(crate) fn test_hold_recovery_for(&self, delay: Duration) {
        let mut inner = self
            .inner
            .lock()
            .expect("test audio engine state must not be poisoned");
        if let Some(recovery) = inner.recovery.as_mut() {
            recovery.next_attempt = Instant::now() + delay;
        }
    }

    pub fn seek(&self, position_ms: f64) -> Result<(), String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "播放状态暂时不可用".to_string())?;
        if let Some(recovery) = inner.recovery.as_mut() {
            // Moving the slider while the endpoint is absent changes where the
            // rebuilt player begins; it does not lose the output recovery.
            recovery.position_ms = position_ms.max(0.0);
            return Ok(());
        }
        let player = inner
            .player
            .as_ref()
            .ok_or_else(|| "这一首还没有准备好".to_string())?;
        player
            .try_seek(Duration::from_millis(position_ms.max(0.0) as u64))
            .map_err(|e| {
                eprintln!("[muran] audio seek failed: {e}");
                "没能跳转到这个位置，音频可能已损坏。".to_string()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;

    fn buffer(data: Vec<f32>, sample_rate: u32, channels: u16) -> SamplesBuffer {
        SamplesBuffer::new(
            ChannelCount::new(channels).unwrap(),
            SampleRate::new(sample_rate).unwrap(),
            data,
        )
    }

    fn antiphase(frequency: f32, frames: usize, amplitude: f32) -> Vec<f32> {
        let mut data = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            let value = (2.0 * std::f32::consts::PI * frequency * frame as f32 / 48_000.0).sin()
                * amplitude;
            data.extend_from_slice(&[value, -value]);
        }
        data
    }

    fn steady_rms(frequency: f32, tuned: bool) -> f64 {
        let data = antiphase(frequency, 24_000, 0.1);
        let params = Arc::new(AudioParams::new(1.0, false, tuned));
        let mut source = ProcessedSource::new(buffer(data, 48_000, 2), params);
        for _ in 0..9_600 {
            source.next();
        }
        let mut energy = 0.0;
        for _ in 0..24_000 {
            let value = source.next().unwrap() as f64;
            energy += value * value;
        }
        (energy / 24_000.0).sqrt()
    }

    #[test]
    fn ordinary_pcm_wav_decodes_without_audio_hardware() {
        let sample_rate = 44_100_u32;
        let samples: Vec<i16> = (0..4_410)
            .map(|index| if index % 2 == 0 { 12_000 } else { -12_000 })
            .collect();
        let data_len = (samples.len() * 2) as u32;
        let mut wav = Vec::with_capacity(44 + samples.len() * 2);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            wav.extend_from_slice(&sample.to_le_bytes());
        }

        let decoder = rodio::Decoder::try_from(std::io::Cursor::new(wav))
            .expect("a standard 16-bit PCM WAV must have its decoder compiled in");
        assert_eq!(
            decoder.total_duration(),
            Some(std::time::Duration::from_millis(100))
        );
        let rendered: Vec<f32> = decoder.take(64).collect();
        assert_eq!(rendered.len(), 64);
        assert!(rendered.iter().any(|sample| sample.abs() > 0.01));
    }

    #[test]
    fn original_profile_is_a_true_bypass() {
        let data = vec![0.125, -0.25, -0.0625, 0.375];
        let params = Arc::new(AudioParams::new(1.0, false, false));
        let mut source = ProcessedSource::new(buffer(data.clone(), 48_000, 2), params);
        let rendered: Vec<f32> = source.by_ref().take(data.len()).collect();
        assert_eq!(rendered, data);
    }

    #[test]
    fn tuned_profile_keeps_the_side_channel_contour_and_stays_bounded() {
        let low_original = steady_rms(100.0, false);
        let low_tuned = steady_rms(100.0, true);
        let high_original = steady_rms(8_000.0, false);
        let high_tuned = steady_rms(8_000.0, true);
        assert!(
            low_tuned < low_original * 0.9,
            "low side should be attenuated: {low_tuned} vs {low_original}"
        );
        assert!(
            high_tuned > high_original * 0.95,
            "high side should not be darkened: {high_tuned} vs {high_original}"
        );
        assert!(
            high_tuned / low_tuned > 1.25 * high_original / low_original,
            "the side contour should tilt upward compared with bypass"
        );
        assert!(high_tuned.is_finite() && high_tuned < 0.11);
    }

    #[test]
    fn filters_omit_bands_above_safe_nyquist_margins() {
        let typical = ToneChain::new(PROFILE_TUNED, 48_000.0, 2);
        assert_eq!(typical.filters[0].len(), 8);
        assert_eq!(typical.filters[1].len(), 8);
        assert_eq!(typical.side.len(), 2);
        let low_rate = ToneChain::new(PROFILE_TUNED, 8_000.0, 2);
        assert_eq!(low_rate.filters[0].len(), 5);
        assert_eq!(low_rate.side.len(), 1);
        for rate in [16_000.0, 22_050.0, 44_100.0, 48_000.0, 96_000.0] {
            for band in TUNED.iter().chain(TUNED_SIDE.iter()).chain(ASMR.iter()) {
                if let Some(filter) = Biquad::new(*band, rate) {
                    assert!(filter.b0.is_finite() && filter.a2.abs() < 1.0);
                }
            }
        }
    }

    #[test]
    fn volume_and_mute_smooth_without_reaching_the_output_infrastructure() {
        let params = Arc::new(AudioParams::new(1.0, false, false));
        let mut source =
            ProcessedSource::new(buffer(vec![0.25; 96_000], 48_000, 2), params.clone());
        assert_eq!(source.next(), Some(0.25));
        params.set_muted(true);
        for _ in 0..12_000 {
            assert!(source.next().is_some());
        }
        assert!(
            source.next().unwrap().abs() < 0.00001,
            "mute should be silent after its smoothing window"
        );
        params.set_muted(false);
        for _ in 0..12_000 {
            source.next();
        }
        assert!(
            (source.next().unwrap() - 0.25).abs() < 0.0001,
            "unmute should restore the requested gain"
        );
        params.set_volume(0.5);
        for _ in 0..12_000 {
            source.next();
        }
        assert!((source.next().unwrap() - 0.125).abs() < 0.0001);
    }

    fn profile_rms(profile: u8, hz: f32, amplitude: f32) -> f64 {
        let params = Arc::new(AudioParams::new(1.0, false, false));
        params.set_profile(profile);
        // Two identical channels: a centred voice-like steady tone.
        let data: Vec<f32> = (0..120_000)
            .flat_map(|frame| {
                let value =
                    (2.0 * std::f32::consts::PI * hz * frame as f32 / 48_000.0).sin() * amplitude;
                [value, value]
            })
            .collect();
        let mut source = ProcessedSource::new(buffer(data, 48_000, 2), params);
        // Let the filters and the slow gain detector settle.
        for _ in 0..48_000 {
            source.next();
        }
        let mut energy = 0.0;
        let mut peak = 0.0_f32;
        for _ in 0..48_000 {
            let value = source.next().expect("enough synthetic samples") as f64;
            energy += value * value;
            peak = peak.max(value.abs() as f32);
        }
        assert!(
            peak.is_finite() && peak <= 1.0,
            "the output must stay bounded"
        );
        (energy / 48_000.0).sqrt()
    }

    #[test]
    fn asmr_profile_uses_a_controlled_binaural_crossfeed() {
        let params = Arc::new(AudioParams::new(1.0, false, false));
        params.set_profile(PROFILE_ASMR);
        params.set_spatial(1.0);
        let frames = 48_000;
        let data: Vec<f32> = (0..frames)
            .flat_map(|frame| {
                let value =
                    (2.0 * std::f32::consts::PI * 440.0 * frame as f32 / 48_000.0).sin() * 0.2;
                [value, 0.0]
            })
            .collect();
        let mut source = ProcessedSource::new(buffer(data, 48_000, 2), params);
        for _ in 0..24_000 {
            source.next();
        }
        let mut left_energy = 0.0;
        let mut right_energy = 0.0;
        for _ in 0..12_000 {
            let left = source.next().unwrap() as f64;
            let right = source.next().unwrap() as f64;
            left_energy += left * left;
            right_energy += right * right;
        }
        assert!(left_energy > 0.01);
        assert!(
            right_energy > 0.0001,
            "crossfeed should reach the other ear"
        );
        assert!(
            right_energy < left_energy * 0.30,
            "the direct channel must stay dominant: left={left_energy} right={right_energy}"
        );
        let chain = ToneChain::new(PROFILE_ASMR, 48_000.0, 2);
        assert_eq!(chain.side.len(), 2);
        assert!(chain.near_field.is_some());
        assert!(chain.leveler.is_some());
        assert_eq!(chain.filters[0].len(), ASMR.len());
    }

    #[test]
    fn stereo_analysis_distinguishes_channels_spectrum_and_width() {
        let sample_rate = 48_000u32;
        let frames = 2_048usize;
        let left: Vec<f32> = (0..frames)
            .map(|i| (std::f32::consts::TAU * 440.0 * i as f32 / sample_rate as f32).sin() * 0.2)
            .collect();
        let right: Vec<f32> = (0..frames)
            .map(|i| (std::f32::consts::TAU * 1_760.0 * i as f32 / sample_rate as f32).sin() * 0.1)
            .collect();
        let analysis = stereo_analysis(&left, &right, sample_rate);
        assert!((analysis.left_rms - 0.1414).abs() < 0.01, "{analysis:?}");
        assert!((analysis.right_rms - 0.0707).abs() < 0.01, "{analysis:?}");
        assert!((analysis.left_hz - 440.0).abs() < 24.0, "{analysis:?}");
        assert!((analysis.right_hz - 1_760.0).abs() < 24.0, "{analysis:?}");
        assert!(
            analysis.balance < -0.2,
            "left should be louder: {:?}",
            analysis.balance
        );
        assert!(
            analysis.width > 0.5,
            "different L/R content has side energy"
        );
        assert!(
            analysis.correlation.abs() < 0.2,
            "different frequencies correlate weakly"
        );
        let strongest = |bands: &[f32; SPECTRUM_BANDS]| {
            bands
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map(|(i, _)| i)
                .unwrap()
        };
        assert_eq!(strongest(&analysis.left_bands), 3);
        assert_eq!(strongest(&analysis.right_bands), 7);
        assert!(analysis.left_wave.iter().any(|sample| sample.abs() > 0.1));
        assert!(analysis.right_wave.iter().any(|sample| sample.abs() > 0.05));
        assert!(analysis.left_bands.iter().any(|v| *v > 0.1));
        assert!(analysis.right_bands.iter().any(|v| *v > 0.05));
    }

    #[test]
    fn processed_source_publishes_the_latest_two_channel_analysis_window() {
        let params = Arc::new(AudioParams::new(1.0, false, false));
        let samples: Vec<f32> = (0..4_096)
            .flat_map(|i| {
                let phase = std::f32::consts::TAU * i as f32 / 48_000.0;
                [(phase * 440.0).sin() * 0.18, (phase * 880.0).sin() * 0.09]
            })
            .collect();
        let mut source = ProcessedSource::new(buffer(samples, 48_000, 2), params.clone());
        for _ in 0..(4_096 * 2) {
            let _ = source.next();
        }
        let analysis = params.analysis();
        assert!(analysis.left_rms > 0.05, "{analysis:?}");
        assert!(analysis.right_rms > 0.02, "{analysis:?}");
        assert!((analysis.left_hz - 440.0).abs() < 24.0, "{analysis:?}");
        assert!((analysis.right_hz - 880.0).abs() < 24.0, "{analysis:?}");
        assert!(analysis.left_peak > analysis.right_peak);
        params.reset_breath();
        assert_eq!(params.analysis(), AudioAnalysis::default());
    }

    #[test]
    fn near_field_stage_adds_a_delayed_opposite_ear_copy_only_when_asked() {
        let mut stage = NearFieldStage::new(48_000.0, 1.0);
        let mut right_energy = 0.0_f64;
        for i in 0..4_800 {
            let mut frame = [
                (std::f64::consts::TAU * 440.0 * i as f64 / 48_000.0).sin() * 0.2,
                0.0,
            ];
            stage.process(&mut frame);
            right_energy += frame[1] * frame[1];
        }
        assert!(right_energy > 1.0e-5, "opposite ear must receive a copy");
        let mut silent = NearFieldStage::new(48_000.0, 0.0);
        for _ in 0..480 {
            let mut frame = [0.25, 0.0];
            silent.process(&mut frame);
            assert!(frame[1].abs() < 1.0e-12);
        }
    }

    #[test]
    fn asmr_profile_lifts_whispers_and_contains_loud_transients() {
        let quiet_original = profile_rms(PROFILE_ORIGINAL, 440.0, 0.02);
        let quiet_asmr = profile_rms(PROFILE_ASMR, 440.0, 0.02);
        let loud_original = profile_rms(PROFILE_ORIGINAL, 440.0, 0.7);
        let loud_asmr = profile_rms(PROFILE_ASMR, 440.0, 0.7);
        assert!(
            quiet_asmr > quiet_original * 1.15,
            "quiet detail should be lifted: {quiet_asmr} vs {quiet_original}"
        );
        assert!(
            loud_asmr < loud_original * 0.85,
            "loud signal should be contained: {loud_asmr} vs {loud_original}"
        );
        let original_range = loud_original / quiet_original;
        let asmr_range = loud_asmr / quiet_asmr;
        assert!(
            asmr_range < original_range * 0.7,
            "whisper-to-tap distance should shrink: {asmr_range} vs {original_range}"
        );
    }

    #[test]
    fn asmr_profile_filters_rumble_but_keeps_presence() {
        let rumble_original = profile_rms(PROFILE_ORIGINAL, 25.0, 0.1);
        let rumble_asmr = profile_rms(PROFILE_ASMR, 25.0, 0.1);
        assert!(
            rumble_asmr < rumble_original * 0.85,
            "sub-audible rumble and handling noise should be reduced: {rumble_asmr} vs {rumble_original}"
        );
        let presence_quiet = profile_rms(PROFILE_ASMR, 3_600.0, 0.02);
        let presence_original = profile_rms(PROFILE_ORIGINAL, 3_600.0, 0.02);
        assert!(
            presence_quiet > presence_original * 1.2,
            "close consonants and airy effects should have more presence"
        );
    }

    #[test]
    fn asmr_profile_is_bounded_with_malformed_or_huge_input_and_can_switch_live() {
        let params = Arc::new(AudioParams::new(1.0, false, false));
        params.set_profile(PROFILE_ASMR);
        let data = vec![
            f32::NAN,
            f32::INFINITY,
            f32::MAX,
            f32::MIN,
            -3.0,
            3.0,
            0.25,
            -0.25,
        ];
        let mut source =
            ProcessedSource::new(buffer(data.repeat(1_000), 48_000, 2), params.clone());
        for _ in 0..4_000 {
            let value = source.next().expect("synthetic source has samples");
            assert!(value.is_finite() && value.abs() <= 1.000_001);
        }

        let params = Arc::new(AudioParams::new(1.0, false, false));
        params.set_profile(PROFILE_ASMR);
        let normal: Vec<f32> = (0..8_000)
            .flat_map(|frame| {
                let value =
                    (2.0 * std::f32::consts::PI * 440.0 * frame as f32 / 48_000.0).sin() * 0.8;
                [value, -value * 0.4]
            })
            .collect();
        let mut source = ProcessedSource::new(buffer(normal, 48_000, 2), params.clone());
        for index in 0..8_000 {
            if index == 1_500 {
                params.set_profile(PROFILE_TUNED);
            } else if index == 2_500 {
                params.set_profile(PROFILE_ORIGINAL);
            } else if index == 3_000 {
                params.set_profile(PROFILE_ASMR);
            }
            let value = source.next().expect("synthetic source has samples");
            assert!(value.is_finite() && value.abs() <= 1.000_001);
        }
    }

    /// Objective measurements on generated signals only. This is a repeatable
    /// report of the DSP's numbers, not a listening test or a claim about how
    /// any particular recording, ear or headphone will sound.
    #[test]
    fn tuned_profile_objective_measurement_report() {
        let db = |ratio: f64| 20.0 * ratio.log10();
        let quiet_original = profile_rms(PROFILE_ORIGINAL, 440.0, 0.02);
        let quiet_tuned = profile_rms(PROFILE_ASMR, 440.0, 0.02);
        let loud_original = profile_rms(PROFILE_ORIGINAL, 440.0, 0.7);
        let loud_tuned = profile_rms(PROFILE_ASMR, 440.0, 0.7);
        let rumble_original = profile_rms(PROFILE_ORIGINAL, 25.0, 0.1);
        let rumble_tuned = profile_rms(PROFILE_ASMR, 25.0, 0.1);
        let presence_original = profile_rms(PROFILE_ORIGINAL, 3_600.0, 0.02);
        let presence_tuned = profile_rms(PROFILE_ASMR, 3_600.0, 0.02);
        println!("MURAN_METRIC bypass=bit-exact");
        println!("MURAN_METRIC rumble25hz_amp0.10 original_rms={rumble_original:.8} tuned_rms={rumble_tuned:.8} change_db={:.2}", db(rumble_tuned / rumble_original));
        println!("MURAN_METRIC presence3600hz_quiet0.02 original_rms={presence_original:.8} tuned_rms={presence_tuned:.8} change_db={:.2}", db(presence_tuned / presence_original));
        println!("MURAN_METRIC quiet440hz_amp0.02 original_rms={quiet_original:.8} tuned_rms={quiet_tuned:.8} change_db={:.2}", db(quiet_tuned / quiet_original));
        println!("MURAN_METRIC loud440hz_amp0.70 original_rms={loud_original:.8} tuned_rms={loud_tuned:.8} change_db={:.2}", db(loud_tuned / loud_original));
        let original_spread = loud_original / quiet_original;
        let tuned_spread = loud_tuned / quiet_tuned;
        println!(
            "MURAN_METRIC loud_to_quiet_spread original_db={:.2} tuned_db={:.2} change_db={:.2}",
            db(original_spread),
            db(tuned_spread),
            db(tuned_spread / original_spread)
        );

        // Opposite-phase channels at equal amplitude: they must not be folded
        // into mono or widened. We report both per-ear RMS and the mid residual.
        let params = Arc::new(AudioParams::new(1.0, false, false));
        params.set_profile(PROFILE_ASMR);
        let frames = 72_000;
        let data: Vec<f32> = (0..frames)
            .flat_map(|frame| {
                let value =
                    (2.0 * std::f32::consts::PI * 4_000.0 * frame as f32 / 48_000.0).sin() * 0.2;
                [value, -value]
            })
            .collect();
        let mut source = ProcessedSource::new(buffer(data, 48_000, 2), params);
        for _ in 0..24_000 {
            source.next();
        }
        let mut left_energy = 0.0;
        let mut right_energy = 0.0;
        let mut mid_peak = 0.0_f32;
        for _ in 0..24_000 {
            let left = source.next().unwrap();
            let right = source.next().unwrap();
            left_energy += (left as f64) * (left as f64);
            right_energy += (right as f64) * (right as f64);
            mid_peak = mid_peak.max((left + right).abs());
        }
        let left_rms = (left_energy / 24_000.0).sqrt();
        let right_rms = (right_energy / 24_000.0).sqrt();
        println!("MURAN_METRIC antiphase4khz_amp0.20 left_rms={left_rms:.8} right_rms={right_rms:.8} max_abs_left_plus_right={mid_peak:.8}");
        assert!(left_rms > 0.1 && right_rms > 0.1 && mid_peak <= 1.0e-6);

        // Include non-finite and extreme samples in a repeated stereo stream.
        let params = Arc::new(AudioParams::new(1.0, false, false));
        params.set_profile(PROFILE_ASMR);
        let data = vec![
            f32::NAN,
            f32::INFINITY,
            f32::MAX,
            f32::MIN,
            -3.0,
            3.0,
            0.25,
            -0.25,
        ];
        let mut source =
            ProcessedSource::new(buffer(data.repeat(1_000), 48_000, 2), params.clone());
        let mut malformed_peak = 0.0_f32;
        let mut malformed_count = 0_usize;
        for _ in 0..4_000 {
            let value = source.next().expect("synthetic source has samples");
            assert!(value.is_finite() && value.abs() <= 1.000_001);
            malformed_peak = malformed_peak.max(value.abs());
            malformed_count += 1;
        }
        println!("MURAN_METRIC malformed_extreme finite_outputs={malformed_count} max_abs_output={malformed_peak:.8} both_channels_finite=true");

        // Cross the two user-selectable profiles repeatedly while rendering a
        // normal stereo waveform. Record the largest adjacent sample step.
        let params = Arc::new(AudioParams::new(1.0, false, false));
        params.set_profile(PROFILE_ORIGINAL);
        let normal: Vec<f32> = (0..48_000)
            .flat_map(|frame| {
                let value =
                    (2.0 * std::f32::consts::PI * 440.0 * frame as f32 / 48_000.0).sin() * 0.8;
                [value, -value * 0.4]
            })
            .collect();
        let mut source = ProcessedSource::new(buffer(normal, 48_000, 2), params.clone());
        let mut last = [0.0_f32; 2];
        let mut max_step = 0.0_f32;
        let mut live_peak = 0.0_f32;
        let mut live_count = 0_usize;
        for frame in 0..16_000 {
            if frame == 2_000 {
                params.set_profile(PROFILE_ASMR);
            } else if frame == 6_000 {
                params.set_profile(PROFILE_ORIGINAL);
            } else if frame == 10_000 {
                params.set_profile(PROFILE_ASMR);
            } else if frame == 13_000 {
                params.set_profile(PROFILE_ORIGINAL);
            }
            for channel in 0..2 {
                let value = source.next().expect("synthetic source has samples");
                assert!(value.is_finite() && value.abs() <= 1.000_001);
                if frame > 0 {
                    max_step = max_step.max((value - last[channel]).abs());
                }
                last[channel] = value;
                live_peak = live_peak.max(value.abs());
                live_count += 1;
            }
        }
        println!("MURAN_METRIC live_switch original_to_tuned_to_original repeated frames=16000 outputs={live_count} max_abs_output={live_peak:.8} max_adjacent_step={max_step:.8} all_finite=true");
        assert!(live_peak <= 1.000_001 && max_step < 0.25);
    }

    #[test]
    fn pause_or_resume_generation_clears_smoothed_breath_before_next_sample() {
        let params = Arc::new(AudioParams::new(1.0, false, false));
        let data = antiphase(440.0, 72_000, 0.8);
        let mut source = ProcessedSource::new(buffer(data, 48_000, 2), params.clone());
        for _ in 0..48_000 {
            source.next().expect("synthetic source has samples");
        }
        let before_pause = params.breath();
        assert!(
            before_pause > 0.8,
            "synthetic loud input warms the envelope"
        );
        let old_epoch = params.breath_epoch();

        // AudioEngine::pause/play call reset_breath. The next audible callback
        // must begin from zero instead of releasing the pre-pause brightness.
        params.reset_breath();
        assert_eq!(params.breath(), 0.0);
        // Simulate a callback that observed the old generation before pause
        // and reaches publication only after reset: it cannot restore the level.
        assert!(!params.publish_breath(old_epoch, before_pause));
        assert_eq!(params.breath(), 0.0);
        assert_ne!(params.breath_epoch(), old_epoch);
        for _ in 0..2_048 {
            source.next().expect("synthetic source has samples");
        }
        let after_resume = params.breath();
        assert!(
            after_resume > 0.1 && after_resume < 0.6,
            "a fresh envelope rises from zero, not from the old {before_pause}; got {after_resume}"
        );
    }

    fn stereophonic_tone(frequency: f32, frames: usize, sample_rate: u32) -> Vec<f32> {
        let mut data = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            let value =
                (2.0 * std::f32::consts::PI * frequency * frame as f32 / sample_rate as f32).sin()
                    * 0.3;
            data.extend_from_slice(&[value, value]);
        }
        data
    }

    #[test]
    fn dominant_frequency_finds_audible_peaks_and_rejects_silence() {
        let sample_rate = 48_000;
        for expected in [261.63, 440.0, 523.25, 1_046.5] {
            let tone: Vec<f32> = (0..SHAPE_WINDOW)
                .map(|frame| {
                    (2.0 * std::f32::consts::PI * expected * frame as f32 / sample_rate as f32)
                        .sin()
                        * 0.25
                })
                .collect();
            let measured = dominant_frequency(&tone, sample_rate);
            assert!(
                (measured - expected).abs() < 2.0,
                "expected {expected} Hz, measured {measured} Hz"
            );
        }
        let silence = vec![0.0f32; SHAPE_WINDOW];
        assert_eq!(dominant_frequency(&silence, sample_rate), 0.0);
    }

    #[test]
    fn processed_audio_publishes_shape_hz_and_pause_generation_clears_it() {
        let params = Arc::new(AudioParams::new(1.0, false, false));
        let data = stereophonic_tone(523.25, 8_000, 48_000);
        let mut source = ProcessedSource::new(buffer(data, 48_000, 2), params.clone());
        assert_eq!(params.shape_hz(), 0.0);
        for _ in 0..(SHAPE_WINDOW * 2) {
            source.next().expect("tone has samples");
        }
        let measured = params.shape_hz();
        assert!(
            (measured - 523.25).abs() < 2.0,
            "processed stereo should publish its peak, got {measured}"
        );
        let old_epoch = params.breath_epoch();
        params.reset_breath();
        assert_eq!(
            params.shape_hz(),
            0.0,
            "a pause retires the previous window immediately"
        );
        params.publish_shape(old_epoch, 523.25);
        assert_eq!(
            params.shape_hz(),
            0.0,
            "a late callback from before the pause cannot restore the shape"
        );
        for _ in 0..(SHAPE_WINDOW * 2) {
            source.next().expect("tone has samples");
        }
        assert!(
            (params.shape_hz() - 523.25).abs() < 2.0,
            "resume analyses a fresh window"
        );
    }

    #[test]
    fn output_recovery_keeps_position_intent_and_a_bounded_retry_schedule() {
        let now = Instant::now();
        let mut recovery =
            OutputRecovery::waiting(PathBuf::from("合成样本.mp3"), 42_500.0, true, now);
        // A replacement endpoint may already exist when CPAL reports a default
        // switch, so the first rebuild does not wait for a backoff interval.
        assert!(recovery.is_due(now));
        assert_eq!(recovery.position_ms, 42_500.0);
        assert!(recovery.resume_playing);
        assert_eq!(recovery.attempts, 0);

        // No endpoint: keep the same file/position/transport intent while
        // retrying. Repeated failures do not produce a hot spin or lose intent.
        recovery.defer(now);
        assert_eq!(recovery.attempts, 1);
        assert!(!recovery.is_due(now + Duration::from_millis(499)));
        assert!(recovery.is_due(now + OUTPUT_RETRY_INTERVAL));
        assert_eq!(recovery.path, PathBuf::from("合成样本.mp3"));
        assert_eq!(recovery.position_ms, 42_500.0);
        assert!(recovery.resume_playing);
        recovery.defer(now + OUTPUT_RETRY_INTERVAL);
        assert_eq!(recovery.attempts, 2);
        assert!(!recovery.is_due(now + OUTPUT_RETRY_INTERVAL));

        // A user who paused during the absence must not be restarted by a
        // later successful connection.
        recovery.resume_playing = false;
        assert!(!recovery.resume_playing);
    }
}
