use rodio::cpal::traits::HostTrait;
use rodio::source::SeekError;
use rodio::{
    ChannelCount, CpalError, Decoder, DeviceSinkBuilder, DeviceTrait, MixerDeviceSink, Player,
    Sample, SampleRate, Source,
};
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Values shared by the sound source and the application. The audio callback is
/// the only writer of breath; controls never rebuild or lock the playback stream.
pub struct AudioParams {
    volume: AtomicU32,
    muted: AtomicBool,
    tuned: AtomicBool,
    breath: AtomicU32,
}

impl AudioParams {
    pub fn new(volume: f32, muted: bool, tuned: bool) -> Self {
        Self {
            volume: AtomicU32::new(volume.clamp(0.0, 1.0).to_bits()),
            muted: AtomicBool::new(muted),
            tuned: AtomicBool::new(tuned),
            breath: AtomicU32::new(0),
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
    pub fn tuned(&self) -> bool {
        self.tuned.load(Ordering::Relaxed)
    }
    pub fn set_tuned(&self, tuned: bool) {
        self.tuned.store(tuned, Ordering::Relaxed);
    }
    pub fn breath(&self) -> f32 {
        f32::from_bits(self.breath.load(Ordering::Relaxed))
    }
    fn set_breath(&self, value: f32) {
        self.breath.store(value.to_bits(), Ordering::Relaxed);
    }
    fn reset_breath(&self) {
        self.breath.store(0, Ordering::Relaxed);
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

/// The tuned profile is the original app's eight-band voice contour, plus its
/// mid/side stage, preamp, and soft ceiling. Original is a true bypass.
struct ToneChain {
    bypass: bool,
    preamp: f64,
    ceiling: f64,
    filters: Vec<Vec<Biquad>>,
    side: Vec<Biquad>,
}

impl ToneChain {
    fn new(tuned: bool, sample_rate: f64, channels: usize) -> Self {
        if !tuned {
            return Self {
                bypass: true,
                preamp: 1.0,
                ceiling: 1.0,
                filters: Vec::new(),
                side: Vec::new(),
            };
        }
        let filters = (0..channels)
            .map(|_| {
                TUNED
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
            preamp: 10f64.powf(-1.5 / 20.0),
            ceiling: 0.98,
            filters,
            side,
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

struct ProcessedSource<S: Source> {
    inner: S,
    params: Arc<AudioParams>,
    channels: usize,
    sample_rate: u32,
    tuned: bool,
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
    energy: f64,
    energy_count: u32,
}

impl<S: Source> ProcessedSource<S> {
    fn new(inner: S, params: Arc<AudioParams>) -> Self {
        let channels = inner.channels().get() as usize;
        let sample_rate = inner.sample_rate().get();
        let tuned = params.tuned();
        let target_gain = if params.muted() { 0.0 } else { params.volume() };
        Self {
            inner,
            params,
            channels,
            sample_rate,
            tuned,
            current: ToneChain::new(tuned, sample_rate as f64, channels),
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
            energy: 0.0,
            energy_count: 0,
        }
    }

    fn reset_after_seek(&mut self) {
        let tuned = self.params.tuned();
        self.tuned = tuned;
        self.current = ToneChain::new(tuned, self.sample_rate as f64, self.channels);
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
        self.output_index = self.channels;
        self.params.reset_breath();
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
        let tuned = self.params.tuned();
        if tuned != self.tuned {
            self.previous = Some(std::mem::replace(
                &mut self.current,
                ToneChain::new(tuned, self.sample_rate as f64, self.channels),
            ));
            self.fade_left = self.fade_total;
            self.tuned = tuned;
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
            self.params.set_breath(self.breath.clamp(0.0, 1.0));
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
    sink: Option<MixerDeviceSink>,
    player: Option<Player>,
    playing: bool,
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

fn open_output(
    slot: Arc<Mutex<Option<String>>>,
) -> Result<MixerDeviceSink, rodio::DeviceSinkError> {
    let first = with_output_error_callback(DeviceSinkBuilder::from_default_device()?, slot.clone())
        .open_stream();
    first.or_else(|original_error| {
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
    })
}

pub struct AudioEngine {
    params: Arc<AudioParams>,
    output_error: Arc<Mutex<Option<String>>>,
    inner: Mutex<EngineInner>,
}

impl AudioEngine {
    pub fn new(volume: f32, muted: bool, tuned: bool) -> Self {
        Self {
            params: Arc::new(AudioParams::new(volume, muted, tuned)),
            output_error: Arc::new(Mutex::new(None)),
            inner: Mutex::new(EngineInner {
                sink: None,
                player: None,
                playing: false,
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
        self.params.reset_breath();
        if inner.sink.is_none() {
            let sink = open_output(self.output_error.clone()).map_err(|error| {
                eprintln!("[muran] audio output unavailable: {error}");
                match error {
                    rodio::DeviceSinkError::NoDevice => {
                        "没有找到可用的音频输出设备。请接好耳机或扬声器，再试一次。".to_string()
                    }
                    _ => "无法打开音频输出。请检查耳机或扬声器，再试一次。".to_string(),
                }
            })?;
            inner.sink = Some(sink);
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
        let source = ProcessedSource::new(decoder, self.params.clone());
        let sink = inner
            .sink
            .as_ref()
            .ok_or_else(|| "音频输出尚未就绪".to_string())?;
        let player = Player::connect_new(sink.mixer());
        // A newly connected rodio player starts consuming samples immediately.
        // Keep it silent until the session has validated the start position and
        // explicitly called play(), so paused loads and failed seeks cannot leak
        // a few audible frames from the beginning of the file.
        player.pause();
        player.append(source);
        inner.player = Some(player);
        Ok(duration_ms)
    }

    pub fn play(&self) -> Result<(), String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "播放状态暂时不可用".to_string())?;
        let player = inner
            .player
            .as_ref()
            .ok_or_else(|| "这一首还没有准备好".to_string())?;
        if player.empty() {
            inner.playing = false;
            return Err("这一首已经播放完了".into());
        }
        player.play();
        inner.playing = true;
        Ok(())
    }

    pub fn pause(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(player) = inner.player.as_ref() {
                player.pause();
            }
            inner.playing = false;
        }
    }

    pub fn stop(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.playing = false;
            inner.player = None;
            self.params.reset_breath();
        }
    }

    pub fn release(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.playing = false;
            inner.player = None;
            inner.sink = None;
            self.params.reset_breath();
        }
    }

    pub fn position_ms(&self) -> f64 {
        self.inner
            .lock()
            .ok()
            .and_then(|inner| {
                inner
                    .player
                    .as_ref()
                    .map(|p| p.get_pos().as_secs_f64() * 1000.0)
            })
            .unwrap_or(0.0)
    }

    pub fn ended(&self) -> bool {
        self.inner
            .lock()
            .ok()
            .map(|inner| inner.player.as_ref().map(|p| p.empty()).unwrap_or(false))
            .unwrap_or(false)
    }

    pub fn take_output_error(&self) -> Option<String> {
        self.output_error
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    pub fn is_playing(&self) -> bool {
        self.inner
            .lock()
            .ok()
            .map(|inner| inner.playing)
            .unwrap_or(false)
    }

    pub fn seek(&self, position_ms: f64) -> Result<(), String> {
        let inner = self
            .inner
            .lock()
            .map_err(|_| "播放状态暂时不可用".to_string())?;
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
        let typical = ToneChain::new(true, 48_000.0, 2);
        assert_eq!(typical.filters[0].len(), 8);
        assert_eq!(typical.filters[1].len(), 8);
        assert_eq!(typical.side.len(), 2);
        let low_rate = ToneChain::new(true, 8_000.0, 2);
        assert_eq!(low_rate.filters[0].len(), 5);
        assert_eq!(low_rate.side.len(), 1);
        for rate in [16_000.0, 22_050.0, 44_100.0, 48_000.0, 96_000.0] {
            for band in TUNED.iter().chain(TUNED_SIDE.iter()) {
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
}
