//! 音高涟漪 · 墨池月拓 — 纯 Rust 波面与谱例模型。
//!
//! 这是原型 `ripple-core.js` / `pitch-core.js` 及 `paintWaterField` 的原生移植：
//! 波距由真实合成基频决定，墨与干笔金脊来自同一张连续累加的真实波面。
//! 不读取音频，不做基频识别；手写谱例和按下的琴键就是全部音高来源。

use eframe::egui::Color32;
use std::time::Instant;

pub const MAX_NOTES: usize = 32;
pub const A4_HZ: f32 = 440.0;
pub const MIN_MIDI: u8 = 60;
pub const MAX_MIDI: u8 = 84;

pub const WAVELENGTH_PRODUCT: f32 = 12320.0;
pub const CREST_SPEED: f32 = 96.0;
pub const PACKET_DEPTH: f32 = 238.0;
pub const TRAIL_FALLOFF: f32 = 104.0;
pub const LIFETIME_SEC: f32 = 5.3;
pub const LEAD_IN_SEC: f32 = 0.24;
pub const AUDIO_RELEASE_SEC: f32 = 0.19;
pub const MANUAL_FADE_SEC: f32 = 0.48;
pub const FIELD_STEP_PX: f32 = 4.0;

pub const LOW_INK: [f32; 3] = [116.0, 84.0, 67.0];
pub const HIGH_INK: [f32; 3] = [165.0, 137.0, 105.0];
pub const GOLD_INK: [f32; 3] = [176.0, 133.0, 86.0];
pub const MOON_INK: [f32; 3] = [228.0, 214.0, 187.0];

pub const SPRING_OMEGA: f32 = 6.8;
pub const SPRING_DAMPING: f32 = 2.15;
pub const SPRING_WINDOW: f32 = 4.3;
pub const PERSPECTIVE_PX: f32 = 1500.0;
pub const MAX_DEPTH_PX: f32 = 94.0;
pub const MAX_TILT_DEG: f32 = 2.2;

pub const WHITE_MIDI: [u8; 15] = [60, 62, 64, 65, 67, 69, 71, 72, 74, 76, 77, 79, 81, 83, 84];
pub const BLACK_MIDI: [u8; 10] = [61, 63, 66, 68, 70, 73, 75, 78, 80, 82];

#[inline]
pub fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

#[inline]
pub fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let t = clamp01((value - edge0) / (edge1 - edge0));
    t * t * (3.0 - 2.0 * t)
}

#[inline]
pub fn midi_to_hz(midi: f32) -> f32 {
    A4_HZ * 2.0_f32.powf((midi - 69.0) / 12.0)
}

#[inline]
pub fn wavelength_for_hz(hz: f32) -> f32 {
    WAVELENGTH_PRODUCT / hz
}

pub fn note_name(midi: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
    ];
    format!("{}{}", NAMES[(midi % 12) as usize], midi / 12 - 1)
}

pub fn format_hz(hz: f32) -> String {
    format!("{hz:.2} Hz")
}

pub fn color_for_midi(midi: u8) -> [f32; 3] {
    let t = clamp01((midi as f32 - 60.0) / 24.0);
    let mut out = [0.0; 3];
    for c in 0..3 {
        out[c] = (LOW_INK[c] + (HIGH_INK[c] - LOW_INK[c]) * t).round();
    }
    out
}

/// Envelope of the audible-looking ink packet. Its endpoints are exactly zero.
pub fn envelope_for_age(age: f32) -> f32 {
    if age <= 0.0 || age >= LIFETIME_SEC {
        0.0
    } else {
        smoothstep(0.0, 0.13, age) * (1.0 - age / LIFETIME_SEC).powf(1.38)
    }
}

/// One continuous surface sample: a carrier gated to a moving packet depth.
/// `local_depth` is measured inward from the card rim in CSS pixels.
pub fn wave_at_depth(age: f32, hz: f32, local_depth: f32) -> f32 {
    if age <= 0.0 || age >= LIFETIME_SEC {
        return 0.0;
    }
    let wavelength = wavelength_for_hz(hz);
    let front = CREST_SPEED * age;
    let lag = front - local_depth;
    if lag <= 0.0 || lag >= PACKET_DEPTH {
        return 0.0;
    }
    let fade_in = smoothstep(0.0, (wavelength * 0.55).min(18.0), lag);
    let tail = 1.0 - smoothstep(PACKET_DEPTH * 0.52, PACKET_DEPTH, lag);
    let normaliser = 1.0 - (-wavelength / TRAIL_FALLOFF).exp();
    let carrier = (std::f32::consts::TAU * lag / wavelength).sin();
    normaliser * fade_in * tail * (-lag / TRAIL_FALLOFF).exp() * carrier
}

