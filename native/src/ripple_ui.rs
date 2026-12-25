//! 「音高涟漪 · 墨池月拓」的原生画片。
//!
//! The paper card is a real egui painting.  When a note lands, its spring
//! geometry is applied to the tessellated vertices of that painting only; the
//! ink pool stays a level surface behind it.  Every sound is driven by
//! `ripple_audio`, using the same `Timeline` which launches the visible waves.

use crate::ripple::{
    format_hz, midi_to_hz, note_name, wavelength_for_hz, waves_and_motion, Damp, EventKind,
    FieldGeometry, Motion, RippleEvent, Sequence, Timeline, WaterField, AUDIO_RELEASE_SEC,
    BLACK_MIDI, LEAD_IN_SEC, LIFETIME_SEC, MANUAL_FADE_SEC, MAX_NOTES, PERSPECTIVE_PX, WHITE_MIDI,
};
use crate::ripple_audio::RippleAudio;
use crate::theme;
use eframe::egui::epaint::{Brush, Mesh, Primitive, RectShape};
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, FontId, Key, Painter, Pos2, Rect,
    Sense, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TOP_BAR: f32 = 64.0;
const CONSOLE_H: f32 = 82.0;
const PIANO_H: f32 = 96.0;
const START_LEAD_IN: f32 = LEAD_IN_SEC + 0.048;

const CARD_RATIO: f32 = 1240.0 / 666.0;
const INK_TITLE: Color32 = Color32::from_rgb(53, 32, 27);
const SMOKE: Color32 = Color32::from_rgb(134, 86, 63);
const RUST: Color32 = Color32::from_rgb(150, 80, 51);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InspMode {
    /// The highest note of the current written sequence.
    Default,
    /// An empty water surface.
    Empty,
    /// A note just placed by hand.
    Landing,
    /// The note which is currently being sounded by the melody.
    NowPlaying,
}

#[derive(Clone, Copy, Debug)]
struct Inspector {
    mode: InspMode,
    index: usize,
    midi: u8,
    hz: f32,
}

impl Inspector {
    fn standard(sequence: &Sequence) -> Self {
        let mut best: Option<(usize, u8)> = None;
        for (index, &midi) in sequence.notes.iter().enumerate() {
            if best.is_none_or(|(_, highest)| midi > highest) {
                best = Some((index, midi));
            }
        }
        match best {
            Some((index, midi)) => Self {
                mode: InspMode::Default,
                index,
                midi,
                hz: midi_to_hz(midi as f32),
            },
            None => Self::empty(),
        }
    }

    fn empty() -> Self {
        Self {
            mode: InspMode::Empty,
            index: 0,
            midi: 0,
            hz: 0.0,
        }
    }

    fn landing(index: usize, midi: u8) -> Self {
        Self {
            mode: InspMode::Landing,
            index,
            midi,
            hz: midi_to_hz(midi as f32),
        }
    }

