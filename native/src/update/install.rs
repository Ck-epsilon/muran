//! Installer hand-off. The only executable this module ever launches is the
//! verified `setup.exe` inside this job's own staging directory, re-verified
//! immediately before launch while a read-only, write/delete-denying handle is
//! held across the launch. Arguments go straight to `Command`, never through a
//! shell or a concatenated command line.

use super::verify::{decode_public_key, decode_signature_b64, verify_reader};
use super::{
    EventSink, PreparedUpdate, UpdateConfig, UpdateEvent, UpdateFailure, STAGED_INSTALLER_NAME,
    STAGING_PREFIX,
};
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

#[derive(Debug, Clone)]
pub(crate) struct InstallerPlan {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<OsString>,
}

impl InstallerPlan {
    pub(crate) fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        command
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InstallError {
    InvalidPlan,
    Verify,
    Launch,
    Cancelled,
}

pub(crate) fn installer_args(parent_pid: u32) -> Vec<OsString> {
    vec![
        OsString::from("/S"),
        OsString::from("/UPDATE"),
        OsString::from("/R"),
        OsString::from(format!("/WAITPID={parent_pid}")),
    ]
}

/// Validates that the prepared installer is still a plain file directly inside
/// this job's private, prefixed directory under the fixed staging root, then
/// builds the fixed NSIS update arguments.
pub(crate) fn plan_installer(
    prepared: &PreparedUpdate,
    staging_root: &Path,
    parent_pid: u32,
) -> Result<InstallerPlan, InstallError> {
    if !staging_root.is_absolute() {
        return Err(InstallError::InvalidPlan);
    }
    let root = std::fs::canonicalize(staging_root).map_err(|_| InstallError::InvalidPlan)?;
    let directory =
        std::fs::canonicalize(prepared.dir.path()).map_err(|_| InstallError::InvalidPlan)?;
    if directory.parent() != Some(root.as_path()) {
        return Err(InstallError::InvalidPlan);
    }
    let directory_name = directory
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(InstallError::InvalidPlan)?;
    if !directory_name.starts_with(STAGING_PREFIX) {
        return Err(InstallError::InvalidPlan);
    }
    let program = std::fs::canonicalize(&prepared.path).map_err(|_| InstallError::InvalidPlan)?;
    // The manifest never supplies a path. The only permitted executable is
    // `_dir/setup.exe`, with no extra component and no symlink outside the dir.
    if program.parent() != Some(directory.as_path())
        || program.file_name().and_then(|name| name.to_str()) != Some(STAGED_INSTALLER_NAME)
    {
        return Err(InstallError::InvalidPlan);
    }
    let metadata = std::fs::metadata(&program).map_err(|_| InstallError::InvalidPlan)?;
    if !metadata.is_file() {
        return Err(InstallError::InvalidPlan);
    }
    Ok(InstallerPlan {
        program,
        args: installer_args(parent_pid),
    })
}

pub(crate) trait InstallerLauncher {
    fn launch(&self, plan: &InstallerPlan) -> Result<(), String>;
}

/// Production launcher: spawn and immediately hand the child to the OS. The
/// installer owns its own lifetime and waits for the old PID via `/WAITPID`.
pub(crate) struct SystemLauncher;

impl InstallerLauncher for SystemLauncher {
    fn launch(&self, plan: &InstallerPlan) -> Result<(), String> {
        let mut command = plan.command();
        command
            .spawn()
            .map(|_child| ())
            .map_err(|error| error.to_string())
    }
}

/// Re-verifies the exact staged file in the install job, then asks the
/// launcher to start it. On any failure the staging directory is dropped and
/// `InstallFailed` tells the UI that the old app must keep running. On a
/// successful spawn the directory is deliberately kept for the installer.
///
/// The handle is taken before verification and remains open until `spawn`
/// returns. On Windows it asks for read access with `FILE_SHARE_READ` only, so
/// another opener cannot write, replace, or rename the verified file between
/// the signature check and `CreateProcess`. An attacker already running as the
/// same user before launch is outside this boundary (it can patch the app,
/// preferences, sibling DLLs or process state directly); the handle only
/// closes the verified executable file's write/delete/rename window.
pub(crate) fn install_prepared(
    job: u64,
    prepared: PreparedUpdate,
    config: &UpdateConfig,
    parent_pid: u32,
    cancel: &AtomicBool,
    launcher: &dyn InstallerLauncher,
    sink: &EventSink,
) -> Result<(), InstallError> {
    let version_label = prepared.version.to_string();
    if cancel.load(Ordering::SeqCst) {
        return install_failed(job, &version_label, sink, InstallError::Cancelled, None);
    }

    let plan = match plan_installer(&prepared, config.staging_root(), parent_pid) {
        Ok(plan) => plan,
        Err(error) => {
            return install_failed(job, &version_label, sink, error, None);
        }
    };
    if cancel.load(Ordering::SeqCst) {
        return install_failed(job, &version_label, sink, InstallError::Cancelled, None);
    }
    // Do not close this handle before `spawn` has opened the image. On
    // Windows, sharing only read denies another writer/delete/rename while
    // the signature check reads the same file object that CreateProcess gets.
    let mut installer_file = match open_verification_handle(&plan.program) {
        Ok(file) => file,
        Err(error) => return install_failed(job, &version_label, sink, error, None),
    };
    let verified = (|| {
        let key = decode_public_key(config.public_key_text())?;
        let signature = decode_signature_b64(&prepared.signature_b64)?;
        verify_reader(&mut installer_file, &key, &signature, &prepared.version)
    })();
    if verified.is_err() {
        drop(installer_file);
        return install_failed(job, &version_label, sink, InstallError::Verify, None);
    }
    if cancel.load(Ordering::SeqCst) {
        drop(installer_file);
        return install_failed(job, &version_label, sink, InstallError::Cancelled, None);
    }
    let launch_result = launcher.launch(&plan);
    drop(installer_file);
    match launch_result {
        Ok(()) => {
            let PreparedUpdate { dir, .. } = prepared;
            let _kept_directory = dir.keep();
            sink.send(UpdateEvent::InstallSpawned { job });
            Ok(())
        }
        Err(_message) => install_failed(
            job,
            &version_label,
            sink,
            InstallError::Launch,
            Some(prepared),
        ),
    }
}

/// Holds the verified image against write/delete replacement through `spawn`.
fn open_verification_handle(path: &Path) -> Result<File, InstallError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(FILE_SHARE_READ);
    }
    options.open(path).map_err(|_| InstallError::Verify)
}

