//! UI-independent change notifications for the playback backend.
//!
//! The native shell implements this by waking its event loop; the state
//! owners do not need to know which frontend is listening.

use crate::classical::ClassicalProgress;
use crate::model::{PlaybackView, Snapshot};

pub trait AppEvents: Clone + Send + Sync + 'static {
    fn playback_changed(&self, view: &PlaybackView);
    fn library_changed(&self, snapshot: Snapshot);
    fn classical_progress_changed(&self, progress: &ClassicalProgress);
}
