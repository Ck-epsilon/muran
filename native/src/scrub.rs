use crate::backend::model::{Caption, PlaybackView, TrackView};

/// Pointer and keyboard facts produced by one frame of the room's timeline
/// slider. The fractions are local slider values in `0..=1`; turning them into
/// absolute milliseconds and deciding whether they may become a seek belongs
/// to [`ScrubState`], not to the widget.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScrubInput {
    pub pressed: bool,
    pub pointer_down: bool,
    pub pointer_fraction: Option<f32>,
    pub pointer_commit: Option<f32>,
    pub keyboard_commit: Option<f32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrubOutcome {
    /// The local position the room should show after this input.
    pub preview_ms: Option<f64>,
    /// A pointer release or keyboard step which should call `runtime.seek`
    /// exactly once. The preview is already cleared when this is set.
    pub commit_ms: Option<f64>,
}

/// The active pointer scrub. Playback keeps running underneath it, so the
/// session remembers what normal forward progress looked like; a track,
/// duration, stop, or end-of-track wrap makes the preview stale immediately.
struct ActiveScrub {
    target_ms: f64,
    work_id: Option<String>,
    track_id: Option<String>,
    duration_ms: u64,
    last_position_ms: u64,
    was_playing: bool,
}

impl ActiveScrub {
    fn new(playback: &PlaybackView, target_ms: f64) -> Self {
        Self {
            target_ms,
            work_id: playback.work_id.clone(),
            track_id: playback.track_id.clone(),
            duration_ms: playback.duration_ms,
            last_position_ms: playback.position_ms,
            was_playing: playback.playing,
        }
    }

    fn observe(&mut self, playback: &PlaybackView) {
        self.last_position_ms = playback.position_ms;
        self.was_playing = playback.playing;
    }

    fn still_current(&self, playback: &PlaybackView) -> bool {
        if !playback_is_seekable(playback)
            || self.work_id != playback.work_id
            || self.track_id != playback.track_id
            || self.duration_ms != playback.duration_ms
        {
            return false;
        }
        // A preview which began while playing must not survive playback
        // stopping (the end of the last track, an error, or an explicit pause)
        // and later commit its old position to a newly started transport.
        if self.was_playing && !playback.playing {
            return false;
        }
        // Repeat-one and other end-of-track wraps keep the same track id and
        // duration. They are only expected here from the last second and a
        // half; a sentence-loop restart in the middle of a track is ordinary
        // playback and must not cancel the drag.
        const END_WINDOW_MS: u64 = 1_500;
        const RESTART_STEP_MS: u64 = 500;
        const BACKWARD_STEP_MS: u64 = 500;
        let was_at_end =
            self.last_position_ms >= playback.duration_ms.saturating_sub(END_WINDOW_MS);
        if was_at_end
            && playback.position_ms.saturating_add(RESTART_STEP_MS) < self.last_position_ms
        {
            return false;
        }
        // A sentence loop restarts its cue on purpose; it is still the same
        // musical passage. Other substantial backward jumps (a global seek or
        // restart while dragging) are a new transport state and must not be
        // overwritten by the old preview on release.
        if !playback.sentence_loop.active
            && playback.position_ms.saturating_add(BACKWARD_STEP_MS) < self.last_position_ms
        {
            return false;
        }
        true
    }
}

#[derive(Default)]
pub struct ScrubState {
    active: Option<ActiveScrub>,
}

impl ScrubState {
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn target_ms(&self) -> Option<f64> {
        self.active.as_ref().map(|active| active.target_ms)
    }

    pub fn cancel(&mut self) {
        self.active = None;
    }

    /// Drop the preview when playback has moved on to another track,
    /// duration, error, stop, or end-of-track restart. Normal forward progress
    /// updates the observation and keeps the local target unchanged.
    pub fn reconcile(&mut self, playback: &PlaybackView) -> bool {
        let current = self
            .active
            .as_ref()
            .is_some_and(|active| active.still_current(playback));
        if current {
            if let Some(active) = self.active.as_mut() {
                active.observe(playback);
            }
        } else {
            self.active = None;
        }
        current
    }

    fn begin_pointer(&mut self, playback: &PlaybackView, target_ms: f64) -> bool {
        if !playback_is_seekable(playback) {
            self.active = None;
            return false;
        }
        let Some(target_ms) = clamp_target(target_ms, playback.duration_ms) else {
            self.active = None;
            return false;
        };
        self.active = Some(ActiveScrub::new(playback, target_ms));
        true
    }

