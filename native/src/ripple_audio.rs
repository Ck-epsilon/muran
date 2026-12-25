//! Real audible additive voices for the pitch ripples page.
//!
//! Every note is a mono oscillator bank fed into the same rodio output mixer
//! used by the desktop app. The fundamental of each voice is exactly the
//! frequency that sets its ripple wavelength; partials 2, 3 and 4 only give
//! the tone its soft bell-like colour. No pre-recorded sample stands in for
//! the sound.

use crate::ripple::{midi_to_hz, TimedNote, Timeline};
use rodio::{DeviceSinkBuilder, MixerDeviceSink, Player, Source};
use std::num::NonZeroU16;
use std::time::Duration;

const RELEASE_SEC: f32 = 0.19;
const PEAK: f32 = 0.21;
const MASTER: f32 = 0.74;
const PARTIALS: [(f32, f32); 4] = [(1.0, 1.0), (2.0, 0.22), (3.0, 0.09), (4.0, 0.035)];

#[inline]
fn exponential_ramp(g0: f32, g1: f32, t0: f32, t1: f32, t: f32) -> f32 {
    if t1 <= t0 {
        return g1;
    }
    let u = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
    g0 * (g1 / g0).powf(u)
}

/// Web Audio's exponential attack/decay contour, evaluated per output sample.
pub fn tone_gain(t: f32, duration: f32) -> f32 {
    let d = duration.max(0.02);
    let end = d + RELEASE_SEC;
    if t <= 0.0 || t >= end + 0.02 {
        return 0.0;
    }
    if t < 0.024 {
        exponential_ramp(0.0001, PEAK, 0.0, 0.024, t)
    } else {
        let t2 = 0.26f32.min(d * 0.55).max(0.024 + 0.001);
        if t < t2 {
            exponential_ramp(PEAK, PEAK * 0.58, 0.024, t2, t)
        } else if t < end {
            exponential_ramp(PEAK * 0.58, 0.0001, t2, end, t)
        } else {
            0.0
        }
    }
}

#[inline]
fn voice_sample(t: f32, duration: f32, frequency: f32) -> f32 {
    if t < 0.0 || t >= duration + RELEASE_SEC + 0.02 {
        return 0.0;
    }
    let g = tone_gain(t, duration);
    if g <= 0.0 {
        return 0.0;
    }
    let tau = std::f32::consts::TAU;
    let mut acc = 0.0;
    for (multiple, weight) in PARTIALS {
        acc += weight * (tau * frequency * multiple * t).sin();
    }
    g * acc * MASTER
}

/// One single note: used by the 25 key piano and by the offline proof helper.
pub struct ToneSource {
    frequency: f32,
    duration: f32,
    sample_rate: u32,
    index: usize,
    total: usize,
}

impl ToneSource {
    pub fn new(frequency: f32, duration: f32, sample_rate: u32) -> Self {
        let total = ((duration + RELEASE_SEC + 0.02) * sample_rate as f32).ceil() as usize;
        Self {
            frequency,
            duration,
            sample_rate,
            index: 0,
            total,
        }
    }
}

impl Iterator for ToneSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.index >= self.total {
            return None;
        }
        let t = self.index as f32 / self.sample_rate as f32;
        self.index += 1;
        Some(voice_sample(t, self.duration, self.frequency))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = self.total.saturating_sub(self.index);
        (left, Some(left))
    }
}

impl Source for ToneSource {
    fn current_span_len(&self) -> Option<usize> {
        Some(self.total.saturating_sub(self.index))
    }

    fn channels(&self) -> NonZeroU16 {
        NonZeroU16::new(1).expect("mono source has one channel")
    }

    fn sample_rate(&self) -> std::num::NonZeroU32 {
        std::num::NonZeroU32::new(self.sample_rate).expect("sample rate is non-zero")
    }

    fn total_duration(&self) -> Option<Duration> {
        Some(Duration::from_secs_f32(
            self.total as f32 / self.sample_rate as f32,
        ))
    }
}

struct ScheduledTone {
    start_sec: f32,
    duration_sec: f32,
    frequency: f32,
}

/// A single mono source for the whole melody so stopping it is one operation
/// and the note spacing is sample-accurate rather than tied to UI frames.
pub struct MelodySource {
    tones: Vec<ScheduledTone>,
    lead_in_sec: f32,
    total_sec: f32,
    sample_rate: u32,
    index: usize,
}

