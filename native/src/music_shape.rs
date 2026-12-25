//! The room's default sounding state: ink ripples around the album sleeve.
//!
//! The shape is not a page or a switch.  It follows the main player: the
//! processed audio publishes its strongest spectral peak, each changed pitch
//! becomes a ripple event, and pausing starts a fade after which every ripple
//! and every card spring is exactly at rest.

use crate::ripple::{
    midi_to_hz, sounding_waves_and_motion, Damp, EventKind, FieldGeometry, Motion, RippleEvent,
    WaterField, LIFETIME_SEC,
};
use eframe::egui::{pos2, Color32, Rect, TextureHandle, TextureOptions, Ui};
use std::time::{Duration, Instant};

pub(crate) const PAUSE_FADE_SEC: f32 = 0.82;
const NOTE_COOLDOWN_SEC: f32 = 0.14;
const REPEAT_SEC: f32 = 1.05;
const MAX_ACTIVE_EVENTS: usize = 14;

/// Map a measured frequency to an equal-tempered note on the accepted C4–C6
/// bench.  Octave folds keep the ink at a legible wavelength; the pitch class
/// still comes from the analysed audio rather than a written melody.
fn visual_midi(hz: f32) -> u8 {
    let mut midi = (69.0 + 12.0 * (hz / 440.0).log2()).round() as i32;
    while midi < 60 {
        midi += 12;
    }
    while midi > 84 {
        midi -= 12;
    }
    midi.clamp(60, 84) as u8
}

pub struct MusicShape {
    field: WaterField,
    texture: Option<TextureHandle>,
    texture_dims: (usize, usize),
    events: Vec<RippleEvent>,
    damp: Option<Damp>,
    was_playing: bool,
    last_launch: Option<Instant>,
    last_midi: Option<u8>,
    next_index: usize,
    motion: Motion,
}

impl MusicShape {
    pub fn new() -> Self {
        Self {
            field: WaterField::default(),
            texture: None,
            texture_dims: (0, 0),
            events: Vec::new(),
            damp: None,
            was_playing: false,
            last_launch: None,
            last_midi: None,
            next_index: 0,
            motion: Motion::default(),
        }
    }

    /// Forget the room's ink when leaving it.  Playback itself is untouched.
    pub fn leave(&mut self) {
        self.events.clear();
        self.damp = None;
        self.was_playing = false;
        self.last_launch = None;
        self.last_midi = None;
        self.motion = Motion::default();
        self.texture = None;
        self.texture_dims = (0, 0);
    }

    fn advance(&mut self, now: Instant, playing: bool, hz: f32) {
        self.events.retain(|event| {
            now.saturating_duration_since(event.launched_at) < Duration::from_secs_f32(LIFETIME_SEC)
        });
        if playing {
            if !self.was_playing {
                // A pause followed by a quick resume simply continues the
                // surviving waves; the old damp must not keep scaling them.
                self.damp = None;
                self.last_launch = None;
                self.last_midi = None;
            }
            self.was_playing = true;
            if hz.is_finite() && hz > 0.0 {
                let midi = visual_midi(hz);
                let since = self
                    .last_launch
                    .map(|at| now.saturating_duration_since(at).as_secs_f32())
                    .unwrap_or(f32::INFINITY);
                let changed_note = self.last_midi != Some(midi);
                if (changed_note && since >= NOTE_COOLDOWN_SEC) || since >= REPEAT_SEC {
                    let event = RippleEvent {
                        midi,
                        hz: midi_to_hz(midi as f32),
                        launched_at: now,
                        duration_sec: None,
                        index: self.next_index,
                        kind: EventKind::Key,
                    };
                    self.next_index = self.next_index.wrapping_add(1);
                    self.events.push(event);
                    self.last_launch = Some(now);
                    self.last_midi = Some(midi);
                    if self.events.len() > MAX_ACTIVE_EVENTS {
                        let overflow = self.events.len() - MAX_ACTIVE_EVENTS;
                        self.events.drain(..overflow);
                    }
                }
            }
        } else {
            if self.was_playing {
                self.damp = Some(Damp {
                    start: now,
                    duration_sec: PAUSE_FADE_SEC,
                });
                self.was_playing = false;
            }
            if self.damp.is_some_and(|damp| {
                now.saturating_duration_since(damp.start).as_secs_f32() >= damp.duration_sec
            }) {
                self.events.clear();
                self.damp = None;
                self.last_launch = None;
                self.last_midi = None;
            }
        }
    }

