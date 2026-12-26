use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub lines: Vec<String>,
    #[serde(default)]
    pub open_ended: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackView {
    pub id: String,
    pub title: String,
    pub audio_path: String,
    pub subtitle_name: Option<String>,
    pub subtitle_status: String,
    pub subtitle_error: Option<String>,
    pub cues: Vec<Cue>,
    pub offset_ms: f64,
    pub played: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkView {
    pub id: String,
    pub title: String,
    pub directory: String,
    pub tracks: Vec<TrackView>,
    pub artworks: Vec<String>,
    pub selected_art: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryView {
    pub root: String,
    pub works: Vec<WorkView>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Caption {
    pub lines: Vec<String>,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// A local, time-anchored note. Titles, the caption and the artwork are kept
/// as they were when the moment was saved so the card still has meaning after
/// the library is moved or a subtitle is rebound.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Annotation {
    pub id: String,
    pub work_id: String,
    pub track_id: String,
    pub position_ms: f64,
    pub work_title: String,
    pub track_title: String,
    pub artwork: Option<String>,
    pub line: String,
    pub note: String,
    pub day: String,
    pub created_at_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct JournalTrack {
    pub work_id: String,
    pub track_id: String,
    pub work_title: String,
    pub track_title: String,
    /// The illustration shown while this track was heard, when there was one.
    pub artwork: Option<String>,
    pub listened_ms: u64,
    pub position_ms: f64,
}

/// One local listening day. Durations count time the audio engine was actually
/// playing, not wall-clock time since the app opened.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct JournalDay {
    pub date: String,
    pub tracks: Vec<JournalTrack>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SentenceSettings {
    pub before_ms: u32,
    pub after_ms: u32,
    pub pause_ms: u32,
    pub repeats: u32,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PreferencesView {
    pub glow_enabled: bool,
    pub glow_intensity: f32,
    pub relief_enabled: bool,
    pub relief_depth: f32,
    pub auto_organize: bool,
    pub sentence: SentenceSettings,
    /// Persistent account of old folded-path preferences that were recovered,
    /// including the items that need a fresh choice by the listener.
    pub identity_migration_notice: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SentenceLoopView {
    pub active: bool,
    pub cue_index: Option<usize>,
    /// The pass currently playing, or the pass the short pause is leading to.
    pub pass: u32,
    pub repeats: u32,
    pub waiting: bool,
    pub waiting_ms: u64,
}

impl Default for SentenceLoopView {
    fn default() -> Self {
        Self {
            active: false,
            cue_index: None,
            pass: 0,
            repeats: 0,
            waiting: false,
            waiting_ms: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackView {
    pub phase: String,
    pub work_id: Option<String>,
    pub track_id: Option<String>,
    pub title: String,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub volume: f32,
    pub muted: bool,
    pub tone: String,
    pub breath: f32,
    /// Strongest spectral peak of the processed audio in hertz, used by the
    /// room's ink shape. Zero while silent or paused; an acoustic summary, not
    /// a polyphonic transcription.
    pub shape_hz: f32,
    pub caption: Option<Caption>,
    pub error: Option<String>,
    pub audio_recovering: bool,
    pub storage_warning: Option<String>,
    pub floating: bool,
    pub window_mode: String,
    pub sentence_loop: SentenceLoopView,
    /// How the end of a track chooses what plays next. This is deliberately
    /// separate from `sentence_loop`, which repeats one subtitle cue within
    /// the current track.
    pub play_mode: String,
}

/// Playback order across the flattened library (works in catalogue order,
/// each work's tracks in their listed order). The string spelling is stored
/// in the settings file; unknown or missing values fall back to list loop,
/// which is the behaviour of releases before 1.18.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayMode {
    Sequence,
    ListLoop,
    RepeatOne,
    Shuffle,
}

impl PlayMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "sequence" => Some(Self::Sequence),
            "list_loop" => Some(Self::ListLoop),
            "repeat_one" => Some(Self::RepeatOne),
            "shuffle" => Some(Self::Shuffle),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sequence => "sequence",
            Self::ListLoop => "list_loop",
            Self::RepeatOne => "repeat_one",
            Self::Shuffle => "shuffle",
        }
    }

    /// One click on the room's mode pill moves to the next familiar order:
    /// list loop → repeat one → shuffle → straight sequence → list loop.
    pub fn next(self) -> Self {
        match self {
            Self::ListLoop => Self::RepeatOne,
            Self::RepeatOne => Self::Shuffle,
            Self::Shuffle => Self::Sequence,
            Self::Sequence => Self::ListLoop,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub playback: PlaybackView,
    pub library: Option<LibraryView>,
    pub root: Option<String>,
    pub notes: Vec<Annotation>,
    pub journal: Vec<JournalDay>,
    pub preferences: PreferencesView,
}

/// A confirmed library deletion is committed once the work is out of the
/// library. Cleanup of its app-owned tombstone can still fail afterwards;
/// keeping that outcome separate from the command error lets the UI close
/// the confirmation without claiming that every byte has left the disk.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteOutcome {
    pub snapshot: Snapshot,
    pub cleanup_warning: Option<String>,
}