/// Number of wave crests present inside `max_depth_px` below the rim.
pub fn crest_count(age: f32, hz: f32, max_depth_px: f32) -> usize {
    if age <= 0.0 || age >= LIFETIME_SEC {
        return 0;
    }
    let wavelength = wavelength_for_hz(hz);
    let front = CREST_SPEED * age;
    let max_lag = PACKET_DEPTH.min(front);
    let min_lag = (front - max_depth_px).max(0.0);
    if max_lag <= min_lag {
        return 0;
    }
    let first = ((min_lag - wavelength / 4.0) / wavelength).ceil();
    let last = ((max_lag - wavelength / 4.0) / wavelength).floor();
    if last < first {
        0
    } else {
        (last - first + 1.0) as usize
    }
}

#[derive(Clone, Copy)]
pub struct Melody {
    pub id: &'static str,
    pub number: &'static str,
    pub name: &'static str,
    pub descriptor: &'static str,
    pub tempo: f32,
    pub notes: &'static [u8],
    pub beats: &'static [f32],
}

pub const MELODIES: [Melody; 3] = [
    Melody {
        id: "spring",
        number: "01",
        name: "山泉",
        descriptor: "原型谱例 · 五声音阶",
        tempo: 108.0,
        notes: &[
            60, 64, 67, 72, 76, 79, 81, 79, 76, 74, 72, 69, 67, 64, 62, 64, 67, 72, 76, 74, 72, 67,
            64, 60,
        ],
        beats: &[
            1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.5, 0.5, 0.5, 0.5, 1.0, 1.0, 0.5, 0.5, 1.0, 1.0, 1.0,
            1.0, 1.5, 0.5, 0.5, 0.5, 1.0, 2.0,
        ],
    },
    Melody {
        id: "twinkle",
        number: "02",
        name: "小星星",
        descriptor: "法国民歌 · 第一段",
        tempo: 104.0,
        notes: &[60, 60, 67, 67, 69, 69, 67, 65, 65, 64, 64, 62, 62, 60],
        beats: &[
            1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0,
        ],
    },
    Melody {
        id: "echo",
        number: "03",
        name: "回声",
        descriptor: "原型谱例 · 高一句，低一句",
        tempo: 112.0,
        notes: &[
            67, 72, 76, 79, 76, 72, 67, 64, 64, 67, 72, 76, 72, 67, 64, 60,
        ],
        beats: &[
            1.0, 1.0, 1.0, 1.5, 0.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.5, 0.5, 1.0, 1.0, 2.0,
        ],
    },
];

#[derive(Clone)]
pub struct Sequence {
    /// `Some(i)` while the sequence is still the untouched prototype sample.
    pub preset: Option<usize>,
    pub name: String,
    pub descriptor: String,
    pub tempo: f32,
    pub notes: Vec<u8>,
    pub beats: Vec<f32>,
}

impl Sequence {
    pub fn preset(index: usize) -> Self {
        let m = MELODIES[index];
        Self {
            preset: Some(index),
            name: m.name.to_string(),
            descriptor: m.descriptor.to_string(),
            tempo: m.tempo,
            notes: m.notes.to_vec(),
            beats: m.beats.to_vec(),
        }
    }

    pub fn empty() -> Self {
        Self {
            preset: None,
            name: "等一个音".into(),
            descriptor: "点开「自己点音」，往水面落一个音".into(),
            tempo: 104.0,
            notes: Vec::new(),
            beats: Vec::new(),
        }
    }

    pub fn detach_from_preset(&mut self) {
        if let Some(index) = self.preset.take() {
            let source = MELODIES[index];
            self.name = "我的涟漪".into();
            self.descriptor = format!("在《{}》上续写 · 自定义", source.name);
        }
    }