    /// Paint the transparent ink surface around `art` and return the same
    /// card spring the accepted ink page uses for its art panel.
    pub fn paint(
        &mut self,
        ui: &Ui,
        window: Rect,
        art: Rect,
        playing: bool,
        hz: f32,
        motion_allowed: bool,
    ) -> Motion {
        if !motion_allowed {
            // Reduced motion is a presentation preference only: it clears the
            // automatic ink without touching playing, pitch or volume.
            self.leave();
            return Motion::default();
        }
        let now = Instant::now();
        self.advance(now, playing, hz);
        let (waves, motion) = sounding_waves_and_motion(now, &self.events, self.damp);
        self.motion = motion;

        self.field.ensure(
            window.width(),
            window.height(),
            FieldGeometry {
                cx: art.center().x,
                cy: art.center().y,
                w: art.width(),
                h: art.height(),
                radius: 12.0,
            },
        );
        let image = self.field.paint(&waves);
        let dims = self.field.dimensions();
        if self.texture.is_none() || self.texture_dims != dims {
            self.texture = Some(ui.ctx().load_texture(
                "muran-room-music-shape",
                image,
                TextureOptions::LINEAR,
            ));
            self.texture_dims = dims;
        } else if let Some(texture) = &mut self.texture {
            texture.set(image, TextureOptions::LINEAR);
        }
        if let Some(texture) = &self.texture {
            let painter = ui.painter().with_clip_rect(Rect::from_min_max(
                pos2(window.left(), window.top() + 64.0),
                window.max,
            ));
            painter.image(
                texture.id(),
                window,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }

        if playing || !waves.is_empty() || !motion.is_settled() || self.damp.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }
        motion
    }
}

impl Default for MusicShape {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(debug_assertions)]
impl MusicShape {
    /// Acceptance trace only; compiled into debug builds for the shape checks.
    pub fn debug_summary(&self) -> String {
        let (waves, motion) = sounding_waves_and_motion(Instant::now(), &self.events, self.damp);
        format!(
            "events={} waves={} damp={} depth={:.3} tilt=({:.3},{:.3})",
            self.events.len(),
            waves.len(),
            self.damp.is_some(),
            motion.depth_px,
            motion.tilt_x_deg,
            motion.tilt_y_deg
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_sound_means_no_idle_ink() {
        let mut shape = MusicShape::new();
        let now = Instant::now();
        shape.advance(now, false, 0.0);
        let (waves, motion) = sounding_waves_and_motion(now, &shape.events, shape.damp);
        assert!(waves.is_empty());
        assert!(motion.is_settled());
        assert!(shape.events.is_empty());
    }

    #[test]
    fn sounding_pitch_launches_ink_and_pause_fades_it_to_exactly_nothing() {
        let mut shape = MusicShape::new();
        let start = Instant::now();
        shape.advance(start, true, 440.0);
        assert_eq!(shape.events.len(), 1);
        assert_eq!(shape.events[0].midi, 69);
        let sounding = start + Duration::from_millis(180);
        let (waves, _) = sounding_waves_and_motion(sounding, &shape.events, shape.damp);
        assert!(!waves.is_empty());

        shape.advance(sounding, false, 0.0);
        assert!(shape.damp.is_some());
        let fading = sounding + Duration::from_millis(200);
        let (waves, _) = sounding_waves_and_motion(fading, &shape.events, shape.damp);
        assert!(!waves.is_empty(), "the pause is a fade, not a cut");

        let gone = sounding + Duration::from_secs_f32(PAUSE_FADE_SEC + 0.01);
        shape.advance(gone, false, 0.0);
        assert!(shape.events.is_empty());
        assert!(shape.damp.is_none());
        let (waves, motion) = sounding_waves_and_motion(gone, &shape.events, shape.damp);
        assert!(waves.is_empty());
        assert!(motion.is_settled());
    }

    #[test]
    fn changed_audio_pitch_launches_the_matching_visible_note() {
        let mut shape = MusicShape::new();
        let start = Instant::now();
        shape.advance(start, true, 440.0);
        shape.advance(start + Duration::from_millis(180), true, 523.25);
        assert_eq!(shape.events.len(), 2);
        assert_eq!(shape.events[1].midi, 72);
        assert!((shape.events[1].hz - midi_to_hz(72.0)).abs() < 0.1);
        assert_eq!(visual_midi(130.81), 60, "low C folds to the C4 bench");
        assert_eq!(visual_midi(2093.0), 84, "high C folds to the C6 bench");
    }
}
