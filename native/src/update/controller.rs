//! UI-thread state machine for the updater. Only this module mutates `Phase`
//! and `visible`; worker threads communicate exclusively through `UpdateEvent`
//! messages, which are tagged with a job generation and ignored when stale.

use super::{
    cleanup_stale_staging, production_enabled, run_job, EventSink, PreparedUpdate, UpdateConfig,
    UpdateEvent, UpdateFailure, UpdateJob, CHECK_INTERVAL_MS, CURRENT_VISIBLE_MS, FIRST_CHECK_MS,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FailureStage {
    Check,
    Download,
    Install,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Idle,
    Checking {
        manual: bool,
    },
    Downloading {
        version: String,
        received: u64,
        total: Option<u64>,
        percent: Option<u8>,
    },
    Ready {
        version: String,
    },
    Installing {
        version: String,
    },
    Current {
        manual: bool,
    },
    Failed {
        stage: FailureStage,
        version: Option<String>,
        manual: bool,
    },
}

/// The read-only projection the banner and icon consume. It is cloned once per
/// frame; drawing never mutates the controller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpdateView {
    pub(crate) phase: Phase,
    pub(crate) visible: bool,
    /// True when the UI may interact with the updater (enabled Release build
    /// or the debug-only visual preview).
    pub(crate) enabled: bool,
    /// Why the last job failed, when it did. Cleared when a new job starts or
    /// succeeds so a stale reason never describes a different failure.
    pub(crate) failure: Option<UpdateFailure>,
    /// A failed install still holds its verified installer on disk; retrying
    /// relaunches it without downloading again.
    pub(crate) reinstall: bool,
}

impl UpdateView {
    pub(crate) fn is_installing(&self) -> bool {
        matches!(self.phase, Phase::Installing { .. })
    }

    /// The old `updateNeedsAttention`: only an in-flight download or a ready
    /// installer shows the icon dot. Checking and failures do not.
    pub(crate) fn needs_attention(&self) -> bool {
        matches!(self.phase, Phase::Downloading { .. } | Phase::Ready { .. })
    }

    pub(crate) fn version(&self) -> Option<&str> {
        match &self.phase {
            Phase::Downloading { version, .. }
            | Phase::Ready { version }
            | Phase::Installing { version } => Some(version.as_str()),
            Phase::Failed {
                version: Some(version),
                ..
            } => Some(version.as_str()),
            _ => None,
        }
    }

    pub(crate) fn percent(&self) -> Option<u8> {
        match &self.phase {
            Phase::Downloading { percent, .. } => *percent,
            _ => None,
        }
    }

    /// The update action label, used as the icon tooltip.
    pub(crate) fn action_label(&self) -> String {
        match &self.phase {
            Phase::Idle => "检查更新".to_owned(),
            Phase::Checking { .. } => "正在检查更新…".to_owned(),
            Phase::Downloading {
                version, percent, ..
            } => match percent {
                Some(percent) => {
                    format!("正在下载新版本 {version} · {percent}% · 点击查看")
                }
                None => format!("正在下载新版本 {version} · 点击查看"),
            },
            Phase::Ready { version } => format!("新版本 {version} 已备好 · 点击查看"),
            Phase::Installing { version } => format!("正在安装新版本 {version}…"),
            Phase::Current { .. } => "已是最新版本 · 点击再次检查".to_owned(),
            Phase::Failed { .. } => "上次更新未完成 · 点击重试".to_owned(),
        }
    }
}

/// A spawner receives the job, its generation id, the cancellation flag and
/// the event sender. Production spawns a named thread; tests inject a fake.
pub(crate) type JobSpawner =
    Box<dyn Fn(UpdateJob, u64, Arc<AtomicBool>, Sender<UpdateEvent>) -> Result<(), ()>>;

pub(crate) struct UpdateController {
    enabled: bool,
    preview: bool,
    config: Option<UpdateConfig>,
    tx: Sender<UpdateEvent>,
    rx: Receiver<UpdateEvent>,
    spawner: JobSpawner,
    phase: Phase,
    visible: bool,
    active_job: Option<u64>,
    job_manual: bool,
    next_job: u64,
    next_auto_due_ms: Option<u64>,
    current_hide_at_ms: Option<u64>,
    active_cancel: Option<Arc<AtomicBool>>,
    prepared: Option<PreparedUpdate>,
    failure: Option<UpdateFailure>,
    exit_requested: bool,
}