impl MelodySource {
    pub fn new(timeline: &Timeline, lead_in_sec: f32, sample_rate: u32) -> Self {
        let tones = timeline
            .events
            .iter()
            .map(
                |TimedNote {
                     start_sec,
                     duration_sec,
                     hz,
                     ..
                 }| ScheduledTone {
                    start_sec: *start_sec,
                    duration_sec: *duration_sec,
                    frequency: *hz,
                },
            )
            .collect();
        Self {
            tones,
            lead_in_sec: lead_in_sec.max(0.0),
            total_sec: timeline.total_sec.max(0.0),
            sample_rate,
            index: 0,
        }
    }

    fn total_samples(&self) -> usize {
        ((self.lead_in_sec + self.total_sec + RELEASE_SEC + 0.02) * self.sample_rate as f32).ceil()
            as usize
    }
}

impl Iterator for MelodySource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let total = self.total_samples();
        if self.index >= total {
            return None;
        }
        let now = self.index as f32 / self.sample_rate as f32 - self.lead_in_sec;
        self.index += 1;
        if now < 0.0 {
            return Some(0.0);
        }
        let mut acc = 0.0;
        for tone in &self.tones {
            let local = now - tone.start_sec;
            if local >= 0.0 && local < tone.duration_sec + RELEASE_SEC + 0.02 {
                acc += voice_sample(local, tone.duration_sec, tone.frequency);
            }
        }
        Some(acc)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = self.total_samples().saturating_sub(self.index);
        (left, Some(left))
    }
}

impl Source for MelodySource {
    fn current_span_len(&self) -> Option<usize> {
        Some(self.total_samples().saturating_sub(self.index))
    }

    fn channels(&self) -> NonZeroU16 {
        NonZeroU16::new(1).expect("mono source has one channel")
    }

    fn sample_rate(&self) -> std::num::NonZeroU32 {
        std::num::NonZeroU32::new(self.sample_rate).expect("sample rate is non-zero")
    }

    fn total_duration(&self) -> Option<Duration> {
        Some(Duration::from_secs_f32(
            (self.total_samples() as f32) / self.sample_rate as f32,
        ))
    }
}

pub struct RippleAudio {
    stream: Option<MixerDeviceSink>,
    melody: Option<Player>,
    taps: Vec<Player>,
    /// Last real device-open error, if any. The visual score remains usable.
    pub error: Option<String>,
    pub opened_device: bool,
}

impl Default for RippleAudio {
    fn default() -> Self {
        Self::new()
    }
}

impl RippleAudio {
    pub fn new() -> Self {
        Self {
            stream: None,
            melody: None,
            taps: Vec::new(),
            error: None,
            opened_device: false,
        }
    }

    /// Open the default endpoint on demand. We deliberately keep the stream
    /// once opened so successive notes do not re-negotiate a device.
    fn ensure_stream(&mut self) -> Result<(), String> {
        if self.stream.is_some() {
            return Ok(());
        }
        match DeviceSinkBuilder::from_default_device().and_then(|b| b.open_stream()) {
            Ok(stream) => {
                self.stream = Some(stream);
                self.opened_device = true;
                self.error = None;
                Ok(())
            }
            Err(error) => {
                let text = format!("此设备暂时不能播放声音：{error}");
                self.error = Some(text.clone());
                Err(text)
            }
        }
    }

    fn sample_rate(&self) -> u32 {
        self.stream
            .as_ref()
            .map(|s| s.config().sample_rate().get())
            .unwrap_or(44_100)
    }

    pub fn play_melody(&mut self, timeline: &Timeline, lead_in_sec: f32) -> Result<(), String> {
        self.ensure_stream()?;
        self.stop_players();
        let sample_rate = self.sample_rate();
        let source = MelodySource::new(timeline, lead_in_sec, sample_rate);
        let player = Player::connect_new(self.stream.as_ref().expect("stream is open").mixer());
        player.set_volume(0.95);
        player.append(source);
        player.play();
        self.melody = Some(player);
        Ok(())
    }

    pub fn tap(&mut self, midi: u8, duration: f32) -> Result<(), String> {
        self.ensure_stream()?;
        let sample_rate = self.sample_rate();
        let source = ToneSource::new(midi_to_hz(midi as f32), duration, sample_rate);
        let player = Player::connect_new(self.stream.as_ref().expect("stream is open").mixer());
        player.set_volume(0.95);
        player.append(source);
        player.play();
        self.taps.push(player);
        self.taps.retain(|p| !p.empty());
        Ok(())
    }

    fn stop_players(&mut self) {
        if let Some(player) = self.melody.take() {
            player.stop();
        }
        for player in self.taps.drain(..) {
            player.stop();
        }
    }

    pub fn stop_all(&mut self) {
        self.stop_players();
    }

