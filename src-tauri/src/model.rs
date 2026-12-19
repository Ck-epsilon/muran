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
    pub caption: Option<Caption>,
    pub error: Option<String>,
    pub storage_warning: Option<String>,
    pub floating: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub playback: PlaybackView,
    pub library: Option<LibraryView>,
}