impl UpdateController {
    fn new(
        enabled: bool,
        preview: bool,
        config: Option<UpdateConfig>,
        spawner: JobSpawner,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            enabled,
            preview,
            config,
            tx,
            rx,
            spawner,
            phase: Phase::Idle,
            visible: false,
            active_job: None,
            job_manual: false,
            next_job: 1,
            next_auto_due_ms: if enabled { Some(FIRST_CHECK_MS) } else { None },
            current_hide_at_ms: None,
            active_cancel: None,
            prepared: None,
            failure: None,
            exit_requested: false,
        }
    }

    /// Production composition root. Fails closed: if the feature is off, this
    /// is not an official Release x64 build, it is an isolated preview copy, or
    /// the OS staging root/embedded key cannot be resolved, no job can start.
    pub(crate) fn production(ctx: &egui::Context) -> Self {
        if !production_enabled() {
            return Self::new(false, false, None, Box::new(|_, _, _, _| Err(())));
        }
        let Ok(config) = UpdateConfig::production() else {
            return Self::new(false, false, None, Box::new(|_, _, _, _| Err(())));
        };
        cleanup_stale_staging(config.staging_root());
        let repaint_context = ctx.clone();
        let spawner: JobSpawner = Box::new(move |job, job_id, cancel, tx| {
            let thread_name = match &job {
                UpdateJob::Check(_) => "muran-update-check",
                UpdateJob::Install { .. } => "muran-update-install",
            };
            let context = repaint_context.clone();
            std::thread::Builder::new()
                .name(thread_name.to_owned())
                .spawn(move || {
                    let wake: Arc<dyn Fn() + Send + Sync> =
                        Arc::new(move || context.request_repaint());
                    let sink = EventSink::new(tx, Some(wake));
                    run_job(job, job_id, &cancel, &sink);
                })
                .map(|_| ())
                .map_err(|_| ())
        });
        Self::new(true, false, Some(config), spawner)
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        enabled: bool,
        config: Option<UpdateConfig>,
        spawner: JobSpawner,
    ) -> Self {
        Self::new(enabled, false, config, spawner)
    }

    /// Debug-only visual preview for offscreen captures. It never enables
    /// jobs, networking or installs; all actions remain no-ops.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_preview(spec: &str) -> Self {
        let version = "1.21.0".to_owned();
        let (phase, visible) = match spec.trim() {
            "idle" => (Phase::Idle, false),
            "checking" => (Phase::Checking { manual: true }, true),
            "downloading" => (
                Phase::Downloading {
                    version,
                    received: 42_000_000,
                    total: Some(100_000_000),
                    percent: Some(42),
                },
                true,
            ),
            "downloading-unknown" => (
                Phase::Downloading {
                    version,
                    received: 42_000_000,
                    total: None,
                    percent: None,
                },
                true,
            ),
            "ready" => (Phase::Ready { version }, true),
            "ready-hidden" => (Phase::Ready { version }, false),
            "installing" => (Phase::Installing { version }, true),
            "current" => (Phase::Current { manual: true }, true),
            "failed-check" => (
                Phase::Failed {
                    stage: FailureStage::Check,
                    version: None,
                    manual: true,
                },
                true,
            ),
            "failed-download" => (
                Phase::Failed {
                    stage: FailureStage::Download,
                    version: Some(version),
                    manual: true,
                },
                true,
            ),
            "failed-install" => (
                Phase::Failed {
                    stage: FailureStage::Install,
                    version: Some(version),
                    manual: true,
                },
                true,
            ),
            _ => (Phase::Idle, false),
        };
        let mut controller = Self::new(false, true, None, Box::new(|_, _, _, _| Err(())));
        controller.phase = phase;
        controller.visible = visible;
        controller
    }

    pub(crate) fn view(&self) -> UpdateView {
        UpdateView {
            phase: self.phase.clone(),
            visible: self.visible,
            enabled: self.enabled || self.preview,
            failure: self.failure,
            reinstall: matches!(
                self.phase,
                Phase::Failed {
                    stage: FailureStage::Install,
                    ..
                }
            ) && self.prepared.is_some(),
        }
    }

    pub(crate) fn icon_visible(&self) -> bool {
        self.enabled || self.preview
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn is_preview(&self) -> bool {
        self.preview
    }

    pub(crate) fn is_installing(&self) -> bool {
        matches!(self.phase, Phase::Installing { .. })
    }

    /// Consumes a successful installer-launch hand-off. The app then takes the
    /// normal shutdown path so `main` returns and the single-instance guard is
    /// released for the installer's `WAITPID`.
    pub(crate) fn take_exit_request(&mut self) -> bool {
        std::mem::take(&mut self.exit_requested)
    }

    /// The next instant this controller needs a frame, or `None` if only a job
    /// event (which the worker wakes via `request_repaint`) can change it.
    pub(crate) fn repaint_after(&self, now_ms: u64) -> Option<Duration> {
        if !self.enabled {
            return None;
        }
        let mut due: Option<u64> = None;
        let mut include = |at: u64| {
            due = Some(due.map_or(at, |current| current.min(at)));
        };
        if self.visible && matches!(self.phase, Phase::Current { .. }) {
            if let Some(hide_at) = self.current_hide_at_ms {
                include(hide_at);
            }
        }
        if self.active_job.is_none()
            && matches!(
                self.phase,
                Phase::Idle | Phase::Current { .. } | Phase::Failed { .. }
            )
        {
            if let Some(auto_due) = self.next_auto_due_ms {
                include(auto_due);
            }
        }
        due.map(|at| Duration::from_millis(at.saturating_sub(now_ms)))
    }

    /// Drains worker events, applies timers and starts the scheduled automatic
    /// check when the state is quiet. Called once per frame with a monotonic
    /// millisecond clock.
    pub(crate) fn poll(&mut self, now_ms: u64) {
        while let Ok(event) = self.rx.try_recv() {
            self.handle_event(event, now_ms);
        }
        if !self.enabled {
            return;
        }
        if matches!(self.phase, Phase::Current { .. }) {
            if let Some(hide_at) = self.current_hide_at_ms {
                if now_ms >= hide_at {
                    self.visible = false;
                    self.current_hide_at_ms = None;
                }
            }
        }
        if self.active_job.is_none()
            && matches!(
                self.phase,
                Phase::Idle | Phase::Current { .. } | Phase::Failed { .. }
            )
            && self.next_auto_due_ms.is_some_and(|due| now_ms >= due)
        {
            self.start_check(now_ms, false);
        }
    }

    /// Manual semantics of the old update icon: a ready installer only reveals
    /// the banner; an installing app ignores the click; every other state
    /// checks again (or just reveals an already-busy check/download/ready).
    pub(crate) fn icon_clicked(&mut self, now_ms: u64) {
        if !self.enabled {
            return;
        }
        match self.phase {
            Phase::Installing { .. } => return,
            Phase::Downloading { .. } | Phase::Ready { .. } => {
                self.visible = true;
                return;
            }
            Phase::Failed { .. } => {
                self.retry(now_ms, true);
                return;
            }
            _ => {}
        }
        self.check_now(now_ms, true);
    }

    /// Retry the last failed step. A failed install that still owns its
    /// verified installer relaunches that installer without downloading it
    /// again; everything else starts a fresh check.
    pub(crate) fn retry(&mut self, now_ms: u64, manual: bool) {
        if !self.enabled || self.active_job.is_some() {
            return;
        }
        if let Phase::Failed {
            stage: FailureStage::Install,
            version,
            ..
        } = &self.phase
        {
            if self.prepared.is_some() {
                let version = version
                    .clone()
                    .or_else(|| self.prepared.as_ref().map(|p| p.version.to_string()));
                if let Some(version) = version {
                    self.phase = Phase::Ready { version };
                    self.install_now();
                    return;
                }
            }
        }
        self.check_now(now_ms, manual);
    }

    /// Starts (or reveals) a manual check. While checking/downloading/ready
    /// this only reveals the banner; it never restarts a running job.
    pub(crate) fn check_now(&mut self, now_ms: u64, manual: bool) {
        if !self.enabled {
            return;
        }
        if matches!(self.phase, Phase::Installing { .. }) {
            return;
        }
        if self.active_job.is_some()
            || matches!(
                self.phase,
                Phase::Checking { .. } | Phase::Downloading { .. } | Phase::Ready { .. }
            )
        {
            if manual {
                self.visible = true;
            }
            return;
        }
        self.start_check(now_ms, manual);
    }

    /// Hides the banner only. A running download or a ready installer is kept
    /// and the icon dot stays available; installing ignores dismissal.
    pub(crate) fn dismiss(&mut self) {
        if self.enabled && !self.is_installing() {
            self.visible = false;
        }
    }

    /// The user pressed "重启更新". Only a prepared, verified installer from a
    /// completed job can be handed to the install job.
    pub(crate) fn install_now(&mut self) {
        if !self.enabled || self.active_job.is_some() {
            return;
        }
        if !matches!(self.phase, Phase::Ready { .. }) {
            return;
        }
        let Some(config) = self.config.clone() else {
            return;
        };
        let Some(prepared) = self.prepared.take() else {
            return;
        };
        let version = prepared.version.to_string();
        self.visible = true;
        self.phase = Phase::Installing {
            version: version.clone(),
        };
        self.failure = None;
        self.job_manual = true;
        self.current_hide_at_ms = None;
        let job = UpdateJob::Install {
            prepared,
            config,
            parent_pid: std::process::id(),
        };
        match self.spawn(job) {
            Some((job_id, cancel)) => {
                self.active_job = Some(job_id);
                self.active_cancel = Some(cancel);
            }
            None => {
                self.active_job = None;
                self.active_cancel = None;
                self.failure = Some(UpdateFailure::Installer);
                self.phase = Phase::Failed {
                    stage: FailureStage::Install,
                    version: Some(version),
                    manual: true,
                };
            }
        }
    }

    fn start_check(&mut self, now_ms: u64, manual: bool) {
        let Some(config) = self.config.clone() else {
            return;
        };
        self.job_manual = manual;
        self.next_auto_due_ms = Some(now_ms.saturating_add(CHECK_INTERVAL_MS));
        self.current_hide_at_ms = None;
        self.phase = Phase::Checking { manual };
        self.failure = None;
        if manual {
            self.visible = true;
        }
        self.prepared = None;
        match self.spawn(UpdateJob::Check(config)) {
            Some((job_id, cancel)) => {
                self.active_job = Some(job_id);
                self.active_cancel = Some(cancel);
            }
            None => {
                self.active_job = None;
                self.active_cancel = None;
                self.phase = Phase::Failed {
                    stage: FailureStage::Check,
                    version: None,
                    manual,
                };
            }
        }
    }

    fn spawn(&mut self, job: UpdateJob) -> Option<(u64, Arc<AtomicBool>)> {
        let job_id = self.next_job;
        self.next_job = self.next_job.wrapping_add(1).max(1);
        let cancel = Arc::new(AtomicBool::new(false));
        match (self.spawner)(job, job_id, cancel.clone(), self.tx.clone()) {
            Ok(()) => Some((job_id, cancel)),
            Err(()) => None,
        }
    }

    fn finish_job(&mut self) {
        self.active_job = None;
        self.active_cancel = None;
    }

    fn handle_event(&mut self, event: UpdateEvent, now_ms: u64) {
        let job = match &event {
            UpdateEvent::NoUpdate { job }
            | UpdateEvent::UpdateFound { job, .. }
            | UpdateEvent::Progress { job, .. }
            | UpdateEvent::Ready { job, .. }
            | UpdateEvent::Failed { job, .. }
            | UpdateEvent::InstallSpawned { job }
            | UpdateEvent::InstallFailed { job, .. } => *job,
        };
        if self.active_job != Some(job) {
            return;
        }
        match event {
            UpdateEvent::NoUpdate { .. } => {
                if !matches!(self.phase, Phase::Checking { .. }) {
                    return;
                }
                self.finish_job();
                let manual = self.job_manual;
                self.failure = None;
                // An automatic up-to-date check hides any banner left over
                // from a previous failure; a manual check shows
                // "已是最新版本" for a short while.
                self.phase = Phase::Current { manual };
                self.visible = manual;
                self.current_hide_at_ms = if manual {
                    Some(now_ms.saturating_add(CURRENT_VISIBLE_MS))
                } else {
                    None
                };
            }
            UpdateEvent::UpdateFound { version, .. } => {
                if !matches!(self.phase, Phase::Checking { .. }) {
                    return;
                }
                self.phase = Phase::Downloading {
                    version,
                    received: 0,
                    total: None,
                    percent: None,
                };
                self.failure = None;
                self.visible = true;
            }
            UpdateEvent::Progress {
                received,
                total,
                percent,
                ..
            } => {
                if let Phase::Downloading {
                    received: current_received,
                    total: current_total,
                    percent: current_percent,
                    ..
                } = &mut self.phase
                {
                    *current_received = received;
                    *current_total = total;
                    *current_percent = percent.map(|value| value.min(100));
                }
            }
            UpdateEvent::Ready { prepared, .. } => {
                if !matches!(self.phase, Phase::Downloading { .. }) {
                    return;
                }
                self.finish_job();
                let version = prepared.version.to_string();
                self.failure = None;
                self.phase = Phase::Ready { version };
                self.prepared = Some(prepared);
                // `visible` stays as it was: a hidden download stays hidden
                // until the user opens it from the attention dot.
            }
            UpdateEvent::Failed {
                stage,
                version,
                failure,
                ..
            } => {
                match (stage, &self.phase) {
                    (FailureStage::Check, Phase::Checking { .. }) => {
                        self.finish_job();
                        let manual = self.job_manual;
                        self.failure = Some(failure);
                        self.phase = Phase::Failed {
                            stage: FailureStage::Check,
                            version: None,
                            manual,
                        };
                        if manual {
                            self.visible = true;
                        }
                        self.current_hide_at_ms = None;
                    }
                    (FailureStage::Download, Phase::Downloading { .. }) => {
                        self.finish_job();
                        self.failure = Some(failure);
                        self.phase = Phase::Failed {
                            stage: FailureStage::Download,
                            version,
                            manual: self.job_manual,
                        };
                        // Download failures keep the previous visibility.
                    }
                    _ => {}
                }
            }
            UpdateEvent::InstallSpawned { .. } => {
                if !matches!(self.phase, Phase::Installing { .. }) {
                    return;
                }
                self.finish_job();
                self.exit_requested = true;
                // Phase stays Installing: the UI never claims "installed";
                // the app now takes the normal shutdown path.
            }
            UpdateEvent::InstallFailed {
                version,
                failure,
                prepared,
                ..
            } => {
                if !matches!(self.phase, Phase::Installing { .. }) {
                    return;
                }
                self.finish_job();
                self.failure = Some(failure);
                self.prepared = prepared;
                self.phase = Phase::Failed {
                    stage: FailureStage::Install,
                    version: Some(version),
                    manual: true,
                };
                self.visible = true;
            }
        }
    }
}

