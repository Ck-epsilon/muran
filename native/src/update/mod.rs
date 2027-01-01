//! Native signed auto-updater for the official Windows x64 build.
//!
//! The module is compiled into every build so its state machine and security
//! checks stay covered by unit tests, but network access and installer launch
//! are enabled only for a Release build with the `native-updater` feature.
//! Debug builds and isolated preview copies never schedule or accept one.
//!
//! Trust is rooted in the minisign public key compiled into the executable:
//! the manifest is only a signed-version hint, and installer bytes become
//! launchable only after a streaming signature check plus the signed `version:`
//! comment matches the manifest version.

mod controller;
mod download;
mod install;
mod manifest;
mod verify;
mod view;

pub(crate) use controller::{FailureStage, Phase, UpdateController, UpdateView};
pub(crate) use view::{banner, banner_bottom, banner_bottom_value, BannerAction};

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

/// The only manifest endpoint the production build ever requests.
pub(crate) const UPDATE_ENDPOINT: &str =
    "https://github.com/Ck-epsilon/aura-muran/releases/latest/download/latest-native.json";

/// Why an update job stopped. Kept alongside the stage so the banner can say
/// what actually went wrong (offline, bad manifest, checksum mismatch, disk
/// error, installer launch) instead of a single generic network message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdateFailure {
    /// The network request itself failed or timed out.
    Network,
    /// The server answered with unusable or disallowed manifest data, or an
    /// implausible installer length (signed metadata, never local paths).
    Manifest,
    /// The downloaded installer failed the signature/version verification.
    Verify,
    /// Writing, flushing, syncing or renaming the staging files failed.
    Disk,
    /// Launching the verified installer failed (or the job was cancelled
    /// before it could be launched).
    Installer,
}
/// The one platform key the native installer channel uses. There is no
/// fallback to any other platform key.
pub(crate) const UPDATE_TARGET: &str = "windows-x86_64-nsis";

pub(crate) const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_URL_LEN: usize = 2048;
pub(crate) const MAX_SIGNATURE_LEN: usize = 8 * 1024;
pub(crate) const MAX_VERSION_LEN: usize = 64;
pub(crate) const MAX_INSTALLER_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub(crate) const MAX_REDIRECTS: usize = 5;
pub(crate) const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Fail a download if no body bytes arrive for this long. The clock resets
/// after every successful read, so a large but progressing installer is fine.
pub(crate) const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// A stalled connection is caught quickly by the read timeout. This second,
/// whole-request deadline also ends a peer that trickles bytes indefinitely.
/// Two hours leaves room for a large installer on a slow connection without
/// permitting an update job to stay in `Downloading` forever.
pub(crate) const DOWNLOAD_TOTAL_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);

pub(crate) const FIRST_CHECK_MS: u64 = 1800;
pub(crate) const CHECK_INTERVAL_MS: u64 = 6 * 60 * 60 * 1000;
pub(crate) const CURRENT_VISIBLE_MS: u64 = 4800;

pub(crate) const UPDATE_DIRECTORY_NAME: &str = "studio.muran.listening-room";
pub(crate) const UPDATE_STAGING_NAME: &str = "updates";
pub(crate) const STAGING_PREFIX: &str = "muran-update-";
pub(crate) const STAGED_INSTALLER_NAME: &str = "setup.exe";
pub(crate) const STAGED_PART_NAME: &str = "setup.exe.part";

#[derive(Debug)]
pub(crate) enum ConfigError {
    MissingLocalAppData,
    InvalidLocalAppData,
    InvalidVersion,
    InvalidPublicKey,
}

/// Everything the updater needs to run, resolved once when the app starts.
///
/// Production values are compile-time or OS constants. The test constructor is
/// compiled only for unit tests and is the only way to point the updater at a
/// loopback feed; no release environment variable can replace the endpoint,
/// public key or staging directory.
#[derive(Clone, Debug)]
pub(crate) struct UpdateConfig {
    endpoint: String,
    public_key_text: String,
    current_version: semver::Version,
    staging_root: PathBuf,
    allow_loopback_http: bool,
    max_installer_bytes: u64,
    download_read_timeout: Duration,
    download_total_timeout: Duration,
}