    fn update_pointer(&mut self, playback: &PlaybackView, target_ms: f64) -> bool {
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        if !active.still_current(playback) {
            self.active = None;
            return false;
        }
        let Some(target_ms) = clamp_target(target_ms, playback.duration_ms) else {
            self.active = None;
            return false;
        };
        active.target_ms = target_ms;
        active.observe(playback);
        true
    }

    fn release_pointer(&mut self, playback: &PlaybackView, target_ms: f64) -> Option<f64> {
        let active = self.active.take()?;
        if !active.still_current(playback) {
            return None;
        }
        clamp_target(target_ms, playback.duration_ms)
    }

    fn commit_keyboard(&mut self, playback: &PlaybackView, target_ms: f64) -> Option<f64> {
        if self.active.is_some() || !playback_is_seekable(playback) {
            return None;
        }
        clamp_target(target_ms, playback.duration_ms)
    }

    /// Apply one frame of slider facts. Intermediate pointer movement only
    /// changes `active`; a pointer release or a keyboard step clears it first
    /// and returns the one absolute target the caller may seek to.
    pub fn apply(&mut self, playback: &PlaybackView, input: ScrubInput) -> ScrubOutcome {
        if self.active.is_some() {
            self.reconcile(playback);
        }
        if input.pressed {
            if let Some(target_ms) = pointer_target(playback, input.pointer_fraction) {
                self.begin_pointer(playback, target_ms);
            }
        }
        if self.active.is_some() {
            if let Some(target_ms) = pointer_target(playback, input.pointer_fraction) {
                self.update_pointer(playback, target_ms);
            }
        }
        if let Some(target_ms) = pointer_target(playback, input.pointer_commit) {
            if let Some(commit_ms) = self.release_pointer(playback, target_ms) {
                return ScrubOutcome {
                    preview_ms: None,
                    commit_ms: Some(commit_ms),
                };
            }
        }
        if let Some(target_ms) = pointer_target(playback, input.keyboard_commit) {
            if let Some(commit_ms) = self.commit_keyboard(playback, target_ms) {
                return ScrubOutcome {
                    preview_ms: None,
                    commit_ms: Some(commit_ms),
                };
            }
        }
        // A held button whose release never arrived (focus loss, a hidden
        // root, or a malformed integration event) must not keep a preview
        // alive. A later release has no active session and cannot commit.
        if self.active.is_some() && !input.pointer_down && input.pointer_commit.is_none() {
            self.cancel();
        }
        ScrubOutcome {
            preview_ms: self.target_ms(),
            commit_ms: None,
        }
    }
}

fn playback_is_seekable(playback: &PlaybackView) -> bool {
    playback.duration_ms > 0
        && playback.track_id.is_some()
        && (playback.phase == "playing" || playback.phase == "paused")
        && playback.error.is_none()
}

fn clamp_target(target_ms: f64, duration_ms: u64) -> Option<f64> {
    target_ms
        .is_finite()
        .then(|| target_ms.clamp(0.0, duration_ms as f64))
}

fn pointer_target(playback: &PlaybackView, fraction: Option<f32>) -> Option<f64> {
    let fraction = fraction?;
    if !fraction.is_finite() {
        return None;
    }
    clamp_target(
        playback.duration_ms as f64 * fraction.clamp(0.0, 1.0) as f64,
        playback.duration_ms,
    )
}

