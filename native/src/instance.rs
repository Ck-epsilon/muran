//! One native process owns a settings directory at a time, and no native
//! process may run beside the released v1.4.0 app that writes the same files.
//! Windows named mutexes disappear with their last handle, so a crash never
//! leaves a stale lock behind.

use sha2::{Digest, Sha256};
use std::path::Path;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};

/// The exact, unprefixed application-wide mutex created by the single-instance
/// plugin in released v1.4.0 (`studio.muran.listening-room` + `-sim`). It is
/// held for the whole native process lifetime, not per data directory.
const LEGACY_INSTANCE_MUTEX: &str = "studio.muran.listening-room-sim";
/// The primary native process owns this auto-reset event. A second launch
/// signals it instead of opening a dialog that cannot bring a hidden window
/// back. It is only created after the primary holds both instance locks.
const ACTIVATION_EVENT: &str = "Local\\muran-native-activate-v1";

pub struct InstanceGuard {
    legacy: HANDLE,
    directory: HANDLE,
    activation: HANDLE,
}

/// A non-owning handle for the primary process's activation event. The
/// `InstanceGuard` in `main` keeps the event alive for longer than the app.
#[derive(Clone, Copy)]
pub struct ActivationWatch {
    event: usize,
}

impl ActivationWatch {
    #[cfg(test)]
    pub(crate) fn inert_for_test() -> Self {
        Self { event: 0 }
    }