impl Drop for UpdateController {
    fn drop(&mut self) {
        if let Some(cancel) = &self.active_cancel {
            cancel.store(true, Ordering::SeqCst);
        }
        // Dropping a prepared installer removes its token-guarded directory;
        // after a successful spawn the directory was kept by the install job.
        self.prepared = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::Mutex;
    use std::time::Duration;

    const TEST_PUBLIC_KEY: &str = include_str!("testdata/test-public-key.txt");
    const NEXT_AUTO: u64 = FIRST_CHECK_MS + CHECK_INTERVAL_MS;

    struct Spawned {
        job: UpdateJob,
        job_id: u64,
        cancel: Arc<AtomicBool>,
        tx: Sender<UpdateEvent>,
    }

    #[derive(Default)]
    struct Control {
        spawned: Vec<Spawned>,
        fail: bool,
    }

    #[derive(Debug, PartialEq, Eq)]
    enum JobKind {
        Check,
        Install { version: String, parent_pid: u32 },
    }

    /// A fake worker boundary. It records the job instead of running it, so
    /// tests inject events and inspect cancellation through the real channel.
    struct Rig {
        controller: UpdateController,
        state: Arc<Mutex<Control>>,
        root: tempfile::TempDir,
    }

    fn build(
        enabled: bool,
        config: Option<UpdateConfig>,
    ) -> (UpdateController, Arc<Mutex<Control>>) {
        let state = Arc::new(Mutex::new(Control::default()));
        let captured = state.clone();
        let spawner: JobSpawner = Box::new(move |job, job_id, cancel, tx| {
            let mut control = captured.lock().unwrap();
            if control.fail {
                return Err(());
            }
            control.spawned.push(Spawned {
                job,
                job_id,
                cancel,
                tx,
            });
            Ok(())
        });
        (UpdateController::for_test(enabled, config, spawner), state)
    }

    fn test_config(root: &std::path::Path) -> UpdateConfig {
        UpdateConfig::for_test(
            "https://example.invalid/latest-native.json",
            TEST_PUBLIC_KEY,
            "1.20.0",
            root.join("updates"),
        )
    }

    impl Rig {
        fn enabled() -> Self {
            let root = tempfile::tempdir().unwrap();
            let (controller, state) = build(true, Some(test_config(root.path())));
            Self {
                controller,
                state,
                root,
            }
        }

        fn disabled() -> Self {
            let root = tempfile::tempdir().unwrap();
            let (controller, state) = build(false, Some(test_config(root.path())));
            Self {
                controller,
                state,
                root,
            }
        }

        fn spawn_count(&self) -> usize {
            self.state.lock().unwrap().spawned.len()
        }

        fn job(&self, index: usize) -> (u64, Sender<UpdateEvent>, Arc<AtomicBool>) {
            let control = self.state.lock().unwrap();
            let spawned = &control.spawned[index];
            (spawned.job_id, spawned.tx.clone(), spawned.cancel.clone())
        }

        fn last_job(&self) -> (u64, Sender<UpdateEvent>, Arc<AtomicBool>) {
            let count = self.spawn_count();
            assert!(count > 0, "expected a spawned job");
            self.job(count - 1)
        }

        fn kind(&self, index: usize) -> JobKind {
            let control = self.state.lock().unwrap();
            match &control.spawned[index].job {
                UpdateJob::Check(_) => JobKind::Check,
                UpdateJob::Install {
                    prepared,
                    parent_pid,
                    ..
                } => JobKind::Install {
                    version: prepared.version.to_string(),
                    parent_pid: *parent_pid,
                },
            }
        }

        fn set_fail(&self, fail: bool) {
            self.state.lock().unwrap().fail = fail;
        }

        fn send(&self, event: UpdateEvent) {
            self.last_job().1.send(event).unwrap();
        }

        fn send_poll(&mut self, event: UpdateEvent, now_ms: u64) {
            self.send(event);
            self.controller.poll(now_ms);
        }

        /// A structurally valid `PreparedUpdate` owned by the test, outside the
        /// rig's own root so its cleanup can be observed after dropping the rig.
        fn prepared(&self, version: &str) -> (PreparedUpdate, std::path::PathBuf) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("setup.exe");
            std::fs::write(&path, b"fixture installer bytes, never launched").unwrap();
            let dir_path = dir.path().to_path_buf();
            (
                PreparedUpdate {
                    dir,
                    path,
                    version: semver::Version::parse(version).unwrap(),
                    signature_b64: "fixture-signature".to_owned(),
                },
                dir_path,
            )
        }
    }

