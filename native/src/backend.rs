//! The native listening backend. Playback, scanning, downloads, checksums,
//! subtitles, preferences and deletion all live directly in this crate; the
//! UI receives change notifications through [`events::AppEvents`].

pub mod audio;
pub mod classical;
pub mod download;
pub mod events;
pub mod identity;
pub mod library;
pub mod model;
pub mod moments;
pub mod organize;
pub mod prefs;
pub mod runtime;
pub mod subtitles;

use crate::backend::classical::ClassicalProgress;
use crate::backend::model::{PlaybackView, Snapshot};
use std::sync::{Arc, Mutex};

/// Wake the native event loop when a background worker makes the visible
/// playback state change. The runtime samples the player every 80 ms even
/// while paused, so an unconditional wake-up would keep egui redrawing at
/// more than ten frames per second for an idle window.
#[derive(Clone)]
pub struct NativeEvents {
    context: eframe::egui::Context,
    last_playback: Arc<Mutex<Option<Vec<u8>>>>,
}

impl NativeEvents {
    pub fn new(context: eframe::egui::Context) -> Self {
        Self {
            context,
            last_playback: Arc::new(Mutex::new(None)),
        }
    }
}

fn playback_event_changes(last: &mut Option<Vec<u8>>, view: &PlaybackView) -> bool {
    // PlaybackView deliberately has no equality contract. Its serialized form
    // is a deterministic, exact snapshot of every field that can affect the
    // native UI, without changing the type or its public behaviour.
    let Ok(encoded) = serde_json::to_vec(view) else {
        return true;
    };
    if last.as_deref() == Some(encoded.as_slice()) {
        false
    } else {
        *last = Some(encoded);
        true
    }
}

impl events::AppEvents for NativeEvents {
    fn playback_changed(&self, view: &PlaybackView) {
        let mut last = self
            .last_playback
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if playback_event_changes(&mut last, view) {
            drop(last);
            self.context.request_repaint();
        }
    }

    fn library_changed(&self, _snapshot: Snapshot) {
        self.context.request_repaint();
    }

    fn classical_progress_changed(&self, _progress: &ClassicalProgress) {
        self.context.request_repaint();
    }
}

pub fn app_data_directory() -> std::path::PathBuf {
    if let Some(explicit) = std::env::var_os("MURAN_DATA_DIR") {
        if !explicit.is_empty() {
            return std::path::PathBuf::from(explicit);
        }
    }
    // A portable preview carries this marker beside its executable. Keep its
    // settings inside the preview folder even when it is launched directly,
    // never in the installed app's real roaming profile. The eventual
    // installed native build has no marker and keeps the normal user-data path.
    if let Ok(executable) = std::env::current_exe() {
        if let Some(folder) = executable.parent() {
            if folder.join(".muran-isolated-preview").is_file() {
                return folder.join("preview-data");
            }
        }
    }
    std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(".muran-data"))
        .join("studio.muran.listening-room")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::events::AppEvents;
    use crate::backend::model::SentenceLoopView;

    fn playback(position_ms: u64, playing: bool) -> PlaybackView {
        PlaybackView {
            phase: "playing".into(),
            work_id: Some("work".into()),
            track_id: Some("track".into()),
            title: "Track".into(),
            playing,
            position_ms,
            duration_ms: 60_000,
            volume: 0.5,
            muted: false,
            tone: "original".into(),
            breath: 0.25,
            shape_hz: 0.0,
            caption: None,
            error: None,
            audio_recovering: false,
            storage_warning: None,
            floating: false,
            window_mode: "normal".into(),
            sentence_loop: SentenceLoopView::default(),
            play_mode: "list_loop".into(),
        }
    }

    #[test]
    fn playback_events_coalesce_only_identical_views() {
        let paused = playback(1000, false);
        let mut last = None;
        assert!(
            playback_event_changes(&mut last, &paused),
            "the first sample is new"
        );
        assert!(
            !playback_event_changes(&mut last, &paused),
            "a paused duplicate must coalesce"
        );

        let mut resumed = paused.clone();
        resumed.playing = true;
        assert!(
            playback_event_changes(&mut last, &resumed),
            "resume is a new view"
        );

        let mut advanced = resumed.clone();
        advanced.position_ms += 80;
        assert!(
            playback_event_changes(&mut last, &advanced),
            "progress is a new view"
        );
        assert!(
            !playback_event_changes(&mut last, &advanced),
            "an identical sample must coalesce"
        );

        let mut cleared = advanced.clone();
        cleared.caption = Some(crate::backend::model::Caption {
            lines: vec!["next line".into()],
            start_ms: 1080,
            end_ms: 2000,
        });
        assert!(
            playback_event_changes(&mut last, &cleared),
            "a caption-only change is a new view"
        );
    }

    #[test]
    fn changed_playback_event_requests_a_native_repaint() {
        let context = eframe::egui::Context::default();
        let events = NativeEvents::new(context.clone());
        events.playback_changed(&playback(1000, false));
        assert!(context.has_requested_repaint());
    }
}