    fn now(index: usize, midi: u8, hz: f32) -> Self {
        Self {
            mode: InspMode::NowPlaying,
            index,
            midi,
            hz,
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Select(usize),
    TogglePlay,
    TogglePiano,
    Undo,
    Clear,
    Tap(u8),
}

struct Layout {
    content: Rect,
    console: Rect,
    main: Rect,
    card: Rect,
    card_radius: f32,
}

impl Layout {
    fn new(window: Rect, piano_open: bool) -> Self {
        let content = Rect::from_min_max(pos2(window.left(), TOP_BAR), window.max);
        let total_h = CONSOLE_H + if piano_open { PIANO_H } else { 0.0 };
        let console = Rect::from_min_max(
            pos2(window.left() + 14.0, window.bottom() - 10.0 - total_h),
            pos2(window.right() - 14.0, window.bottom() - 10.0),
        );
        let main = Rect::from_min_max(
            console.min,
            pos2(console.right(), console.top() + CONSOLE_H),
        );
        let top = TOP_BAR + 14.0;
        let bottom = console.top() - 10.0;
        let side = if window.width() < 1000.0 { 24.0 } else { 36.0 };
        let area = Rect::from_min_max(
            pos2(window.left() + side, top),
            pos2(window.right() - side, bottom),
        );
        let mut card_w = area.width() * 0.94;
        let mut card_h = card_w / CARD_RATIO;
        let available_h = area.height() * 0.92;
        if card_h > available_h {
            card_h = available_h;
            card_w = card_h * CARD_RATIO;
        }
        let card = Rect::from_center_size(area.center(), vec2(card_w, card_h));
        let card_radius = (card_w * 0.0306).clamp(16.0, 40.0);
        Self {
            content,
            console,
            main,
            card,
            card_radius,
        }
    }
}

pub struct RippleUi {
    field: WaterField,
    texture: Option<TextureHandle>,
    texture_dims: (usize, usize),
    paper_texture: Option<TextureHandle>,
    sequence: Sequence,
    events: Vec<RippleEvent>,
    playing: bool,
    completed: bool,
    current_index: Option<usize>,
    play_ends_at: Option<Instant>,
    damp: Option<Damp>,
    piano_open: bool,
    keyboard_suspended: bool,
    inspector: Inspector,
    audio: RippleAudio,
    audio_error: Option<String>,
    origin: Instant,
    motion: Motion,
    #[cfg(debug_assertions)]
    last_trace: Option<String>,
}

impl RippleUi {
    pub fn new() -> Self {
        let sequence = Sequence::preset(0);
        let inspector = Inspector::standard(&sequence);
        Self {
            field: WaterField::default(),
            texture: None,
            texture_dims: (0, 0),
            paper_texture: None,
            sequence,
            events: Vec::new(),
            playing: false,
            completed: false,
            current_index: None,
            play_ends_at: None,
            damp: None,
            piano_open: false,
            keyboard_suspended: false,
            inspector,
            audio: RippleAudio::new(),
            audio_error: None,
            origin: Instant::now(),
            motion: Motion::default(),
            #[cfg(debug_assertions)]
            last_trace: None,
        }
    }

    /// The root's close dialog is modal even where the ripple page has its
    /// own key-to-action map outside egui's focus system. Keep the page's
    /// sound and editing shortcuts from firing under the prompt.
    pub fn set_keyboard_suspended(&mut self, suspended: bool) {
        self.keyboard_suspended = suspended;
    }

    /// Update clocks, pick the note which is sounding now and retire finished
    /// fingers / the manual damp in the same way as the accepted prototype.
    fn tick(&mut self, now: Instant) {
        self.audio.tick();
        if self.playing && self.play_ends_at.is_some_and(|end| now >= end) {
            self.playing = false;
            self.completed = true;
            self.current_index = None;
            self.play_ends_at = None;
            self.inspector = Inspector::standard(&self.sequence);
        }
        if self.playing {
            let mut newest: Option<RippleEvent> = None;
            for event in &self.events {
                if event.kind == EventKind::Melody && event.launched_at <= now {
                    if newest.is_none_or(|current| event.index > current.index) {
                        newest = Some(*event);
                    }
                }
            }
            if let Some(event) = newest {
                if self.current_index != Some(event.index) {
                    self.current_index = Some(event.index);
                    self.inspector = Inspector::now(event.index, event.midi, event.hz);
                }
            }
        }
        if let Some(damp) = self.damp {
            if now.saturating_duration_since(damp.start).as_secs_f32() >= damp.duration_sec {
                self.damp = None;
                self.events.clear();
            }
        }
        // A landing lasts five seconds, then only the idle breath remains.
        // Without this prune the finished page would keep requesting 60 fps
        // frames forever because its event list never empties.
        self.events.retain(|event| {
            now < event.launched_at
                || now
                    .saturating_duration_since(event.launched_at)
                    .as_secs_f32()
                    < LIFETIME_SEC
        });
        #[cfg(debug_assertions)]
        self.trace_state();
    }

    #[cfg(debug_assertions)]
    fn trace_state(&mut self) {
        if std::env::var_os("MURAN_NATIVE_RIPPLE_TRACE").is_none() {
            return;
        }
        let (waves, motion) = waves_and_motion(
            Instant::now(),
            &self.events,
            self.damp,
            self.origin.elapsed().as_secs_f32(),
        );
        let summary = format!(
            "playing={} completed={} events={} waves={} current={:?} voices={} notes={} preset={:?} piano_open={} inspector={:?}/midi{} depth={:.2} tx={:.2} ty={:.2} audio_error={}",
            self.playing,
            self.completed,
            self.events.len(),
            waves.len(),
            self.current_index,
            self.audio.active_voice_count(),
            self.sequence.notes.len(),
            self.sequence.preset,
            self.piano_open,
            self.inspector.mode,
            self.inspector.midi,
            motion.depth_px,
            motion.tilt_x_deg,
            motion.tilt_y_deg,
            self.audio_error.is_some(),
        );
        if self.last_trace.as_deref() != Some(summary.as_str()) {
            eprintln!(
                "[ripple] t={:.2}s {summary}",
                self.origin.elapsed().as_secs_f32()
            );
            self.last_trace = Some(summary);
        }
    }

    fn cancel_playback(&mut self) {
        self.audio.stop_all();
        self.playing = false;
        self.completed = false;
        self.current_index = None;
        self.play_ends_at = None;
        self.events.clear();
        self.damp = None;
    }

    fn select_preset(&mut self, index: usize) {
        self.cancel_playback();
        self.sequence = Sequence::preset(index);
        self.inspector = Inspector::standard(&self.sequence);
    }

    fn start_playback(&mut self) {
        if self.sequence.notes.is_empty() {
            return;
        }
        self.cancel_playback();
        let timeline: Timeline = self.sequence.timeline();
        if timeline.events.is_empty() {
            return;
        }
        let now = Instant::now();
        let start_perf = now + Duration::from_secs_f32(START_LEAD_IN);
        self.events = timeline
            .events
            .iter()
            .map(|note| RippleEvent {
                midi: note.midi,
                hz: note.hz,
                launched_at: start_perf + Duration::from_secs_f32(note.start_sec),
                duration_sec: Some(note.duration_sec),
                index: note.index,
                kind: EventKind::Melody,
            })
            .collect();
        match self.audio.play_melody(&timeline, START_LEAD_IN) {
            Ok(()) => self.audio_error = None,
            Err(message) => self.audio_error = Some(message),
        }
        self.playing = true;
        self.completed = false;
        self.current_index = None;
        self.play_ends_at =
            Some(start_perf + Duration::from_secs_f32(timeline.total_sec + AUDIO_RELEASE_SEC));
        self.inspector = Inspector::standard(&self.sequence);
    }

    fn stop_manually(&mut self) {
        if !self.playing {
            return;
        }
        self.audio.stop_all();
        self.playing = false;
        self.completed = false;
        self.current_index = None;
        self.play_ends_at = None;
        self.damp = Some(Damp {
            start: Instant::now(),
            duration_sec: MANUAL_FADE_SEC,
        });
        self.inspector = Inspector::standard(&self.sequence);
    }

    fn tap_key(&mut self, midi: u8) {
        if self.sequence.notes.len() >= MAX_NOTES {
            return;
        }
        if self.playing {
            self.cancel_playback();
        }
        if self.damp.is_some() {
            self.events.clear();
            self.damp = None;
        }
        if !self.sequence.append(midi) {
            return;
        }
        let index = self.sequence.notes.len() - 1;
        let hz = midi_to_hz(midi as f32);
        self.completed = false;
        let launch = Instant::now() + Duration::from_millis(55);
        self.events.push(RippleEvent {
            midi,
            hz,
            launched_at: launch,
            duration_sec: None,
            index,
            kind: EventKind::Key,
        });
        let duration = (60.0 / self.sequence.tempo).clamp(0.36, 0.72);
        match self.audio.tap(midi, duration) {
            Ok(()) => self.audio_error = None,
            Err(message) => self.audio_error = Some(message),
        }
        self.inspector = Inspector::landing(index, midi);
    }

    fn undo_note(&mut self) {
        let was_playing = self.playing;
        if was_playing {
            self.cancel_playback();
        } else {
            self.audio.stop_all();
            self.events.clear();
            self.damp = None;
            self.completed = false;
            self.current_index = None;
            self.play_ends_at = None;
        }
        if self.sequence.notes.is_empty() {
            return;
        }
        self.sequence.undo();
        self.completed = false;
        self.inspector = Inspector::standard(&self.sequence);
    }

    fn clear_sequence(&mut self) {
        self.cancel_playback();
        self.sequence = Sequence::empty();
        self.inspector = Inspector::empty();
    }

    fn perform(&mut self, action: Action) {
        match action {
            Action::Select(index) => self.select_preset(index),
            Action::TogglePlay => {
                if self.playing {
                    self.stop_manually();
                } else {
                    self.start_playback();
                }
            }
            Action::TogglePiano => self.piano_open = !self.piano_open,
            Action::Undo => self.undo_note(),
            Action::Clear => self.clear_sequence(),
            Action::Tap(midi) => self.tap_key(midi),
        }
    }

    /// Called when the top-left tab takes the user away from this page.  The
    /// written phrase and the piano drawer survive; no ripple or voice may
    /// keep living in another room.
    pub fn on_leave(&mut self) {
        if self.playing
            || self.completed
            || self.damp.is_some()
            || !self.events.is_empty()
            || self.current_index.is_some()
            || self.audio.active_voice_count() > 0
        {
            self.cancel_playback();
            self.inspector = Inspector::standard(&self.sequence);
        }
    }

    fn inspector_texts(&self) -> (String, String, String, String) {
        let total = self.sequence.notes.len();
        let (kicker, note, hz, coord) = match self.inspector.mode {
            InspMode::Default => (
                format!(
                    "谱中最高音 · 第 {:02} / {:02} 音",
                    self.inspector.index + 1,
                    total
                ),
                note_name(self.inspector.midi),
                format_hz(self.inspector.hz),
                self.inspector_coord(self.inspector.midi, self.inspector.hz),
            ),
            InspMode::Empty => (
                "静水".to_owned(),
                "—".to_owned(),
                "等一个音".to_owned(),
                "点开「自己点音」，让水面荡开第一圈涟漪".to_owned(),
            ),
            InspMode::Landing => (
                format!(
                    "刚刚落下 · 第 {:02} / {:02} 音",
                    self.inspector.index + 1,
                    total
                ),
                note_name(self.inspector.midi),
                format_hz(self.inspector.hz),
                self.inspector_coord(self.inspector.midi, self.inspector.hz),
            ),
            InspMode::NowPlaying => (
                format!(
                    "正在响 · 第 {:02} / {:02} 音",
                    self.inspector.index + 1,
                    total
                ),
                note_name(self.inspector.midi),
                format_hz(self.inspector.hz),
                self.inspector_coord(self.inspector.midi, self.inspector.hz),
            ),
        };
        (kicker, note, hz, coord)
    }

    fn inspector_coord(&self, midi: u8, hz: f32) -> String {
        let wavelength = wavelength_for_hz(hz);
        let delta = midi as f32 - 69.0;
        let relation = if delta.abs() < 0.005 {
            "与 A4 同高".to_owned()
        } else {
            format!(
                "比 A4 {} {:.2} 个半音",
                if delta > 0.0 { "高" } else { "低" },
                delta.abs()
            )
        };
        format!("波距 {wavelength:.2} px · {relation}")
    }

    /// The ink room lives behind the whole window; the paper card and the
    /// listening console are painted later, after the app chrome.
    pub fn background(&mut self, ui: &mut Ui, window: Rect) {
        let now = Instant::now();
        self.tick(now);
        let layout = Layout::new(window, self.piano_open);
        let idle_phase = self.origin.elapsed().as_secs_f32();
        let (waves, motion) = waves_and_motion(now, &self.events, self.damp, idle_phase);
        self.motion = motion;
        let geometry = FieldGeometry {
            cx: layout.card.center().x,
            cy: layout.card.center().y,
            w: layout.card.width(),
            h: layout.card.height(),
            radius: layout.card_radius,
        };
        self.field.ensure(window.width(), window.height(), geometry);
        let image = self.field.paint(&waves);
        let dims = self.field.dimensions();
        if self.texture.is_none() || self.texture_dims != dims {
            self.texture = Some(ui.ctx().load_texture(
                "muran-ripple-water-field",
                image,
                TextureOptions::LINEAR,
            ));
            self.texture_dims = dims;
        } else if let Some(texture) = &mut self.texture {
            texture.set(image, TextureOptions::LINEAR);
        }

        let painter = ui.painter().with_clip_rect(window);
        painter.rect_filled(window, 0.0, Color32::from_rgb(17, 12, 11));
        theme::radial_glow(
            &painter,
            pos2(window.center().x, window.center().y - 30.0),
            window.width() * 0.62,
            Color32::from_rgb(48, 32, 24),
            Color32::from_rgb(17, 12, 11),
        );
        if let Some(texture) = &self.texture {
            painter.image(
                texture.id(),
                window,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        // A dark crown gives the app's own top bar a quiet place to sit.
        let top_shade = Rect::from_min_max(window.min, pos2(window.right(), 112.0));
        theme::linear_gradient(
            &painter,
            top_shade,
            Color32::from_rgba_unmultiplied(12, 8, 9, 236),
            Color32::from_rgba_unmultiplied(12, 8, 9, 0),
        );
        let bottom_shade =
            Rect::from_min_max(pos2(window.left(), window.bottom() - 105.0), window.max);
        theme::linear_gradient(
            &painter,
            bottom_shade,
            Color32::from_rgba_unmultiplied(12, 8, 9, 0),
            Color32::from_rgba_unmultiplied(12, 8, 9, 196),
        );
        let wait = if self.playing
            || self.damp.is_some()
            || !self.events.is_empty()
            || !self.motion.is_settled()
        {
            Duration::from_millis(16)
        } else {
            Duration::from_millis(70)
        };
        ui.ctx().request_repaint_after(wait);
    }

    fn ensure_paper_texture(&mut self, ctx: &egui::Context) {
        if self.paper_texture.is_none() {
            self.paper_texture = Some(ctx.load_texture(
                "muran-ripple-paper-leaves",
                paper_image(),
                TextureOptions::LINEAR,
            ));
        }
    }

    /// Draws the paper, the listening console and all of the page's controls.
    /// `window` is the full window, matching `background`.
    pub fn page(&mut self, ui: &mut Ui, window: Rect) {
        let layout = Layout::new(window, self.piano_open);
        self.ensure_paper_texture(ui.ctx());
        let content_painter = ui.painter().with_clip_rect(layout.content);
        theme::shadow(
            &content_painter,
            layout.card,
            layout.card_radius,
            if window.width() < 1000.0 { 28.0 } else { 36.0 },
            0.85,
        );
        let layer_id = ui.painter().layer_id();
        let start = ui
            .ctx()
            .graphics(|graphics| graphics.get(layer_id).map(|list| list.next_idx()));
        self.paint_card(&content_painter, &layout);
        if let Some(start) = start {
            if !self.motion.is_settled() {
                warp_layer(ui.ctx(), layer_id, start, layout.card.center(), self.motion);
            }
        }

        let mut actions = Vec::new();
        self.paint_console(ui, &content_painter, &layout, &mut actions);
        self.paint_piano(ui, &content_painter, &layout, &mut actions);
        self.paint_audio_notice(&content_painter, &layout);
        self.paint_keyboard(ui, &mut actions);
        if !actions.is_empty() {
            for action in actions {
                self.perform(action);
            }
            ui.ctx().request_repaint();
        }
    }

    // ————————————————————————— Paper card —————————————————————————

    fn paint_card(&self, painter: &Painter, layout: &Layout) {
        let card = layout.card;
        let w = card.width();
        let left = card.left() + w * 0.0435;
        let right = card.right() - w * 0.0435;

        let mut shape = RectShape::new(
            card,
            layout.card_radius,
            Color32::WHITE,
            Stroke::NONE,
            StrokeKind::Inside,
        );
        if let Some(texture) = &self.paper_texture {
            shape.brush = Some(Arc::new(Brush {
                fill_texture_id: texture.id(),
                uv: Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            }));
        } else {
            shape.fill = Color32::from_rgb(236, 216, 184);
        }
        painter.add(Shape::Rect(shape));
        // A textured RectShape cannot also carry a stroke: epaint shares one
        // mesh between its fill and stroke.  Paint the warm paper edge on its
        // own layer so it still participates in the same node warp.
        painter.rect_stroke(
            card,
            layout.card_radius,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 244, 218, 186)),
            StrokeKind::Inside,
        );
        let inset = w * 0.00738;
        painter.rect_stroke(
            card.shrink(inset),
            (layout.card_radius - inset).max(6.0),
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(103, 59, 35, 32)),
            StrokeKind::Inside,
        );

        let header_top = card.top() + w * 0.0342;
        let header_font = theme::ui((w * 0.00943).max(10.0));
        let header_left = painter.text(
            pos2(left, header_top),
            Align2::LEFT_TOP,
            "幕间 · 聆听手记",
            header_font.clone(),
            Color32::from_rgb(137, 91, 67),
        );
        let header_right = painter.text(
            pos2(right, header_top),
            Align2::RIGHT_TOP,
            "音乐的形状 · 画片 壹",
            header_font,
            Color32::from_rgb(147, 103, 79),
        );
        let divider_y = header_left.bottom().max(header_right.bottom()) + w * 0.0172;
        painter.line_segment(
            [pos2(left, divider_y), pos2(right, divider_y)],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(96, 56, 37, 40)),
        );

        let foot_divider_y = card.bottom() - w * 0.095;
        let body_cy = (divider_y + foot_divider_y) * 0.5 + w * 0.006;

        let eyebrow_size = (w * 0.01066).max(10.0);
        let title_size = (w * 0.07495).clamp(34.0, 84.0);
        let eyebrow_galley = painter.layout_no_wrap(
            "音 高 涟 漪".to_owned(),
            theme::display(eyebrow_size),
            Color32::from_rgb(155, 87, 59),
        );
        let title_font = theme::display(title_size);
        let title1 = painter.layout_no_wrap("声音落下，".to_owned(), title_font.clone(), INK_TITLE);
        let title2_prefix =
            painter.layout_no_wrap("水面有了".to_owned(), title_font.clone(), INK_TITLE);
        let title2_suffix = painter.layout_no_wrap("形状。".to_owned(), title_font, RUST);
        let gap_after_eyebrow = w * 0.0172;
        let title_block_h =
            eyebrow_galley.size().y + gap_after_eyebrow + title1.size().y + title2_prefix.size().y;
        let block_top = body_cy - title_block_h * 0.5;
        painter.galley(pos2(left, block_top), eyebrow_galley.clone(), SMOKE);
        let line1_y = block_top + eyebrow_galley.size().y + gap_after_eyebrow;
        painter.galley(
            pos2(left, line1_y),
            title1.clone(),
            Color32::from_rgb(53, 32, 27),
        );
        let line2_y = line1_y + title1.size().y;
        let line2_x = left + title2_prefix.size().x;
        painter.galley(
            pos2(left, line2_y),
            title2_prefix.clone(),
            Color32::from_rgb(53, 32, 27),
        );
        painter.galley(pos2(line2_x, line2_y), title2_suffix, RUST);

        // The large, barely-there seal character sits under the verse.
        let watermark_font = theme::display((w * 0.25377).min(card.height() * 0.62));
        let watermark_color = Color32::from_rgba_unmultiplied(96, 48, 28, 17);
        let watermark = painter.layout_no_wrap("涟".to_owned(), watermark_font, watermark_color);
        painter.galley(
            pos2(
                right - watermark.size().x + w * 0.02,
                foot_divider_y - watermark.size().y + w * 0.062,
            ),
            watermark,
            watermark_color,
        );

        let verse_size = (w * 0.01629).max(11.0);
        let verse_font = theme::display(verse_size);
        let verse_color = Color32::from_rgb(116, 70, 49);
        let verse_lines = [
            "一音起，四边生纹。",
            "高音细密，低音宽缓；",
            "画片随每一次落音，向近前轻倾。",
        ];
        let verse_galleys: Vec<_> = verse_lines
            .iter()
            .map(|line| painter.layout_no_wrap((*line).to_owned(), verse_font.clone(), verse_color))
            .collect();
        let verse_gap = verse_size * 0.55;
        let verse_total: f32 = verse_galleys
            .iter()
            .map(|galley| galley.size().y)
            .sum::<f32>()
            + verse_gap * (verse_galleys.len().saturating_sub(1)) as f32;
        let mut verse_y = foot_divider_y - w * 0.015 - verse_total;
        for galley in &verse_galleys {
            painter.galley(
                pos2(right - galley.size().x, verse_y),
                galley.clone(),
                verse_color,
            );
            verse_y += galley.size().y + verse_gap;
        }

        painter.line_segment(
            [pos2(left, foot_divider_y), pos2(right, foot_divider_y)],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(96, 56, 37, 53)),
        );

