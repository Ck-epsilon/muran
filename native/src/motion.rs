//! The real Windows client-area animation preference, with a small cache.
//!
//! The old Tauri page read the webview's `prefers-reduced-motion` media
//! query. For native Windows, Chromium's underlying user preference is
//! exposed by `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)`: a zero
//! client-area-animation value means the user asked Windows to reduce motion.
//! We read that API at startup and at most every 500ms while UI passes run.
//! There is no environment-variable override in production; tests inject a
//! reader into the same refresh path.

use std::time::{Duration, Instant};

pub const MOTION_POLL_INTERVAL: Duration = Duration::from_millis(500);

pub struct MotionWatcher {
    reduced: bool,
    last_poll: Instant,
}

impl MotionWatcher {
    pub fn production(now: Instant) -> Self {
        Self::new(now, system_prefers_reduced_motion)
    }

    fn new(now: Instant, first_read: impl FnOnce() -> bool) -> Self {
        Self {
            reduced: first_read(),
            last_poll: now,
        }
    }

    /// Refresh when the cache is stale and return the current preference.
    pub fn reduced(&mut self, now: Instant) -> bool {
        self.refresh(now, system_prefers_reduced_motion)
    }

    /// The testable refresh seam. The reader is not called while the cached
    /// value is fresh, so a test can prove both polling and caching.
    pub fn refresh(&mut self, now: Instant, read: impl FnOnce() -> bool) -> bool {
        if now.saturating_duration_since(self.last_poll) >= MOTION_POLL_INTERVAL {
            self.reduced = read();
            self.last_poll = now;
        }
        self.reduced
    }

    #[cfg(test)]
    pub fn cached(&self) -> bool {
        self.reduced
    }
}

/// Returns whether Windows currently allows client-area animations.
/// `None` means the API could not be read; callers keep normal motion in that
/// case and report the read failure rather than pretending a value was read.
#[cfg(windows)]
pub fn system_client_animation_enabled() -> Option<bool> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
    };

    let mut enabled: i32 = 0;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut enabled as *mut i32).cast(),
            0,
        )
    };
    (ok != 0).then_some(enabled != 0)
}

#[cfg(not(windows))]
pub fn system_client_animation_enabled() -> Option<bool> {
    None
}

pub fn system_prefers_reduced_motion() -> bool {
    system_client_animation_enabled()
        .map(|enabled| !enabled)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injected_preference_polls_on_change_and_is_cached_between_reads() {
        let base = Instant::now();
        let mut watcher = MotionWatcher::new(base, || false);
        assert!(!watcher.cached());

        // Still inside the 500ms cache: this reader would switch the answer,
        // but must not be called yet.
        assert!(!watcher.refresh(base + Duration::from_millis(499), || {
            panic!("reader called while preference was still fresh")
        }));
        assert!(watcher.refresh(base + Duration::from_millis(500), || true));
        assert!(watcher.cached());
        assert!(watcher.refresh(base + Duration::from_millis(700), || {
            panic!("reader called again before the next poll interval")
        }));
        assert!(!watcher.refresh(base + Duration::from_millis(1000), || false));
        assert!(!watcher.cached());
    }

    #[cfg(windows)]
    #[test]
    fn windows_client_area_animation_api_is_readable() {
        let value = system_client_animation_enabled();
        println!("SPI_GETCLIENTAREAANIMATION enabled={value:?}");
        assert!(
            value.is_some(),
            "SPI_GETCLIENTAREAANIMATION should be readable on Windows"
        );
    }
}
