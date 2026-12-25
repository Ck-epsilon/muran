//! UI-independent change notifications for the playback backend.
//!
//! The legacy Tauri shell implements this with WebView events. The native
//! shell implements it by waking its event loop; the state owners do not need
//! to know which frontend is listening.

use crate::classical::ClassicalProgress;
use crate::model::{PlaybackView, Snapshot};
use std::path::Path;

pub trait AppEvents: Clone + Send + Sync + 'static {
    fn playback_changed(&self, view: &PlaybackView);
    fn library_changed(&self, snapshot: Snapshot);
    fn classical_progress_changed(&self, progress: &ClassicalProgress);
    /// The WebView shell serves artwork through an asset protocol with an
    /// allow-list. Native consumers read the same files directly and keep the
    /// default no-op.
    fn allow_artwork_root(&self, _root: &Path) {}
}