        let label_size = (w * 0.00861).max(9.0);
        let label_y = foot_divider_y + w * 0.0148;
        painter.text(
            pos2(left, label_y),
            Align2::LEFT_TOP,
            "此刻的谱例",
            theme::ui(label_size),
            Color32::from_rgb(150, 101, 77),
        );
        let name_size = (w * 0.02869).max(20.0).min(36.0);
        let name_y = label_y + label_size * 1.38 + w * 0.003;
        let name_galley = painter.layout_no_wrap(
            self.sequence.name.clone(),
            theme::display(name_size),
            Color32::from_rgb(58, 33, 27),
        );
        let name_height = name_galley.size().y;
        painter.galley(
            pos2(left, name_y),
            name_galley.clone(),
            Color32::from_rgb(58, 33, 27),
        );
        let desc_size = (w * 0.00984).max(10.0);
        let desc_galley = painter.layout_no_wrap(
            self.sequence.descriptor.clone(),
            theme::ui(desc_size),
            Color32::from_rgb(128, 83, 63),
        );
        let desc_x = left + name_galley.size().x + w * 0.0115;
        painter.galley(
            pos2(
                desc_x,
                name_y + (name_height - desc_galley.size().y).max(0.0) - w * 0.002,
            ),
            desc_galley,
            Color32::from_rgb(128, 83, 63),
        );