impl UpdateConfig {
    pub(crate) fn production() -> Result<Self, ConfigError> {
        let local = std::env::var_os("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .ok_or(ConfigError::MissingLocalAppData)?;
        let local = PathBuf::from(local);
        if !local.is_absolute() {
            return Err(ConfigError::InvalidLocalAppData);
        }
        let staging_root = local.join(UPDATE_DIRECTORY_NAME).join(UPDATE_STAGING_NAME);
        let current_version = semver::Version::parse(env!("CARGO_PKG_VERSION"))
            .map_err(|_| ConfigError::InvalidVersion)?;
        verify::decode_public_key(verify::PRODUCTION_PUBLIC_KEY_TEXT)
            .map_err(|_| ConfigError::InvalidPublicKey)?;
        Ok(Self {
            endpoint: UPDATE_ENDPOINT.to_owned(),
            public_key_text: verify::PRODUCTION_PUBLIC_KEY_TEXT.to_owned(),
            current_version,
            staging_root,
            allow_loopback_http: false,
            max_installer_bytes: MAX_INSTALLER_BYTES,
            download_read_timeout: DOWNLOAD_READ_TIMEOUT,
            download_total_timeout: DOWNLOAD_TOTAL_TIMEOUT,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        endpoint: impl Into<String>,
        public_key_text: impl Into<String>,
        current_version: &str,
        staging_root: PathBuf,
    ) -> Self {
        Self {
            endpoint: endpoint.into(),
            public_key_text: public_key_text.into(),
            current_version: semver::Version::parse(current_version)
                .expect("test fixture version is valid semver"),
            staging_root,
            allow_loopback_http: true,
            max_installer_bytes: MAX_INSTALLER_BYTES,
            download_read_timeout: DOWNLOAD_READ_TIMEOUT,
            download_total_timeout: DOWNLOAD_TOTAL_TIMEOUT,
        }
    }

    pub(crate) fn staging_root(&self) -> &Path {
        &self.staging_root
    }

    pub(crate) fn public_key_text(&self) -> &str {
        &self.public_key_text
    }
}

/// A downloaded installer that passed the streaming signature check and the
/// signed-version binding. The temporary directory gate deletes the file unless
/// the installer has actually been handed off to the OS.
pub(crate) struct PreparedUpdate {
    pub(crate) dir: TempDir,
    pub(crate) path: PathBuf,
    pub(crate) version: semver::Version,
    pub(crate) signature_b64: String,
}

/// Events sent from a background job to the UI-thread controller.
pub(crate) enum UpdateEvent {
    NoUpdate {
        job: u64,
    },
    UpdateFound {
        job: u64,
        version: String,
    },
    Progress {
        job: u64,
        received: u64,
        total: Option<u64>,
        percent: Option<u8>,
    },
    Ready {
        job: u64,
        prepared: PreparedUpdate,
    },
    Failed {
        job: u64,
        stage: FailureStage,
        version: Option<String>,
        failure: UpdateFailure,
    },
    InstallSpawned {
        job: u64,
    },
    InstallFailed {
        job: u64,
        version: String,
        failure: UpdateFailure,
        /// The verified installer is still on disk and can be launched again
        /// without downloading it; only a launch failure retains it.
        prepared: Option<PreparedUpdate>,
    },
}

/// Sends an event and wakes the UI. The wake callback is the only bridge from
/// a job thread to egui; the controller remains the sole writer of UI state.
#[derive(Clone)]
pub(crate) struct EventSink {
    tx: Sender<UpdateEvent>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl EventSink {
    pub(crate) fn new(tx: Sender<UpdateEvent>, wake: Option<Arc<dyn Fn() + Send + Sync>>) -> Self {
        Self { tx, wake }
    }

    pub(crate) fn send(&self, event: UpdateEvent) {
        let _ = self.tx.send(event);
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}

pub(crate) enum UpdateJob {
    Check(UpdateConfig),
    Install {
        prepared: PreparedUpdate,
        config: UpdateConfig,
        parent_pid: u32,
    },
}

/// Entry point of a named background job thread. It never touches UI state.
pub(crate) fn run_job(job: UpdateJob, job_id: u64, cancel: &AtomicBool, sink: &EventSink) {
    match job {
        UpdateJob::Check(config) => download::run_check(&config, job_id, cancel, sink),
        UpdateJob::Install {
            prepared,
            config,
            parent_pid,
        } => {
            // install_prepared owns the cancellation checks and reports
            // `InstallFailed` on every early exit, including a cancel already
            // set before this thread starts. The controller is in Installing
            // and must never be left without a terminal event.
            let _ = install::install_prepared(
                job_id,
                prepared,
                &config,
                parent_pid,
                cancel,
                &install::SystemLauncher,
                sink,
            );
        }
    }
}

/// Whether this exact process may use the updater at all.
///
/// Requires an official Release build with the opt-in feature on Windows x64,
/// and refuses isolated preview copies (the marker file next to the exe).
pub(crate) fn production_enabled() -> bool {
    cfg!(all(
        windows,
        target_arch = "x86_64",
        not(debug_assertions),
        feature = "native-updater"
    )) && std::env::current_exe()
        .map(|exe| !preview_marker_beside(&exe))
        .unwrap_or(false)
}

/// Pure helper for the preview-copy check so it can be tested without a real
/// release executable.
pub(crate) fn preview_marker_beside(exe: &Path) -> bool {
    exe.parent()
        .map(|dir| dir.join(".muran-isolated-preview").is_file())
        .unwrap_or(false)
}

/// An update URL must be an absolute HTTPS URL with no userinfo. Only the
/// test-only loopback configuration may also use HTTP to an explicit loopback
/// IP literal (`127.0.0.0/8` or `::1`). Hostnames such as `localhost` are not
/// accepted because they depend on name resolution.
pub(crate) fn url_allowed(url: &reqwest::Url, allow_loopback_http: bool) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str().filter(|host| !host.is_empty()) else {
        return false;
    };
    match url.scheme() {
        "https" => true,
        "http" if allow_loopback_http => {
            let host = host
                .strip_prefix('[')
                .and_then(|host| host.strip_suffix(']'))
                .unwrap_or(host);
            host.parse::<std::net::IpAddr>()
                .map(|address| address.is_loopback())
                .unwrap_or(false)
        }
        _ => false,
    }
}

/// Best-effort startup cleanup of *only* this updater's own staging children.
/// A directory the installer is still reading simply fails to delete and is
/// ignored; unrelated files in the staging parent are never touched.
pub(crate) fn cleanup_stale_staging(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with(STAGING_PREFIX) {
            continue;
        }
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_dir() {
            continue;
        }
        let _ = std::fs::remove_dir_all(&path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(text: &str, loopback: bool) -> bool {
        url_allowed(&reqwest::Url::parse(text).unwrap(), loopback)
    }

    #[test]
    fn updater_channel_contract_is_pinned() {
        assert_eq!(
            UPDATE_ENDPOINT,
            "https://github.com/Ck-epsilon/aura-muran/releases/latest/download/latest-native.json"
        );
        assert_eq!(UPDATE_TARGET, "windows-x86_64-nsis");
        assert_eq!(STAGED_INSTALLER_NAME, "setup.exe");
        assert_eq!(STAGED_PART_NAME, "setup.exe.part");
    }

    #[test]
    fn package_installer_default_and_release_example_agree_on_the_version() {
        // The updater compares the manifest against env!("CARGO_PKG_VERSION").
        // If the installer default stayed behind, every installed release
        // would immediately see the same version as "newer" and loop.
        assert_eq!(env!("CARGO_PKG_VERSION"), "1.21.7");
        let installer = include_str!("../../packaging/windows/installer.nsi");
        assert!(installer.contains("!define APP_VERSION \"1.21.7\""));
        let readme = include_str!("../../packaging/windows/README.md");
        assert!(readme.contains("/DAPP_VERSION=1.21.7"));
        assert!(readme.contains("Muran-Native_1.21.7_x64-setup.exe"));
    }

    #[test]
    fn update_urls_are_https_without_credentials_except_explicit_loopback_http() {
        assert!(allowed(
            "https://github.com/Ck-epsilon/aura-muran/releases/",
            false
        ));
        assert!(allowed("https://example.com/latest.json?x=1#frag", false));
        assert!(allowed("https://[::1]/feed", false));
        assert!(!allowed("https://user@example.com/feed", false));
        assert!(!allowed("https://user:pass@example.com/feed", false));
        assert!(!allowed("http://example.com/feed", true));
        assert!(!allowed("http://example.com/feed", false));
        assert!(!allowed("http://localhost/feed", true));
        assert!(!allowed("http://localhost:8080/feed", true));
        assert!(!allowed("http://0.0.0.0/feed", true));
        assert!(!allowed("file:///C:/feed", true));
        assert!(!allowed("ftp://127.0.0.1/feed", true));
        assert!(!allowed("http://127.0.0.1/feed", false));
        assert!(allowed("http://127.0.0.1:8080/feed", true));
        assert!(allowed("http://127.1.2.3/feed", true));
        assert!(allowed("http://[::1]:8080/feed", true));
        assert!(!allowed("http://[::2]/feed", true));
    }

    #[test]
    fn isolated_preview_marker_is_detected_beside_the_executable_only() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("muran.exe");
        std::fs::write(&exe, b"not an executable, only a path fixture").unwrap();
        assert!(!preview_marker_beside(&exe));
        let marker = root.path().join(".muran-isolated-preview");
        std::fs::write(&marker, b"").unwrap();
        assert!(preview_marker_beside(&exe));
        std::fs::remove_file(&marker).unwrap();
        assert!(!preview_marker_beside(&exe));
        let nested = root.path().join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join(".muran-isolated-preview"), b"").unwrap();
        assert!(
            !preview_marker_beside(&exe),
            "a marker in a child directory is not beside the executable"
        );
    }

    #[test]
    fn production_mode_is_off_in_test_and_debug_builds() {
        assert!(!production_enabled());
    }

    #[test]
    fn an_already_cancelled_install_job_still_emits_install_failed() {
        let root = tempfile::tempdir().unwrap();
        let staging = root.path().join("updates");
        std::fs::create_dir_all(&staging).unwrap();
        let dir = tempfile::Builder::new()
            .prefix(STAGING_PREFIX)
            .tempdir_in(&staging)
            .unwrap();
        let path = dir.path().join(STAGED_INSTALLER_NAME);
        std::fs::write(&path, b"not reached: cancellation comes first").unwrap();
        let dir_path = dir.path().to_path_buf();
        let prepared = PreparedUpdate {
            dir,
            path,
            version: semver::Version::parse("1.21.0").unwrap(),
            signature_b64: String::new(),
        };
        let config = UpdateConfig::for_test(
            "http://127.0.0.1:1/latest-native.json",
            "test-only key not reached",
            "1.20.0",
            staging,
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let sink = EventSink::new(tx, None);
        let cancel = AtomicBool::new(true);
        run_job(
            UpdateJob::Install {
                prepared,
                config,
                parent_pid: 1,
            },
            42,
            &cancel,
            &sink,
        );
        let events: Vec<UpdateEvent> = rx.try_iter().collect();
        assert_eq!(events.len(), 1);
        match &events[0] {
            UpdateEvent::InstallFailed {
                job,
                version,
                failure,
                prepared,
            } => {
                assert_eq!(*job, 42);
                assert_eq!(version, "1.21.0");
                assert_eq!(*failure, UpdateFailure::Installer);
                assert!(
                    prepared.is_none(),
                    "a cancelled launch must not retain an installer for retry"
                );
            }
            _ => panic!("a cancelled install must report InstallFailed, not go silent"),
        }
        assert!(!dir_path.exists());
    }
}