    /// Drop finished key voices; call once per frame.
    pub fn tick(&mut self) {
        self.taps.retain(|p| !p.empty());
        if self.melody.as_ref().is_some_and(|p| p.empty()) {
            self.melody = None;
        }
    }

    pub fn active_voice_count(&self) -> usize {
        usize::from(self.melody.as_ref().is_some_and(|p| !p.empty())) + self.taps.len()
    }

    pub fn warm_up(&mut self) -> bool {
        self.ensure_stream().is_ok()
    }

    pub fn sample_rate_hint(&self) -> u32 {
        self.sample_rate()
    }
}

#[cfg(debug_assertions)]
fn write_wav_mono16(
    path: &std::path::Path,
    samples: &[f32],
    sample_rate: u32,
) -> Result<(), String> {
    let data_len = samples
        .len()
        .checked_mul(2)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| "WAV 太长，无法写入 32 位标题".to_owned())?;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for &sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    std::fs::write(path, bytes).map_err(|error| format!("写入 {} 失败：{error}", path.display()))
}

/// Headless proof for the native audio path.  This deliberately uses the very
/// same synth sources and the same default rodio device as the listening page:
/// one WAV is rendered entirely offline for sample-level inspection, then the
/// live mixer is asked to open and carry a melody and a single piano tap.
#[cfg(debug_assertions)]
pub fn audio_probe(directory: &std::path::Path) -> i32 {
    use crate::ripple::Sequence;

    let outcome = (|| -> Result<bool, String> {
        std::fs::create_dir_all(directory)
            .map_err(|error| format!("创建 {} 失败：{error}", directory.display()))?;
        let timeline = Sequence::preset(0).timeline();
        let sample_rate = 44_100u32;
        let lead_in = 0.288f32;
        let melody_samples: Vec<f32> = MelodySource::new(&timeline, lead_in, sample_rate).collect();
        let melody_wav = directory.join("ripple-spring-offline-44100.wav");
        write_wav_mono16(&melody_wav, &melody_samples, sample_rate)?;
        let melody_peak = melody_samples
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        let melody_rms = (melody_samples
            .iter()
            .map(|sample| sample * sample)
            .sum::<f32>()
            / melody_samples.len().max(1) as f32)
            .sqrt();

        let a4 = ToneSource::new(midi_to_hz(69.0), 0.72, sample_rate).collect::<Vec<_>>();
        let tap_wav = directory.join("ripple-a4-tap-offline-44100.wav");
        write_wav_mono16(&tap_wav, &a4, sample_rate)?;
        let tap_peak = a4
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));

        let mut audio = RippleAudio::new();
        let warmed = audio.warm_up();
        let device_sample_rate = audio.sample_rate_hint();
        let mut melody_error: Option<String> = None;
        if warmed {
            if let Err(message) = audio.play_melody(&timeline, lead_in) {
                melody_error = Some(message);
            }
        }
        std::thread::sleep(Duration::from_millis(180));
        let voices_after_melody = audio.active_voice_count();
        let mut tap_error: Option<String> = None;
        let tap_attempted = warmed && melody_error.is_none();
        if tap_attempted {
            if let Err(message) = audio.tap(69, 0.72) {
                tap_error = Some(message);
            }
        }
        std::thread::sleep(Duration::from_millis(120));
        let voices_after_tap = audio.active_voice_count();
        audio.stop_all();
        let voices_after_stop = audio.active_voice_count();
        let live_ok = warmed
            && melody_error.is_none()
            && tap_error.is_none()
            && voices_after_melody == 1
            && voices_after_tap == 2
            && voices_after_stop == 0;
        let last_error = audio.error.clone();
        let melody_request = if !warmed {
            "not_attempted"
        } else if melody_error.is_none() {
            "started"
        } else {
            "failed"
        };
        let tap_request = if !tap_attempted {
            "not_attempted"
        } else if tap_error.is_none() {
            "started"
        } else {
            "failed"
        };

        let report = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "checked_at_utc": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0),
            "offline": {
                "melody": {
                    "file": melody_wav.file_name().and_then(|n| n.to_str()),
                    "sample_rate_hz": sample_rate,
                    "samples": melody_samples.len(),
                    "seconds": melody_samples.len() as f32 / sample_rate as f32,
                    "peak": melody_peak,
                    "rms": melody_rms,
                    "timeline_notes": timeline.events.len(),
                    "timeline_seconds": timeline.total_sec,
                    "lead_in_seconds": lead_in,
                },
                "tap_a4": {
                    "file": tap_wav.file_name().and_then(|n| n.to_str()),
                    "sample_rate_hz": sample_rate,
                    "samples": a4.len(),
                    "seconds": a4.len() as f32 / sample_rate as f32,
                    "peak": tap_peak,
                },
            },
            "live_device": {
                "warm_up_opened": warmed,
                "opened_device": audio.opened_device,
                "sample_rate_hint_hz": device_sample_rate,
                "last_error": last_error,
                "melody_request": melody_request,
                "melody_error": melody_error,
                "tap_request": tap_request,
                "tap_error": tap_error,
                "voices_after_melody": voices_after_melody,
                "voices_after_tap": voices_after_tap,
                "voices_after_stop": voices_after_stop,
                "live_playback_confirmed": live_ok,
            },
        });
        std::fs::write(
            directory.join("ripple-audio-probe.json"),
            serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?,
        )
        .map_err(|error| format!("写入 probe JSON 失败：{error}"))?;
        Ok(live_ok)
    })();
    match outcome {
        Ok(live_ok) => {
            println!(
                "[ripple-audio] probe={} live_playback_confirmed={live_ok}",
                directory.display()
            );
            if live_ok {
                0
            } else {
                2
            }
        }
        Err(message) => {
            eprintln!("[ripple-audio] {message}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ripple::Sequence;

    fn dominant_frequency(samples: &[f32], sample_rate: u32) -> f32 {
        let n = samples.len().min(8192);
        let start = 2000;
        let mut best_f = 0.0;
        let mut best_power = -1.0;
        // Coarse harmonic scan around every MIDI pitch in the candidate range.
        for hz100 in 250_00..=1100_00 {
            let hz = hz100 as f32 / 100.0;
            let mut c = 0.0;
            let mut s = 0.0;
            for (i, x) in samples[start..start + n].iter().enumerate() {
                let phase = std::f32::consts::TAU * hz * i as f32 / sample_rate as f32;
                c += x * phase.cos();
                s += x * phase.sin();
            }
            let p = c * c + s * s;
            if p > best_power {
                best_power = p;
                best_f = hz;
            }
        }
        best_f
    }

    #[test]
    fn a4_tone_sounds_at_440_hz_and_uses_soft_partials() {
        let mut source = ToneSource::new(440.0, 0.72, 44_100);
        let samples: Vec<f32> = (&mut source).take(44_100).collect();
        assert!(samples.iter().any(|s| s.abs() > 0.01));
        assert!(samples.iter().all(|s| s.is_finite() && s.abs() < 0.4));
        assert!(samples[..32].iter().all(|s| s.abs() < 0.01));
        let hz = dominant_frequency(&samples, 44_100);
        assert!((hz - 440.0).abs() <= 0.1, "measured {hz} Hz");
        let first = samples.iter().take(100).fold(0.0f32, |a, b| a.max(b.abs()));
        let body = samples[4000..10000]
            .iter()
            .fold(0.0f32, |a, b| a.max(b.abs()));
        assert!(body > first * 1.5);
    }

    #[test]
    fn melody_source_places_notes_at_their_timeline_positions() {
        let seq = Sequence::preset(1);
        let timeline = seq.timeline();
        let sample_rate = 8_000;
        let source = MelodySource::new(&timeline, 0.1, sample_rate);
        let samples: Vec<f32> = source.take(sample_rate as usize).collect();
        assert!(samples[..800].iter().all(|s| s.abs() < 1e-7));
        let after = &samples[1000..5000];
        assert!(after.iter().any(|s| s.abs() > 0.01));
        assert!(samples.iter().all(|s| s.is_finite()));
        assert!(timeline.events.len() == 14);
    }

    #[test]
    fn gain_contour_starts_and_ends_without_a_hop_click() {
        assert!(tone_gain(0.0, 1.0) <= 0.0001);
        assert!(tone_gain(-1.0, 1.0) == 0.0);
        assert!(tone_gain(0.024, 1.0) > 0.2);
        assert!(tone_gain(1.0 + RELEASE_SEC + 0.03, 1.0) == 0.0);
        assert!(tone_gain(0.5, 1.0) < tone_gain(0.024, 1.0));
    }

    #[test]
    fn deterministic_melody_synthesis_can_be_written_for_offline_inspection() {
        let seq = Sequence::preset(0);
        let timeline = seq.timeline();
        let source = MelodySource::new(&timeline, 0.288, 44_100);
        let samples: Vec<f32> = source.collect();
        assert!(samples.len() > 44_100 * 6);
        assert!(samples.iter().all(|s| s.is_finite()));
        let peak = samples.iter().fold(0.0f32, |a, b| a.max(b.abs()));
        assert!(peak > 0.02 && peak < 0.8);
    }
}