        let sign_size = (w * 0.00861).max(9.0);
        let sign_font = theme::ui(sign_size);
        let sign_color = Color32::from_rgb(130, 83, 62);
        let sign1 = painter.layout_no_wrap("频率成纹".to_owned(), sign_font.clone(), sign_color);
        let sign2 = painter.layout_no_wrap("节奏起落".to_owned(), sign_font, sign_color);
        let sign_gap = w * 0.0022;
        let sign_height = sign1.size().y + sign_gap + sign2.size().y;
        let sign_bottom = card.bottom() - w * 0.026;
        let sign_top = sign_bottom - sign_height;
        painter.galley(
            pos2(right - sign1.size().x, sign_top),
            sign1.clone(),
            sign_color,
        );
        painter.galley(
            pos2(right - sign2.size().x, sign_top + sign1.size().y + sign_gap),
            sign2,
            sign_color,
        );
        let mark_center = pos2(
            right - sign1.size().x - w * 0.011 - w * 0.01271,
            (sign_top + sign_bottom) * 0.5,
        );
        for (radius, opacity, filled) in [
            (w * 0.01271, 0.37_f32, false),
            (w * 0.00779, 0.68_f32, false),
            (w * 0.00328, 0.72_f32, true),
        ] {
            let color = Color32::from_rgba_unmultiplied(
                117,
                65,
                43,
                (255.0 * 0.72 * opacity).clamp(0.0, 255.0) as u8,
            );
            if filled {
                painter.circle_filled(
                    mark_center,
                    radius,
                    Color32::from_rgba_unmultiplied(133, 74, 47, 41),
                );
            }
            painter.circle_stroke(mark_center, radius, Stroke::new(1.0, color));
        }
    }

    // ———————————————————————— Listening console ————————————————————————

    fn paint_console(
        &self,
        ui: &mut Ui,
        painter: &Painter,
        layout: &Layout,
        actions: &mut Vec<Action>,
    ) {
        let main = layout.main;
        let console = layout.console;
        painter.rect_filled(
            console,
            CornerRadius::same(17),
            Color32::from_rgba_unmultiplied(24, 16, 15, 242),
        );
        painter.rect_stroke(
            console,
            CornerRadius::same(17),
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(244, 211, 174, 53)),
            StrokeKind::Inside,
        );
        // A soft warm falloff along the top edge of the console.
        theme::linear_gradient(
            painter,
            Rect::from_min_max(
                pos2(console.left() + 18.0, console.top() + 1.0),
                pos2(console.right() - 18.0, console.top() + 34.0),
            ),
            Color32::from_rgba_unmultiplied(244, 211, 174, 9),
            Color32::from_rgba_unmultiplied(244, 211, 174, 0),
        );

        let pad = 14.0;
        let left = main.left() + pad;
        let right = main.right() - pad;
        let top = main.top();
        let width = main.width();
        let melody_width = (width * 0.235).clamp(190.0, 240.0);
        let play_width = (width * 0.108).clamp(100.0, 124.0);
        let action_width = (width * 0.112).clamp(96.0, 122.0);
        let gap = 12.0;

        let melody =
            Rect::from_min_max(pos2(left, top + 6.0), pos2(left + melody_width, top + 73.0));
        let play = Rect::from_min_max(
            pos2(melody.right() + gap, top + 20.0),
            pos2(melody.right() + gap + play_width, top + 62.0),
        );
        let action = Rect::from_min_max(
            pos2(right - action_width, top + 8.0),
            pos2(right, top + 72.0),
        );

        // Small caption above the three melody buttons.
        painter.text(
            pos2(melody.left(), top + 7.0),
            Align2::LEFT_TOP,
            "换一段水声 · 曲例",
            theme::ui(10.0),
            Color32::from_rgb(166, 135, 120),
        );
        let melody_y = top + 25.0;
        let melody_h = 44.0;
        for (index, melody_def) in crate::ripple::MELODIES.iter().enumerate() {
            let button_w = (melody_width - 8.0) / 3.0;
            let rect = Rect::from_min_max(
                pos2(melody.left() + index as f32 * (button_w + 4.0), melody_y),
                pos2(
                    melody.left() + index as f32 * (button_w + 4.0) + button_w,
                    melody_y + melody_h,
                ),
            );
            let response = ui.interact(
                rect,
                ui.scope_id().with(("ripple-melody", index)),
                Sense::click(),
            );
            let selected = self.sequence.preset == Some(index);
            let hovered = response.hovered();
            if hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let fill = if selected {
                Color32::from_rgb(58, 38, 32)
            } else if hovered {
                Color32::from_rgb(46, 31, 27)
            } else {
                Color32::from_rgba_unmultiplied(244, 225, 200, 7)
            };
            let border = if selected {
                Color32::from_rgba_unmultiplied(224, 176, 133, 160)
            } else {
                Color32::from_rgba_unmultiplied(244, 225, 200, 26)
            };
            painter.rect_filled(rect, CornerRadius::same(7), fill);
            painter.rect_stroke(
                rect,
                CornerRadius::same(7),
                Stroke::new(1.0, border),
                StrokeKind::Inside,
            );
            let color = if selected {
                Color32::from_rgb(249, 228, 205)
            } else if hovered {
                Color32::from_rgb(238, 215, 195)
            } else {
                Color32::from_rgb(184, 153, 137)
            };
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                melody_def.name,
                theme::display(14.5),
                color,
            );
            if response.clicked() {
                actions.push(Action::Select(index));
            }
            let _ = response.on_hover_text(format!(
                "{}：{} · {} BPM",
                melody_def.name, melody_def.descriptor, melody_def.tempo
            ));
        }

        // Play / listen-again / stop.
        let empty = self.sequence.notes.is_empty();
        let play_response = ui.interact(play, ui.scope_id().with("ripple-play"), Sense::click());
        let play_enabled = !empty;
        let play_hovered = play_response.hovered() && play_enabled;
        if play_hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let play_fill = if !play_enabled {
            Color32::from_rgb(62, 47, 41)
        } else if play_hovered {
            Color32::from_rgb(238, 190, 143)
        } else if self.playing {
            Color32::from_rgb(214, 166, 120)
        } else {
            Color32::from_rgb(213, 164, 120)
        };
        painter.rect_filled(play, CornerRadius::same(22), play_fill);
        let play_text_color = if play_enabled {
            Color32::from_rgb(38, 23, 16)
        } else {
            Color32::from_rgb(128, 102, 88)
        };
        let label = if self.playing {
            "收住涟漪"
        } else if self.completed {
            "再听一遍"
        } else {
            "听它荡开"
        };
        let label_galley =
            painter.layout_no_wrap(label.to_owned(), theme::ui(15.0), play_text_color);
        let label_w = label_galley.size().x;
        let icon_w = 10.0;
        let icon_gap = 8.0;
        let group_x = play.center().x - (label_w + icon_w + icon_gap) * 0.5;
        let label_pos = pos2(group_x + icon_w + icon_gap, play.center().y);
        painter.galley(
            label_pos - vec2(0.0, label_galley.size().y * 0.5),
            label_galley,
            play_text_color,
        );
        let icon_center = pos2(group_x + icon_w * 0.5, play.center().y);
        if self.playing {
            for side in [-1.0_f32, 1.0] {
                painter.rect_filled(
                    Rect::from_center_size(icon_center + vec2(side * 2.8, 0.0), vec2(2.9, 11.5)),
                    1.0,
                    play_text_color,
                );
            }
        } else {
            painter.add(Shape::convex_polygon(
                vec![
                    icon_center + vec2(-3.8, -5.8),
                    icon_center + vec2(5.3, 0.0),
                    icon_center + vec2(-3.8, 5.8),
                ],
                play_text_color,
                Stroke::NONE,
            ));
        }
        if play_response.clicked() && play_enabled {
            actions.push(Action::TogglePlay);
        }
        let _ = play_response.on_hover_text("听它荡开 · 空格键");

        // Inspector: highest grace note, landing note or the sounding note.
        let inspect_left = play.right() + 17.0;
        let inspect_right = action.left() - 10.0;
        let inspect_available = (inspect_right - inspect_left).max(0.0);
        let (kicker, note, hz, coord) = self.inspector_texts();
        painter.text(
            pos2(inspect_left, top + 10.0),
            Align2::LEFT_TOP,
            kicker,
            theme::ui(10.5),
            Color32::from_rgb(199, 153, 117),
        );
        let note_rect = painter.text(
            pos2(inspect_left, top + 24.0),
            Align2::LEFT_TOP,
            note,
            theme::display(26.0),
            Color32::from_rgb(247, 235, 219),
        );
        painter.text(
            pos2(note_rect.right() + 8.0, top + 38.5),
            Align2::LEFT_CENTER,
            hz,
            theme::ui(12.5),
            Color32::from_rgb(223, 194, 163),
        );
        let coord_text = truncate_for_width(painter, &coord, theme::ui(10.2), inspect_available);
        painter.text(
            pos2(inspect_left, top + 54.0),
            Align2::LEFT_TOP,
            coord_text,
            theme::ui(10.2),
            Color32::from_rgb(170, 142, 128),
        );
        painter.line_segment(
            [
                pos2(play.right() + 8.0, top + 17.0),
                pos2(play.right() + 8.0, top + 65.0),
            ],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(244, 225, 200, 16)),
        );
        painter.line_segment(
            [
                pos2(inspect_right + 4.0, top + 17.0),
                pos2(inspect_right + 4.0, top + 65.0),
            ],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(244, 225, 200, 16)),
        );

        // Right-hand action column.
        let toggle = Rect::from_min_max(
            pos2(action.left(), top + 10.0),
            pos2(action.right(), top + 38.0),
        );
        let toggle_response = ui.interact(
            toggle,
            ui.scope_id().with("ripple-piano-toggle"),
            Sense::click(),
        );
        if toggle_response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let toggle_fill = if self.piano_open {
            Color32::from_rgba_unmultiplied(213, 164, 120, 26)
        } else if toggle_response.hovered() {
            Color32::from_rgba_unmultiplied(213, 164, 120, 30)
        } else {
            Color32::from_rgba_unmultiplied(244, 225, 200, 8)
        };
        painter.rect_filled(toggle, CornerRadius::same(14), toggle_fill);
        painter.rect_stroke(
            toggle,
            CornerRadius::same(14),
            Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(
                    213,
                    164,
                    120,
                    if self.piano_open { 140 } else { 62 },
                ),
            ),
            StrokeKind::Inside,
        );
        painter.text(
            toggle.center(),
            Align2::CENTER_CENTER,
            if self.piano_open {
                "－ 收起琴键"
            } else {
                "＋ 自己点音"
            },
            theme::ui(11.8),
            if self.piano_open {
                Color32::from_rgb(246, 221, 195)
            } else {
                Color32::from_rgb(198, 166, 144)
            },
        );
        if toggle_response.clicked() {
            actions.push(Action::TogglePiano);
        }
        let _ = toggle_response.on_hover_text("点开琴键，亲手落音 · P");

        let can_edit = !self.sequence.notes.is_empty();
        let undo_w = action_width * 0.62;
        let undo = Rect::from_min_max(
            pos2(action.left(), top + 44.0),
            pos2(action.left() + undo_w, top + 69.0),
        );
        let clear = Rect::from_min_max(
            pos2(action.left() + undo_w, top + 44.0),
            pos2(action.right(), top + 69.0),
        );
        let undo_response = ui.interact(undo, ui.scope_id().with("ripple-undo"), Sense::click());
        let clear_response = ui.interact(clear, ui.scope_id().with("ripple-clear"), Sense::click());
        if can_edit && undo_response.hovered() || can_edit && clear_response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let edit_color = |hovered: bool| {
            if !can_edit {
                Color32::from_rgb(91, 73, 65)
            } else if hovered {
                Color32::from_rgb(248, 224, 198)
            } else {
                Color32::from_rgb(185, 154, 135)
            }
        };
        painter.text(
            undo.center(),
            Align2::CENTER_CENTER,
            "退回一个音",
            theme::ui(10.2),
            edit_color(undo_response.hovered()),
        );
        painter.text(
            clear.center(),
            Align2::CENTER_CENTER,
            "清空",
            theme::ui(10.2),
            edit_color(clear_response.hovered()),
        );
        if can_edit && undo_response.clicked() {
            actions.push(Action::Undo);
        }
        if can_edit && clear_response.clicked() {
            actions.push(Action::Clear);
        }
        let _ = undo_response.on_hover_text("退回一个音 · Backspace");
        let _ = clear_response.on_hover_text("清空谱例 · Delete");

        if self.piano_open {
            painter.line_segment(
                [
                    pos2(console.left() + 16.0, main.bottom() + 1.0),
                    pos2(console.right() - 16.0, main.bottom() + 1.0),
                ],
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(244, 225, 200, 22)),
            );
        }
    }

    // ————————————————————————— Piano drawer —————————————————————————

    fn paint_piano(
        &self,
        ui: &mut Ui,
        painter: &Painter,
        layout: &Layout,
        actions: &mut Vec<Action>,
    ) {
        if !self.piano_open {
            return;
        }
        let main_bottom = layout.main.bottom();
        let console = layout.console;
        let pointer = ui.input(|input| input.pointer.hover_pos());
        let clicked = ui.input(|input| input.pointer.primary_clicked());
        let can_tap = !self.playing && self.sequence.notes.len() < MAX_NOTES;

        let full_caption = if self.playing {
            format!(
                "正在播放，琴键暂收 · 收住涟漪后可继续点音 · {} / {MAX_NOTES}",
                self.sequence.notes.len()
            )
        } else if self.sequence.notes.len() >= MAX_NOTES {
            format!("已写满 {MAX_NOTES} 个音 · 退回一个音或清空后可续写")
        } else {
            format!(
                "轻点琴键，落一个音 · {} / {MAX_NOTES}",
                self.sequence.notes.len()
            )
        };
        painter.text(
            pos2(console.left() + 17.0, main_bottom + 6.0),
            Align2::LEFT_TOP,
            full_caption,
            theme::ui(10.0),
            Color32::from_rgb(169, 141, 126),
        );

        let left = console.left() + 14.0;
        let right = console.right() - 14.0;
        let top = main_bottom + 25.0;
        let bottom = console.bottom() - 11.0;
        let height = (bottom - top).max(46.0);
        let step = (right - left) / WHITE_MIDI.len() as f32;
        let white_width = (step - 2.0).max(18.0);
        let radius = 3.5;

        let white_rect = |index: usize| {
            let x = left + index as f32 * step;
            Rect::from_min_max(pos2(x, top), pos2(x + white_width, bottom))
        };
        let black_rect = |midi: u8| {
            let anchor = WHITE_MIDI
                .iter()
                .position(|white| *white == midi.saturating_sub(1))
                .unwrap_or(0);
            let center_x = left + (anchor + 1) as f32 * step - 1.0;
            let bw = step * 0.62;
            let bh = height * 0.63;
            Rect::from_min_max(
                pos2(center_x - bw * 0.5, top),
                pos2(center_x + bw * 0.5, top + bh),
            )
        };
        let mut hover_midi: Option<u8> = None;
        if let Some(pos) = pointer {
            for &midi in &BLACK_MIDI {
                if black_rect(midi).contains(pos) {
                    hover_midi = Some(midi);
                    break;
                }
            }
            if hover_midi.is_none() {
                for (index, &midi) in WHITE_MIDI.iter().enumerate() {
                    if white_rect(index).contains(pos) {
                        hover_midi = Some(midi);
                        break;
                    }
                }
            }
        }
        if hover_midi.is_some() && can_tap {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        for (index, &midi) in WHITE_MIDI.iter().enumerate() {
            let rect = white_rect(index);
            let hovered = can_tap && hover_midi == Some(midi);
            let fill = if !can_tap {
                Color32::from_rgb(91, 78, 67)
            } else if hovered {
                Color32::from_rgb(249, 238, 216)
            } else {
                Color32::from_rgb(232, 218, 193)
            };
            painter.rect_filled(rect, CornerRadius::same(radius as u8), fill);
            if can_tap {
                // A narrow shaded foot makes the key read as a real key.
                let foot = Rect::from_min_max(
                    pos2(rect.left() + 1.5, rect.bottom() - 8.0),
                    pos2(rect.right() - 1.5, rect.bottom() - 1.0),
                );
                painter.rect_filled(
                    foot,
                    CornerRadius::same(2),
                    Color32::from_rgba_unmultiplied(150, 118, 88, 35),
                );
                painter.rect_stroke(
                    rect,
                    CornerRadius::same(radius as u8),
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(126, 94, 66, 70)),
                    StrokeKind::Inside,
                );
            }
            let text_color = if can_tap {
                Color32::from_rgb(114, 80, 60)
            } else {
                Color32::from_rgb(139, 119, 101)
            };
            painter.text(
                pos2(rect.center().x, rect.bottom() - 11.5),
                Align2::CENTER_BOTTOM,
                note_name(midi),
                theme::ui(8.8),
                text_color,
            );
        }
        for &midi in &BLACK_MIDI {
            let rect = black_rect(midi);
            let hovered = can_tap && hover_midi == Some(midi);
            let fill = if !can_tap {
                Color32::from_rgb(43, 33, 29)
            } else if hovered {
                Color32::from_rgb(102, 64, 47)
            } else {
                Color32::from_rgb(50, 31, 32)
            };
            painter.rect_filled(rect, CornerRadius::same(2), fill);
            painter.rect_stroke(
                rect,
                CornerRadius::same(2),
                Stroke::new(
                    1.0,
                    if hovered {
                        Color32::from_rgba_unmultiplied(233, 180, 129, 195)
                    } else {
                        Color32::from_rgba_unmultiplied(244, 225, 200, 35)
                    },
                ),
                StrokeKind::Inside,
            );
            painter.line_segment(
                [
                    pos2(rect.left() + 2.5, rect.top() + 1.5),
                    pos2(rect.right() - 2.5, rect.top() + 1.5),
                ],
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(244, 225, 200, 28)),
            );
        }

        if clicked && can_tap && pointer.is_some_and(|pos| pos.y >= top && pos.y <= bottom) {
            if let Some(midi) = hover_midi {
                actions.push(Action::Tap(midi));
            }
        }
    }

    fn paint_audio_notice(&self, painter: &Painter, layout: &Layout) {
        let Some(error) = &self.audio_error else {
            return;
        };
        let band = Rect::from_min_max(
            pos2(layout.console.left() + 16.0, layout.console.top() - 25.0),
            pos2(layout.console.right() - 16.0, layout.console.top() - 3.0),
        );
        painter.rect_filled(
            band,
            CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(46, 26, 22, 236),
        );
        painter.rect_stroke(
            band,
            CornerRadius::same(8),
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(211, 146, 112, 78)),
            StrokeKind::Inside,
        );
        let text = format!(
            "声音输出没有打开 · 涟漪仍可观看和操作 · {}",
            error.replace('\n', " ")
        );
        let shown = truncate_for_width(painter, &text, theme::ui(10.0), band.width() - 22.0);
        painter.text(
            band.center(),
            Align2::CENTER_CENTER,
            shown,
            theme::ui(10.0),
            Color32::from_rgb(204, 158, 128),
        );
    }

    fn paint_keyboard(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        if self.keyboard_suspended || ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let pressed = |key: Key| {
            ui.input(|input| {
                input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key {
                            key: event_key,
                            pressed: true,
                            repeat: false,
                            ..
                        } if *event_key == key
                    )
                })
            })
        };
        if pressed(Key::P) {
            actions.push(Action::TogglePiano);
        }
        if pressed(Key::Space) && !self.sequence.notes.is_empty() {
            actions.push(Action::TogglePlay);
        }
        if pressed(Key::Backspace) && !self.sequence.notes.is_empty() {
            actions.push(Action::Undo);
        }
        if pressed(Key::Delete) && !self.sequence.notes.is_empty() {
            actions.push(Action::Clear);
        }
        for (key, index) in [(Key::Num1, 0), (Key::Num2, 1), (Key::Num3, 2)] {
            if pressed(key) {
                actions.push(Action::Select(index));
            }
        }
    }

    /// Isolated screenshots and state traces enter through the same actions as
    /// the pointer.  Compiled out of release builds.
    #[cfg(debug_assertions)]
    pub fn debug_probe(&mut self, spec: &str) {
        let preset_index = |name: &str| match name.trim() {
            "spring" | "山泉" => Some(0),
            "twinkle" | "小星星" => Some(1),
            "echo" | "回声" => Some(2),
            _ => None,
        };
        for part in spec.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let (command, argument) = part.split_once(':').unwrap_or((part, ""));
            match command.trim() {
                "piano" => self.piano_open = true,
                "close_piano" => self.piano_open = false,
                "play" => {
                    if let Some(index) = preset_index(argument) {
                        self.select_preset(index);
                        self.start_playback();
                    }
                }
                "select" => {
                    if let Some(index) = preset_index(argument) {
                        self.select_preset(index);
                    }
                }
                "tap" => {
                    self.piano_open = true;
                    for midi in argument
                        .split(',')
                        .filter_map(|value| value.trim().parse::<u8>().ok())
                    {
                        self.tap_key(midi);
                    }
                }
                "undo" => self.undo_note(),
                "clear" => self.clear_sequence(),
                "stop" => self.stop_manually(),
                "idle" => {}
                other => eprintln!("[ripple-probe] unknown step: {other}"),
            }
        }
    }

    #[cfg(debug_assertions)]
    pub fn debug_summary(&self) -> String {
        format!(
            "screen=ripples playing={} completed={} notes={} preset={:?} name={} piano_open={} events={} current={:?} inspector={:?} midi={} voices={} audio_error={}",
            self.playing,
            self.completed,
            self.sequence.notes.len(),
            self.sequence.preset,
            self.sequence.name,
            self.piano_open,
            self.events.len(),
            self.current_index,
            self.inspector.mode,
            self.inspector.midi,
            self.audio.active_voice_count(),
            self.audio_error.as_deref().unwrap_or("none"),
        )
    }
}