    #[test]
    fn initial_state_schedules_the_first_check_for_1800ms() {
        let mut rig = Rig::enabled();
        let view = rig.controller.view();
        assert_eq!(view.phase, Phase::Idle);
        assert!(!view.visible);
        assert!(view.enabled);
        assert!(rig.controller.icon_visible());
        assert!(rig.controller.is_enabled());
        assert!(!rig.controller.is_preview());
        assert!(!rig.controller.is_installing());
        assert!(!rig.controller.take_exit_request());
        assert_eq!(
            rig.controller.repaint_after(0),
            Some(Duration::from_millis(FIRST_CHECK_MS))
        );
        assert_eq!(
            rig.controller.repaint_after(FIRST_CHECK_MS - 1),
            Some(Duration::from_millis(1))
        );

        rig.controller.poll(FIRST_CHECK_MS - 1);
        assert_eq!(rig.spawn_count(), 0);
        assert_eq!(rig.controller.view().phase, Phase::Idle);

        rig.controller.poll(FIRST_CHECK_MS);
        assert_eq!(rig.spawn_count(), 1);
        assert_eq!(rig.kind(0), JobKind::Check);
        let view = rig.controller.view();
        assert_eq!(view.phase, Phase::Checking { manual: false });
        assert!(!view.visible, "an automatic check stays quiet");
        assert!(rig.controller.repaint_after(FIRST_CHECK_MS).is_none());
    }