    /// Consume one pending second-launch request without blocking.
    pub fn requested(&self) -> bool {
        unsafe { WaitForSingleObject(self.event as HANDLE, 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.activation);
            CloseHandle(self.directory);
            CloseHandle(self.legacy);
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn notify(message: &str) {
    let body = wide(message);
    let title = wide("幕间 · 原生聆听室");
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            body.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

fn create_activation_event(name: &str) -> Result<HANDLE, String> {
    let name = wide(name);
    let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
    if handle.is_null() {
        return Err("没能建立“唤回已有窗口”的进程间信号。".into());
    }
    Ok(handle)
}

fn signal_event(name: &str) -> bool {
    let name = wide(name);
    let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
    if handle.is_null() {
        return false;
    }
    let signaled = unsafe { SetEvent(handle) != 0 };
    unsafe {
        CloseHandle(handle);
    }
    signaled
}

/// Ask the already-running native primary to restore its main window. Never
/// creates an event: if no native primary exists (for example an old Tauri
/// process holds the legacy mutex), the caller keeps the explanatory notice.
pub fn request_activation() -> bool {
    // The primary creates the event immediately after taking its locks. If a
    // second launch races that short startup window, a few short retries let
    // it signal the event instead of falling through to the old message box.
    for attempt in 0..10 {
        if signal_event(ACTIVATION_EVENT) {
            return true;
        }
        if attempt < 9 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    false
}

/// Create or open a named mutex. `None` means another handle already owns the
/// name (the new handle is closed again). Callers must keep a returned handle
/// alive for as long as the protected resource is in use.
fn named_mutex(name: &str) -> Result<Option<HANDLE>, String> {
    let name = wide(name);
    let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
    if handle.is_null() {
        return Err("没能建立单实例保护，请稍后再试。".into());
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(handle);
        }
        return Ok(None);
    }
    Ok(Some(handle))
}

/// The second line of defence: one canonical directory, one native process.
/// The directory must exist before the name is derived; there is no raw-path
/// fallback that would let a not-yet-created directory bypass the lock.
fn acquire_directory(directory: &Path) -> Result<HANDLE, String> {
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("无法准备设置目录「{}」：{error}", directory.display()))?;
    let resolved = std::fs::canonicalize(directory)
        .map_err(|error| format!("无法确认设置目录「{}」的位置：{error}", directory.display()))?;
    // Windows paths compare case-insensitively.
    let identity = resolved.to_string_lossy().replace('/', "\\").to_lowercase();
    let digest = Sha256::digest(identity.as_bytes());
    let suffix: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    match named_mutex(&format!("Local\\muran-native-listening-{suffix}"))? {
        Some(handle) => Ok(handle),
        None => Err(
            "幕间原生预览已在运行。请切回已经打开的窗口；这个数据目录一次只允许一个实例。".into(),
        ),
    }
}

pub fn acquire(directory: &Path) -> Result<InstanceGuard, String> {
    // This has to come first. It is application-wide so even two native
    // processes with different MURAN_DATA_DIR values cannot run together
    // while an old-version listener may still write the default directory.
    // A refusal happens before any directory or settings file is touched.
    let Some(legacy) = named_mutex(LEGACY_INSTANCE_MUTEX)? else {
        return Err(
            "另一个幕间（可能是旧版 v1.4.0）正在运行。请先完全退出它；为免两代同时写设置，本次没有打开窗口。".into(),
        );
    };
    match acquire_directory(directory) {
        Ok(directory) => match create_activation_event(ACTIVATION_EVENT) {
            Ok(activation) => Ok(InstanceGuard {
                legacy,
                directory,
                activation,
            }),
            Err(message) => {
                unsafe {
                    CloseHandle(directory);
                    CloseHandle(legacy);
                }
                Err(message)
            }
        },
        Err(message) => {
            // Do not leave the compatibility mutex held by a launch that failed.
            unsafe {
                CloseHandle(legacy);
            }
            Err(message)
        }
    }
}

impl InstanceGuard {
    pub fn activation_watch(&self) -> ActivationWatch {
        ActivationWatch {
            event: self.activation as usize,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    /// The legacy mutex is process-global by design, so these checks must not
    /// overlap each other in the libtest thread pool.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn test_lock() -> MutexGuard<'static, ()> {
        TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    struct RawHandle(HANDLE);

    impl Drop for RawHandle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn fresh_base(label: &str) -> std::path::PathBuf {
        let base = std::env::temp_dir().join(format!(
            "muran-high4-instance-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        base
    }

    #[test]
    fn an_old_version_mutex_blocks_startup_before_the_data_directory_is_created() {
        let _test = test_lock();
        // The exact unprefixed name from tauri-plugin-single-instance 2.5.5's
        // Windows implementation for the released v1.4.0 identifier.
        let name = wide("studio.muran.listening-room-sim");
        let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
        assert!(!handle.is_null());
        assert_ne!(
            unsafe { GetLastError() },
            ERROR_ALREADY_EXISTS,
            "no old-version instance may be running while this test checks the guard"
        );
        let _legacy = RawHandle(handle);
        let base = fresh_base("legacy-cross-version");
        let dir = base.join("data");
        let result = acquire(&dir);
        assert!(
            result.is_err(),
            "the old-version mutex must win before anything is opened"
        );
        assert!(
            !dir.exists(),
            "a launch refused by the old-version guard must not create the data directory"
        );
    }

    #[test]
    fn a_canonical_directory_lock_is_exclusive_and_is_released_with_its_guard() {
        let _test = test_lock();
        let base = fresh_base("same-directory");
        let dir = base.join("data");
        let first = RawHandle(acquire_directory(&dir).expect("first holder"));
        let second = acquire_directory(&dir).expect_err("a second holder of the same directory");
        assert!(second.contains("已在运行"), "{second}");
        drop(first);
        let third = RawHandle(acquire_directory(&dir).expect("a released lock can be taken again"));
        drop(third);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn a_directory_that_cannot_be_created_does_not_leak_the_legacy_guard() {
        let _test = test_lock();
        let base = fresh_base("unusable-directory");
        std::fs::create_dir_all(&base).unwrap();
        let file = base.join("not-a-directory");
        std::fs::write(&file, b"keep me").unwrap();
        let error = match acquire(&file) {
            Ok(_) => panic!("a regular file cannot be used as the settings directory"),
            Err(message) => message,
        };
        assert!(error.contains("无法准备设置目录"), "{error}");
        assert_eq!(std::fs::read(&file).unwrap(), b"keep me");
        // The compatibility handle from the failed launch must be closed, or
        // every later launch in this process would see a phantom old version.
        let again = named_mutex(LEGACY_INSTANCE_MUTEX)
            .unwrap()
            .expect("the failed launch leaked the compatibility mutex");
        drop(RawHandle(again));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn the_legacy_compatibility_lock_is_application_wide_not_per_directory() {
        let _test = test_lock();
        let base = fresh_base("application-wide");
        let one = base.join("one");
        let two = base.join("two");
        let first = acquire(&one).expect("the first native instance");
        let error = match acquire(&two) {
            Ok(_) => panic!("a second native with another data directory must be refused"),
            Err(message) => message,
        };
        assert!(
            error.contains("旧版 v1.4.0") || error.contains("另一个幕间"),
            "{error}"
        );
        assert!(
            !two.exists(),
            "the refused launch must not create its directory"
        );
        drop(first);
        let second = acquire(&two).expect("the other directory can start after the first exits");
        drop(second);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn activation_event_is_consumed_and_a_missing_primary_is_not_created() {
        let _test = test_lock();
        let name = format!("Local\\muran-native-activate-test-{}", std::process::id());
        assert!(
            !signal_event(&name),
            "a missing primary must not be created"
        );
        let event = RawHandle(create_activation_event(&name).expect("test event"));
        let watch = ActivationWatch {
            event: event.0 as usize,
        };
        assert!(!watch.requested());
        assert!(signal_event(&name));
        assert!(watch.requested(), "one launch request is delivered");
        assert!(!watch.requested(), "the auto-reset event is consumed once");
        drop(event);
        assert!(!signal_event(&name), "the event disappears with its owner");
    }

    #[test]
    fn a_second_native_launch_signals_the_first_instances_activation_event() {
        let _test = test_lock();
        let base = fresh_base("activation");
        let first = acquire(&base.join("data")).expect("first native instance");
        let watch = first.activation_watch();
        assert!(!watch.requested());
        assert!(acquire(&base.join("other")).is_err());
        assert!(request_activation());
        assert!(watch.requested());
        assert!(!watch.requested());
        drop(first);
        assert!(!request_activation(), "no primary is left to signal");
        let _ = std::fs::remove_dir_all(base);
    }
}