impl Default for RippleUi {
    fn default() -> Self {
        Self::new()
    }
}

fn truncate_for_width(painter: &Painter, text: &str, font: FontId, max_width: f32) -> String {
    if max_width <= 0.0 {
        return String::new();
    }
    if painter
        .layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
        .size()
        .x
        <= max_width
    {
        return text.to_owned();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while chars.len() > 1 {
        chars.pop();
        let candidate: String = chars.iter().collect::<String>() + "…";
        if painter
            .layout_no_wrap(candidate.clone(), font.clone(), Color32::WHITE)
            .size()
            .x
            <= max_width
        {
            return candidate;
        }
    }
    "…".to_owned()
}

/// The paper leaf texture: four warm corner colours, a soft top-left light,
/// a faintly toasted bottom-right and deterministic paper grain.
fn paper_image() -> egui::ColorImage {
    let width = 384usize;
    let height = 208usize;
    let mut pixels = Vec::with_capacity(width * height);
    let tl = [250.0, 240.0, 220.0];
    let tr = [243.0, 229.0, 205.0];
    let bl = [235.0, 217.0, 187.0];
    let br = [218.0, 190.0, 151.0];
    let mix = |a: [f32; 3], b: [f32; 3], t: f32| {
        [
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
        ]
    };
    for y in 0..height {
        let v = y as f32 / (height - 1) as f32;
        for x in 0..width {
            let u = x as f32 / (width - 1) as f32;
            let top = mix(tl, tr, u);
            let bottom = mix(bl, br, u);
            let mut color = mix(top, bottom, v);
            let light =
                ((1.0 - u).powf(1.5) * (1.0 - v).powf(1.25)) * 0.16 + (1.0 - v).powf(2.0) * 0.035;
            color = mix(color, [255.0, 249.0, 236.0], light.min(0.20));
            let sunset = u.powf(1.5) * v.powf(1.4) * 0.12;
            color = mix(color, [166.0, 112.0, 72.0], sunset);
            let grain = pseudo_noise(x as i32, y as i32) - 0.5;
            let fibre = ((x as f32 * 0.065 + y as f32 * 0.032).sin()
                + (x as f32 * 0.023 - y as f32 * 0.058).cos())
                * 0.55;
            let delta = grain * 5.0 + fibre * 0.65;
            pixels.push(Color32::from_rgb(
                (color[0] + delta).clamp(0.0, 255.0) as u8,
                (color[1] + delta).clamp(0.0, 255.0) as u8,
                (color[2] + delta * 0.85).clamp(0.0, 255.0) as u8,
            ));
        }
    }
    egui::ColorImage::new([width, height], pixels)
}

fn pseudo_noise(x: i32, y: i32) -> f32 {
    let mut h = (x as u32)
        .wrapping_mul(374761393)
        .wrapping_add((y as u32).wrapping_mul(668265263));
    h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    h ^= h >> 16;
    (h as f32) / (u32::MAX as f32)
}

pub(crate) fn warp_layer(
    ctx: &egui::Context,
    layer: egui::LayerId,
    start: egui::layers::ShapeIdx,
    center: Pos2,
    motion: Motion,
) {
    let Some(shapes) = ctx.graphics(|graphics| {
        graphics.get(layer).map(|list| {
            list.all_entries()
                .skip(start.0)
                .cloned()
                .collect::<Vec<_>>()
        })
    }) else {
        return;
    };
    if shapes.is_empty() {
        return;
    }
    let end = start.0 + shapes.len();
    ctx.graphics_mut(|graphics| {
        if let Some(list) = graphics.get_mut(layer) {
            for index in start.0..end {
                list.reset_shape(egui::layers::ShapeIdx(index));
            }
        }
    });
    let tessellated = ctx.tessellate(shapes, ctx.pixels_per_point());
    let mut warped = Vec::new();
    for primitive in tessellated {
        if let Primitive::Mesh(mut mesh) = primitive.primitive {
            warp_mesh(&mut mesh, center, motion);
            warped.push((primitive.clip_rect, Shape::mesh(Arc::new(mesh))));
        }
    }
    ctx.graphics_mut(|graphics| {
        let list = graphics.entry(layer);
        for (clip_rect, shape) in warped {
            list.add(clip_rect, shape);
        }
    });
}

fn warp_mesh(mesh: &mut Mesh, center: Pos2, motion: Motion) {
    let ty = motion.tilt_y_deg.to_radians();
    let tx = motion.tilt_x_deg.to_radians();
    let (sin_y, cos_y) = ty.sin_cos();
    let (sin_x, cos_x) = tx.sin_cos();
    for vertex in &mut mesh.vertices {
        let x = vertex.pos.x - center.x;
        let y = vertex.pos.y - center.y;
        // The same order as the CSS transform:
        // perspective(1500px) translateZ(depth) rotateX(tiltX) rotateY(tiltY)
        let x1 = x * cos_y;
        let z1 = -x * sin_y;
        let y2 = y * cos_x - z1 * sin_x;
        let z2 = y * sin_x + z1 * cos_x;
        let z3 = z2 + motion.depth_px;
        let denom = (PERSPECTIVE_PX - z3).max(1.0);
        let scale = PERSPECTIVE_PX / denom;
        vertex.pos = pos2(center.x + x1 * scale, center.y + y2 * scale);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ripple::{
        depth_for_note_at_age, envelope_for_age, MAX_MIDI, MAX_TILT_DEG, MELODIES, MIN_MIDI,
    };

    #[test]
    fn highest_note_is_where_the_prototype_peaks() {
        for melody in MELODIES {
            let sequence = Sequence::preset(
                MELODIES
                    .iter()
                    .position(|item| item.id == melody.id)
                    .unwrap(),
            );
            let inspector = Inspector::standard(&sequence);
            let top = *sequence.notes.iter().max().unwrap();
            let highest = sequence
                .notes
                .iter()
                .enumerate()
                .find(|(_, midi)| **midi == top)
                .unwrap();
            assert_eq!(inspector.mode, InspMode::Default);
            assert_eq!(inspector.index, highest.0);
            assert_eq!(inspector.midi, *highest.1);
        }
    }

    #[test]
    fn empty_sequence_has_no_fake_note() {
        let sequence = Sequence::empty();
        let inspector = Inspector::standard(&sequence);
        assert_eq!(inspector.mode, InspMode::Empty);
        assert_eq!(inspector.midi, 0);
        assert_eq!(inspector.hz, 0.0);
    }

    #[test]
    fn keys_cover_the_advertised_piano_span() {
        let all: Vec<u8> = WHITE_MIDI
            .iter()
            .chain(BLACK_MIDI.iter())
            .copied()
            .collect();
        assert_eq!(all.len(), 25);
        for midi in MIN_MIDI..=MAX_MIDI {
            assert!(all.contains(&midi), "missing piano key {midi}");
        }
    }

    #[test]
    fn idle_ripples_are_a_function_of_the_explicit_phase() {
        let now = Instant::now();
        let (a, _) = waves_and_motion(now, &[], None, 0.0);
        let (b, _) = waves_and_motion(now, &[], None, 1.4);
        assert_eq!(a.len(), 1);
        assert_eq!(b.len(), 1);
        assert!((a[0].strength - b[0].strength).abs() > 0.0001);
    }

    #[test]
    fn manual_stop_holds_its_old_events_for_the_fade_then_clears_them() {
        let mut ui = RippleUi::new();
        let now = Instant::now();
        ui.events.push(RippleEvent {
            midi: 72,
            hz: midi_to_hz(72.0),
            launched_at: now,
            duration_sec: None,
            index: 0,
            kind: EventKind::Key,
        });
        ui.playing = true;
        ui.play_ends_at = Some(now + Duration::from_secs(60));
        ui.stop_manually();
        assert!(!ui.playing);
        assert!(ui.damp.is_some());
        assert_eq!(ui.events.len(), 1);
        ui.tick(now + Duration::from_secs_f32(MANUAL_FADE_SEC + 0.01));
        assert!(ui.damp.is_none());
        assert!(ui.events.is_empty());
    }

    #[test]
    fn the_active_note_follows_the_launch_schedule_and_finish_restores_peak() {
        let mut ui = RippleUi::new();
        let now = Instant::now();
        ui.events = vec![
            RippleEvent {
                midi: 60,
                hz: midi_to_hz(60.0),
                launched_at: now + Duration::from_millis(100),
                duration_sec: Some(0.5),
                index: 0,
                kind: EventKind::Melody,
            },
            RippleEvent {
                midi: 67,
                hz: midi_to_hz(67.0),
                launched_at: now + Duration::from_millis(600),
                duration_sec: Some(0.5),
                index: 1,
                kind: EventKind::Melody,
            },
        ];
        ui.playing = true;
        ui.play_ends_at = Some(now + Duration::from_millis(1000));
        ui.current_index = None;
        ui.inspector = Inspector::standard(&ui.sequence);
        ui.tick(now + Duration::from_millis(200));
        assert_eq!(ui.current_index, Some(0));
        assert_eq!(ui.inspector.mode, InspMode::NowPlaying);
        assert_eq!(ui.inspector.midi, 60);
        ui.tick(now + Duration::from_millis(700));
        assert_eq!(ui.current_index, Some(1));
        assert_eq!(ui.inspector.midi, 67);
        ui.tick(now + Duration::from_millis(1100));
        assert!(!ui.playing);
        assert!(ui.completed);
        assert!(ui.current_index.is_none());
        assert_eq!(ui.inspector.mode, InspMode::Default);
    }

    #[test]
    fn finished_waves_are_retired_so_the_page_can_return_to_a_quiet_clock() {
        let mut ui = RippleUi::new();
        let now = Instant::now();
        ui.events.push(RippleEvent {
            midi: 69,
            hz: midi_to_hz(69.0),
            launched_at: now,
            duration_sec: None,
            index: 0,
            kind: EventKind::Key,
        });
        ui.tick(now + Duration::from_secs_f32(LIFETIME_SEC - 0.05));
        assert_eq!(ui.events.len(), 1, "a wave stays until its ink has faded");
        ui.tick(now + Duration::from_secs_f32(LIFETIME_SEC + 0.01));
        assert!(
            ui.events.is_empty(),
            "expired waves must not pin a 60 fps repaint"
        );
    }

    #[test]
    fn leaving_the_room_stops_sound_and_waves_but_keeps_the_written_phrase() {
        let mut ui = RippleUi::new();
        ui.piano_open = true;
        ui.clear_sequence();
        ui.sequence.append(64);
        ui.sequence.append(67);
        ui.completed = true;
        ui.events.push(RippleEvent {
            midi: 64,
            hz: midi_to_hz(64.0),
            launched_at: Instant::now(),
            duration_sec: None,
            index: 0,
            kind: EventKind::Key,
        });
        ui.on_leave();
        assert!(!ui.playing);
        assert!(ui.events.is_empty());
        assert!(ui.damp.is_none());
        assert!(ui.piano_open);
        assert_eq!(ui.sequence.notes, vec![64, 67]);
        let (waves, _) = waves_and_motion(Instant::now(), &ui.events, ui.damp, 0.0);
        assert_eq!(waves.len(), 1);
        assert_eq!(waves[0].midi, 69, "the idle breath is the only wave left");
    }

    #[test]
    fn warp_matches_the_orders_of_magnitude_of_the_css_perspective() {
        let mut mesh = Mesh::default();
        mesh.vertices.push(egui::epaint::Vertex {
            pos: pos2(120.0, 100.0),
            uv: egui::epaint::WHITE_UV,
            color: Color32::WHITE,
        });
        let center = pos2(100.0, 100.0);
        let motion = Motion {
            depth_px: 64.0,
            tilt_x_deg: 0.0,
            tilt_y_deg: 0.0,
            perspective_scale: 1500.0 / (1500.0 - 64.0),
        };
        warp_mesh(&mut mesh, center, motion);
        let expected = center + (pos2(120.0, 100.0) - center) * (1500.0 / 1436.0);
        assert!((mesh.vertices[0].pos - expected).length() < 0.01);
        assert!(mesh.vertices[0].pos.x > 120.0);
    }

    #[test]
    fn ink_depth_and_wave_helpers_stay_within_the_engine_contract() {
        let age = 0.5_f32;
        let depth = depth_for_note_at_age(72, age);
        assert!(depth.abs() < 100.0);
        assert!(envelope_for_age(0.0) == 0.0 && envelope_for_age(10.0) == 0.0);
        let (waves, motion) = waves_and_motion(Instant::now(), &[], None, 0.0);
        assert!(waves[0].age_sec > 0.0);
        assert!((motion.perspective_scale - 1.0).abs() < 0.01);
        let _ = MAX_TILT_DEG;
    }
}