    #[test]
    fn automatic_up_to_date_hides_the_banner_and_waits_six_hours() {
        let mut rig = Rig::enabled();
        rig.controller.poll(FIRST_CHECK_MS);
        let (job, _, _) = rig.last_job();
        rig.send_poll(UpdateEvent::NoUpdate { job }, 2_000);

        let view = rig.controller.view();
        assert_eq!(view.phase, Phase::Current { manual: false });
        assert!(!view.visible);
        assert!(!view.needs_attention());
        assert_eq!(view.action_label(), "已是最新版本 · 点击再次检查");
        assert_eq!(
            rig.controller.repaint_after(2_000),
            Some(Duration::from_millis(NEXT_AUTO - 2_000))
        );

        rig.controller.poll(NEXT_AUTO - 1);
        assert_eq!(rig.spawn_count(), 1);
        rig.controller.poll(NEXT_AUTO);
        assert_eq!(rig.spawn_count(), 2);
        assert_eq!(rig.kind(1), JobKind::Check);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: false }
        );
        assert!(!rig.controller.view().visible);
    }

    #[test]
    fn manual_up_to_date_is_visible_for_4800ms_then_hides() {
        let mut rig = Rig::enabled();
        rig.controller.check_now(100, true);
        assert_eq!(rig.spawn_count(), 1);
        assert_eq!(rig.kind(0), JobKind::Check);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: true }
        );
        assert!(rig.controller.view().visible);
        assert!(rig.controller.repaint_after(100).is_none());

        let (job, _, _) = rig.last_job();
        rig.send_poll(UpdateEvent::NoUpdate { job }, 200);
        assert_eq!(rig.controller.view().phase, Phase::Current { manual: true });
        assert!(rig.controller.view().visible);
        assert_eq!(
            rig.controller.repaint_after(200),
            Some(Duration::from_millis(CURRENT_VISIBLE_MS))
        );
        assert_eq!(
            rig.controller.repaint_after(4_999),
            Some(Duration::from_millis(1))
        );
        assert_eq!(
            rig.controller.view().action_label(),
            "已是最新版本 · 点击再次检查"
        );

        rig.controller.poll(4_999);
        assert!(rig.controller.view().visible);
        assert_eq!(rig.controller.repaint_after(4_999).unwrap().as_millis(), 1);
        rig.controller.poll(5_000);
        assert!(!rig.controller.view().visible);
        assert_eq!(rig.controller.view().phase, Phase::Current { manual: true });
        assert_eq!(
            rig.controller.repaint_after(5_000),
            Some(Duration::from_millis(100 + CHECK_INTERVAL_MS - 5_000))
        );
        assert_eq!(rig.spawn_count(), 1);
        assert_eq!(rig.kind(0), JobKind::Check);
    }

    #[test]
    fn manual_check_failure_is_visible_and_clicking_again_retries() {
        let mut rig = Rig::enabled();
        rig.controller.check_now(100, true);
        let (job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::Failed {
                job,
                stage: FailureStage::Check,
                version: None,
                failure: UpdateFailure::Network,
            },
            200,
        );
        let view = rig.controller.view();
        assert_eq!(
            view.phase,
            Phase::Failed {
                stage: FailureStage::Check,
                version: None,
                manual: true,
            }
        );
        assert!(view.visible);
        assert!(!view.needs_attention());
        assert!(view.version().is_none());
        assert_eq!(view.action_label(), "上次更新未完成 · 点击重试");
        assert_eq!(
            rig.controller.repaint_after(200),
            Some(Duration::from_millis(100 + CHECK_INTERVAL_MS - 200))
        );
        assert_eq!(rig.spawn_count(), 1);

        rig.controller.icon_clicked(300);
        assert_eq!(rig.spawn_count(), 2);
        assert_eq!(rig.kind(1), JobKind::Check);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: true }
        );
        assert!(rig.controller.view().visible);
    }

    #[test]
    fn a_download_failure_is_visible_and_manual_retry_starts_a_fresh_check() {
        let mut rig = Rig::enabled();
        rig.controller.check_now(100, true);
        let (job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::UpdateFound {
                job,
                version: "1.21.0".to_owned(),
            },
            110,
        );
        rig.send_poll(
            UpdateEvent::Failed {
                job,
                stage: FailureStage::Download,
                version: Some("1.21.0".to_owned()),
                failure: UpdateFailure::Network,
            },
            120,
        );
        let view = rig.controller.view();
        assert_eq!(
            view.phase,
            Phase::Failed {
                stage: FailureStage::Download,
                version: Some("1.21.0".to_owned()),
                manual: true,
            }
        );
        assert!(view.visible);
        assert!(!view.is_installing());
        assert!(!view.needs_attention());
        assert_eq!(view.version(), Some("1.21.0"));
        assert_eq!(view.action_label(), "上次更新未完成 · 点击重试");
        assert_eq!(rig.spawn_count(), 1);
        assert!(!rig.controller.take_exit_request());

        rig.controller.icon_clicked(130);
        assert_eq!(rig.spawn_count(), 2);
        assert_eq!(rig.kind(1), JobKind::Check);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: true }
        );
        assert!(rig.controller.view().visible);
    }

    #[test]
    fn automatic_check_failure_is_quiet_when_hidden() {
        let mut rig = Rig::enabled();
        rig.controller.poll(FIRST_CHECK_MS);
        let (job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::Failed {
                job,
                stage: FailureStage::Check,
                version: None,
                failure: UpdateFailure::Network,
            },
            1_900,
        );
        assert_eq!(
            rig.controller.view().phase,
            Phase::Failed {
                stage: FailureStage::Check,
                version: None,
                manual: false,
            }
        );
        assert!(!rig.controller.view().visible);
        assert!(!rig.controller.view().needs_attention());
        assert_eq!(
            rig.controller.repaint_after(1_900),
            Some(Duration::from_millis(NEXT_AUTO - 1_900))
        );
    }

    #[test]
    fn automatic_check_failure_preserves_a_previously_visible_banner() {
        let mut rig = Rig::enabled();
        rig.controller.check_now(100, true);
        let (job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::Failed {
                job,
                stage: FailureStage::Check,
                version: None,
                failure: UpdateFailure::Network,
            },
            200,
        );
        assert!(rig.controller.view().visible);

        rig.controller.poll(100 + CHECK_INTERVAL_MS);
        assert_eq!(rig.spawn_count(), 2);
        assert_eq!(rig.kind(1), JobKind::Check);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: false }
        );
        assert!(
            rig.controller.view().visible,
            "starting an auto check does not hide"
        );
        let (job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::Failed {
                job,
                stage: FailureStage::Check,
                version: None,
                failure: UpdateFailure::Network,
            },
            100 + CHECK_INTERVAL_MS + 100,
        );
        assert_eq!(
            rig.controller.view().phase,
            Phase::Failed {
                stage: FailureStage::Check,
                version: None,
                manual: false,
            }
        );
        assert!(
            rig.controller.view().visible,
            "an auto failure leaves visibility alone"
        );
    }

    #[test]
    fn automatic_up_to_date_clears_a_previously_visible_banner() {
        let mut rig = Rig::enabled();
        rig.controller.check_now(100, true);
        let (job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::Failed {
                job,
                stage: FailureStage::Check,
                version: None,
                failure: UpdateFailure::Network,
            },
            200,
        );
        assert!(rig.controller.view().visible);
        rig.controller.poll(100 + CHECK_INTERVAL_MS);
        assert_eq!(rig.spawn_count(), 2);
        let (job, _, _) = rig.last_job();
        rig.send_poll(UpdateEvent::NoUpdate { job }, 100 + CHECK_INTERVAL_MS + 100);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Current { manual: false }
        );
        assert!(!rig.controller.view().visible);
    }

    #[test]
    fn update_found_progress_and_ready_drive_the_view() {
        let mut rig = Rig::enabled();
        rig.controller.poll(FIRST_CHECK_MS);
        let (job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::UpdateFound {
                job,
                version: "1.21.0".to_owned(),
            },
            1_900,
        );
        let view = rig.controller.view();
        assert_eq!(
            view.phase,
            Phase::Downloading {
                version: "1.21.0".to_owned(),
                received: 0,
                total: None,
                percent: None,
            }
        );
        assert!(view.visible);
        assert!(view.needs_attention());
        assert_eq!(view.version(), Some("1.21.0"));
        assert_eq!(view.percent(), None);
        assert_eq!(view.action_label(), "正在下载新版本 1.21.0 · 点击查看");
        assert!(rig.controller.repaint_after(1_900).is_none());

        rig.send_poll(
            UpdateEvent::Progress {
                job,
                received: 50,
                total: Some(100),
                percent: Some(50),
            },
            2_000,
        );
        assert_eq!(
            rig.controller.view().phase,
            Phase::Downloading {
                version: "1.21.0".to_owned(),
                received: 50,
                total: Some(100),
                percent: Some(50),
            }
        );
        assert_eq!(rig.controller.view().percent(), Some(50));
        assert_eq!(
            rig.controller.view().action_label(),
            "正在下载新版本 1.21.0 · 50% · 点击查看"
        );

        rig.send_poll(
            UpdateEvent::Progress {
                job,
                received: 120,
                total: Some(100),
                percent: Some(150),
            },
            2_100,
        );
        assert_eq!(
            rig.controller.view().percent(),
            Some(100),
            "percent is clamped"
        );
        assert_eq!(
            rig.controller.view().phase,
            Phase::Downloading {
                version: "1.21.0".to_owned(),
                received: 120,
                total: Some(100),
                percent: Some(100),
            }
        );

        rig.send_poll(
            UpdateEvent::Progress {
                job,
                received: 99,
                total: None,
                percent: None,
            },
            2_200,
        );
        assert_eq!(
            rig.controller.view().phase,
            Phase::Downloading {
                version: "1.21.0".to_owned(),
                received: 99,
                total: None,
                percent: None,
            }
        );
        assert_eq!(rig.controller.view().percent(), None);
        assert_eq!(
            rig.controller.view().action_label(),
            "正在下载新版本 1.21.0 · 点击查看"
        );

        // An event tagged with another job generation is ignored.
        rig.last_job()
            .1
            .send(UpdateEvent::Progress {
                job: job + 100,
                received: 1,
                total: Some(2),
                percent: Some(50),
            })
            .unwrap();
        rig.controller.poll(2_250);
        assert_eq!(rig.controller.view().percent(), None);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Downloading {
                version: "1.21.0".to_owned(),
                received: 99,
                total: None,
                percent: None,
            }
        );

        let (prepared, dir) = rig.prepared("1.21.0");
        let prepared_path = prepared.path.clone();
        rig.send_poll(UpdateEvent::Ready { job, prepared }, 2_400);
        let view = rig.controller.view();
        assert_eq!(
            view.phase,
            Phase::Ready {
                version: "1.21.0".to_owned()
            }
        );
        assert!(view.visible);
        assert!(view.needs_attention());
        assert_eq!(view.version(), Some("1.21.0"));
        assert_eq!(view.action_label(), "新版本 1.21.0 已备好 · 点击查看");
        assert!(prepared_path.is_file());
        assert!(rig.controller.repaint_after(2_400).is_none());

        let spawns = rig.spawn_count();
        rig.controller.poll(1_000_000_000);
        assert_eq!(
            rig.spawn_count(),
            spawns,
            "no automatic check runs while a ready update waits"
        );
        assert_eq!(
            rig.controller.view().phase,
            Phase::Ready {
                version: "1.21.0".to_owned()
            }
        );
        drop(rig);
        assert!(
            !dir.exists(),
            "dropping the controller discards a ready update"
        );
        assert!(!prepared_path.exists());
    }

    #[test]
    fn dismissing_a_download_keeps_it_running_and_ready_stays_hidden_until_opened() {
        let mut rig = Rig::enabled();
        rig.controller.check_now(50, true);
        let (job, _, cancel) = rig.last_job();
        rig.send_poll(
            UpdateEvent::UpdateFound {
                job,
                version: "1.21.0".to_owned(),
            },
            100,
        );
        assert!(rig.controller.view().visible);

        rig.controller.dismiss();
        assert!(!rig.controller.view().visible);
        assert!(
            !cancel.load(Ordering::SeqCst),
            "dismissing does not cancel the job"
        );
        assert_eq!(
            rig.controller.view().phase,
            Phase::Downloading {
                version: "1.21.0".to_owned(),
                received: 0,
                total: None,
                percent: None,
            }
        );

        rig.send_poll(
            UpdateEvent::Progress {
                job,
                received: 50,
                total: Some(100),
                percent: Some(50),
            },
            150,
        );
        assert_eq!(rig.controller.view().percent(), Some(50));
        assert!(!rig.controller.view().visible);

        let (prepared, dir) = rig.prepared("1.21.0");
        rig.send_poll(UpdateEvent::Ready { job, prepared }, 200);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Ready {
                version: "1.21.0".to_owned()
            }
        );
        assert!(!rig.controller.view().visible);
        assert!(rig.controller.view().needs_attention());
        assert!(dir.is_dir());
        assert_eq!(rig.spawn_count(), 1);

        rig.controller.icon_clicked(300);
        assert!(rig.controller.view().visible);
        assert_eq!(
            rig.spawn_count(),
            1,
            "opening a ready update never refetches"
        );
        assert!(dir.is_dir());

        rig.controller.dismiss();
        assert!(!rig.controller.view().visible);
        rig.controller.icon_clicked(350);
        assert!(rig.controller.view().visible);
        assert_eq!(rig.spawn_count(), 1);
        assert!(dir.is_dir());
    }

    #[test]
    fn the_icon_checks_from_idle_current_and_failed_but_only_reveals_busy_states() {
        // Idle -> manual check.
        let mut rig = Rig::enabled();
        rig.controller.icon_clicked(100);
        assert_eq!(rig.spawn_count(), 1);
        assert_eq!(rig.kind(0), JobKind::Check);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: true }
        );
        assert!(rig.controller.view().visible);

        // Busy checking: a click only reveals, never starts a second job.
        rig.controller.icon_clicked(110);
        assert_eq!(rig.spawn_count(), 1);

        // Current (manual) -> another manual check.
        let (job, _, _) = rig.last_job();
        rig.send_poll(UpdateEvent::NoUpdate { job }, 200);
        assert_eq!(rig.controller.view().phase, Phase::Current { manual: true });
        rig.controller.icon_clicked(300);
        assert_eq!(rig.spawn_count(), 2);
        assert_eq!(rig.kind(1), JobKind::Check);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: true }
        );
        let (job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::Failed {
                job,
                stage: FailureStage::Check,
                version: None,
                failure: UpdateFailure::Network,
            },
            400,
        );
        assert_eq!(
            rig.controller.view().phase,
            Phase::Failed {
                stage: FailureStage::Check,
                version: None,
                manual: true,
            }
        );
        // Failed -> clicking the icon retries.
        rig.controller.icon_clicked(500);
        assert_eq!(rig.spawn_count(), 3);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: true }
        );

        // An automatic check that is revealed by the icon stays automatic:
        // its NoUpdate result still hides the banner.
        let mut automatic = Rig::enabled();
        automatic.controller.poll(FIRST_CHECK_MS);
        assert!(!automatic.controller.view().visible);
        automatic.controller.icon_clicked(FIRST_CHECK_MS + 1);
        assert!(automatic.controller.view().visible);
        assert_eq!(automatic.spawn_count(), 1);
        let (job, _, _) = automatic.last_job();
        automatic.send_poll(UpdateEvent::NoUpdate { job }, FIRST_CHECK_MS + 10);
        assert_eq!(
            automatic.controller.view().phase,
            Phase::Current { manual: false }
        );
        assert!(!automatic.controller.view().visible);
    }

    #[test]
    fn ready_install_hands_off_with_exact_args_and_blocks_duplicate_actions() {
        let mut rig = Rig::enabled();
        rig.controller.icon_clicked(10);
        let (check_job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::UpdateFound {
                job: check_job,
                version: "1.21.0".to_owned(),
            },
            20,
        );
        let (prepared, dir) = rig.prepared("1.21.0");
        rig.send_poll(
            UpdateEvent::Ready {
                job: check_job,
                prepared,
            },
            30,
        );
        assert_eq!(rig.spawn_count(), 1);

        rig.controller.install_now();
        assert_eq!(rig.spawn_count(), 2);
        assert_eq!(
            rig.kind(1),
            JobKind::Install {
                version: "1.21.0".to_owned(),
                parent_pid: std::process::id(),
            }
        );
        let view = rig.controller.view();
        assert_eq!(
            view.phase,
            Phase::Installing {
                version: "1.21.0".to_owned()
            }
        );
        assert!(view.visible);
        assert!(view.is_installing());
        assert!(rig.controller.is_installing());
        assert!(!view.needs_attention());
        assert_eq!(view.version(), Some("1.21.0"));
        assert_eq!(view.action_label(), "正在安装新版本 1.21.0…");
        assert!(
            dir.is_dir(),
            "the install job now owns the prepared directory"
        );
        assert!(rig.controller.repaint_after(40).is_none());

        // A second install, icon click, manual check or dismissal is a no-op.
        rig.controller.install_now();
        rig.controller.icon_clicked(40);
        rig.controller.check_now(40, true);
        rig.controller.dismiss();
        assert_eq!(rig.spawn_count(), 2);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Installing {
                version: "1.21.0".to_owned()
            }
        );
        assert!(rig.controller.view().visible);

        let (install_job, _, _) = rig.last_job();
        assert_eq!(install_job, check_job + 1);
        rig.send_poll(UpdateEvent::InstallSpawned { job: install_job }, 50);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Installing {
                version: "1.21.0".to_owned()
            },
            "a successful hand-off never claims the new version was installed"
        );
        assert!(rig.controller.is_installing());
        assert!(rig.controller.view().visible);
        assert!(rig.controller.take_exit_request());
        assert!(!rig.controller.take_exit_request());
        assert!(rig.controller.repaint_after(50).is_none());
        let spawns = rig.spawn_count();
        rig.controller.poll(1_000_000_000);
        assert_eq!(rig.spawn_count(), spawns);

        // The fake worker still owns the prepared installer until it is dropped.
        assert!(dir.is_dir());
        drop(rig);
        assert!(!dir.exists());
    }

    #[test]
    fn install_failure_is_visible_and_a_retry_checks_again() {
        let mut rig = Rig::enabled();
        rig.controller.check_now(100, true);
        let (check_job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::UpdateFound {
                job: check_job,
                version: "1.21.0".to_owned(),
            },
            110,
        );
        let (prepared, dir) = rig.prepared("1.21.0");
        rig.send_poll(
            UpdateEvent::Ready {
                job: check_job,
                prepared,
            },
            120,
        );
        rig.controller.install_now();
        let (install_job, _, _) = rig.last_job();
        assert_eq!(install_job, check_job + 1);
        rig.send_poll(
            UpdateEvent::InstallFailed {
                job: install_job,
                version: "1.21.0".to_owned(),
                failure: UpdateFailure::Installer,
                prepared: None,
            },
            130,
        );
        let view = rig.controller.view();
        assert_eq!(
            view.phase,
            Phase::Failed {
                stage: FailureStage::Install,
                version: Some("1.21.0".to_owned()),
                manual: true,
            }
        );
        assert!(view.visible);
        assert!(!view.is_installing());
        assert!(!view.needs_attention());
        assert_eq!(view.version(), Some("1.21.0"));
        assert_eq!(view.action_label(), "上次更新未完成 · 点击重试");
        assert_eq!(
            rig.controller.repaint_after(130),
            Some(Duration::from_millis(100 + CHECK_INTERVAL_MS - 130))
        );
        assert_eq!(rig.spawn_count(), 2);
        assert!(
            dir.is_dir(),
            "the failed install job is still owned by the fake worker"
        );

        rig.controller.check_now(200, true);
        assert_eq!(rig.spawn_count(), 3);
        assert_eq!(rig.kind(2), JobKind::Check);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: true }
        );
        assert!(rig.controller.view().visible);
        assert!(rig.controller.take_exit_request() == false);
    }

    #[test]
    fn a_failed_install_spawn_drops_the_prepared_installer_and_does_not_exit() {
        let mut rig = Rig::enabled();
        rig.controller.check_now(100, true);
        let (check_job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::UpdateFound {
                job: check_job,
                version: "1.21.0".to_owned(),
            },
            110,
        );
        let (prepared, dir) = rig.prepared("1.21.0");
        rig.send_poll(
            UpdateEvent::Ready {
                job: check_job,
                prepared,
            },
            120,
        );
        assert!(dir.is_dir());
        rig.set_fail(true);
        rig.controller.install_now();
        assert_eq!(
            rig.spawn_count(),
            1,
            "the fake spawner refused the install job"
        );
        let view = rig.controller.view();
        assert_eq!(
            view.phase,
            Phase::Failed {
                stage: FailureStage::Install,
                version: Some("1.21.0".to_owned()),
                manual: true,
            }
        );
        assert!(view.visible);
        assert!(!view.is_installing());
        assert!(
            !dir.exists(),
            "a refused install job drops its prepared directory"
        );
        assert!(!rig.controller.take_exit_request());

        // Installation cannot be retried directly from the failed state;
        // clicking the icon starts a fresh check.
        rig.controller.install_now();
        assert_eq!(rig.spawn_count(), 1);
        rig.set_fail(false);
        rig.controller.icon_clicked(130);
        assert_eq!(rig.spawn_count(), 2);
        assert_eq!(rig.kind(1), JobKind::Check);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: true }
        );
    }

    #[test]
    fn a_failed_check_spawn_is_reported_and_can_be_retried() {
        let mut rig = Rig::enabled();
        rig.set_fail(true);
        rig.controller.check_now(100, true);
        assert_eq!(rig.spawn_count(), 0);
        let view = rig.controller.view();
        assert_eq!(
            view.phase,
            Phase::Failed {
                stage: FailureStage::Check,
                version: None,
                manual: true,
            }
        );
        assert!(view.visible);
        assert_eq!(
            rig.controller.repaint_after(100),
            Some(Duration::from_millis(CHECK_INTERVAL_MS))
        );
        assert!(!rig.controller.take_exit_request());

        rig.set_fail(false);
        rig.controller.check_now(200, true);
        assert_eq!(rig.spawn_count(), 1);
        assert_eq!(rig.kind(0), JobKind::Check);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: true }
        );
        assert!(rig.controller.view().visible);
    }

    #[test]
    fn a_failed_automatic_check_spawn_stays_hidden() {
        let mut rig = Rig::enabled();
        rig.set_fail(true);
        rig.controller.poll(FIRST_CHECK_MS);
        assert_eq!(rig.spawn_count(), 0);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Failed {
                stage: FailureStage::Check,
                version: None,
                manual: false,
            }
        );
        assert!(!rig.controller.view().visible);
        assert_eq!(
            rig.controller.repaint_after(FIRST_CHECK_MS),
            Some(Duration::from_millis(CHECK_INTERVAL_MS))
        );
    }

    #[test]
    fn late_events_from_an_earlier_job_are_ignored_and_its_installer_is_dropped() {
        let mut rig = Rig::enabled();
        rig.controller.check_now(100, true);
        let (first_job, first_tx, _) = rig.last_job();
        rig.send_poll(UpdateEvent::NoUpdate { job: first_job }, 200);
        assert_eq!(rig.controller.view().phase, Phase::Current { manual: true });
        rig.controller.icon_clicked(300);
        assert_eq!(rig.spawn_count(), 2);
        let (second_job, _, _) = rig.last_job();
        assert_ne!(first_job, second_job);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: true }
        );

        for event in [
            UpdateEvent::NoUpdate { job: first_job },
            UpdateEvent::UpdateFound {
                job: first_job,
                version: "9.9.9".to_owned(),
            },
            UpdateEvent::Failed {
                job: first_job,
                stage: FailureStage::Check,
                version: None,
                failure: UpdateFailure::Network,
            },
            UpdateEvent::InstallFailed {
                job: first_job,
                version: "9.9.9".to_owned(),
                failure: UpdateFailure::Installer,
                prepared: None,
            },
            UpdateEvent::InstallSpawned { job: first_job },
        ] {
            first_tx.send(event).unwrap();
        }
        let (stale_prepared, stale_dir) = rig.prepared("9.9.9");
        first_tx
            .send(UpdateEvent::Ready {
                job: first_job,
                prepared: stale_prepared,
            })
            .unwrap();
        rig.controller.poll(400);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: true }
        );
        assert!(rig.controller.view().visible);
        assert_eq!(rig.spawn_count(), 2);
        assert!(
            !stale_dir.exists(),
            "a stale Ready event is dropped, not stored"
        );
        assert!(!rig.controller.take_exit_request());

        // Events tagged with the current job but for another stage are ignored
        // as well; the real terminal event still completes the job.
        rig.last_job()
            .1
            .send(UpdateEvent::Progress {
                job: second_job,
                received: 1,
                total: Some(2),
                percent: Some(50),
            })
            .unwrap();
        rig.controller.poll(410);
        assert_eq!(
            rig.controller.view().phase,
            Phase::Checking { manual: true }
        );
        rig.send_poll(UpdateEvent::NoUpdate { job: second_job }, 420);
        assert_eq!(rig.controller.view().phase, Phase::Current { manual: true });
        assert!(rig.controller.view().visible);
    }

    #[test]
    fn disabled_controllers_never_spawn_or_react() {
        let mut rig = Rig::disabled();
        let initial = rig.controller.view();
        assert_eq!(
            initial,
            UpdateView {
                phase: Phase::Idle,
                visible: false,
                enabled: false,
                failure: None,
                reinstall: false,
            }
        );
        assert!(!rig.controller.icon_visible());
        assert!(!rig.controller.is_enabled());
        assert!(!rig.controller.is_preview());
        assert!(!rig.controller.is_installing());
        assert!(rig.controller.repaint_after(0).is_none());
        rig.controller.poll(1_000_000_000);
        assert_eq!(rig.controller.view(), initial);
        assert_eq!(rig.spawn_count(), 0);

        rig.controller.icon_clicked(1);
        rig.controller.check_now(2, true);
        rig.controller.install_now();
        rig.controller.dismiss();
        rig.controller.poll(3);
        assert_eq!(rig.controller.view(), initial);
        assert_eq!(rig.spawn_count(), 0);
        assert!(!rig.controller.take_exit_request());
        assert!(rig.controller.repaint_after(1_000_000_000).is_none());
    }

    #[test]
    fn debug_previews_project_all_phases_and_ignore_every_action() {
        for spec in [
            "idle",
            "checking",
            "downloading",
            "downloading-unknown",
            "ready",
            "ready-hidden",
            "installing",
            "current",
            "failed-check",
            "failed-download",
            "failed-install",
        ] {
            let mut controller = UpdateController::debug_preview(spec);
            let view = controller.view();
            assert!(view.enabled, "{spec} is preview-enabled");
            assert!(controller.icon_visible());
            assert!(
                !controller.is_enabled(),
                "{spec} preview never runs real jobs"
            );
            assert!(controller.is_preview());
            assert!(controller.repaint_after(0).is_none());
            let expected = match spec {
                "idle" => Phase::Idle,
                "checking" => Phase::Checking { manual: true },
                "downloading" => Phase::Downloading {
                    version: "1.21.0".to_owned(),
                    received: 42_000_000,
                    total: Some(100_000_000),
                    percent: Some(42),
                },
                "downloading-unknown" => Phase::Downloading {
                    version: "1.21.0".to_owned(),
                    received: 42_000_000,
                    total: None,
                    percent: None,
                },
                "ready" | "ready-hidden" => Phase::Ready {
                    version: "1.21.0".to_owned(),
                },
                "installing" => Phase::Installing {
                    version: "1.21.0".to_owned(),
                },
                "current" => Phase::Current { manual: true },
                "failed-check" => Phase::Failed {
                    stage: FailureStage::Check,
                    version: None,
                    manual: true,
                },
                "failed-download" => Phase::Failed {
                    stage: FailureStage::Download,
                    version: Some("1.21.0".to_owned()),
                    manual: true,
                },
                "failed-install" => Phase::Failed {
                    stage: FailureStage::Install,
                    version: Some("1.21.0".to_owned()),
                    manual: true,
                },
                _ => unreachable!(),
            };
            assert_eq!(view.phase, expected, "{spec}");
            assert_eq!(
                view.visible,
                spec != "idle" && spec != "ready-hidden",
                "{spec} visibility"
            );
            assert_eq!(
                view.needs_attention(),
                matches!(
                    spec,
                    "downloading" | "downloading-unknown" | "ready" | "ready-hidden"
                ),
                "{spec} attention dot"
            );
            let label = match spec {
                "idle" => "检查更新",
                "checking" => "正在检查更新…",
                "downloading" => "正在下载新版本 1.21.0 · 42% · 点击查看",
                "downloading-unknown" => "正在下载新版本 1.21.0 · 点击查看",
                "ready" | "ready-hidden" => "新版本 1.21.0 已备好 · 点击查看",
                "installing" => "正在安装新版本 1.21.0…",
                "current" => "已是最新版本 · 点击再次检查",
                _ => "上次更新未完成 · 点击重试",
            };
            assert_eq!(view.action_label(), label, "{spec} tooltip");

            let before = controller.view();
            controller.icon_clicked(100);
            controller.check_now(100, true);
            controller.install_now();
            controller.dismiss();
            controller.poll(1_000_000_000);
            assert_eq!(controller.view(), before, "{spec} ignores UI actions");
            assert!(!controller.take_exit_request());
        }
    }

    #[test]
    fn dropping_a_busy_controller_signals_cancellation() {
        let mut rig = Rig::enabled();
        rig.controller.check_now(100, true);
        let (_, _, cancel) = rig.last_job();
        assert!(!cancel.load(Ordering::SeqCst));
        drop(rig);
        assert!(cancel.load(Ordering::SeqCst), "Drop cancels the active job");
    }

    #[test]
    fn dropping_a_ready_controller_removes_the_prepared_directory() {
        let mut rig = Rig::enabled();
        rig.controller.check_now(100, true);
        let (job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::UpdateFound {
                job,
                version: "1.21.0".to_owned(),
            },
            110,
        );
        let (prepared, dir) = rig.prepared("1.21.0");
        rig.send_poll(UpdateEvent::Ready { job, prepared }, 120);
        assert!(dir.is_dir());
        drop(rig);
        assert!(!dir.exists());
    }

    #[test]
    fn retained_install_failure_retries_the_installer_without_downloading_again() {
        let mut rig = Rig::enabled();
        rig.controller.check_now(100, true);
        let (check_job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::UpdateFound {
                job: check_job,
                version: "1.21.0".to_owned(),
            },
            110,
        );
        let (prepared, _first_dir) = rig.prepared("1.21.0");
        rig.send_poll(
            UpdateEvent::Ready {
                job: check_job,
                prepared,
            },
            120,
        );
        rig.controller.install_now();
        let (install_job, _, _) = rig.last_job();
        assert_eq!(rig.spawn_count(), 2);

        // The install job returns its verified installer after the launcher
        // failed to start it.
        let (prepared, dir) = rig.prepared("1.21.0");
        rig.send_poll(
            UpdateEvent::InstallFailed {
                job: install_job,
                version: "1.21.0".to_owned(),
                failure: UpdateFailure::Installer,
                prepared: Some(prepared),
            },
            130,
        );
        let view = rig.controller.view();
        assert_eq!(view.failure, Some(UpdateFailure::Installer));
        assert!(view.reinstall, "the retained installer can be relaunched");
        assert!(dir.is_dir());
        assert_eq!(rig.spawn_count(), 2);

        rig.controller.retry(200, true);
        assert_eq!(
            rig.spawn_count(),
            3,
            "retry relaunches the installer instead of starting a check"
        );
        assert_eq!(
            rig.kind(2),
            JobKind::Install {
                version: "1.21.0".to_owned(),
                parent_pid: std::process::id(),
            }
        );
        assert_eq!(
            rig.controller.view().phase,
            Phase::Installing {
                version: "1.21.0".to_owned()
            }
        );
        assert_eq!(rig.controller.view().failure, None);
        assert!(
            dir.is_dir(),
            "the prepared installer moved into the new job"
        );
        drop(rig);
        assert!(
            !dir.exists(),
            "dropping the rig still cleans the retained directory"
        );
    }

    #[test]
    fn a_failure_reason_survives_until_the_next_job_and_icon_retry_uses_it() {
        let mut rig = Rig::enabled();
        rig.controller.check_now(100, true);
        let (job, _, _) = rig.last_job();
        rig.send_poll(
            UpdateEvent::Failed {
                job,
                stage: FailureStage::Check,
                version: None,
                failure: UpdateFailure::Manifest,
            },
            110,
        );
        let view = rig.controller.view();
        assert_eq!(view.failure, Some(UpdateFailure::Manifest));
        assert!(!view.reinstall);

        // A check failure with no retained installer falls back to a fresh
        // check on retry, and that new job clears the reason.
        rig.controller.retry(120, true);
        assert_eq!(rig.spawn_count(), 2);
        assert_eq!(rig.kind(1), JobKind::Check);
        let view = rig.controller.view();
        assert_eq!(view.failure, None);
        assert_eq!(view.phase, Phase::Checking { manual: true });
    }
}