    pub fn append(&mut self, midi: u8) -> bool {
        if self.notes.len() >= MAX_NOTES {
            return false;
        }
        self.detach_from_preset();
        self.notes.push(midi);
        self.beats.push(1.0);
        if self.notes.len() == 1 && self.name == "等一个音" {
            self.name = "我的涟漪".into();
            self.descriptor = "自由点音 · 每个键一落".into();
        }
        true
    }

    pub fn undo(&mut self) -> bool {
        if self.notes.is_empty() {
            return false;
        }
        self.detach_from_preset();
        self.notes.pop();
        self.beats.pop();
        if self.notes.is_empty() {
            self.name = "等一个音".into();
            self.descriptor = "点开「自己点音」，往水面落一个音".into();
        }
        true
    }

    pub fn timeline(&self) -> Timeline {
        Timeline::from_sequence(self)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TimedNote {
    pub index: usize,
    pub start_sec: f32,
    pub duration_sec: f32,
    pub midi: u8,
    pub hz: f32,
}

#[derive(Clone, Debug)]
pub struct Timeline {
    pub events: Vec<TimedNote>,
    pub total_sec: f32,
}

impl Timeline {
    pub fn from_sequence(sequence: &Sequence) -> Self {
        let seconds_per_beat = 60.0 / sequence.tempo.max(1.0);
        let mut start = 0.0;
        let mut events = Vec::with_capacity(sequence.notes.len().min(sequence.beats.len()));
        for (index, (&midi, &beats)) in sequence.notes.iter().zip(sequence.beats.iter()).enumerate()
        {
            let duration_sec = beats.max(0.0) * seconds_per_beat;
            events.push(TimedNote {
                index,
                start_sec: start,
                duration_sec,
                midi,
                hz: midi_to_hz(midi as f32),
            });
            start += duration_sec;
        }
        Self {
            events,
            total_sec: start,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Melody,
    Key,
}

#[derive(Clone, Copy, Debug)]
pub struct RippleEvent {
    pub midi: u8,
    pub hz: f32,
    pub launched_at: Instant,
    pub duration_sec: Option<f32>,
    pub index: usize,
    pub kind: EventKind,
}

#[derive(Clone, Copy, Debug)]
pub struct Damp {
    pub start: Instant,
    pub duration_sec: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Wave {
    pub age_sec: f32,
    pub hz: f32,
    pub midi: u8,
    pub strength: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Motion {
    pub depth_px: f32,
    pub tilt_x_deg: f32,
    pub tilt_y_deg: f32,
    pub perspective_scale: f32,
}

impl Default for Motion {
    fn default() -> Self {
        Self {
            depth_px: 0.0,
            tilt_x_deg: 0.0,
            tilt_y_deg: 0.0,
            perspective_scale: 1.0,
        }
    }
}

impl Motion {
    pub fn is_settled(&self) -> bool {
        self.depth_px.abs() < 0.008
            && self.tilt_x_deg.abs() < 0.004
            && self.tilt_y_deg.abs() < 0.004
    }
}

fn spring_peak() -> f32 {
    let t = (SPRING_OMEGA / SPRING_DAMPING).atan() / SPRING_OMEGA;
    (-SPRING_DAMPING * t).exp() * (SPRING_OMEGA * t).sin()
}

/// The spring that pushes the whole card toward the viewer (not the ink surface).
pub fn spring_wave_at_age(age: f32) -> f32 {
    if age <= 0.0 || age >= SPRING_WINDOW {
        0.0
    } else {
        (-SPRING_DAMPING * age).exp() * (SPRING_OMEGA * age).sin() / spring_peak()
    }
}

pub fn depth_for_note_at_age(midi: u8, age: f32) -> f32 {
    let t = clamp01((midi as f32 - 60.0) / 24.0);
    (24.0 + (64.0 - 24.0) * t) * spring_wave_at_age(age)
}

pub fn tilt_impulse_for(index: usize, midi: u8) -> (f32, f32) {
    let seed = index as f32 * 2.399963 + midi as f32 * 0.173;
    let pitch = clamp01((midi as f32 - 60.0) / 24.0);
    let weight = 0.68 + pitch * 0.32;
    (
        (seed * 1.31).sin() * 1.65 * weight,
        (seed * 0.77 + 0.61).cos() * 1.25 * weight,
    )
}

/// Combine every still-resonant note's packet plus its contribution to the
/// whole-card spring. A manual stop fades both with different curves, as in
/// the accepted prototype.
pub fn waves_and_motion(
    now: Instant,
    events: &[RippleEvent],
    damp: Option<Damp>,
    idle_phase_sec: f32,
) -> (Vec<Wave>, Motion) {
    waves_and_motion_inner(now, events, damp, Some(idle_phase_sec))
}

/// The same wave and spring maths, without the idle A4 breath.  The default
/// listening room uses this while it follows the main playback: before a note
/// has sounded there is no invented ink, and once a pause has faded the last
/// packet nothing keeps the surface alive.
pub fn sounding_waves_and_motion(
    now: Instant,
    events: &[RippleEvent],
    damp: Option<Damp>,
) -> (Vec<Wave>, Motion) {
    waves_and_motion_inner(now, events, damp, None)
}

fn waves_and_motion_inner(
    now: Instant,
    events: &[RippleEvent],
    damp: Option<Damp>,
    idle_phase_sec: Option<f32>,
) -> (Vec<Wave>, Motion) {
    let mut waves = Vec::new();
    let mut motion = Motion::default();
    let damp_progress = damp.map(|d| {
        (now.saturating_duration_since(d.start).as_secs_f32() / d.duration_sec.max(0.001))
            .clamp(0.0, 1.0)
    });
    for event in events {
        let age = now
            .saturating_duration_since(event.launched_at)
            .as_secs_f32();
        // `saturating_duration_since` maps future launches to zero; the explicit
        // negative check below is retained for parity with the JS timeline.
        let age = if now >= event.launched_at { age } else { -1.0 };
        let spring = spring_wave_at_age(age);
        if spring != 0.0 {
            let tail = damp_progress.map(|p| (1.0 - p).powf(1.5)).unwrap_or(1.0);
            motion.depth_px += depth_for_note_at_age(event.midi, age) * tail;
            let (x, y) = tilt_impulse_for(event.index, event.midi);
            motion.tilt_x_deg += x * spring * tail;
            motion.tilt_y_deg += y * spring * tail;
        }
        let mut envelope = envelope_for_age(age);
        if let Some(p) = damp_progress {
            envelope *= (1.0 - p).powf(1.6);
        }
        if envelope > 0.0 {
            waves.push(Wave {
                age_sec: age,
                hz: event.hz,
                midi: event.midi,
                strength: envelope,
            });
        }
    }
    if waves.is_empty() {
        if let Some(idle_phase_sec) = idle_phase_sec {
            let breath = 0.88 + 0.12 * (idle_phase_sec * 1.15).sin();
            waves.push(Wave {
                age_sec: 1.29,
                hz: A4_HZ,
                midi: 69,
                strength: envelope_for_age(1.29) * 0.42 * breath,
            });
        }
    }
    motion.depth_px = motion.depth_px.clamp(-12.0, MAX_DEPTH_PX);
    motion.tilt_x_deg = motion.tilt_x_deg.clamp(-MAX_TILT_DEG, MAX_TILT_DEG);
    motion.tilt_y_deg = motion.tilt_y_deg.clamp(-MAX_TILT_DEG, MAX_TILT_DEG);
    motion.perspective_scale = PERSPECTIVE_PX / (PERSPECTIVE_PX - motion.depth_px);
    (waves, motion)
}

#[inline]
fn lattice_hash(ix: i32, iy: i32, seed: i32) -> f32 {
    let mut h = ix
        .wrapping_mul(374761393)
        .wrapping_add(iy.wrapping_mul(668265263))
        .wrapping_add(seed.wrapping_mul(1442695041));
    h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    h ^= h >> 16;
    (h as u32 as f32) / 4294967296.0
}

fn value_noise(x: f32, y: f32, seed: i32) -> f32 {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - x.floor();
    let fy = y - y.floor();
    let u = smoothstep(0.0, 1.0, fx);
    let v = smoothstep(0.0, 1.0, fy);
    let a = lattice_hash(ix, iy, seed);
    let b = lattice_hash(ix + 1, iy, seed);
    let c = lattice_hash(ix, iy + 1, seed);
    let d = lattice_hash(ix + 1, iy + 1, seed);
    let top = a + (b - a) * u;
    let bottom = c + (d - c) * u;
    top + (bottom - top) * v
}

fn terrain_noise(x: f32, y: f32, seed: i32) -> f32 {
    value_noise(x, y, seed) * 0.56
        + value_noise(x * 2.07 + 3.4, y * 2.07 - 8.6, seed + 1) * 0.28
        + value_noise(x * 4.13 - 5.7, y * 4.13 + 2.1, seed + 2) * 0.16
}

/// Signed distance to the rounded paper card: positive outside, negative inside.
pub fn rounded_box_depth(cx: f32, cy: f32, w: f32, h: f32, radius: f32, x: f32, y: f32) -> f32 {
    let qx = (x - cx).abs() - (w * 0.5 - radius);
    let qy = (y - cy).abs() - (h * 0.5 - radius);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
}

#[derive(Clone, Copy)]
pub struct FieldGeometry {
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
    pub radius: f32,
}

struct FieldKey {
    gw: usize,
    gh: usize,
    cx: f32,
    cy: f32,
    w: f32,
    h: f32,
    radius: f32,
}

/// Cached static terrain (card distance, warp, cloth grain, catch mask, tangent
/// bristle). Only the `height` / RGBA values are recomputed per frame.
pub struct WaterField {
    gw: usize,
    gh: usize,
    key: Option<FieldKey>,
    depth: Vec<f32>,
    warp: Vec<f32>,
    grain: Vec<f32>,
    glint: Vec<f32>,
    bristle: Vec<f32>,
    height: Vec<f32>,
    pixels: Vec<Color32>,
    view_w: f32,
    view_h: f32,
}

impl Default for WaterField {
    fn default() -> Self {
        Self {
            gw: 0,
            gh: 0,
            key: None,
            depth: Vec::new(),
            warp: Vec::new(),
            grain: Vec::new(),
            glint: Vec::new(),
            bristle: Vec::new(),
            height: Vec::new(),
            pixels: Vec::new(),
            view_w: 0.0,
            view_h: 0.0,
        }
    }
}

impl WaterField {
    pub fn dimensions(&self) -> (usize, usize) {
        (self.gw, self.gh)
    }

    pub fn view_width(&self) -> f32 {
        self.view_w
    }

    pub fn view_height(&self) -> f32 {
        self.view_h
    }

    pub fn ensure(&mut self, view_w: f32, view_h: f32, geometry: FieldGeometry) {
        let gw = (view_w / FIELD_STEP_PX).ceil().max(8.0) as usize;
        let gh = (view_h / FIELD_STEP_PX).ceil().max(8.0) as usize;
        if self.key.as_ref().is_some_and(|k| {
            k.gw == gw
                && k.gh == gh
                && k.cx == geometry.cx
                && k.cy == geometry.cy
                && k.w == geometry.w
                && k.h == geometry.h
                && k.radius == geometry.radius
        }) {
            return;
        }
        self.key = Some(FieldKey {
            gw,
            gh,
            cx: geometry.cx,
            cy: geometry.cy,
            w: geometry.w,
            h: geometry.h,
            radius: geometry.radius,
        });
        self.view_w = view_w;
        self.view_h = view_h;
        self.gw = gw;
        self.gh = gh;
        let n = gw * gh;
        self.depth.resize(n, 0.0);
        self.warp.resize(n, 0.0);
        self.grain.resize(n, 0.0);
        self.glint.resize(n, 0.0);
        self.bristle.resize(n, 0.0);
        self.height.resize(n, 0.0);
        self.pixels.resize(n, Color32::TRANSPARENT);
        let sx = view_w / gw as f32;
        let sy = view_h / gh as f32;
        for gy in 0..gh {
            for gx in 0..gw {
                let i = gy * gw + gx;
                let x = (gx as f32 + 0.5) * sx;
                let y = (gy as f32 + 0.5) * sy;
                let (cx, cy, w, h, r) = (
                    geometry.cx,
                    geometry.cy,
                    geometry.w,
                    geometry.h,
                    geometry.radius,
                );
                self.depth[i] = rounded_box_depth(cx, cy, w, h, r, x, y);
                let broad = terrain_noise(x * 0.0094 + 4.1, y * 0.0103 + 1.6, 17) - 0.5;
                let detail = terrain_noise(x * 0.025 + 1.3, y * 0.021 - 2.8, 39) - 0.5;
                self.warp[i] = broad * 82.0 + detail * 20.0;
                let cloth = terrain_noise(x * 0.0153 + 7.7, y * 0.0207 - 4.3, 71);
                let threads = value_noise(x * 0.053 - 1.4, y * 0.047 + 2.9, 83);
                self.grain[i] = (0.34 + cloth * 0.92 + (threads - 0.5) * 0.26).clamp(0.32, 1.28);
                let catch_mask = terrain_noise(x * 0.021 + 2.4, y * 0.026 - 7.2, 113);
                let little_catch = value_noise(x * 0.075 - 0.4, y * 0.073 + 5.2, 127);
                self.glint[i] =
                    ((catch_mask * 0.68 + little_catch * 0.32 - 0.31) / 0.35).clamp(0.0, 1.0);
                let eps = 0.75;
                let depth_x = rounded_box_depth(cx, cy, w, h, r, x + eps, y)
                    - rounded_box_depth(cx, cy, w, h, r, x - eps, y);
                let depth_y = rounded_box_depth(cx, cy, w, h, r, x, y + eps)
                    - rounded_box_depth(cx, cy, w, h, r, x, y - eps);
                let norm = depth_x.hypot(depth_y);
                let norm = if norm == 0.0 { 1.0 } else { norm };
                let along = x * -depth_y / norm + y * depth_x / norm;
                let across = x * depth_x / norm + y * depth_y / norm;
                self.bristle[i] = value_noise(along * 0.076 + 2.2, across * 0.24 + 8.3, 149);
            }
        }
    }

    /// Paint two inks from the summed surface. Returns a `ColorImage` whose
    /// transparent pixels let the matte ink-room ground show through.
    pub fn paint(&mut self, waves: &[Wave]) -> eframe::egui::ColorImage {
        self.height.fill(0.0);
        let (gw, gh) = (self.gw, self.gh);
        let sx = self.view_w / gw as f32;
        let sy = self.view_h / gh as f32;
        let mut ink = [0.0f32; 3];
        let mut total_light = 0.0f32;
        let mut painted = 0usize;
        for wave in waves {
            if wave.age_sec <= 0.0 || wave.age_sec >= LIFETIME_SEC {
                continue;
            }
            let strength = wave.strength * (wave.hz / A4_HZ).powf(0.14);
            if strength <= 0.0005 {
                continue;
            }
            let ink_color = color_for_midi(wave.midi);
            ink[0] += ink_color[0] * strength;
            ink[1] += ink_color[1] * strength;
            ink[2] += ink_color[2] * strength;
            total_light += strength;
            painted += 1;
            for i in 0..self.height.len() {
                if self.depth[i] < -4.0 {
                    continue;
                }
                let local_depth = self.depth[i] + self.warp[i];
                let v = wave_at_depth(wave.age_sec, wave.hz, local_depth);
                if v != 0.0 {
                    self.height[i] += v * strength * self.grain[i];
                }
            }
        }
        self.pixels.fill(Color32::TRANSPARENT);
        if painted == 0 || total_light <= 0.0 {
            return eframe::egui::ColorImage::new([gw, gh], self.pixels.clone());
        }
        let rgb = [
            (ink[0] / total_light).round(),
            (ink[1] / total_light).round(),
            (ink[2] / total_light).round(),
        ];
        let light_x = -0.54f32;
        let light_y = -0.84f32;
        for gy in 1..gh.saturating_sub(1) {
            for gx in 1..gw.saturating_sub(1) {
                let i = gy * gw + gx;
                if self.depth[i] < -4.0 {
                    continue;
                }
                let dx = (self.height[i + 1] - self.height[i - 1]) / (2.0 * sx);
                let dy = (self.height[i + gw] - self.height[i - gw]) / (2.0 * sy);
                let lit = (dx * light_x + dy * light_y).max(0.0) * 27.0;
                let swell = self.height[i];
                let wash = smoothstep(0.006, 0.047, swell)
                    * (0.24 + 0.56 * smoothstep(0.22, 0.78, self.glint[i]));
                let ridge = smoothstep(0.2, 0.36, lit);
                let catch_mask = smoothstep(0.18, 0.72, self.glint[i]);
                let dry = 0.38 + 0.62 * smoothstep(0.12, 0.6, self.bristle[i]);
                let trace = ridge * (0.18 + 0.82 * catch_mask) * dry;
                let lift = smoothstep(0.3, 0.55, lit);
                let trace_alpha = trace * (0.62 + 0.22 * lift);
                let wash_alpha = wash * 0.3;
                let alpha = trace_alpha + wash_alpha * (1.0 - trace_alpha);
                if alpha <= 0.002 {
                    continue;
                }
                let weight = trace_alpha / alpha;
                let mut out = [0u8; 4];
                for c in 0..3 {
                    let trace_ink = GOLD_INK[c] + (MOON_INK[c] - GOLD_INK[c]) * lift;
                    out[c] = (rgb[c] * (1.0 - weight) + trace_ink * weight)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
                out[3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
                if out[3] != 0 {
                    self.pixels[i] =
                        Color32::from_rgba_unmultiplied(out[0], out[1], out[2], out[3]);
                }
            }
        }
        eframe::egui::ColorImage::new([gw, gh], self.pixels.clone())
    }

    #[cfg(test)]
    fn alpha_count(&self) -> usize {
        self.pixels.iter().filter(|p| p.a() > 0).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn close(a: f32, b: f32, epsilon: f32) {
        assert!((a - b).abs() <= epsilon, "{a} != {b} (eps {epsilon})");
    }

    #[test]
    fn frequency_and_wavelength_are_bound_to_real_pitch() {
        close(midi_to_hz(69.0), 440.0, 0.001);
        close(midi_to_hz(60.0), 261.6256, 0.01);
        close(wavelength_for_hz(440.0), 28.0, 0.001);
        close(
            wavelength_for_hz(midi_to_hz(81.0)) * 2.0,
            wavelength_for_hz(midi_to_hz(69.0)),
            0.001,
        );
        assert!(wavelength_for_hz(midi_to_hz(84.0)) < wavelength_for_hz(midi_to_hz(60.0)));
        assert_eq!(note_name(69), "A4");
        assert_eq!(note_name(61), "C♯4");
        assert_eq!(format_hz(440.0), "440.00 Hz");
    }

    #[test]
    fn envelope_has_zero_edges_and_a_visible_middle() {
        assert_eq!(envelope_for_age(0.0), 0.0);
        assert_eq!(envelope_for_age(LIFETIME_SEC), 0.0);
        assert!(envelope_for_age(0.2) > envelope_for_age(0.01));
        assert!(envelope_for_age(1.0) > 0.1);
        assert!(envelope_for_age(LIFETIME_SEC - 0.01) < 0.01);
    }

    #[test]
    fn packet_is_gated_and_never_leaks_behind_the_front() {
        assert_eq!(wave_at_depth(1.0, 440.0, 96.0), 0.0);
        assert_eq!(wave_at_depth(1.0, 440.0, 400.0), 0.0);
        let a = wave_at_depth(1.0, 440.0, 60.0);
        let b = wave_at_depth(1.0, 880.0, 60.0);
        assert!(a.abs() > 0.0 && b.abs() > 0.0);
        assert!((a - b).abs() > 0.01, "wavelength must change the shape");
        assert!(wave_at_depth(1.0, 440.0, 60.0) == wave_at_depth(1.0, 440.0, 60.0));
        // Opposite half-periods of the same wavelength have opposite sign.
        let p = wave_at_depth(1.0, 440.0, 60.0);
        let q = wave_at_depth(1.0, 440.0, 74.0);
        assert!(p * q < 0.0);
    }

    #[test]
    fn crest_count_follows_spacing_and_time() {
        assert_eq!(crest_count(0.0, 440.0, 620.0), 0);
        assert_eq!(crest_count(LIFETIME_SEC, 440.0, 620.0), 0);
        let low = crest_count(1.0, 261.63, 620.0);
        let high = crest_count(1.0, 1046.5, 620.0);
        assert!(high > low, "{high} should exceed {low}");
        assert!(low > 0);
        assert_eq!(crest_count(1.0, 440.0, 10.0), 1);
    }

    #[test]
    fn sample_timelines_are_monotone_and_use_a_real_total() {
        for (i, melody) in MELODIES.iter().enumerate() {
            assert_eq!(melody.notes.len(), melody.beats.len(), "melody {i}");
            let seq = Sequence::preset(i);
            let timeline = seq.timeline();
            assert_eq!(timeline.events.len(), seq.notes.len());
            for pair in timeline.events.windows(2) {
                assert!(pair[1].start_sec > pair[0].start_sec);
            }
            assert!(timeline.total_sec > 0.0);
            close(
                timeline.total_sec,
                seq.beats.iter().sum::<f32>() * 60.0 / melody.tempo,
                0.001,
            );
        }
        close(
            Sequence::preset(1).timeline().total_sec,
            16.0 * 60.0 / 104.0,
            0.001,
        );
    }

    #[test]
    fn sequence_editing_detaches_from_preset_and_enforces_cap() {
        let mut seq = Sequence::preset(0);
        assert!(seq.preset.is_some());
        assert!(seq.append(72));
        assert!(seq.preset.is_none());
        assert_eq!(seq.name, "我的涟漪");
        let before = seq.notes.len();
        assert!(seq.undo());
        assert_eq!(seq.notes.len(), before - 1);
        let mut empty = Sequence::empty();
        assert!(!empty.undo());
        for _ in 0..MAX_NOTES {
            assert!(empty.append(60));
        }
        assert!(!empty.append(60));
    }

    #[test]
    fn motion_spring_moves_the_whole_card_but_stays_bounded() {
        assert_eq!(spring_wave_at_age(0.0), 0.0);
        assert_eq!(spring_wave_at_age(SPRING_WINDOW), 0.0);
        let peak = spring_wave_at_age(0.1859);
        close(peak, 1.0, 0.02);
        assert!(depth_for_note_at_age(84, 0.1859) > depth_for_note_at_age(60, 0.1859));
        let now = Instant::now();
        let future = RippleEvent {
            midi: 60,
            hz: midi_to_hz(60.0),
            launched_at: now + Duration::from_millis(250),
            duration_sec: Some(1.0),
            index: 0,
            kind: EventKind::Melody,
        };
        let (_, m) = waves_and_motion(now, &[future], None, 0.0);
        assert_eq!(m.depth_px, 0.0);
        let event = RippleEvent {
            launched_at: now,
            ..future
        };
        let (waves, m) = waves_and_motion(now, &[event], None, 0.0);
        assert!(!waves.is_empty());
        assert!(m.perspective_scale >= 1.0);
        assert!(m.tilt_x_deg.abs() <= MAX_TILT_DEG && m.tilt_y_deg.abs() <= MAX_TILT_DEG);
        // A damped stop uses the same event but fades it fast.
        let damped = Damp {
            start: now,
            duration_sec: MANUAL_FADE_SEC,
        };
        let (_, m2) = waves_and_motion(
            now + Duration::from_millis(100),
            &[event],
            Some(damped),
            0.0,
        );
        assert!(m2.perspective_scale.is_finite());
        assert!(m2.depth_px.abs() <= MAX_DEPTH_PX);
    }

    #[test]
    fn water_field_is_deterministic_and_paints_ink_from_the_idle_wave() {
        let mut field = WaterField::default();
        let geom = FieldGeometry {
            cx: 590.0,
            cy: 370.0,
            w: 820.0,
            h: 440.0,
            radius: 38.0,
        };
        field.ensure(1180.0, 760.0, geom);
        let (gw, gh) = field.dimensions();
        assert!(gw >= 295 && gh >= 190);
        assert!(field.depth.iter().any(|d| *d < 0.0));
        assert!(field.bristle.iter().all(|v| (0.0..=1.0).contains(v)));
        // The card's own interior is excluded; outside ink receives a surface.
        let wave = Wave {
            age_sec: 1.29,
            hz: A4_HZ,
            midi: 69,
            strength: envelope_for_age(1.29) * 0.42,
        };
        let first = field.paint(&[wave]);
        let count = field.alpha_count();
        assert_eq!(first.resolution(), [gw, gh]);
        assert!(
            count > 50,
            "idle breath should leave visible pigment, got {count}"
        );
        let second = field.paint(&[wave]);
        assert_eq!(first.pixels(), second.pixels());
        // A lower note has longer waves; a higher note has shorter waves.
        assert!(wavelength_for_hz(261.63) > wavelength_for_hz(1046.5));
    }
}