/// The caption that belongs to the pointer's local timeline position. This is
/// deliberately the time-based cue lookup, not the active sentence-loop cue:
/// while the thumb is away from playback the room previews what the target
/// would say.
pub fn preview_caption(track: &TrackView, target_ms: f64) -> Option<Caption> {
    let cues = crate::backend::subtitles::active_cues(&track.cues, target_ms, track.offset_ms);
    if cues.is_empty() {
        return None;
    }
    let lines = cues
        .iter()
        .flat_map(|cue| cue.lines.iter().cloned())
        .collect();
    let start = cues
        .iter()
        .map(|cue| cue.start)
        .fold(f64::INFINITY, f64::min)
        .max(0.0);
    let end = cues
        .iter()
        .map(|cue| cue.end.max(cue.start + 1.0))
        .fold(f64::NEG_INFINITY, f64::max);
    Some(Caption {
        lines,
        start_ms: start as u64,
        end_ms: end as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::model::{Cue, SentenceLoopView, TrackView};
    use crate::widgets::{scrub_slider, ScrubSliderOutput};
    use eframe::egui::{
        self, Color32, Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2,
    };

    fn playback(track_id: &str, position_ms: u64, duration_ms: u64, playing: bool) -> PlaybackView {
        PlaybackView {
            phase: if playing { "playing" } else { "paused" }.into(),
            work_id: Some("work".into()),
            track_id: Some(track_id.into()),
            title: "Track".into(),
            playing,
            position_ms,
            duration_ms,
            volume: 1.0,
            muted: false,
            tone: "natural".into(),
            breath: 0.0,
            shape_hz: 0.0,
            caption: None,
            error: None,
            audio_recovering: false,
            storage_warning: None,
            floating: false,
            window_mode: "main".into(),
            sentence_loop: SentenceLoopView::default(),
            play_mode: "list_loop".into(),
        }
    }

    fn drag_input(fraction: f32) -> ScrubInput {
        ScrubInput {
            pointer_down: true,
            pointer_fraction: Some(fraction),
            ..Default::default()
        }
    }

    fn apply_record(
        state: &mut ScrubState,
        playback: &PlaybackView,
        seeks: &mut Vec<f64>,
        input: ScrubInput,
    ) -> ScrubOutcome {
        let outcome = state.apply(playback, input);
        if let Some(target) = outcome.commit_ms {
            seeks.push(target);
        }
        outcome
    }

    fn assert_target(actual: Option<f64>, expected: f64) {
        let actual = actual.expect("expected a target");
        assert!(
            (actual - expected).abs() < 0.01,
            "expected {expected} ms, got {actual} ms"
        );
    }

    #[test]
    fn pointer_preview_does_not_commit_until_release_and_uses_the_final_value() {
        let mut state = ScrubState::default();
        let mut playback = playback("a", 10_000, 60_000, true);
        let mut seeks = Vec::new();

        let outcome = apply_record(
            &mut state,
            &playback,
            &mut seeks,
            ScrubInput {
                pressed: true,
                ..drag_input(0.10)
            },
        );
        assert_target(outcome.preview_ms, 6_000.0);
        assert!(seeks.is_empty());

        playback.position_ms += 80;
        let outcome = apply_record(&mut state, &playback, &mut seeks, drag_input(0.25));
        assert_target(outcome.preview_ms, 15_000.0);
        assert!(seeks.is_empty());

        playback.position_ms += 80;
        let outcome = apply_record(&mut state, &playback, &mut seeks, drag_input(0.80));
        assert_target(outcome.preview_ms, 48_000.0);
        assert!(seeks.is_empty(), "movement alone must never seek");

        // Playback kept moving underneath the preview; its forward progress
        // must not clear or move the local target.
        playback.position_ms += 80;
        let outcome = apply_record(&mut state, &playback, &mut seeks, drag_input(0.80));
        assert_target(outcome.preview_ms, 48_000.0);

        let outcome = apply_record(
            &mut state,
            &playback,
            &mut seeks,
            ScrubInput {
                pointer_commit: Some(0.80),
                ..Default::default()
            },
        );
        assert_target(outcome.commit_ms, 48_000.0);
        assert_eq!(outcome.preview_ms, None);
        assert_eq!(seeks.len(), 1);
        assert_target(seeks.first().copied(), 48_000.0);
        assert!(!state.is_active());

        let outcome = apply_record(&mut state, &playback, &mut seeks, ScrubInput::default());
        assert_eq!(outcome.commit_ms, None);
        assert_eq!(seeks.len(), 1, "the release must be the only seek");
    }

    #[test]
    fn cancellation_discards_the_pointer_and_its_eventual_release() {
        let mut state = ScrubState::default();
        let playback = playback("a", 10_000, 60_000, true);
        let _ = state.apply(
            &playback,
            ScrubInput {
                pressed: true,
                ..drag_input(0.2)
            },
        );
        state.cancel();

        let moved = state.apply(&playback, drag_input(0.9));
        assert_eq!(moved, ScrubOutcome::default());
        assert!(!state.is_active());

        let released = state.apply(
            &playback,
            ScrubInput {
                pointer_commit: Some(0.9),
                ..Default::default()
            },
        );
        assert_eq!(released.commit_ms, None);
        assert_eq!(released.preview_ms, None);
        assert!(!state.is_active());
    }

    #[test]
    fn lost_release_cancels_a_held_pointer() {
        let mut state = ScrubState::default();
        let playback = playback("a", 10_000, 60_000, true);
        let _ = state.apply(
            &playback,
            ScrubInput {
                pressed: true,
                ..drag_input(0.2)
            },
        );
        let lost = state.apply(&playback, ScrubInput::default());
        assert_eq!(lost, ScrubOutcome::default());
        assert!(!state.is_active());
        let late_release = state.apply(
            &playback,
            ScrubInput {
                pointer_commit: Some(0.2),
                ..Default::default()
            },
        );
        assert_eq!(late_release.commit_ms, None);
    }

    #[test]
    fn track_and_duration_changes_invalidate_the_preview_without_a_stale_seek() {
        for change in ["track", "duration"] {
            let mut state = ScrubState::default();
            let mut playback = playback("a", 10_000, 60_000, true);
            let _ = state.apply(
                &playback,
                ScrubInput {
                    pressed: true,
                    ..drag_input(0.5)
                },
            );
            assert!(state.is_active());
            if change == "track" {
                playback.track_id = Some("b".into());
            } else {
                playback.duration_ms = 61_000;
            }
            assert!(!state.reconcile(&playback));
            assert!(!state.is_active());

            let moved = state.apply(&playback, drag_input(0.3));
            assert_eq!(moved.preview_ms, None);
            let released = state.apply(
                &playback,
                ScrubInput {
                    pointer_commit: Some(0.3),
                    ..Default::default()
                },
            );
            assert_eq!(
                released.commit_ms, None,
                "{change} must not seek old target"
            );
            assert!(!state.is_active());
        }
    }

    #[test]
    fn natural_end_and_repeat_one_restart_invalidate_the_pointer_preview() {
        let stopped = {
            let mut state = ScrubState::default();
            let mut playback = playback("a", 59_000, 60_000, true);
            let _ = state.apply(
                &playback,
                ScrubInput {
                    pressed: true,
                    ..drag_input(0.1)
                },
            );
            playback.position_ms = 60_000;
            playback.playing = false;
            playback.phase = "paused".into();
            assert!(!state.reconcile(&playback));
            state
                .apply(
                    &playback,
                    ScrubInput {
                        pointer_commit: Some(0.1),
                        ..Default::default()
                    },
                )
                .commit_ms
        };
        assert_eq!(stopped, None);

        let repeated = {
            let mut state = ScrubState::default();
            let mut playback = playback("a", 59_000, 60_000, true);
            let _ = state.apply(
                &playback,
                ScrubInput {
                    pressed: true,
                    ..drag_input(0.2)
                },
            );
            playback.position_ms = 0;
            assert!(!state.reconcile(&playback));
            state
                .apply(
                    &playback,
                    ScrubInput {
                        pointer_commit: Some(0.2),
                        ..Default::default()
                    },
                )
                .commit_ms
        };
        assert_eq!(repeated, None);
    }

    #[test]
    fn sentence_loop_backward_restart_keeps_the_preview_but_other_jumps_cancel_it() {
        let mut state = ScrubState::default();
        let mut looping = playback("a", 10_000, 60_000, true);
        looping.sentence_loop.active = true;
        looping.sentence_loop.cue_index = Some(2);
        let _ = state.apply(
            &looping,
            ScrubInput {
                pressed: true,
                ..drag_input(0.5)
            },
        );
        looping.position_ms = 9_000;
        assert!(state.reconcile(&looping));
        assert_target(state.target_ms(), 30_000.0);
        assert!(state.apply(&looping, drag_input(0.5)).preview_ms.is_some());

        let mut normal = playback("a", 10_000, 60_000, true);
        let mut other = ScrubState::default();
        let _ = other.apply(
            &normal,
            ScrubInput {
                pressed: true,
                ..drag_input(0.5)
            },
        );
        normal.position_ms = 0;
        assert!(!other.reconcile(&normal));
        assert!(!other.is_active());
        let released = other.apply(
            &normal,
            ScrubInput {
                pointer_commit: Some(0.5),
                ..Default::default()
            },
        );
        assert_eq!(released.commit_ms, None);
    }

    #[test]
    fn keyboard_commits_once_and_is_not_accepted_during_a_pointer_drag() {
        let mut state = ScrubState::default();
        let playback = playback("a", 10_000, 60_000, true);
        let outcome = state.apply(
            &playback,
            ScrubInput {
                keyboard_commit: Some(0.525),
                ..Default::default()
            },
        );
        assert_target(outcome.commit_ms, 31_500.0);
        assert_eq!(outcome.preview_ms, None);
        assert!(!state.is_active());

        let _ = state.apply(
            &playback,
            ScrubInput {
                pressed: true,
                ..drag_input(0.2)
            },
        );
        let while_dragging = state.apply(
            &playback,
            ScrubInput {
                pointer_down: true,
                pointer_fraction: Some(0.2),
                keyboard_commit: Some(0.9),
                ..Default::default()
            },
        );
        assert_eq!(while_dragging.commit_ms, None);
        assert_target(state.target_ms(), 12_000.0);

        let mut no_duration = playback.clone();
        no_duration.duration_ms = 0;
        let mut idle = ScrubState::default();
        assert_eq!(
            idle.apply(
                &no_duration,
                ScrubInput {
                    keyboard_commit: Some(0.5),
                    ..Default::default()
                },
            )
            .commit_ms,
            None
        );
    }

    #[test]
    fn preview_caption_uses_the_target_time_and_track_offset() {
        let track = TrackView {
            id: "t".into(),
            title: "Track".into(),
            audio_path: "track.flac".into(),
            subtitle_name: Some("track.srt".into()),
            subtitle_status: "ready".into(),
            subtitle_error: None,
            cues: vec![
                Cue {
                    start: 1_000.0,
                    end: 2_000.0,
                    lines: vec!["first".into()],
                    open_ended: false,
                },
                Cue {
                    start: 2_000.0,
                    end: 3_000.0,
                    lines: vec!["second".into()],
                    open_ended: false,
                },
            ],
            offset_ms: 500.0,
            played: false,
        };
        assert_eq!(
            preview_caption(&track, 1_750.0).map(|caption| caption.lines),
            Some(vec!["first".to_string()])
        );
        assert_eq!(
            preview_caption(&track, 2_750.0).map(|caption| caption.lines),
            Some(vec!["second".to_string()])
        );
        assert_eq!(preview_caption(&track, 3_500.0).map(|c| c.lines), None);
    }

    /// A tiny headless egui harness which uses the real slider widget and the
    /// same `ScrubState::apply` the room calls. Only `runtime.seek` is replaced
    /// by recording its argument, so the assertions are about call timing and
    /// count, not about an approximate animation.
    struct Harness {
        ctx: Context,
        state: ScrubState,
        playback: PlaybackView,
        seeks: Vec<f64>,
        time: f64,
        rect: Rect,
        last_id: Option<egui::Id>,
    }

    impl Harness {
        fn new() -> Self {
            let ctx = Context::default();
            let rect = Rect::from_min_size(Pos2::new(20.0, 80.0), Vec2::new(200.0, 24.0));
            let mut harness = Self {
                ctx,
                state: ScrubState::default(),
                playback: playback("a", 10_000, 60_000, true),
                seeks: Vec::new(),
                time: 0.0,
                rect,
                last_id: None,
            };
            harness.frame(Vec::new());
            harness
        }

        fn x(&self, fraction: f32) -> Pos2 {
            Pos2::new(
                self.rect.left() + self.rect.width() * fraction,
                self.rect.center().y,
            )
        }

        fn frame(&mut self, events: Vec<Event>) -> ScrubOutcome {
            self.time += 0.05;
            let mut input = RawInput::default();
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0)));
            input.time = Some(self.time);
            input.events = events;
            let mut outcome = ScrubOutcome::default();
            let state = &mut self.state;
            let playback = &self.playback;
            let rect = self.rect;
            let last_id = &mut self.last_id;
            let output = self.ctx.run_ui(input, |ui| {
                let value = state
                    .target_ms()
                    .map(|target| (target / playback.duration_ms.max(1) as f64) as f32)
                    .unwrap_or(
                        (playback.position_ms as f64 / playback.duration_ms.max(1) as f64) as f32,
                    );
                let slider: ScrubSliderOutput = scrub_slider(
                    ui,
                    rect,
                    "scrub-test",
                    value,
                    0.0,
                    1.0,
                    playback.duration_ms > 0,
                    Color32::WHITE,
                );
                *last_id = Some(slider.response.id);
                outcome = state.apply(playback, slider.input);
            });
            output.drop_without_applying_deltas();
            if let Some(target) = outcome.commit_ms {
                self.seeks.push(target);
                self.playback.position_ms = target.round() as u64;
            }
            outcome
        }

        fn advance_playback(&mut self) {
            if self.playback.playing {
                self.playback.position_ms = self
                    .playback
                    .position_ms
                    .saturating_add(80)
                    .min(self.playback.duration_ms);
            }
        }

        fn pointer_button(&self, fraction: f32, pressed: bool) -> Event {
            Event::PointerButton {
                pos: self.x(fraction),
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }
        }
    }

    #[test]
    fn headless_drag_seeks_once_on_release_with_the_pointer_final_value() {
        let mut h = Harness::new();
        h.frame(vec![
            Event::PointerMoved(h.x(0.1)),
            h.pointer_button(0.1, true),
        ]);
        assert_target(h.state.target_ms(), 6_000.0);
        assert!(h.seeks.is_empty(), "press only previews");

        for fraction in [0.2_f32, 0.35, 0.5, 0.62, 0.8] {
            h.advance_playback();
            let outcome = h.frame(vec![Event::PointerMoved(h.x(fraction))]);
            assert_target(outcome.preview_ms, fraction as f64 * 60_000.0);
            assert!(h.seeks.is_empty(), "{fraction} is still only a preview");
            assert_target(h.state.target_ms(), fraction as f64 * 60_000.0);
        }

        h.advance_playback();
        let release = h.frame(vec![h.pointer_button(0.8, false)]);
        assert_target(release.commit_ms, 48_000.0);
        assert_eq!(h.seeks.len(), 1);
        assert_target(h.seeks.first().copied(), 48_000.0);
        assert!(!h.state.is_active());
        h.frame(Vec::new());
        assert_eq!(h.seeks.len(), 1, "no repeat seek after the release");
    }

    #[test]
    fn headless_click_seeks_once_at_the_clicked_position() {
        let mut h = Harness::new();
        h.frame(vec![
            Event::PointerMoved(h.x(0.7)),
            h.pointer_button(0.7, true),
        ]);
        assert!(h.seeks.is_empty());
        assert_target(h.state.target_ms(), 42_000.0);
        let release = h.frame(vec![h.pointer_button(0.7, false)]);
        assert_target(release.commit_ms, 42_000.0);
        assert_eq!(h.seeks.len(), 1);
        assert_target(h.seeks.first().copied(), 42_000.0);
    }

    #[test]
    fn headless_press_and_release_in_one_frame_still_commit_once() {
        let mut h = Harness::new();
        let outcome = h.frame(vec![
            Event::PointerMoved(h.x(0.6)),
            h.pointer_button(0.6, true),
            h.pointer_button(0.6, false),
        ]);
        assert_target(outcome.commit_ms, 36_000.0);
        assert_eq!(h.seeks.len(), 1);
        assert_target(h.seeks.first().copied(), 36_000.0);
        h.frame(Vec::new());
        assert_eq!(h.seeks.len(), 1);
    }

    #[test]
    fn headless_focused_slider_keyboard_steps_commit_once_each() {
        let mut h = Harness::new();
        h.playback.position_ms = 30_000;
        let id = h.last_id.expect("slider id");
        h.ctx.memory_mut(|memory| memory.request_focus(id));
        h.frame(Vec::new());
        assert!(h.ctx.memory(|memory| memory.has_focus(id)));
        assert!(h.seeks.is_empty());

        for (key, expected) in [
            (Key::ArrowRight, 31_500.0),
            (Key::ArrowLeft, 30_000.0),
            (Key::ArrowUp, 31_500.0),
            (Key::ArrowDown, 30_000.0),
        ] {
            let pressed = h.frame(vec![Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
            assert_target(pressed.commit_ms, expected);
            assert_target(h.seeks.last().copied(), expected);
            let before = h.seeks.len();
            let released = h.frame(vec![Event::Key {
                key,
                physical_key: Some(key),
                pressed: false,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
            assert_eq!(
                released.commit_ms, None,
                "{key:?} release is not another seek"
            );
            assert_eq!(h.seeks.len(), before);
        }
    }
}