fn install_failed(
    job: u64,
    version: &str,
    sink: &EventSink,
    error: InstallError,
    prepared: Option<PreparedUpdate>,
) -> Result<(), InstallError> {
    let failure = match error {
        InstallError::Verify => UpdateFailure::Verify,
        InstallError::InvalidPlan | InstallError::Cancelled | InstallError::Launch => {
            UpdateFailure::Installer
        }
    };
    sink.send(UpdateEvent::InstallFailed {
        job,
        version: version.to_owned(),
        failure,
        prepared,
    });
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::{self, Receiver};
    use std::sync::Mutex;

    const TEST_PUBLIC_KEY: &str = include_str!("testdata/test-public-key.txt");
    const TEST_SIGNATURE: &str = include_str!("testdata/test-signature.b64.txt");
    const TEST_INSTALLER: &[u8] = include_bytes!("testdata/test-installer.bin");

    struct Harness {
        root: tempfile::TempDir,
        config: UpdateConfig,
        events: Receiver<UpdateEvent>,
        sink: EventSink,
    }

    impl Harness {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let staging = root.path().join("updates");
            let config = UpdateConfig::for_test(
                "http://127.0.0.1:1/latest-native.json",
                TEST_PUBLIC_KEY,
                "1.20.0",
                staging,
            );
            let (tx, rx) = mpsc::channel();
            Self {
                root,
                config,
                events: rx,
                sink: EventSink::new(tx, None),
            }
        }

        fn prepared_with_version(&self, version: &str, bytes: &[u8]) -> PreparedUpdate {
            let staging = self.config.staging_root();
            std::fs::create_dir_all(staging).unwrap();
            let dir = tempfile::Builder::new()
                .prefix(STAGING_PREFIX)
                .tempdir_in(staging)
                .unwrap();
            let path = dir.path().join(STAGED_INSTALLER_NAME);
            std::fs::write(&path, bytes).unwrap();
            PreparedUpdate {
                dir,
                path,
                version: semver::Version::parse(version).unwrap(),
                signature_b64: TEST_SIGNATURE.trim().to_owned(),
            }
        }

        fn prepared(&self) -> PreparedUpdate {
            self.prepared_with_version("1.21.0", TEST_INSTALLER)
        }

        fn drain(&self) -> Vec<UpdateEvent> {
            self.events.try_iter().collect()
        }

        fn staging_entries(&self) -> Vec<PathBuf> {
            let Ok(entries) = std::fs::read_dir(self.config.staging_root()) else {
                return Vec::new();
            };
            entries.map(|entry| entry.unwrap().path()).collect()
        }
    }

    struct FakeLauncher {
        plans: Mutex<Vec<InstallerPlan>>,
        result: Result<(), String>,
    }

    impl FakeLauncher {
        fn ok() -> Self {
            Self {
                plans: Mutex::new(Vec::new()),
                result: Ok(()),
            }
        }

        fn failing() -> Self {
            Self {
                plans: Mutex::new(Vec::new()),
                result: Err("fake launch failure".to_owned()),
            }
        }

        fn plans(&self) -> Vec<InstallerPlan> {
            self.plans.lock().unwrap().clone()
        }
    }

    impl InstallerLauncher for FakeLauncher {
        fn launch(&self, plan: &InstallerPlan) -> Result<(), String> {
            self.plans.lock().unwrap().push(plan.clone());
            self.result.clone()
        }
    }

    fn assert_single_install_failed(
        events: &[UpdateEvent],
        expected_version: &str,
        expected_failure: UpdateFailure,
        expect_prepared: bool,
    ) {
        assert_eq!(events.len(), 1, "one terminal event expected");
        match &events[0] {
            UpdateEvent::InstallFailed {
                job,
                version,
                failure,
                prepared,
            } => {
                assert_eq!(*job, 7);
                assert_eq!(version, expected_version);
                assert_eq!(*failure, expected_failure);
                assert_eq!(prepared.is_some(), expect_prepared);
            }
            _ => panic!("expected InstallFailed"),
        }
    }

    #[test]
    fn arguments_match_the_native_installer_contract_exactly() {
        assert_eq!(
            installer_args(4321),
            vec![
                OsString::from("/S"),
                OsString::from("/UPDATE"),
                OsString::from("/R"),
                OsString::from("/WAITPID=4321")
            ]
        );
        let harness = Harness::new();
        let prepared = harness.prepared();
        let plan = plan_installer(&prepared, harness.config.staging_root(), 4321).unwrap();
        let command = plan.command();
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["/S", "/UPDATE", "/R", "/WAITPID=4321"]);
        assert_eq!(command.get_program(), plan.program.as_os_str());
    }

    #[test]
    fn plan_uses_a_canonical_staged_setup_executable() {
        let harness = Harness::new();
        let prepared = harness.prepared();
        let expected = std::fs::canonicalize(&prepared.path).unwrap();
        let plan = plan_installer(&prepared, harness.config.staging_root(), 99).unwrap();
        assert_eq!(plan.program, expected);
        assert_eq!(
            plan.program.file_name().and_then(|name| name.to_str()),
            Some("setup.exe")
        );
        assert!(plan.program.is_file());
        assert!(plan
            .program
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with(STAGING_PREFIX));
    }

    #[test]
    fn successful_spawn_emits_one_event_and_keeps_the_file_for_the_installer() {
        let harness = Harness::new();
        let prepared = harness.prepared();
        let kept_dir = prepared.dir.path().to_path_buf();
        let launcher = FakeLauncher::ok();
        let cancel = AtomicBool::new(false);
        install_prepared(
            7,
            prepared,
            &harness.config,
            4321,
            &cancel,
            &launcher,
            &harness.sink,
        )
        .unwrap();
        let plans = launcher.plans();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].args, installer_args(4321));
        let events = harness.drain();
        assert_eq!(events.len(), 1);
        match &events[0] {
            UpdateEvent::InstallSpawned { job } => assert_eq!(*job, 7),
            _ => panic!("expected InstallSpawned"),
        }
        assert!(kept_dir.join(STAGED_INSTALLER_NAME).is_file());
        std::fs::remove_dir_all(kept_dir).unwrap();
    }

    #[test]
    fn launch_failure_emits_install_failed_and_keeps_the_installer_for_retry() {
        let harness = Harness::new();
        let prepared = harness.prepared();
        let dir = prepared.dir.path().to_path_buf();
        let launcher = FakeLauncher::failing();
        let cancel = AtomicBool::new(false);
        let error = install_prepared(
            7,
            prepared,
            &harness.config,
            4321,
            &cancel,
            &launcher,
            &harness.sink,
        )
        .unwrap_err();
        assert_eq!(error, InstallError::Launch);
        assert_eq!(launcher.plans().len(), 1);
        let events = harness.drain();
        assert_single_install_failed(&events, "1.21.0", UpdateFailure::Installer, true);
        assert!(
            dir.is_dir(),
            "a launch failure keeps the verified installer for retry"
        );
        // Only dropping the retained update cleans its private directory.
        drop(events);
        assert!(!dir.exists());
        assert!(harness.staging_entries().is_empty());
    }

    #[test]
    fn a_retained_installer_relaunches_without_downloading_again() {
        let harness = Harness::new();
        let prepared = harness.prepared();
        let dir = prepared.dir.path().to_path_buf();
        let cancel = AtomicBool::new(false);
        let failing = FakeLauncher::failing();
        let error = install_prepared(
            7,
            prepared,
            &harness.config,
            4321,
            &cancel,
            &failing,
            &harness.sink,
        )
        .unwrap_err();
        assert_eq!(error, InstallError::Launch);
        let retained = match harness.drain().into_iter().next() {
            Some(UpdateEvent::InstallFailed {
                failure: UpdateFailure::Installer,
                prepared: Some(prepared),
                ..
            }) => prepared,
            _ => panic!("launch failure must retain the verified installer"),
        };
        assert!(dir.is_dir());
        // The retry re-verifies and launches the same on-disk installer; no
        // download or check job is involved in this path.
        let ok = FakeLauncher::ok();
        install_prepared(
            8,
            retained,
            &harness.config,
            4321,
            &cancel,
            &ok,
            &harness.sink,
        )
        .unwrap();
        assert_eq!(ok.plans().len(), 1);
        let second = harness.drain();
        assert!(matches!(
            second.first(),
            Some(UpdateEvent::InstallSpawned { job: 8 })
        ));
        assert!(dir.join(STAGED_INSTALLER_NAME).is_file());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_changed_after_ready_is_reverified_and_never_launched() {
        let harness = Harness::new();
        let prepared = harness.prepared();
        let dir = prepared.dir.path().to_path_buf();
        let mut bytes = std::fs::read(&prepared.path).unwrap();
        bytes[500] ^= 0x80;
        std::fs::write(&prepared.path, bytes).unwrap();
        let launcher = FakeLauncher::ok();
        let cancel = AtomicBool::new(false);
        let error = install_prepared(
            7,
            prepared,
            &harness.config,
            4321,
            &cancel,
            &launcher,
            &harness.sink,
        )
        .unwrap_err();
        assert_eq!(error, InstallError::Verify);
        assert!(launcher.plans().is_empty());
        assert_single_install_failed(&harness.drain(), "1.21.0", UpdateFailure::Verify, false);
        assert!(!dir.exists());
        assert!(harness.staging_entries().is_empty());
    }

    #[test]
    fn a_signature_for_another_version_blocks_launch() {
        let harness = Harness::new();
        let prepared = harness.prepared_with_version("1.22.0", TEST_INSTALLER);
        let launcher = FakeLauncher::ok();
        let cancel = AtomicBool::new(false);
        let error = install_prepared(
            7,
            prepared,
            &harness.config,
            4321,
            &cancel,
            &launcher,
            &harness.sink,
        )
        .unwrap_err();
        assert_eq!(error, InstallError::Verify);
        assert!(launcher.plans().is_empty());
        assert_single_install_failed(&harness.drain(), "1.22.0", UpdateFailure::Verify, false);
    }

    #[test]
    fn cancellation_before_launch_reports_install_failed_and_cleans_the_directory() {
        let harness = Harness::new();
        let prepared = harness.prepared();
        let dir = prepared.dir.path().to_path_buf();
        let launcher = FakeLauncher::ok();
        let cancel = AtomicBool::new(true);
        let error = install_prepared(
            7,
            prepared,
            &harness.config,
            4321,
            &cancel,
            &launcher,
            &harness.sink,
        )
        .unwrap_err();
        assert_eq!(error, InstallError::Cancelled);
        assert!(launcher.plans().is_empty());
        // The controller is already in `Installing` when it hands the
        // prepared file to this job; silence would leave it stuck there.
        assert_single_install_failed(&harness.drain(), "1.21.0", UpdateFailure::Installer, false);
        assert!(!dir.exists());
        assert!(harness.staging_entries().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn verification_handle_blocks_replacement_and_windows_still_starts_the_image() {
        let root = tempfile::tempdir().unwrap();
        let staged = root.path().join(STAGED_INSTALLER_NAME);
        std::fs::copy(std::env::current_exe().unwrap(), &staged).unwrap();
        let handle = open_verification_handle(&staged).unwrap();

        // FILE_SHARE_READ denies a writer and a rename/delete of the verified
        // file for as long as the verification handle is alive.
        assert!(
            OpenOptions::new().write(true).open(&staged).is_err(),
            "another writer must be denied while verification is held"
        );
        assert!(
            std::fs::rename(&staged, root.path().join("replacement.exe")).is_err(),
            "another opener must not rename the verified file"
        );

        // CreateProcess opens the image for read/execute, which FILE_SHARE_READ
        // permits. A copied libtest binary is a real executable and exits 0
        // after listing its tests without running any of them.
        let mut child = Command::new(&staged)
            .arg("--list")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("CreateProcess must still start the held executable");
        assert!(child.wait().unwrap().success());

        drop(handle);
        std::fs::remove_file(&staged).unwrap();
    }

    #[test]
    fn plan_rejects_relative_foreign_wrongly_named_and_missing_targets() {
        let harness = Harness::new();
        let prepared = harness.prepared();
        assert_eq!(
            plan_installer(&prepared, Path::new("updates"), 1).unwrap_err(),
            InstallError::InvalidPlan
        );

        // Wrong executable name inside an otherwise valid directory.
        let other = prepared.dir.path().join("other.exe");
        std::fs::write(&other, b"not the signed name").unwrap();
        let mut wrong_name = harness.prepared();
        wrong_name.path = wrong_name.dir.path().join("other.exe");
        std::fs::write(&wrong_name.path, b"not the signed name").unwrap();
        assert_eq!(
            plan_installer(&wrong_name, harness.config.staging_root(), 1).unwrap_err(),
            InstallError::InvalidPlan
        );

        // A real executable that lives outside this job's directory.
        let outside = harness.root.path().join("outside.exe");
        std::fs::write(&outside, TEST_INSTALLER).unwrap();
        let mut foreign = harness.prepared();
        foreign.path = outside;
        assert_eq!(
            plan_installer(&foreign, harness.config.staging_root(), 1).unwrap_err(),
            InstallError::InvalidPlan
        );

        // A staging directory that does not use the updater's private prefix.
        let unprefixed = tempfile::Builder::new()
            .prefix("not-ours-")
            .tempdir_in(harness.config.staging_root())
            .unwrap();
        std::fs::write(
            unprefixed.path().join(STAGED_INSTALLER_NAME),
            TEST_INSTALLER,
        )
        .unwrap();
        let mut sneaky = harness.prepared();
        sneaky.dir = unprefixed;
        sneaky.path = sneaky.dir.path().join(STAGED_INSTALLER_NAME);
        assert_eq!(
            plan_installer(&sneaky, harness.config.staging_root(), 1).unwrap_err(),
            InstallError::InvalidPlan
        );

        // `..` escaping the private directory and a missing file.
        let mut escaped = harness.prepared();
        let escape_path = escaped.dir.path().join("..").join("outside.exe");
        std::fs::write(&escape_path, TEST_INSTALLER).unwrap();
        escaped.path = escape_path;
        assert_eq!(
            plan_installer(&escaped, harness.config.staging_root(), 1).unwrap_err(),
            InstallError::InvalidPlan
        );
        let mut missing = harness.prepared();
        missing.path = missing.dir.path().join("setup.exe");
        std::fs::remove_file(&missing.path).unwrap();
        assert_eq!(
            plan_installer(&missing, harness.config.staging_root(), 1).unwrap_err(),
            InstallError::InvalidPlan
        );
        assert_eq!(
            plan_installer(&harness.prepared(), &harness.root.path().join("absent"), 1)
                .unwrap_err(),
            InstallError::InvalidPlan
        );
    }
}
