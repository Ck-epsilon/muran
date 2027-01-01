//! 「收件」：把一个 asmr.one 作品地址变成一条经过校验的本地下载。
//!
//! The browser hands us only a work reference. The public catalogue answers
//! with its real file tree; the user chooses one audio quality and we receive
//! that audio together with the work's public subtitles, illustrations and
//! documents. Files are only renamed into the room once every byte is
//! assembled and has the right length. The current directory requires a short
//! anonymous guest token: we obtain it from the normal sign-in endpoint, keep
//! it only in process memory and reuse it until it expires. No browser
//! cookies, personal account or saved credentials are involved. Media itself
//! is fetched from the catalogue's public CDN without that token.

use reqwest::header::{
    HeaderMap, ACCEPT, ACCEPT_ENCODING, AUTHORIZATION, CONTENT_LENGTH, CONTENT_RANGE, ETAG,
    IF_RANGE, ORIGIN, RANGE, REFERER,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const INCOMING_DIR: &str = ".muran-incoming";
/// Library deletions first rename one work folder into the app-owned incoming
/// area. These tombstones are never download tasks; a launch retries their
/// cleanup if the process could not finish removing one last time.
pub(crate) const PENDING_DELETE_PREFIX: &str = "deleting-";
const RAW_DIR: &str = "work";
const READY_DIR: &str = "ready";
const MAX_CONNECTIONS: usize = 8;
const MIN_CHUNK: u64 = 512 * 1024;
const COPY_BUFFER: usize = 128 * 1024;
const MANIFEST_VERSION: u32 = 1;
const PROBE_ATTEMPTS: usize = 4;
const TRANSIENT_ATTEMPTS: u32 = 4;
#[cfg(not(test))]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg(test)]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
/// Reqwest's timeout is per read. A source that pauses once must not lose the
/// whole response when that single read takes longer than the slice; keep
/// waiting on the same response for this long without receiving any bytes.
/// Cancellation and pause are still checked after every slice.
#[cfg(not(test))]
const DOWNLOAD_IDLE_LIMIT: Duration = Duration::from_secs(120);
#[cfg(test)]
const DOWNLOAD_IDLE_LIMIT: Duration = Duration::from_secs(5);
const CHUNK_ATTEMPTS: u32 = 8;
const DEFAULT_API: &[&str] = &[
    "https://api.asmr-300.com/api",
    "https://api.asmr-200.com/api",
    "https://api.asmr.one/api",
];

/// A plain guest session, as published by the directory's normal sign-in
/// endpoint. It is not a personal credential and is never written to disk.
#[derive(Clone)]
struct ApiSession {
    base: String,
    token: String,
}

static API_SESSION: Mutex<Option<ApiSession>> = Mutex::new(None);

static TASK_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferExtrasView {
    pub images: u32,
    pub subtitles: u32,
    pub documents: u32,
    pub total_bytes: u64,
    /// Named subtitle candidates that matched a selected track but were not
    /// included because the one-subtitle-per-track rule selected another.
    #[serde(default)]
    pub skipped_subtitles: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferOptionView {
    pub id: String,
    pub label: String,
    pub format: String,
    pub file_count: u32,
    pub total_bytes: u64,
    pub extras: TransferExtrasView,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferInspection {
    pub work_id: String,
    pub title: String,
    pub suggested_folder: String,
    pub existing_folder: bool,
    pub options: Vec<TransferOptionView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferFilePlan {
    pub relative_path: String,
    pub url: String,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferPlan {
    pub task_id: String,
    pub work_id: String,
    pub title: String,
    pub folder_name: String,
    pub option_label: String,
    pub files: Vec<TransferFilePlan>,
    pub total_bytes: u64,
    /// 2 means each `relative_path` already includes its organized role folder
    /// (音频 / 封面 / 字幕 / 资料). 3 is the opted-out layout: every selected
    /// file keeps its sanitized original name directly in one work folder,
    /// without role folders or a layout marker. Missing values are paused
    /// v1.2 plans whose audio-only paths still need the legacy 音频 prefix.
    #[serde(default)]
    pub layout_version: u32,
    #[serde(default)]
    pub audio_file_count: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferView {
    pub id: String,
    pub work_id: String,
    pub title: String,
    pub folder_name: String,
    pub option_label: String,
    pub status: String,
    /// Only meaningful while downloading: every byte is already on disk and
    /// the worker is finishing the final assembly/organizing, not receiving.
    pub phase: String,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub speed_bps: u64,
    pub peak_bps: u64,
    pub files_total: u32,
    pub files_done: u32,
    pub audio_files: u32,
    pub supplementary_files: u32,
    pub connections: u8,
    pub current_file: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Status {
    Downloading = 0,
    Pausing = 1,
    Paused = 2,
    Done = 3,
    Failed = 4,
    Cancelling = 5,
    Cancelled = 6,
}

impl Status {
    fn parse(value: u8) -> Self {
        match value {
            0 => Self::Downloading,
            1 => Self::Pausing,
            2 => Self::Paused,
            3 => Self::Done,
            4 => Self::Failed,
            5 => Self::Cancelling,
            _ => Self::Cancelled,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Downloading => "downloading",
            Self::Pausing => "pausing",
            Self::Paused => "paused",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelling => "cancelling",
            Self::Cancelled => "cancelled",
        }
    }
}

struct Sampler {
    at: Instant,
    done: u64,
    speed: u64,
}

struct Live {
    status: AtomicU8,
    done: AtomicU64,
    /// Bytes actually received from the network in the current worker run.
    /// Restored bytes and already assembled files update `done`, never this.
    traffic: AtomicU64,
    files_done: AtomicU32,
    connections: AtomicU8,
    peak_bps: AtomicU64,
    current: Mutex<Option<String>>,
    sampler: Mutex<Sampler>,
}

impl Live {
    fn new() -> Self {
        Self {
            status: AtomicU8::new(Status::Downloading as u8),
            done: AtomicU64::new(0),
            traffic: AtomicU64::new(0),
            files_done: AtomicU32::new(0),
            connections: AtomicU8::new(0),
            peak_bps: AtomicU64::new(0),
            current: Mutex::new(None),
            sampler: Mutex::new(Sampler {
                at: Instant::now(),
                done: 0,
                speed: 0,
            }),
        }
    }

    fn status(&self) -> Status {
        Status::parse(self.status.load(Ordering::Acquire))
    }

    fn set_status(&self, status: Status) {
        self.status.store(status as u8, Ordering::Release);
    }

    fn sample(&self) -> (u64, u64) {
        let active = self.status() == Status::Downloading;
        let mut sampler = lock(&self.sampler);
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(sampler.at);
        if elapsed >= Duration::from_millis(120) {
            let done = self.traffic.load(Ordering::Relaxed);
            if active {
                let bytes = done.saturating_sub(sampler.done) as f64;
                let speed = (bytes / elapsed.as_secs_f64().max(0.001)).round() as u64;
                sampler.speed = speed;
                let previous = self.peak_bps.load(Ordering::Relaxed);
                if speed > previous {
                    self.peak_bps.store(speed, Ordering::Relaxed);
                }
            } else {
                sampler.speed = 0;
            }
            sampler.at = now;
            sampler.done = done;
        }
        let speed = if active { sampler.speed } else { 0 };
        (speed, self.peak_bps.load(Ordering::Relaxed))
    }

    fn reset_sampler(&self) {
        let mut sampler = lock(&self.sampler);
        sampler.at = Instant::now();
        sampler.done = self.traffic.load(Ordering::Relaxed);
        sampler.speed = 0;
    }

    /// A cancelled receipt is terminal: its removed staging is not progress
    /// the user can resume, so a cancelled card must not keep drawing the
    /// bytes/files of the transfer it just discarded.
    fn clear_progress(&self) {
        self.done.store(0, Ordering::Relaxed);
        self.files_done.store(0, Ordering::Relaxed);
    }
}

/// One budget for every HTTP connection in a receive, across all files.
/// Threads waiting for a turn do not count as connected; the permit is held
/// only while a request is in flight, so retries and finished files yield
/// their place to other audio instead of leaving bandwidth unused.
struct NetworkGate {
    active: Mutex<usize>,
    released: Condvar,
}

struct NetworkPermit<'a> {
    gate: &'a NetworkGate,
    live: &'a Live,
}

impl NetworkGate {
    fn new() -> Self {
        Self {
            active: Mutex::new(0),
            released: Condvar::new(),
        }
    }

    fn enter<'a>(
        &'a self,
        live: &'a Live,
        control: &Control,
        abort: &AtomicBool,
    ) -> Result<NetworkPermit<'a>, String> {
        let mut active = lock(&self.active);
        loop {
            if control.stopped() {
                return Err("paused".into());
            }
            if abort.load(Ordering::Acquire) {
                return Err("stopped".into());
            }
            if *active < MAX_CONNECTIONS {
                *active += 1;
                live.connections.fetch_add(1, Ordering::Relaxed);
                return Ok(NetworkPermit { gate: self, live });
            }
            let (next, _) = self
                .released
                .wait_timeout(active, Duration::from_millis(30))
                .map_err(|_| "连接调度意外停止了".to_string())?;
            active = next;
        }
    }
}

impl Drop for NetworkPermit<'_> {
    fn drop(&mut self) {
        let mut active = lock(&self.gate.active);
        *active = active.saturating_sub(1);
        self.live.connections.fetch_sub(1, Ordering::Relaxed);
        drop(active);
        self.gate.released.notify_one();
    }
}

struct Control {
    pause: AtomicBool,
    cancel: AtomicBool,
}

impl Control {
    fn new() -> Self {
        Self {
            pause: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
        }
    }

    fn stopped(&self) -> bool {
        self.pause.load(Ordering::Acquire) || self.cancel.load(Ordering::Acquire)
    }
}

struct Task {
    plan: TransferPlan,
    root: PathBuf,
    live: Arc<Live>,
    control: Option<Arc<Control>>,
    error: Arc<Mutex<Option<String>>>,
}

impl Task {
    fn view(&self) -> TransferView {
        let status = self.live.status();
        let done = self
            .live
            .done
            .load(Ordering::Relaxed)
            .min(self.plan.total_bytes);
        let (speed, peak) = self.live.sample();
        let connections = if status == Status::Downloading {
            self.live.connections.load(Ordering::Relaxed)
        } else {
            0
        };
        let phase = if status != Status::Downloading {
            "idle"
        } else if connections > 0 {
            "receiving"
        } else if done >= self.plan.total_bytes {
            "finishing"
        } else {
            "connecting"
        };
        let files_total = self.plan.files.len() as u32;
        let audio_files = if self.plan.audio_file_count > 0 {
            self.plan.audio_file_count.min(files_total)
        } else {
            files_total
        };
        TransferView {
            id: self.plan.task_id.clone(),
            work_id: self.plan.work_id.clone(),
            title: self.plan.title.clone(),
            folder_name: self.plan.folder_name.clone(),
            option_label: self.plan.option_label.clone(),
            status: status.as_str().into(),
            phase: phase.into(),
            total_bytes: self.plan.total_bytes,
            done_bytes: if status == Status::Done {
                self.plan.total_bytes
            } else {
                done
            },
            speed_bps: speed,
            peak_bps: peak,
            files_total,
            files_done: self.live.files_done.load(Ordering::Relaxed),
            audio_files,
            supplementary_files: files_total.saturating_sub(audio_files),
            connections,
            current_file: lock(&self.live.current).clone(),
            error: lock(&self.error).clone(),
        }
    }

    fn staging(&self) -> PathBuf {
        self.root.join(INCOMING_DIR).join(&self.plan.task_id)
    }
}

struct Inner {
    tasks: Mutex<Vec<Task>>,
}

#[derive(Clone)]
pub struct Transfers {
    inner: Arc<Inner>,
}

impl Transfers {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                tasks: Mutex::new(Vec::new()),
            }),
        }
    }

    pub fn views(&self) -> Vec<TransferView> {
        lock(&self.inner.tasks).iter().map(Task::view).collect()
    }

    /// Tasks left by a previous process are never silently continued on
    /// launch. A saved pause (or an abruptly interrupted run) comes back as a
    /// resumable paused task; a failure the worker already recorded stays
    /// visibly failed until the user chooses to retry. Completed byte ranges
    /// remain on disk in both cases.
    pub fn recover(&self, root: &Path) -> Vec<String> {
        let mut cleanup_warnings = Vec::new();
        let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let incoming = root.join(INCOMING_DIR);
        let Ok(entries) = fs::read_dir(&incoming) else {
            return cleanup_warnings;
        };
        for entry in entries.filter_map(Result::ok) {
            if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                continue;
            }
            let directory = entry.path();
            let Some(name) = directory.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if name.starts_with(PENDING_DELETE_PREFIX) {
                if let Err(error) = fs::remove_dir_all(&directory) {
                    cleanup_warnings.push(format!(
                        "上次已从馆藏删除的作品，原文件仍没能全部清理（{error}）。下次启动还会再试；如果仍然失败，请关闭占用这些文件的程序，或检查聆听文件夹的权限。"
                    ));
                }
                continue;
            }
            let Ok(text) = fs::read_to_string(directory.join("manifest.json")) else {
                continue;
            };
            let Ok(manifest) = serde_json::from_str::<Manifest>(&text) else {
                continue;
            };
            if manifest.version != MANIFEST_VERSION
                || manifest.plan.task_id != name
                || !valid_plan(&manifest.plan)
            {
                continue;
            }
            // `ready` is created with the task and stays present while bytes are
            // downloading or being organized. Its absence plus a library folder
            // means the final rename happened, including when the process died
            // before it could persist `done` or clean the staging directory.
            let promoted_without_ready = !directory.join(READY_DIR).exists()
                && root.join(&manifest.plan.folder_name).is_dir();
            let committed = manifest.status == "done" || promoted_without_ready;
            let ending_cancel = matches!(manifest.status.as_str(), "cancelled" | "cancelling")
                && !promoted_without_ready;
            if committed || ending_cancel {
                // The final folder is already committed. A transient file
                // lock may have prevented cleanup, or the process may have
                // stopped between rename and the committed manifest write.
                // Finish housekeeping, never resurrect it as a paused task.
                if let Err(error) = cleanup_task_directory(&directory) {
                    // A persistent lock or permission problem must not hide
                    // the leftover staging forever. Restore a terminal card
                    // whose dismiss action is the explicit cleanup retry.
                    if lock(&self.inner.tasks)
                        .iter()
                        .any(|task| task.plan.task_id == manifest.plan.task_id)
                    {
                        continue;
                    }
                    let live = Arc::new(Live::new());
                    if committed {
                        live.set_status(Status::Done);
                        live.done
                            .store(manifest.plan.total_bytes, Ordering::Relaxed);
                        live.files_done
                            .store(manifest.plan.files.len() as u32, Ordering::Relaxed);
                    } else {
                        live.set_status(Status::Cancelled);
                        live.clear_progress();
                    }
                    live.reset_sampler();
                    let message = if committed {
                        manifest.error.unwrap_or_else(|| {
                            format!(
                                "作品已经完整入馆，但临时文件仍没清干净（{error}）。可以点「重试清理」；下次启动也会再试。"
                            )
                        })
                    } else {
                        format!(
                            "收件已经取消，但临时文件仍没清干净（{error}）。可以点「重试清理」；下次启动也会再试。"
                        )
                    };
                    lock(&self.inner.tasks).push(Task {
                        root: root.clone(),
                        plan: manifest.plan,
                        live,
                        control: None,
                        error: Arc::new(Mutex::new(Some(message))),
                    });
                }
                continue;
            }
            if lock(&self.inner.tasks)
                .iter()
                .any(|task| task.plan.task_id == manifest.plan.task_id)
            {
                continue;
            }
            let failed = manifest.status == "failed";
            let live = Arc::new(Live::new());
            live.set_status(if failed {
                Status::Failed
            } else {
                Status::Paused
            });
            let (done, files_done) = progress_on_disk(&directory, &manifest.plan);
            live.done.store(done, Ordering::Relaxed);
            live.files_done.store(files_done, Ordering::Relaxed);
            live.reset_sampler();
            // A normal pause is not an error. Older builds also wrote a
            // "still unfinished" note into `error` for every restored task, so
            // clear any stale note on non-failed records. Only a failure the
            // worker actually persisted keeps an error and its failed card.
            let message = failed.then(|| {
                manifest.error.unwrap_or_else(|| {
                    "上次收件没能完成，已经替你留在原地。点「再试一次」从头收这次任务。".into()
                })
            });
            lock(&self.inner.tasks).push(Task {
                root: root.clone(),
                plan: manifest.plan,
                live,
                control: None,
                error: Arc::new(Mutex::new(message)),
            });
        }
        cleanup_warnings
    }

    pub fn start(
        &self,
        root: &Path,
        plan: TransferPlan,
        on_complete: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<TransferView, String> {
        if !valid_plan(&plan) {
            return Err("收件目录的信息不完整，请重新把作品地址拖进来。".into());
        }
        let root = fs::canonicalize(root).map_err(|_| "聆听文件夹现在打不开。".to_string())?;
        let mut tasks = lock(&self.inner.tasks);
        if tasks.iter().any(|task| {
            task.plan.task_id == plan.task_id
                || (task.root == root
                    && task.plan.folder_name == plan.folder_name
                    && matches!(
                        task.live.status(),
                        Status::Downloading | Status::Pausing | Status::Paused | Status::Failed
                    ))
        }) {
            return Err("这部作品已经有一份下载在原地，请先从收件里接着收或取消它。".into());
        }
        let staging = root.join(INCOMING_DIR).join(&plan.task_id);
        fs::create_dir_all(staging.join(RAW_DIR))
            .and_then(|()| fs::create_dir_all(staging.join(READY_DIR)))
            .map_err(|error| format!("没能准备收件目录：{error}"))?;
        let live = Arc::new(Live::new());
        let control = Arc::new(Control::new());
        let task = Task {
            plan: plan.clone(),
            root: root.clone(),
            live: live.clone(),
            control: Some(control.clone()),
            error: Arc::new(Mutex::new(None)),
        };
        if let Err(error) = persist_task(&task) {
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("没能记下这次收件：{error}"));
        }
        let view = task.view();
        tasks.push(task);
        let inner = self.inner.clone();
        let id = plan.task_id;
        let worker_id = id.clone();
        let spawn = thread::Builder::new()
            .name("muran-receive".into())
            .spawn(move || worker_main(inner, &worker_id, control, on_complete));
        if let Err(error) = spawn {
            tasks.retain(|task| task.plan.task_id != id);
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("没能开始收件：{error}"));
        }
        Ok(view)
    }

    pub fn pause(&self, id: &str) -> Result<(), String> {
        // The worker commits terminal states under this same lock. Setting the
        // flag and moving a still-running task to pausing in one critical
        // section cannot hit a retired worker from an earlier run.
        let tasks = lock(&self.inner.tasks);
        let task = tasks
            .iter()
            .find(|task| task.plan.task_id == id)
            .ok_or_else(|| "这件已经没有在收件台上了。".to_string())?;
        if let Some(control) = &task.control {
            let _ = task.live.status.compare_exchange(
                Status::Downloading as u8,
                Status::Pausing as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            if task.live.status() == Status::Pausing {
                control.pause.store(true, Ordering::Release);
            }
        }
        Ok(())
    }

    pub fn resume(
        &self,
        id: &str,
        on_complete: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<(), String> {
        let (root, plan, live, control) = {
            let mut tasks = lock(&self.inner.tasks);
            let index = tasks
                .iter()
                .position(|task| task.plan.task_id == id)
                .ok_or_else(|| "这件已经没有在收件台上了。".to_string())?;
            if tasks[index].control.is_some()
                || !matches!(tasks[index].live.status(), Status::Paused | Status::Failed)
            {
                return Ok(());
            }
            let root = tasks[index].root.clone();
            let folder = tasks[index].plan.folder_name.clone();
            if tasks.iter().enumerate().any(|(other_index, other)| {
                other_index != index
                    && other.root == root
                    && other.plan.folder_name == folder
                    && matches!(
                        other.live.status(),
                        Status::Downloading | Status::Pausing | Status::Paused | Status::Failed
                    )
            }) {
                return Err("同一部作品已经另有一份在收件，请先处理那一份。".into());
            }
            let task = &mut tasks[index];
            *lock(&task.error) = None;
            let live = task.live.clone();
            live.set_status(Status::Downloading);
            live.reset_sampler();
            let control = Arc::new(Control::new());
            task.control = Some(control.clone());
            (root, task.plan.clone(), live.clone(), control)
        };
        let fresh = Task {
            plan: plan.clone(),
            root: root.clone(),
            live,
            control: Some(control.clone()),
            error: Arc::new(Mutex::new(None)),
        };
        if let Err(message) = persist_task(&fresh) {
            let mut tasks = lock(&self.inner.tasks);
            if let Some(task) = tasks.iter_mut().find(|task| task.plan.task_id == id) {
                task.live.set_status(Status::Failed);
                task.control = None;
                *lock(&task.error) = Some(message);
            }
            return Err("没能继续这次收件，请检查数据目录权限。".into());
        }
        let inner = self.inner.clone();
        let owned_id = id.to_string();
        if let Err(error) = thread::Builder::new()
            .name("muran-receive".into())
            .spawn(move || worker_main(inner, &owned_id, control, on_complete))
        {
            let mut tasks = lock(&self.inner.tasks);
            if let Some(task) = tasks.iter_mut().find(|task| task.plan.task_id == id) {
                task.live.set_status(Status::Failed);
                task.control = None;
                *lock(&task.error) = Some(format!("没能继续收件：{error}"));
            }
            return Err("没能继续这次收件。".into());
        }
        Ok(())
    }

    pub fn cancel(&self, id: &str) -> Result<(), String> {
        let staging = {
            let tasks = lock(&self.inner.tasks);
            let task = tasks
                .iter()
                .find(|task| task.plan.task_id == id)
                .ok_or_else(|| "这件已经没有在收件台上了。".to_string())?;
            let status = task.live.status();
            if matches!(status, Status::Done | Status::Cancelled) {
                return Ok(());
            }
            if let Some(control) = &task.control {
                // The worker commits terminal states under this same lock.
                // Flags first: once it sees them it owns the cleanup and the
                // final Cancelled (or an already-committed success) state.
                control.cancel.store(true, Ordering::Release);
                control.pause.store(true, Ordering::Release);
                task.live.set_status(Status::Cancelling);
                return Ok(());
            }
            // A workerless task is paused or failed. Pausing/cancelling here
            // makes a concurrent second cancel/resume a no-op until cleanup
            // finishes, without holding the manager lock over disk I/O.
            if status == Status::Cancelling {
                return Ok(());
            }
            task.live.set_status(Status::Cancelling);
            task.staging()
        };
        if let Err(error) = cleanup_task_directory(&staging) {
            let message =
                format!("收件已经取消，但没能清掉未收完的暂存：{error}。可以点「重试清理」。");
            let tasks = lock(&self.inner.tasks);
            if let Some(task) = tasks.iter().find(|task| task.plan.task_id == id) {
                if task.control.is_none() && task.live.status() == Status::Cancelling {
                    // The transfer has stopped and was explicitly discarded.
                    // A leftover directory is a cleanup warning on a terminal
                    // card, never a retryable transfer or a paused task.
                    task.live.set_status(Status::Cancelled);
                    task.live.connections.store(0, Ordering::Relaxed);
                    task.live.clear_progress();
                    *lock(&task.live.current) = None;
                    *lock(&task.error) = Some(message.clone());
                    let _ = persist_task(task);
                }
            }
            return Err(message);
        }
        let tasks = lock(&self.inner.tasks);
        if let Some(task) = tasks.iter().find(|task| task.plan.task_id == id) {
            if task.control.is_none() && task.live.status() == Status::Cancelling {
                task.live.set_status(Status::Cancelled);
                task.live.connections.store(0, Ordering::Relaxed);
                task.live.clear_progress();
                *lock(&task.live.current) = None;
                *lock(&task.error) = None;
            }
        }
        Ok(())
    }

    pub fn dismiss(&self, id: &str) -> Result<(), String> {
        let mut tasks = lock(&self.inner.tasks);
        let Some(index) = tasks.iter().position(|task| task.plan.task_id == id) else {
            return Ok(());
        };
        if tasks[index].control.is_some()
            || matches!(
                tasks[index].live.status(),
                Status::Downloading | Status::Pausing | Status::Paused | Status::Cancelling
            )
        {
            return Err("这件还在收件，先取消它或等它收完。".into());
        }
        let staging = tasks[index].staging();
        cleanup_task_directory(&staging).map_err(|error| {
            format!("没能清掉这件收件的暂存：{error}。可以稍后再点一次「重试清理」。")
        })?;
        tasks.remove(index);
        Ok(())
    }

    pub fn pause_for_shutdown(&self) {
        let tasks = lock(&self.inner.tasks);
        for task in tasks.iter() {
            if let Some(control) = &task.control {
                control.pause.store(true, Ordering::Release);
                let _ = task.live.status.compare_exchange(
                    Status::Downloading as u8,
                    Status::Pausing as u8,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    version: u32,
    plan: TransferPlan,
    status: String,
    error: Option<String>,
}

fn manifest_path(staging: &Path) -> PathBuf {
    staging.join("manifest.json")
}

fn progress_on_disk(staging: &Path, plan: &TransferPlan) -> (u64, u32) {
    let work = staging.join(RAW_DIR);
    let parts = staging.join("parts");
    let mut done = 0u64;
    let mut files_done = 0u32;
    for (index, file) in plan.files.iter().enumerate() {
        let target = work.join(&file.relative_path);
        if target
            .metadata()
            .map(|meta| meta.len() == file.size)
            .unwrap_or(false)
        {
            done = done.saturating_add(file.size);
            files_done = files_done.saturating_add(1);
            continue;
        }
        if let Ok(entries) = fs::read_dir(parts.join(index.to_string())) {
            let partial: u64 = entries
                .filter_map(Result::ok)
                .filter_map(|entry| entry.metadata().ok())
                .filter(|meta| meta.is_file())
                .map(|meta| meta.len())
                .sum();
            done = done.saturating_add(partial.min(file.size));
        }
    }
    (done.min(plan.total_bytes), files_done)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temporary = path.with_extension("json.tmp");
    let mut file = File::create(&temporary).map_err(|error| error.to_string())?;
    file.write_all(bytes).map_err(|error| error.to_string())?;
    file.sync_all().map_err(|error| error.to_string())?;
    drop(file);
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let replace = temporary
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>();
        let destination = path
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>();
        // Unlike remove-then-rename, this replaces the old manifest in one
        // filesystem operation. A crash leaves either the previous complete
        // manifest or the new one, never a gap in which both are missing.
        let moved = unsafe {
            windows_sys::Win32::Storage::FileSystem::MoveFileExW(
                replace.as_ptr(),
                destination.as_ptr(),
                windows_sys::Win32::Storage::FileSystem::MOVEFILE_REPLACE_EXISTING
                    | windows_sys::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH,
            )
        };
        if moved == 0 {
            let error = std::io::Error::last_os_error();
            let _ = fs::remove_file(&temporary);
            return Err(error.to_string());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::rename(&temporary, path).map_err(|error| error.to_string())
    }
}

fn persist_task(task: &Task) -> Result<(), String> {
    let staging = task.staging();
    fs::create_dir_all(&staging).map_err(|error| error.to_string())?;
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        plan: task.plan.clone(),
        status: task.live.status().as_str().into(),
        error: lock(&task.error).clone(),
    };
    let text = serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?;
    write_atomic(&manifest_path(&staging), &text)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn api_bases() -> Vec<String> {
    if let Ok(explicit) = std::env::var("MURAN_ASMR_API_BASE") {
        let explicit = explicit.trim().trim_end_matches('/');
        if !explicit.is_empty() {
            return vec![explicit.to_string()];
        }
    }
    DEFAULT_API.iter().map(|value| value.to_string()).collect()
}

fn api_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .user_agent(concat!("Muran/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(22))
        .build()
        .map_err(|error| format!("没能准备网络连接：{}", error.without_url()))
}

fn api_login(client: &reqwest::blocking::Client, base: &str) -> Result<String, String> {
    let response = client
        .post(format!("{}/auth/me", base.trim_end_matches('/')))
        .header(ACCEPT, "application/json, text/plain, */*")
        .header(ORIGIN, "https://asmr.one")
        .header(REFERER, "https://asmr.one/")
        .json(&serde_json::json!({"name": "guest", "password": "guest"}))
        .send()
        .map_err(|error| {
            if error.is_timeout() {
                "目录服务响应超时".to_string()
            } else {
                "这一侧连不上目录服务".to_string()
            }
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "目录服务的匿名访客登记暂时回复 {}",
            status.as_u16()
        ));
    }
    let reply = response
        .json::<Value>()
        .map_err(|_| "目录服务回了一段读不懂的内容".to_string())?;
    reply
        .get("token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "目录服务没有给出匿名访客凭证".to_string())
}

fn download_client() -> Result<reqwest::blocking::Client, String> {
    let redirects = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            attempt.error("文件地址转接次数太多")
        } else if valid_media_url(attempt.url().as_str()) {
            attempt.follow()
        } else {
            attempt.error("文件地址转到了未获允许的来源")
        }
    });
    reqwest::blocking::Client::builder()
        .user_agent(concat!("Muran/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(REQUEST_TIMEOUT)
        .redirect(redirects)
        .build()
        .map_err(|error| format!("没能准备下载连接：{}", error.without_url()))
}

fn api_json(path: &str) -> Result<Value, String> {
    let client = api_client()?;
    let mut last = "没有收到回答".to_string();
    // An explicit base is the offline test seam. Real public directory bases
    // use the normal guest registration described at the top of this module.
    let guest = std::env::var("MURAN_ASMR_API_BASE").is_err();
    for base in api_bases() {
        let url = format!("{}{}", base.trim_end_matches('/'), path);
        let mut token = None;
        if guest {
            if let Some(session) = lock(&API_SESSION).clone() {
                if session.base == base {
                    token = Some(session.token);
                }
            }
            if token.is_none() {
                match api_login(&client, &base) {
                    Ok(fresh) => {
                        *lock(&API_SESSION) = Some(ApiSession {
                            base: base.clone(),
                            token: fresh.clone(),
                        });
                        token = Some(fresh);
                    }
                    Err(reason) => {
                        last = reason;
                        continue;
                    }
                }
            }
        }
        let request = |token: Option<&str>| {
            let mut request = client
                .get(&url)
                .header(ACCEPT, "application/json, text/plain, */*");
            if let Some(token) = token {
                request = request.header(AUTHORIZATION, format!("Bearer {token}"));
            }
            request.send()
        };
        let mut sent = request(token.as_deref());
        if guest
            && sent
                .as_ref()
                .is_ok_and(|reply| matches!(reply.status().as_u16(), 401 | 403))
        {
            // A guest token can expire while the app is open. Forget it and
            // retry this same request once with a newly issued token.
            *lock(&API_SESSION) = None;
            match api_login(&client, &base) {
                Ok(fresh) => {
                    *lock(&API_SESSION) = Some(ApiSession {
                        base: base.clone(),
                        token: fresh.clone(),
                    });
                    sent = request(Some(&fresh));
                }
                Err(reason) => {
                    last = reason;
                    continue;
                }
            }
        }
        match sent {
            Ok(response) => {
                let status = response.status();
                if status.is_success() {
                    match response.json::<Value>() {
                        Ok(value) => return Ok(value),
                        Err(_) => {
                            last = "目录服务回了一段读不懂的内容".into();
                        }
                    }
                } else if status.as_u16() == 404 {
                    return Err("公开目录里没有这部作品，可能编号有误或已经下架。".into());
                } else if status.as_u16() == 400 {
                    return Err("这个作品编号没有被公开目录接受。".into());
                } else {
                    last = format!("目录服务暂时回复 {}", status.as_u16());
                }
            }
            Err(error) => {
                last = if error.is_timeout() {
                    "目录服务响应超时".into()
                } else {
                    "这一侧连不上目录服务".into()
                };
            }
        }
    }
    Err(format!(
        "没能读到 asmr.one 的公开目录（{last}）。请检查网络后再拖一次。"
    ))
}

fn normalize_work_id(raw: &str) -> Option<String> {
    let raw = raw.trim().trim_matches('/');
    let (prefix, digits) = if raw
        .as_bytes()
        .get(..2)
        .is_some_and(|value| value.eq_ignore_ascii_case(b"rj"))
    {
        (&raw[..2], &raw[2..])
    } else {
        ("", raw)
    };
    if digits.is_empty() || digits.len() > 10 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = digits.parse::<u32>().ok()?;
    let _ = prefix;
    Some(format!("RJ{number:08}"))
}

fn allowed_work_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "asmr.one"
        || host == "www.asmr.one"
        || host == "api.asmr.one"
        || host == "asmr-200.com"
        || host.ends_with(".asmr-200.com")
        || host == "asmr-200.com."
}

/// Take the first public asmr.one work reference out of a URI-list / plain
/// text / small HTML fragment. We deliberately do not accept arbitrary URLs as
/// work references; direct media links are a separate capability.
pub fn parse_work_reference(input: &str) -> Option<String> {
    let lower = input.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut cursor = 0;
    while let Some(relative) = lower[cursor..].find("http") {
        let start = cursor + relative;
        let mut end = start;
        while end < bytes.len() {
            let ch = lower[end..].chars().next()?;
            if ch.is_whitespace() || matches!(ch, '"' | '\'' | '<' | '>' | '`' | ')' | ']' | '}') {
                break;
            }
            end += ch.len_utf8();
        }
        cursor = end.max(start + 4);
        let mut token = lower[start..end]
            .trim_end_matches([',', '.', ';'])
            .to_string();
        if let Some(index) = token.find("asmr.one/work/") {
            token = format!("https://{}", &token[index..]);
        } else if let Some(index) = token.find("asmr-200.com/work/") {
            token = format!("https://{}", &token[index..]);
        }
        let Ok(url) = reqwest::Url::parse(&token) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") {
            continue;
        }
        let Some(host) = url.host_str() else {
            continue;
        };
        if !allowed_work_host(host) {
            continue;
        }
        let segments: Vec<&str> = url.path_segments()?.collect();
        for pair in segments.windows(2) {
            if pair[0].eq_ignore_ascii_case("work") {
                if let Some(id) = normalize_work_id(pair[1]) {
                    return Some(id);
                }
            }
        }
    }
    let trimmed = input.trim();
    if trimmed.len() >= 3
        && trimmed
            .as_bytes()
            .get(..2)
            .is_some_and(|value| value.eq_ignore_ascii_case(b"rj"))
        && trimmed.bytes().skip(2).all(|byte| byte.is_ascii_digit())
    {
        return normalize_work_id(trimmed);
    }
    None
}

fn sanitize_component(raw: &str, fallback: &str, limit: usize) -> String {
    let mut clean = String::new();
    for character in raw.trim().chars() {
        if character.is_control()
            || matches!(
                character,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
            )
        {
            clean.push('_');
        } else {
            clean.push(character);
        }
    }
    let clean = clean.trim().trim_end_matches(['.', ' ']).to_string();
    let mut shortened: String = clean.chars().take(limit).collect();
    if shortened.is_empty() || shortened == "." || shortened == ".." {
        shortened = fallback.to_string();
    }
    shortened = shortened.trim_end_matches(['.', ' ']).to_string();
    if shortened.is_empty() {
        shortened = fallback.to_string();
    }
    let stem = shortened
        .split('.')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    let reserved = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if reserved.contains(&stem.as_str()) || shortened.chars().all(|character| character == '.') {
        shortened.insert(0, '_');
    }
    shortened
}

fn sanitize_file(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    let (stem, extension) = match trimmed.rsplit_once('.') {
        Some((stem, extension))
            if !extension.is_empty()
                && extension.len() <= 8
                && extension.bytes().all(|byte| byte.is_ascii_alphanumeric()) =>
        {
            (stem, Some(extension.to_ascii_lowercase()))
        }
        _ => (trimmed, None),
    };
    // Captions can carry the audio suffix before their own extension
    // (`track.mp3.vtt`). Truncate only the common base and put the suffixes
    // back afterwards, so a long track and its caption still normalize to the
    // same stem.
    let (base, embedded_audio) = match stem.rsplit_once('.') {
        Some((base, media))
            if !base.is_empty()
                && AUDIO_EXTENSIONS.contains(&media.to_ascii_lowercase().as_str()) =>
        {
            (base, Some(media.to_ascii_lowercase()))
        }
        _ => (stem, None),
    };
    let mut safe = sanitize_component(base, fallback, 96);
    if let Some(media) = embedded_audio {
        safe.push('.');
        safe.push_str(&media);
    }
    if let Some(extension) = extension {
        safe.push('.');
        safe.push_str(&extension);
    }
    if safe.ends_with('.') || safe.ends_with(' ') {
        safe.push('_');
    }
    safe
}

fn safe_relative(path: &str) -> bool {
    let path = Path::new(path);
    path.components().count() > 0
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn valid_media_url(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url
        .host_str()
        .map(|host| host.trim_end_matches('.').to_ascii_lowercase())
    else {
        return false;
    };
    if url.scheme() == "https" && url.port_or_known_default() == Some(443) {
        return ["kiko-play-niptan.one", "asmr.one", "asmr-200.com"]
            .iter()
            .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")));
    }
    if url.scheme() == "http"
        && (cfg!(test)
            || std::env::var_os("MURAN_TRANSFER_ALLOW_LOCAL").is_some_and(|value| value == "1"))
    {
        return matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]");
    }
    false
}

fn valid_plan(plan: &TransferPlan) -> bool {
    let task_ok = !plan.task_id.is_empty()
        && plan
            .task_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        && plan.folder_name != "."
        && plan.folder_name != ".."
        && !plan.folder_name.contains(['/', '\\'])
        && !plan.files.is_empty();
    let total = plan
        .files
        .iter()
        .try_fold(0u64, |sum, file| sum.checked_add(file.size));
    let layout_ok = match plan.layout_version {
        0 => true,
        2 => {
            plan.audio_file_count >= 1
                && plan.audio_file_count as usize
                    == plan
                        .files
                        .iter()
                        .filter(|file| file.relative_path.starts_with("音频/"))
                        .count()
                && plan.files.iter().all(|file| {
                    let parts: Vec<&str> = file.relative_path.split('/').collect();
                    parts.len() >= 2
                        && matches!(parts[0], "音频" | "封面" | "字幕" | "资料")
                        && parts.last().is_some_and(|name| !name.is_empty())
                })
        }
        3 => {
            plan.audio_file_count >= 1
                && plan.audio_file_count as usize <= plan.files.len()
                && plan.files.iter().all(|file| {
                    !file.relative_path.is_empty() && !file.relative_path.contains(['/', '\\'])
                })
        }
        _ => false,
    };
    task_ok
        && layout_ok
        && total == Some(plan.total_bytes)
        && plan.files.iter().all(|file| {
            file.size > 0 && safe_relative(&file.relative_path) && valid_media_url(&file.url)
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeafKind {
    Audio,
    Image,
    Subtitle,
    Document,
}

#[derive(Clone)]
struct RawLeaf {
    parents: Vec<String>,
    title: String,
    url: String,
    size: u64,
    kind: LeafKind,
}

#[derive(Clone)]
struct RawGroup {
    id: String,
    parents: Vec<String>,
    leaves: Vec<RawLeaf>,
}

struct Catalog {
    work_id: String,
    title: String,
    options: Vec<RawGroup>,
    views: Vec<TransferOptionView>,
    extras: Vec<RawLeaf>,
}

const AUDIO_EXTENSIONS: &[&str] = crate::subtitles::AUDIO_EXTENSIONS;
const SUBTITLE_EXTENSIONS: &[&str] = &["vtt", "srt", "ass", "ssa", "sbv", "lrc"];

fn extension_lower(title: &str) -> String {
    title
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_subtitle_name(title: &str) -> bool {
    SUBTITLE_EXTENSIONS.contains(&extension_lower(title).as_str())
}

fn collect_leaves(
    node: &Value,
    parents: &mut Vec<String>,
    leaves: &mut Vec<RawLeaf>,
) -> Result<(), String> {
    if let Some(nodes) = node.as_array() {
        for child in nodes {
            collect_leaves(child, parents, leaves)?;
        }
        return Ok(());
    }
    let Some(object) = node.as_object() else {
        return Ok(());
    };
    let kind = object.get("type").and_then(Value::as_str).unwrap_or("");
    if kind == "folder" {
        let title = object
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("未命名");
        parents.push(title.to_string());
        if let Some(children) = object.get("children") {
            collect_leaves(children, parents, leaves)?;
        }
        parents.pop();
        return Ok(());
    }
    // Only the four roles the room can actually present are part of a
    // package. Do not disguise a different media type as a text document.
    if !matches!(kind, "audio" | "image" | "text") {
        return Ok(());
    }
    let Some(title) = object.get("title").and_then(Value::as_str) else {
        return Err("作品目录里有一项没有文件名。".into());
    };
    let Some(url) = object.get("mediaDownloadUrl").and_then(Value::as_str) else {
        return Err("作品目录里有一项没有下载地址。".into());
    };
    if !valid_media_url(url) {
        return Err("作品目录里有不安全的下载地址，没有开始下载。".into());
    }
    let size = object
        .get("size")
        .and_then(Value::as_u64)
        .ok_or_else(|| "作品目录里有一项没有大小。".to_string())?;
    if size == 0 {
        return Err("作品目录里有一项是空文件，没有开始下载。".into());
    }
    let kind = match kind {
        "audio" => LeafKind::Audio,
        "image" => LeafKind::Image,
        "text" if is_subtitle_name(title) => LeafKind::Subtitle,
        "text" => LeafKind::Document,
        _ => return Ok(()),
    };
    leaves.push(RawLeaf {
        parents: parents.clone(),
        title: title.to_string(),
        url: url.to_string(),
        size,
        kind,
    });
    Ok(())
}

fn format_names(leaves: &[RawLeaf]) -> String {
    let mut names = Vec::new();
    for leaf in leaves {
        let extension = leaf
            .title
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_uppercase())
            .unwrap_or_default();
        if !extension.is_empty() && !names.contains(&extension) {
            names.push(extension);
        }
    }
    if names.is_empty() {
        "音频".into()
    } else {
        names.join(" + ")
    }
}

fn is_mp3_group(group: &RawGroup) -> bool {
    !group.leaves.is_empty()
        && group
            .leaves
            .iter()
            .all(|leaf| extension_lower(&leaf.title) == "mp3")
}

fn looks_like_sample(group: &RawGroup) -> bool {
    let parents = group.parents.join("/").to_lowercase();
    [
        "试听",
        "お試し",
        "サンプル",
        "sample",
        "teaser",
        "trial",
        "preview",
    ]
    .iter()
    .any(|word| parents.contains(word))
}

fn shared_parent_prefix(groups: &[RawGroup]) -> usize {
    let Some(first) = groups.first() else {
        return 0;
    };
    let mut shared = first.parents.len();
    for group in groups.iter().skip(1) {
        shared = shared.min(group.parents.len());
        for index in 0..shared {
            if first.parents[index] != group.parents[index] {
                shared = index;
                break;
            }
        }
    }
    shared
}

fn display_parents(group: &RawGroup, groups: &[RawGroup]) -> Vec<String> {
    let shared = shared_parent_prefix(groups);
    if shared > 0 && group.parents.len() > shared {
        group.parents[shared..].to_vec()
    } else {
        group.parents.clone()
    }
}

fn is_subtitle_suffix(suffix: &str) -> bool {
    suffix.strip_prefix('.').is_some_and(|extension| {
        SUBTITLE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
    })
}

fn appended_subtitle_exact(track: &RawLeaf, leaf: &RawLeaf) -> bool {
    let track_lower = track.title.to_lowercase();
    leaf.kind == LeafKind::Subtitle
        && leaf
            .title
            .to_lowercase()
            .strip_prefix(&track_lower)
            .map(is_subtitle_suffix)
            .unwrap_or(false)
}

fn appended_subtitle_language(track: &RawLeaf, leaf: &RawLeaf) -> bool {
    leaf.kind == LeafKind::Subtitle
        && crate::subtitles::appended_subtitle_matches(&track.title, &leaf.title)
        && !appended_subtitle_exact(track, leaf)
}

fn replaced_subtitle(track: &RawLeaf, leaf: &RawLeaf) -> bool {
    if leaf.kind != LeafKind::Subtitle {
        return false;
    }
    let Some((track_stem, track_extension)) = track.title.rsplit_once('.') else {
        return false;
    };
    if !AUDIO_EXTENSIONS.contains(&track_extension.to_ascii_lowercase().as_str()) {
        return false;
    }
    leaf.title
        .rsplit_once('.')
        .is_some_and(|(caption_stem, extension)| {
            caption_stem.to_lowercase() == track_stem.to_lowercase()
                && SUBTITLE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
        })
}

fn same_leaf(first: &RawLeaf, second: &RawLeaf) -> bool {
    first.title == second.title && first.size == second.size && first.url == second.url
}

/// All subtitle candidates for one track in preference order. The old plain
/// appended and replaced forms keep their exact priority; language-tagged
/// appended forms follow the plain appended form, before replacement. Keeping
/// the whole list (rather than only its winner) lets the reception UI name
/// candidates knowingly omitted by the one-subtitle-per-track rule.
fn subtitle_candidates_for_track(track: &RawLeaf, extras: &[RawLeaf]) -> Vec<RawLeaf> {
    let mut candidates = Vec::new();
    let mut push = |leaf: &RawLeaf| {
        if !candidates.iter().any(|existing| same_leaf(existing, leaf)) {
            candidates.push(leaf.clone());
        }
    };
    for leaf in extras
        .iter()
        .filter(|leaf| leaf.parents == track.parents && appended_subtitle_exact(track, leaf))
    {
        push(leaf);
    }
    for leaf in extras
        .iter()
        .filter(|leaf| appended_subtitle_exact(track, leaf))
    {
        push(leaf);
    }
    for leaf in extras
        .iter()
        .filter(|leaf| leaf.parents == track.parents && appended_subtitle_language(track, leaf))
    {
        push(leaf);
    }
    for leaf in extras
        .iter()
        .filter(|leaf| appended_subtitle_language(track, leaf))
    {
        push(leaf);
    }
    for leaf in extras
        .iter()
        .filter(|leaf| leaf.parents == track.parents && replaced_subtitle(track, leaf))
    {
        push(leaf);
    }
    for leaf in extras.iter().filter(|leaf| replaced_subtitle(track, leaf)) {
        push(leaf);
    }
    candidates
}

fn subtitle_for_track(track: &RawLeaf, extras: &[RawLeaf]) -> Option<RawLeaf> {
    subtitle_candidates_for_track(track, extras)
        .into_iter()
        .next()
}

/// A work can publish copies of each subtitle beside both its MP3 and WAV
/// folders. Keep the copy belonging to the chosen audio, one per track, so
/// automatic subtitle pairing is never ambiguous. Images and documents are
/// all part of the work regardless of which audio quality is chosen.
fn supplementary_for(option: &RawGroup, extras: &[RawLeaf]) -> Vec<RawLeaf> {
    let mut kept = Vec::new();
    for track in &option.leaves {
        if let Some(subtitle) = subtitle_for_track(track, extras) {
            if !kept.iter().any(|leaf: &RawLeaf| same_leaf(leaf, &subtitle)) {
                kept.push(subtitle);
            }
        }
    }
    kept.extend(
        extras
            .iter()
            .filter(|leaf| matches!(leaf.kind, LeafKind::Image | LeafKind::Document))
            .cloned(),
    );
    kept
}

fn skipped_subtitles_for_option(
    option: &RawGroup,
    extras: &[RawLeaf],
    kept: &[RawLeaf],
) -> Vec<String> {
    let mut skipped = Vec::new();
    for track in &option.leaves {
        for candidate in subtitle_candidates_for_track(track, extras) {
            let selected = kept
                .iter()
                .any(|leaf| leaf.kind == LeafKind::Subtitle && same_leaf(leaf, &candidate));
            if !selected && !skipped.contains(&candidate.title) {
                skipped.push(candidate.title);
            }
        }
    }
    skipped
}

fn extras_view(extras: &[RawLeaf]) -> TransferExtrasView {
    TransferExtrasView {
        images: extras
            .iter()
            .filter(|leaf| leaf.kind == LeafKind::Image)
            .count() as u32,
        subtitles: extras
            .iter()
            .filter(|leaf| leaf.kind == LeafKind::Subtitle)
            .count() as u32,
        documents: extras
            .iter()
            .filter(|leaf| leaf.kind == LeafKind::Document)
            .count() as u32,
        total_bytes: extras.iter().map(|leaf| leaf.size).sum(),
        skipped_subtitles: Vec::new(),
    }
}

fn build_catalog(work_id: &str, title: &str, tree: &Value) -> Result<Catalog, String> {
    let mut leaves = Vec::new();
    collect_leaves(tree, &mut Vec::new(), &mut leaves)?;
    let (audio, extras): (Vec<RawLeaf>, Vec<RawLeaf>) = leaves
        .into_iter()
        .partition(|leaf| leaf.kind == LeafKind::Audio);
    if audio.is_empty() {
        return Err("公开目录里没有这部作品的可下载音轨。".into());
    }
    let mut options: Vec<RawGroup> = Vec::new();
    for leaf in audio {
        let extension = extension_lower(&leaf.title);
        if let Some(existing) = options.iter_mut().find(|group| {
            group.parents == leaf.parents && extension_lower(&group.leaves[0].title) == extension
        }) {
            existing.leaves.push(leaf);
        } else {
            options.push(RawGroup {
                id: String::new(),
                parents: leaf.parents.clone(),
                leaves: vec![leaf],
            });
        }
    }
    // A main MP3 group is the least surprising default. Sample tracks from
    // related works and alternate quality folders stay available, but never
    // displace the work's own standard recording.
    options.sort_by(|a, b| {
        looks_like_sample(a)
            .cmp(&looks_like_sample(b))
            .then_with(|| is_mp3_group(b).cmp(&is_mp3_group(a)))
            .then_with(|| b.leaves.len().cmp(&a.leaves.len()))
            .then_with(|| a.parents.cmp(&b.parents))
            .then_with(|| {
                extension_lower(&a.leaves[0].title).cmp(&extension_lower(&b.leaves[0].title))
            })
    });
    for group in &mut options {
        group.id = option_identity_id(group);
    }
    let labels: Vec<String> = options
        .iter()
        .map(|group| {
            let parents = display_parents(group, &options);
            if parents.is_empty() {
                "音轨".to_string()
            } else {
                parents
                    .iter()
                    .map(|part| sanitize_component(part, "文件夹", 60))
                    .collect::<Vec<_>>()
                    .join(" / ")
            }
        })
        .collect();
    let mut views = Vec::new();
    for (index, group) in options.iter().enumerate() {
        let audio_bytes = group
            .leaves
            .iter()
            .try_fold(0u64, |sum, leaf| sum.checked_add(leaf.size))
            .ok_or_else(|| "这部作品的文件加起来超出了可下载的大小。".to_string())?;
        let format = format_names(&group.leaves);
        let raw_label = &labels[index];
        let label = if labels.iter().filter(|label| *label == raw_label).count() > 1 {
            format!("{raw_label} · {format}")
        } else {
            raw_label.clone()
        };
        let supplements = supplementary_for(group, &extras);
        let mut extras_view = extras_view(&supplements);
        extras_view.skipped_subtitles = skipped_subtitles_for_option(group, &extras, &supplements);
        views.push(TransferOptionView {
            id: group.id.clone(),
            label,
            format,
            file_count: group.leaves.len() as u32,
            total_bytes: audio_bytes,
            extras: extras_view,
        });
    }
    Ok(Catalog {
        work_id: work_id.to_string(),
        title: if title.trim().is_empty() {
            work_id.to_string()
        } else {
            title.trim().chars().take(180).collect()
        },
        options,
        views,
        extras,
    })
}

/// A selection names the published directory and its files, not the slot it
/// happened to sort into. Re-scanning the catalogue after a refresh can move
/// an option while its bytes stay the same; the old selection must still mean
/// the same thing, and a changed option must not silently inherit the slot.
fn option_identity_id(group: &RawGroup) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"illustration-transfer-option-v1\0");
    for parent in &group.parents {
        hasher.update(parent.as_bytes());
        hasher.update([0]);
    }
    hasher.update([1]);
    for leaf in &group.leaves {
        hasher.update(leaf.title.as_bytes());
        hasher.update([0]);
        hasher.update(leaf.size.to_le_bytes());
        hasher.update([0]);
    }
    format!("opt-{:x}", hasher.finalize())
}

fn fetch_catalog(input: &str) -> Result<Catalog, String> {
    let work_id = parse_work_reference(input).ok_or_else(|| {
        "没有从拖进来的内容里认出 asmr.one 的作品地址。请拖作品页的地址（像 asmr.one/work/RJ……）或 RJ 编号。".to_string()
    })?;
    let numeric = work_id.trim_start_matches("RJ");
    let info = api_json(&format!("/workInfo/{work_id}"))?;
    let tree = api_json(&format!("/tracks/{numeric}"))?;
    let title = info
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(work_id.as_str());
    build_catalog(&work_id, title, &tree)
}

fn base_folder_name(work_id: &str, _title: &str) -> String {
    // Match the plain RJ folders already used by the listening library. The
    // catalogue title stays in metadata and the receiver UI, not in a folder
    // name that can be hundreds of characters long.
    work_id.to_string()
}

fn existing_folder(root: &Path, work_id: &str) -> bool {
    fs::read_dir(root)
        .map(|entries| {
            entries.filter_map(Result::ok).any(|entry| {
                entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false)
                    && entry
                        .file_name()
                        .to_string_lossy()
                        .to_ascii_uppercase()
                        .starts_with(work_id)
            })
        })
        .unwrap_or(false)
}

pub fn inspect_work(root: &Path, input: &str) -> Result<TransferInspection, String> {
    if !root.is_dir() {
        return Err("先选一个有音频的聆听文件夹，再把作品拖进来。".into());
    }
    let catalog = fetch_catalog(input)?;
    Ok(TransferInspection {
        existing_folder: existing_folder(root, &catalog.work_id),
        suggested_folder: base_folder_name(&catalog.work_id, &catalog.title),
        work_id: catalog.work_id,
        title: catalog.title,
        options: catalog.views,
    })
}

fn unique_folder(root: &Path, wanted: &str) -> String {
    let root = root.join(wanted);
    if !root.exists() {
        return wanted.to_string();
    }
    for number in 2..10_000u32 {
        let candidate = format!("{wanted} ({number})");
        if !root.with_file_name(&candidate).exists() {
            return candidate;
        }
    }
    wanted.to_string()
}

pub fn plan_work(
    root: &Path,
    input: &str,
    option_id: &str,
    auto_organize: bool,
) -> Result<TransferPlan, String> {
    if !root.is_dir() {
        return Err("聆听文件夹现在打不开，先把收件台留在这里，重新选择文件夹后再试。".into());
    }
    let catalog = fetch_catalog(input)?;
    plan_from_catalog_with_layout(root, &catalog, option_id, auto_organize)
}

fn add_planned_file(
    files: &mut Vec<TransferFilePlan>,
    used: &mut HashSet<String>,
    total_bytes: &mut u64,
    role: &str,
    parents: &[String],
    leaf: &RawLeaf,
    fallback: &str,
    flat: bool,
) -> Result<(), String> {
    let path_parts: Vec<String> = parents
        .iter()
        .map(|part| sanitize_component(part, "文件夹", 72))
        .collect();
    let relative = path_parts.join("/");
    let mut name = sanitize_file(&leaf.title, fallback);
    let mut number = 2usize;
    let relative_path = loop {
        let candidate = if flat {
            name.clone()
        } else if relative.is_empty() {
            format!("{role}/{name}")
        } else {
            format!("{role}/{relative}/{name}")
        };
        if used.insert(candidate.to_lowercase()) {
            break candidate;
        }
        let (stem, extension) = name
            .rsplit_once('.')
            .map(|(stem, extension)| (stem.to_string(), format!(".{extension}")))
            .unwrap_or((name.clone(), String::new()));
        name = format!("{stem} ({number}){extension}");
        number += 1;
    };
    *total_bytes = total_bytes
        .checked_add(leaf.size)
        .ok_or_else(|| "这部作品的文件加起来超出了可下载的大小。".to_string())?;
    files.push(TransferFilePlan {
        relative_path,
        url: leaf.url.clone(),
        size: leaf.size,
    });
    Ok(())
}

fn plan_from_catalog(
    root: &Path,
    catalog: &Catalog,
    option_id: &str,
) -> Result<TransferPlan, String> {
    plan_from_catalog_with_layout(root, catalog, option_id, true)
}

fn plan_from_catalog_with_layout(
    root: &Path,
    catalog: &Catalog,
    option_id: &str,
    auto_organize: bool,
) -> Result<TransferPlan, String> {
    let requested: Vec<&str> = option_id
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .collect();
    if requested.is_empty() {
        return Err("请至少选择一个音频目录。".into());
    }
    if requested
        .iter()
        .any(|id| !catalog.options.iter().any(|option| option.id == **id))
    {
        // pages.rs keeps reception errors deliberately neutral. This one
        // begins with a controlled instruction that it may pass through: the
        // stale selection must be actionable, not a generic "try again".
        return Err("请重新选择音频：这份作品的目录已经和刚才不一样了。".into());
    }
    // Keep catalogue order for a deterministic plan even if the user clicked
    // rows in a different order. Duplicate ids are harmless.
    let selected: Vec<&RawGroup> = catalog
        .options
        .iter()
        .filter(|option| requested.contains(&option.id.as_str()))
        .collect();
    let incoming = format!(
        "{:x}{:x}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
        TASK_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let folder_name = unique_folder(root, &base_folder_name(&catalog.work_id, &catalog.title));
    let mut used: HashSet<String> = HashSet::new();
    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    for option in &selected {
        let audio_parents = display_parents(option, &catalog.options);
        for (file_index, leaf) in option.leaves.iter().enumerate() {
            add_planned_file(
                &mut files,
                &mut used,
                &mut total_bytes,
                "音频",
                &audio_parents,
                leaf,
                &format!("音轨-{}", file_index + 1),
                !auto_organize,
            )?;
        }
    }
    // Several selected directories are one download, sharing the work's
    // images/documents. Their per-track subtitles are collected for every
    // selected track and deduplicated by the exact published file; an
    // unselected directory never contributes a subtitle or other file.
    let mut supplementary = Vec::new();
    for option in &selected {
        for leaf in supplementary_for(option, &catalog.extras) {
            if !supplementary
                .iter()
                .any(|existing: &RawLeaf| same_leaf(existing, &leaf))
            {
                supplementary.push(leaf);
            }
        }
    }
    for (file_index, leaf) in supplementary.iter().enumerate() {
        let (role, parents, fallback) = match leaf.kind {
            LeafKind::Subtitle => ("字幕", Vec::new(), "字幕".to_string()),
            LeafKind::Image => ("封面", Vec::new(), "插画".to_string()),
            LeafKind::Document => (
                "资料",
                leaf.parents.clone(),
                format!("资料-{}", file_index + 1),
            ),
            LeafKind::Audio => continue,
        };
        add_planned_file(
            &mut files,
            &mut used,
            &mut total_bytes,
            role,
            &parents,
            leaf,
            &fallback,
            !auto_organize,
        )?;
    }
    let mut labels = Vec::new();
    for option in &selected {
        if let Some(view) = catalog.views.iter().find(|view| view.id == option.id) {
            if !labels.contains(&view.label) {
                labels.push(view.label.clone());
            }
        }
    }
    let label = if labels.is_empty() {
        "音轨".into()
    } else {
        labels.join(" + ")
    };
    let audio_file_count = selected
        .iter()
        .map(|option| option.leaves.len() as u32)
        .sum();
    let plan = TransferPlan {
        task_id: format!("receive-{incoming}"),
        work_id: catalog.work_id.clone(),
        title: catalog.title.clone(),
        folder_name,
        option_label: label,
        files,
        total_bytes,
        layout_version: if auto_organize { 2 } else { 3 },
        audio_file_count,
    };
    if !valid_plan(&plan) {
        return Err("这份目录里的文件信息没有通过检查，没有开始下载。".into());
    }
    Ok(plan)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Validator {
    Etag(String),
}

impl Validator {
    fn from_headers(headers: &HeaderMap) -> Option<Self> {
        let value = headers.get(ETAG)?.to_str().ok()?.trim();
        // Only a syntactically valid strong entity tag can prove that two
        // byte ranges represent the same octets. A weak tag only promises
        // semantic equivalence, and a timestamp is not a strong validator.
        if value.len() < 2
            || value.starts_with("W/")
            || value.starts_with("w/")
            || !value.starts_with('"')
            || !value.ends_with('"')
        {
            return None;
        }
        Some(Validator::Etag(value.to_string()))
    }

    fn marker(&self) -> String {
        match self {
            Validator::Etag(value) => format!("etag:{value}"),
        }
    }

    fn if_range(&self) -> Option<&str> {
        match self {
            Validator::Etag(value) => Some(value),
        }
    }

    fn matches(&self, headers: &HeaderMap) -> bool {
        let value = headers.get(ETAG).and_then(|value| value.to_str().ok());
        matches!(self, Validator::Etag(expected) if value == Some(expected.as_str()))
    }
}

fn retryable_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 429 | 500 | 502 | 503 | 504)
}

const RETRY_AFTER_CAP_SECS: i64 = 10;

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    retry_after_at(headers, SystemTime::now())
}

fn retry_after_at(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    let value = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(
            seconds.min(RETRY_AFTER_CAP_SECS as u64),
        ));
    }
    // RFC 7231 allows an IMF-fixdate here, and asks recipients to accept the
    // two obsolete forms too. A date in the past means the server is already
    // willing to receive the retry, not that the header is missing.
    let target = http_date_seconds(value)?;
    let now_secs = now
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs().min(i64::MAX as u64) as i64)
        .unwrap_or(0);
    Some(Duration::from_secs(
        target
            .saturating_sub(now_secs)
            .clamp(0, RETRY_AFTER_CAP_SECS) as u64,
    ))
}

fn http_date_seconds(value: &str) -> Option<i64> {
    let parts: Vec<&str> = value.split_whitespace().collect();
    let (day, month, year, time) = match parts.as_slice() {
        [weekday, day, month, year, time, zone]
            if weekday.ends_with(',') && zone.eq_ignore_ascii_case("GMT") =>
        {
            (
                day.parse::<u32>().ok()?,
                http_month(month)?,
                year.parse::<i32>().ok()?,
                *time,
            )
        }
        [weekday, date, time, zone]
            if weekday.ends_with(',') && zone.eq_ignore_ascii_case("GMT") =>
        {
            let mut fields = date.split('-');
            let day = fields.next()?.parse::<u32>().ok()?;
            let month = http_month(fields.next()?)?;
            let year = fields.next()?.parse::<i32>().ok()?;
            if fields.next().is_some() {
                return None;
            }
            let year = if year < 70 {
                year + 2000
            } else if year < 100 {
                year + 1900
            } else {
                year
            };
            (day, month, year, *time)
        }
        [_, month, day, time, year] => {
            let year = year.parse::<i32>().ok()?;
            (day.parse::<u32>().ok()?, http_month(month)?, year, *time)
        }
        _ => return None,
    };
    let mut clock = time.split(':');
    let hour = clock.next()?.parse::<u32>().ok()?;
    let minute = clock.next()?.parse::<u32>().ok()?;
    let second = clock.next()?.parse::<u32>().ok()?;
    if clock.next().is_some()
        || hour >= 24
        || minute >= 60
        || second > 60
        || day == 0
        || day > days_in_month(year, month)
    {
        return None;
    }
    Some(
        days_from_civil(year, month, day) * 86_400
            + i64::from(hour) * 3_600
            + i64::from(minute) * 60
            + i64::from(second.min(59)),
    )
}

fn http_month(value: &str) -> Option<i64> {
    [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|month| month.eq_ignore_ascii_case(value))
    .map(|index| index as i64 + 1)
}

fn days_in_month(year: i32, month: i64) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Days since 1970-01-01, using the proleptic Gregorian calendar.
fn days_from_civil(year: i32, month: i64, day: u32) -> i64 {
    let year = i64::from(year) - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_shift = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_shift + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Sleep in small slices so pausing, cancelling or a failure in another file
/// ends a retry wait promptly instead of making the user wait out the backoff.
fn wait_before_retry(delay: Duration, control: &Control, abort: &AtomicBool) -> Result<(), String> {
    let deadline = Instant::now() + delay;
    loop {
        if control.stopped() {
            return Err("paused".into());
        }
        if abort.load(Ordering::Acquire) {
            return Err("stopped".into());
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(());
        }
        thread::sleep((deadline - now).min(Duration::from_millis(40)));
    }
}

enum ProbeOutcome {
    Ready((u64, bool, Option<Validator>)),
    Retry(String, Option<Duration>),
    Permanent(String),
}

fn probe_once(
    client: &reqwest::blocking::Client,
    url: &str,
    live: &Live,
    control: &Control,
    gate: &NetworkGate,
    abort: &AtomicBool,
) -> Result<ProbeOutcome, String> {
    fn read_result(
        response: &reqwest::blocking::Response,
    ) -> Option<(u64, bool, Option<Validator>)> {
        let status = response.status();
        if !status.is_success() {
            return None;
        }
        let headers = response.headers();
        let range = headers
            .get(CONTENT_RANGE)
            .and_then(|value| value.to_str().ok());
        let total = range
            .and_then(|value| {
                value
                    .rsplit_once('/')
                    .and_then(|(_, total)| total.trim().parse::<u64>().ok())
            })
            .or_else(|| {
                headers
                    .get(reqwest::header::CONTENT_LENGTH)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok())
            })
            .filter(|total| *total > 0)?;
        let ranges = status == reqwest::StatusCode::PARTIAL_CONTENT
            || headers
                .get(reqwest::header::ACCEPT_RANGES)
                .and_then(|value| value.to_str().ok())
                .map(|value| value.to_ascii_lowercase().contains("bytes"))
                .unwrap_or(false);
        Some((total, ranges, Validator::from_headers(headers)))
    }
    let head = {
        let _connection = gate.enter(live, control, abort)?;
        client
            .head(url)
            .header(RANGE, "bytes=0-0")
            .header(ACCEPT_ENCODING, "identity")
            .send()
    };
    let head = match head {
        Ok(response) => response,
        Err(error) => {
            return Ok(ProbeOutcome::Retry(
                format!("没能连上文件所在的服务器：{}", error.without_url()),
                None,
            ));
        }
    };
    if let Some(result) = read_result(&head) {
        return Ok(ProbeOutcome::Ready(result));
    }
    let head_status = head.status();
    let header_wait = retry_after(head.headers());
    drop(head);
    if retryable_status(head_status) {
        return Ok(ProbeOutcome::Retry(
            format!(
                "文件服务器暂时忙不过来（HTTP {}），会接着试。",
                head_status.as_u16()
            ),
            header_wait,
        ));
    }
    // Some object stores reject HEAD or omit Content-Length on it, but give
    // the length on a ranged GET. Pull only the headers and close the body
    // without consuming a single media byte.
    let response = {
        let _connection = gate.enter(live, control, abort)?;
        client
            .get(url)
            .header(RANGE, "bytes=0-0")
            .header(ACCEPT_ENCODING, "identity")
            .send()
    };
    let response = match response {
        Ok(response) => response,
        Err(error) => {
            return Ok(ProbeOutcome::Retry(
                format!("没能连上文件所在的服务器：{}", error.without_url()),
                None,
            ));
        }
    };
    if let Some(result) = read_result(&response) {
        return Ok(ProbeOutcome::Ready(result));
    }
    let status = response.status();
    let header_wait = retry_after(response.headers());
    if retryable_status(status) {
        return Ok(ProbeOutcome::Retry(
            format!(
                "文件服务器暂时忙不过来（HTTP {}），会接着试。",
                status.as_u16()
            ),
            header_wait,
        ));
    }
    Ok(ProbeOutcome::Permanent(format!(
        "文件服务器没有接受这次下载（HTTP {}）。",
        status.as_u16()
    )))
}

fn probe(
    client: &reqwest::blocking::Client,
    url: &str,
    live: &Live,
    control: &Control,
    gate: &NetworkGate,
    abort: &AtomicBool,
) -> Result<(u64, bool, Option<Validator>), String> {
    let mut last_error = "没能读到文件的目录信息".to_string();
    for attempt in 0..PROBE_ATTEMPTS {
        match probe_once(client, url, live, control, gate, abort)? {
            ProbeOutcome::Ready(result) => return Ok(result),
            ProbeOutcome::Permanent(error) => return Err(error),
            ProbeOutcome::Retry(error, hint) => {
                last_error = error;
                if attempt + 1 < PROBE_ATTEMPTS {
                    let delay =
                        hint.unwrap_or_else(|| Duration::from_millis(350 * (attempt as u64 + 1)));
                    wait_before_retry(delay, control, abort)?;
                }
            }
        }
    }
    Err(last_error)
}

struct Chunk {
    start: u64,
    end: u64,
    path: PathBuf,
}

impl Chunk {
    fn len(&self) -> u64 {
        self.end.saturating_sub(self.start) + 1
    }
}

fn chunk_ranges(total: u64, ranges: bool, parts_dir: &Path) -> Vec<Chunk> {
    let count = if ranges {
        ((total + MIN_CHUNK - 1) / MIN_CHUNK).clamp(1, MAX_CONNECTIONS as u64) as usize
    } else {
        1
    };
    let count = count.max(1);
    let mut chunks = Vec::with_capacity(count);
    for index in 0..count {
        let start = total * index as u64 / count as u64;
        let end = total * (index + 1) as u64 / count as u64 - 1;
        chunks.push(Chunk {
            start,
            end,
            path: parts_dir.join(format!("{index}.part")),
        });
    }
    chunks
}

fn ensure_parent(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn content_range(value: &str) -> Option<(u64, u64, u64)> {
    let (span, total) = value.trim().strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    let start = start.trim().parse::<u64>().ok()?;
    let end = end.trim().parse::<u64>().ok()?;
    let total = total.trim().parse::<u64>().ok()?;
    (start <= end && end < total).then_some((start, end, total))
}

fn download_chunk(
    client: &reqwest::blocking::Client,
    url: &str,
    chunk: &Chunk,
    expected_total: u64,
    ranges: bool,
    validator: Option<&Validator>,
    live: &Live,
    control: &Control,
    gate: &NetworkGate,
    abort: &AtomicBool,
) -> Result<(), String> {
    ensure_parent(&chunk.path)?;
    let mut last_error = "这一小段没有收下来".to_string();
    let mut transient_failures = 0u32;
    for attempt in 0..CHUNK_ATTEMPTS {
        if control.stopped() {
            return Err("paused".into());
        }
        if abort.load(Ordering::Acquire) {
            return Err("stopped".into());
        }
        let mut existing = fs::metadata(&chunk.path)
            .map(|meta| meta.len())
            .unwrap_or(0);
        if existing > chunk.len() {
            let file = OpenOptions::new()
                .write(true)
                .open(&chunk.path)
                .map_err(|error| error.to_string())?;
            file.set_len(0).map_err(|error| error.to_string())?;
            existing = 0;
        }
        if existing == chunk.len() {
            return Ok(());
        }
        if !ranges && existing > 0 {
            // A server without byte ranges cannot continue in the middle. The
            // discarded bytes stop counting as progress, while traffic keeps
            // the bytes actually transferred over the network.
            let file = OpenOptions::new()
                .write(true)
                .open(&chunk.path)
                .map_err(|error| error.to_string())?;
            file.set_len(0).map_err(|error| error.to_string())?;
            let _ = live
                .done
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |done| {
                    Some(done.saturating_sub(existing))
                });
            existing = 0;
        }
        let start = chunk.start + existing;
        let mut request = client.get(url).header(ACCEPT_ENCODING, "identity").header(
            "Accept",
            "audio/*, application/octet-stream;q=0.9, */*;q=0.1",
        );
        if ranges {
            request = request.header(RANGE, format!("bytes={start}-{}", chunk.end));
            if let Some(value) = validator.and_then(Validator::if_range) {
                request = request.header(IF_RANGE, value);
            }
        }
        let connection = gate.enter(live, control, abort)?;
        let mut retry_hint = None;
        match request.send() {
            Ok(mut response) => 'response: {
                let status = response.status();
                let expected_status = if ranges { 206 } else { 200 };
                if status.as_u16() != expected_status {
                    if ranges && status.as_u16() == 416 && existing == chunk.len() {
                        return Ok(());
                    }
                    if ranges
                        && status == reqwest::StatusCode::OK
                        && validator.and_then(Validator::if_range).is_some()
                    {
                        return Err("文件在接收期间更新了，请点「再试一次」从头收当前文件。".into());
                    }
                    if retryable_status(status) {
                        transient_failures += 1;
                        last_error = format!(
                            "文件服务器暂时忙不过来（HTTP {}），会接着试。",
                            status.as_u16()
                        );
                        retry_hint = retry_after(response.headers());
                        if transient_failures >= TRANSIENT_ATTEMPTS {
                            return Err(last_error);
                        }
                        break 'response;
                    }
                    return Err(format!(
                        "文件服务器没有按段返回文件（HTTP {}）。",
                        status.as_u16()
                    ));
                }
                if let Some(expected) = validator {
                    if !expected.matches(response.headers()) {
                        return Err("文件在接收期间发生了变化。已停止拼收；点「再试一次」会丢弃旧版本的分段，从头收当前文件。".into());
                    }
                }
                if ranges {
                    let actual = response
                        .headers()
                        .get(CONTENT_RANGE)
                        .and_then(|value| value.to_str().ok())
                        .and_then(content_range);
                    if actual != Some((start, chunk.end, expected_total)) {
                        return Err("文件服务器返回了错位的一小段，不能拼收。".into());
                    }
                    let expected_length = chunk.end - start + 1;
                    if response
                        .headers()
                        .get(CONTENT_LENGTH)
                        .and_then(|value| value.to_str().ok())
                        .is_some_and(|value| value.parse::<u64>().ok() != Some(expected_length))
                    {
                        return Err("文件服务器给出的一小段长度不对，不能拼收。".into());
                    }
                }
                let mut output = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&chunk.path)
                    .map_err(|error| format!("没能写入收件临时文件：{error}"))?;
                let mut buffer = vec![0u8; COPY_BUFFER];
                let mut written = existing;
                let mut last_progress = Instant::now();
                loop {
                    if control.stopped() {
                        return Err("paused".into());
                    }
                    if abort.load(Ordering::Acquire) {
                        return Err("stopped".into());
                    }
                    let count = match response.read(&mut buffer) {
                        Ok(count) => count,
                        Err(error) => {
                            if read_timed_out(&error)
                                && last_progress.elapsed() < DOWNLOAD_IDLE_LIMIT
                            {
                                // The blocking client applies its timeout to
                                // each read, not to the whole response. The
                                // same response stays readable after a slice
                                // times out; keep it and the bytes already on
                                // disk rather than reopening from zero.
                                continue;
                            }
                            last_error = format!("下载到一半断开了：{error}");
                            break;
                        }
                    };
                    last_progress = Instant::now();
                    if count == 0 {
                        if written != chunk.len() {
                            last_error = "这一小段提前结束了，续传会接着补。".into();
                            break;
                        }
                        return Ok(());
                    }
                    let room = (chunk.len() - written).min(count as u64) as usize;
                    output
                        .write_all(&buffer[..room])
                        .map_err(|error| format!("没能写入收件临时文件：{error}"))?;
                    written += room as u64;
                    live.done.fetch_add(room as u64, Ordering::Relaxed);
                    live.traffic.fetch_add(room as u64, Ordering::Relaxed);
                    if room < count {
                        return Err("文件服务器给出的分段比目录稍大，已停止拼收。".into());
                    }
                }
                let _ = output.flush();
            }
            Err(error) => {
                last_error = if error.is_timeout() {
                    "网络等了一会儿没有回应".into()
                } else {
                    format!("连接到文件服务器失败：{}", error.without_url())
                };
            }
        }
        drop(connection);
        if control.stopped() {
            return Err("paused".into());
        }
        if abort.load(Ordering::Acquire) {
            return Err("stopped".into());
        }
        if attempt + 1 < CHUNK_ATTEMPTS {
            let delay = retry_hint
                .unwrap_or_default()
                .max(Duration::from_millis(350 * (attempt as u64 + 1)));
            wait_before_retry(delay, control, abort)?;
        }
    }
    Err(last_error)
}

fn read_timed_out(error: &std::io::Error) -> bool {
    error
        .get_ref()
        .and_then(|source| source.downcast_ref::<reqwest::Error>())
        .is_some_and(reqwest::Error::is_timeout)
}

fn run_file(
    client: &reqwest::blocking::Client,
    plan: &TransferFilePlan,
    work_directory: &Path,
    parts_root: &Path,
    index: usize,
    live: &Live,
    control: &Control,
    gate: &NetworkGate,
    abort: &AtomicBool,
) -> Result<(), String> {
    if control.stopped() {
        return Err("paused".into());
    }
    let relative = Path::new(&plan.relative_path);
    if !safe_relative(&plan.relative_path) {
        return Err("目录里有不安全的文件名，没有继续。".into());
    }
    let target = work_directory.join(relative);
    let complete_path = parts_root.join(format!("{index}.complete"));
    // Length alone is not proof that a previous assembly reached sync_all().
    // Only a file deliberately finalized below may be skipped on a retry.
    if target
        .metadata()
        .map(|meta| meta.len() == plan.size)
        .unwrap_or(false)
        && complete_path.is_file()
    {
        live.done.fetch_add(plan.size, Ordering::Relaxed);
        return Ok(());
    }
    // The early return above is the only place a completion marker may be
    // trusted. Before any forced re-download/restore attempt, retire the old
    // marker so a later failure cannot let an un-synced replacement inherit it.
    if complete_path.exists() {
        fs::remove_file(&complete_path)
            .map_err(|error| format!("没能作废旧文件的完成标记：{error}"))?;
    }
    let (total, mut ranges, validator) = probe(client, &plan.url, live, control, gate, abort)?;
    // Ranges from different connections can only be proven to belong to the
    // same version with a strong ETag. Weak, missing or otherwise unusable
    // validators get one ordinary response, even within this same run.
    ranges = ranges && validator.is_some();
    if total != plan.size {
        return Err("文件和目录里记录的大小不再一致，请重新拖入作品后再收。".into());
    }
    let parts_dir = parts_root.join(index.to_string());
    let marker_path = parts_root.join(format!("{index}.validator"));
    let marker = validator
        .as_ref()
        .map(Validator::marker)
        .unwrap_or_else(|| "none".into());
    let saved = fs::read_to_string(&marker_path).ok();
    let same_strong_version = validator.is_some() && saved.as_deref() == Some(marker.as_str());
    if parts_dir.exists() && (!same_strong_version || !ranges) {
        // Only byte ranges guarded by the same strong ETag may be restored.
        // Weak/absent validators, timestamps and single-stream bodies cannot
        // prove equivalence across runs. If this wipe fails, stop BEFORE
        // replacing the marker: stale parts must never look like a new version.
        fs::remove_dir_all(&parts_dir)
            .or_else(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(error)
                }
            })
            .map_err(|error| {
                format!(
                    "这个文件的旧版本临时分段没能清干净（{error}）。没有把新旧内容拼在一起；请关闭占用文件的程序后再点「接着收」。"
                )
            })?;
        fs::remove_file(&target)
            .or_else(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(error)
                }
            })
            .map_err(|error| {
                format!(
                    "这个文件的旧临时文件没能清干净（{error}）。没有把新旧内容拼在一起；请关闭占用文件的程序后再点「接着收」。"
                )
            })?;
    }
    fs::create_dir_all(&parts_dir).map_err(|error| error.to_string())?;
    fs::write(&marker_path, &marker).map_err(|error| error.to_string())?;
    let chunks = chunk_ranges(total, ranges, &parts_dir);
    if target.exists() {
        fs::remove_file(&target).map_err(|error| error.to_string())?;
    }
    let mut restored = 0u64;
    for chunk in &chunks {
        let length = fs::metadata(&chunk.path)
            .map(|meta| meta.len())
            .unwrap_or(0);
        if length > chunk.len() {
            let file = OpenOptions::new()
                .write(true)
                .open(&chunk.path)
                .map_err(|error| error.to_string())?;
            file.set_len(0).map_err(|error| error.to_string())?;
        } else if length > 0 {
            restored += length;
        }
    }
    live.done.fetch_add(restored, Ordering::Relaxed);
    let results: Vec<Result<(), String>> = thread::scope(|scope| {
        let handles: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                let client = client.clone();
                let url = plan.url.clone();
                let live = live;
                let control = control;
                let validator = validator.clone();
                scope.spawn(move || {
                    let outcome = download_chunk(
                        &client,
                        &url,
                        chunk,
                        total,
                        ranges,
                        validator.as_ref(),
                        live,
                        control,
                        gate,
                        abort,
                    );
                    if outcome.is_err() && !control.stopped() {
                        abort.store(true, Ordering::Release);
                    }
                    outcome
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err("下载线程意外停止了".into()))
            })
            .collect()
    });
    let mut stop_reason: Option<String> = None;
    for result in results {
        if let Err(error) = result {
            if !matches!(error.as_str(), "paused" | "stopped") {
                return Err(error);
            }
            stop_reason.get_or_insert(error);
        }
    }
    if let Some(error) = stop_reason {
        return Err(error);
    }
    // Every part is complete. Assemble into the final name only inside the
    // staging work directory; the whole directory is renamed in one step later.
    ensure_parent(&target)?;
    let mut output = File::create(&target).map_err(|error| format!("没能保存文件：{error}"))?;
    for chunk in &chunks {
        let mut input = File::open(&chunk.path).map_err(|error| error.to_string())?;
        let copied = std::io::copy(&mut input, &mut output)
            .map_err(|error| format!("没能拼接收下的文件：{error}"))?;
        if copied != chunk.len() {
            return Err("收下的分段大小不对，没有把这份文件当作已收好。".into());
        }
        let _ = fs::remove_file(&chunk.path);
    }
    output
        .sync_all()
        .map_err(|error| format!("文件没能完整写到磁盘：{error}"))?;
    drop(output);
    if target.metadata().map(|meta| meta.len()).unwrap_or(0) != total {
        return Err("保存后的文件长度不对，没有把这份文件当作已收好。".into());
    }
    fs::write(&complete_path, "complete")
        .map_err(|error| format!("文件已保存，但没能记下它的完成状态：{error}"))?;
    Ok(())
}

fn run_task(
    root: &Path,
    plan: &TransferPlan,
    live: &Live,
    control: &Control,
) -> Result<(), String> {
    let staging = root.join(INCOMING_DIR).join(&plan.task_id);
    let work_directory = staging.join("work");
    let parts_root = staging.join("parts");
    fs::create_dir_all(&work_directory).map_err(|error| format!("收件目录没有准备好：{error}"))?;
    fs::create_dir_all(&parts_root).map_err(|error| format!("临时分段目录没有准备好：{error}"))?;
    let client = download_client()?;
    live.done.store(0, Ordering::Relaxed);
    live.traffic.store(0, Ordering::Relaxed);
    live.files_done.store(0, Ordering::Relaxed);
    live.connections.store(0, Ordering::Relaxed);
    let gate = NetworkGate::new();
    let abort = AtomicBool::new(false);
    let next = AtomicUsize::new(0);
    let workers = plan.files.len().min(MAX_CONNECTIONS);
    // Files share one bounded network budget. Small files can therefore use
    // the places a large file's ranges leave free, and a slow file does not
    // hold the queue for every other file in the work.
    let results: Vec<Result<(), String>> = thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let client = client.clone();
                let work_directory = &work_directory;
                let parts_root = &parts_root;
                let gate = &gate;
                let abort = &abort;
                let next = &next;
                scope.spawn(move || -> Result<(), String> {
                    loop {
                        if control.stopped() {
                            return Err("paused".into());
                        }
                        if abort.load(Ordering::Acquire) {
                            return Err("stopped".into());
                        }
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(file) = plan.files.get(index) else {
                            return Ok(());
                        };
                        *lock(&live.current) = Some(file.relative_path.clone());
                        let outcome = run_file(
                            &client,
                            file,
                            work_directory,
                            parts_root,
                            index,
                            live,
                            control,
                            gate,
                            abort,
                        );
                        if outcome.is_err() && !control.stopped() {
                            // A probe, assembly or disk error in one file must
                            // stop the other senders too, not only a chunk error.
                            abort.store(true, Ordering::Release);
                        }
                        outcome?;
                        live.files_done.fetch_add(1, Ordering::Relaxed);
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err("下载线程意外停止了".into()))
            })
            .collect()
    });
    let mut first_error: Option<String> = None;
    let mut stop_reason: Option<String> = None;
    for result in results {
        if let Err(error) = result {
            if matches!(error.as_str(), "paused" | "stopped") {
                stop_reason.get_or_insert(error);
            } else if first_error.is_none() {
                first_error = Some(error);
            }
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    if control.stopped() {
        return Err("paused".into());
    }
    if abort.load(Ordering::Acquire) {
        return Err(stop_reason.unwrap_or_else(|| "stopped".into()));
    }
    *lock(&live.current) = None;
    Ok(())
}

fn cleanup_task_directory(staging: &Path) -> Result<(), String> {
    match fs::remove_dir_all(staging) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    if let Some(parent) = staging.parent() {
        // Shared by other tasks; only succeeds when this was the last one.
        let _ = fs::remove_dir(parent);
    }
    Ok(())
}

fn worker_main(
    inner: Arc<Inner>,
    id: &str,
    control: Arc<Control>,
    on_complete: Option<Box<dyn FnOnce() + Send>>,
) {
    let (root, plan, live, error_slot) = {
        let tasks = lock(&inner.tasks);
        let Some(task) = tasks.iter().find(|task| task.plan.task_id == id) else {
            return;
        };
        (
            task.root.clone(),
            task.plan.clone(),
            task.live.clone(),
            task.error.clone(),
        )
    };
    let mut result = run_task(&root, &plan, &live, &control);
    let mut final_folder: Option<String> = None;
    let mut success = false;
    let mut cleanup_warning: Option<String> = None;
    if result.is_ok()
        && !control.cancel.load(Ordering::Acquire)
        && !control.pause.load(Ordering::Acquire)
    {
        let staging = root.join(INCOMING_DIR).join(id);
        if let Err(error) = crate::organize::organize_received_work(
            &staging.join(RAW_DIR),
            &staging.join(READY_DIR),
            &plan.files,
            plan.layout_version,
            &plan.title,
            || control.stopped(),
        ) {
            result = Err(if error == "paused" {
                error
            } else {
                format!(
                    "文件已经收齐，但还没整理好：{error}。已收下的文件仍在原处；点「再试一次」会接着整理，不会重新下载。"
                )
            });
        }
    }
    if result.is_ok()
        && (control.cancel.load(Ordering::Acquire) || control.pause.load(Ordering::Acquire))
    {
        result = Err("paused".into());
    }
    if result.is_ok()
        && !control.cancel.load(Ordering::Acquire)
        && !control.pause.load(Ordering::Acquire)
    {
        let staging = root.join(INCOMING_DIR).join(id);
        let base_name = base_folder_name(&plan.work_id, &plan.title);
        let mut first_choice = true;
        for _ in 0..32 {
            let folder = if first_choice {
                plan.folder_name.clone()
            } else {
                unique_folder(&root, &base_name)
            };
            let destination = root.join(&folder);
            if destination.exists() {
                first_choice = false;
                continue;
            }
            match fs::rename(staging.join(READY_DIR), &destination) {
                Ok(()) => {
                    success = true;
                    final_folder = Some(folder);
                    if let Err(error) = cleanup_task_directory(&staging) {
                        cleanup_warning = Some(format!(
                            "作品已经完整入馆，但这次留下的临时文件没有清干净（{error}）。下次启动会再试清理，也可以在收件台点「重试清理」。"
                        ));
                    }
                    break;
                }
                Err(_) if destination.exists() => {
                    // Another process created the name between our check and
                    // rename. Choose a fresh numbered name, never overwrite.
                    first_choice = false;
                }
                Err(error) => {
                    result = Err(format!(
                        "文件已经收齐并整理好，但没能放进曲库：{error}。重试会再试一次。"
                    ));
                    break;
                }
            }
        }
        if result.is_ok() && !success {
            result = Err(
                "曲库里的同名文件夹不断出现，收好的文件还在临时位置，没有覆盖它们。请稍后再试。"
                    .into(),
            );
        }
    }
    let cancelled = control.cancel.load(Ordering::Acquire);
    let pausing = control.pause.load(Ordering::Acquire);
    let mut tasks = lock(&inner.tasks);
    let Some(task) = tasks.iter_mut().find(|task| task.plan.task_id == id) else {
        return;
    };
    task.control = None;
    live.connections.store(0, Ordering::Relaxed);
    live.reset_sampler();
    if success {
        if let Some(folder) = final_folder {
            task.plan.folder_name = folder;
        }
        live.set_status(Status::Done);
        *lock(&live.current) = None;
        *lock(&task.error) = cleanup_warning.clone();
        if cleanup_warning.is_some() {
            // Leave a committed marker for the next launch if cleanup could
            // not finish. Recovery must not turn a finished work into a
            // phantom paused task.
            if let Err(error) = persist_task(task) {
                if let Some(warning) = lock(&task.error).as_mut() {
                    warning.push_str(&format!("另外，收尾记录也没能更新：{error}。"));
                }
            }
        }
        drop(tasks);
        if let Some(callback) = on_complete {
            callback();
        }
        return;
    }
    if cancelled {
        *lock(&live.current) = None;
        match cleanup_task_directory(&task.staging()) {
            Ok(()) => {
                live.set_status(Status::Cancelled);
                live.clear_progress();
                *lock(&task.error) = None;
            }
            Err(error) => {
                live.set_status(Status::Cancelled);
                live.clear_progress();
                *lock(&task.error) = Some(format!(
                    "活动连接已经停下，收件已经取消，但暂存没能清干净：{error}。可以点「重试清理」。"
                ));
                let _ = persist_task(task);
            }
        }
        drop(tasks);
        return;
    }
    if pausing {
        live.set_status(Status::Paused);
        *lock(&task.error) = None;
        *lock(&live.current) = None;
        let _ = persist_task(task);
        drop(tasks);
        return;
    }
    let message = result
        .err()
        .unwrap_or_else(|| "这次收件停在了半路。".into());
    live.set_status(Status::Failed);
    *lock(&error_slot) = Some(message);
    let _ = persist_task(task);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_work_links_uri_lists_and_plain_rj_codes() {
        assert_eq!(
            parse_work_reference("https://asmr.one/work/RJ01717220"),
            Some("RJ01717220".into())
        );
        assert_eq!(
            parse_work_reference("https://www.asmr-200.com/work/rj123/?from=drop"),
            Some("RJ00000123".into())
        );
        assert_eq!(
            parse_work_reference("# comment\r\nhttps://asmr.one/work/RJ123\r\n"),
            Some("RJ00000123".into())
        );
        assert_eq!(
            parse_work_reference("RJ01717220"),
            Some("RJ01717220".into())
        );
        assert_eq!(
            parse_work_reference("https://asmr.one/search?q=RJ01717220"),
            None
        );
        assert_eq!(
            parse_work_reference("https://asmr.one.evil.test/work/RJ01717220"),
            None
        );
        assert_eq!(
            parse_work_reference("https://example.com/work/RJ01717220"),
            None
        );
    }

    #[test]
    fn sanitizes_untrusted_names_and_preserves_extensions() {
        assert_eq!(sanitize_file("01_朝の声.MP3", "fallback"), "01_朝の声.mp3");
        assert_eq!(
            sanitize_file("..\\..\\escape.wav", "fallback"),
            ".._.._escape.wav"
        );
        assert_eq!(sanitize_file("CON.mp3", "fallback"), "_CON.mp3");
        let boundary = "B".repeat(93);
        let long_track = sanitize_file(&format!("{boundary}.mp3"), "fallback");
        assert_eq!(
            sanitize_file(&format!("{boundary}.mp3.vtt"), "fallback"),
            format!("{long_track}.vtt")
        );
        let too_long = "长".repeat(120);
        let shortened_track = sanitize_file(&format!("{too_long}.wav"), "fallback");
        assert_eq!(
            sanitize_file(&format!("{too_long}.wav.vtt"), "fallback"),
            format!("{shortened_track}.vtt")
        );
        assert_eq!(sanitize_file("01 a.MP3.VTT", "fallback"), "01 a.mp3.vtt");
        assert_eq!(sanitize_component("..", "fallback", 50), "fallback");
        assert!(safe_relative("01_mp3/01.mp3"));
        assert!(!safe_relative("../escape.mp3"));
        assert!(!safe_relative("C:/escape.mp3"));
    }

    #[test]
    fn catalogue_keeps_audio_choices_with_matching_captions_illustrations_and_documents() {
        let tree: Value = serde_json::from_str(
            r#"[
              {"type":"folder","title":"SKU","children":[
                {"type":"folder","title":"05：关联作品试听","children":[
                  {"type":"folder","title":"【SAMPLE】","children":[
                    {"type":"audio","title":"sample.mp3","size":1,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/sample.mp3"}
                  ]}
                ]},
                {"type":"folder","title":"01_mp3","children":[
                  {"type":"audio","title":"01 a.mp3","size":7,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/a.mp3"},
                  {"type":"text","title":"01 a.mp3.vtt","size":4,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/a.vtt"},
                  {"type":"text","title":"notes.txt","size":3,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/notes.txt"},
                  {"type":"image","title":"cover.png","size":10,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/c.png"},
                  {"type":"audio","title":"02 b.MP3","size":9,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/b.mp3"},
                  {"type":"text","title":"02 b.MP3.vtt","size":5,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/b.vtt"},
                  {"type":"audio","title":"03 c.mp3","size":6,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/c.mp3"},
                  {"type":"text","title":"03 c.vtt","size":2,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/c.vtt"},
                  {"type":"video","title":"bonus.mp4","size":99,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/bonus.mp4"}
                ]},
                {"type":"folder","title":"02_wav","children":[
                  {"type":"audio","title":"01 a.wav","size":17,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/a.wav"},
                  {"type":"text","title":"01 a.wav.vtt","size":4,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/a-wav.vtt"}
                ]},
                {"type":"folder","title":"03_free","children":[
                  {"type":"audio","title":"talk.mp3","size":11,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/talk.mp3"},
                  {"type":"audio","title":"talk.wav","size":13,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/talk.wav"},
                  {"type":"text","title":"talk.mp3.vtt","size":2,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/talk-mp3.vtt"},
                  {"type":"text","title":"talk.wav.vtt","size":2,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/talk-wav.vtt"}
                ]}
              ]}
            ]"#,
        )
        .unwrap();
        let catalog = build_catalog("RJ00000001", "Title / test", &tree).unwrap();
        assert_eq!(catalog.options.len(), 5);
        assert_eq!(catalog.views[0].file_count, 3);
        assert_eq!(catalog.views[0].total_bytes, 22);
        assert_eq!(catalog.views[0].format, "MP3");
        assert_eq!(catalog.views[0].label, "01_mp3");
        assert_eq!(catalog.views[0].extras.images, 1);
        assert_eq!(catalog.views[0].extras.subtitles, 3);
        assert_eq!(catalog.views[0].extras.documents, 1);
        assert_eq!(catalog.views[0].extras.total_bytes, 24);
        assert_eq!(catalog.views[1].label, "03_free · MP3");
        assert_eq!(catalog.views[2].label, "02_wav");
        assert_eq!(catalog.views[3].label, "03_free · WAV");
        assert_eq!(catalog.views[4].label, "05：关联作品试听 / 【SAMPLE】");
        let scratch = Scratch::new("catalog-layout");
        let plan = plan_from_catalog(&scratch.0, &catalog, &catalog.views[0].id).unwrap();
        assert_eq!(plan.folder_name, "RJ00000001");
        assert_eq!(plan.layout_version, 2);
        assert_eq!(plan.audio_file_count, 3);
        assert_eq!(plan.total_bytes, 46);
        let paths: Vec<&str> = plan
            .files
            .iter()
            .map(|file| file.relative_path.as_str())
            .collect();
        assert_eq!(
            paths,
            vec![
                "音频/01_mp3/01 a.mp3",
                "音频/01_mp3/02 b.mp3",
                "音频/01_mp3/03 c.mp3",
                "字幕/01 a.mp3.vtt",
                "字幕/02 b.mp3.vtt",
                "字幕/03 c.vtt",
                "资料/SKU/01_mp3/notes.txt",
                "封面/cover.png",
            ]
        );
        let wav = plan_from_catalog(&scratch.0, &catalog, &catalog.views[2].id).unwrap();
        assert!(wav
            .files
            .iter()
            .any(|file| file.relative_path == "音频/02_wav/01 a.wav"));
        assert!(wav
            .files
            .iter()
            .any(|file| file.relative_path == "字幕/01 a.wav.vtt"));
        assert!(!wav
            .files
            .iter()
            .any(|file| file.relative_path.contains("mp3.vtt")));
        assert!(wav
            .files
            .iter()
            .any(|file| file.relative_path == "封面/cover.png"));
        assert!(wav
            .files
            .iter()
            .any(|file| file.relative_path == "资料/SKU/01_mp3/notes.txt"));
        let free_mp3 = plan_from_catalog(&scratch.0, &catalog, &catalog.views[1].id).unwrap();
        assert_eq!(free_mp3.files.len(), 4);
        assert!(free_mp3
            .files
            .iter()
            .any(|file| file.relative_path == "字幕/talk.mp3.vtt"));
        assert!(!free_mp3
            .files
            .iter()
            .any(|file| file.relative_path.ends_with("talk.wav")));
        let flat = plan_from_catalog_with_layout(&scratch.0, &catalog, &catalog.views[0].id, false)
            .unwrap();
        assert_eq!(flat.layout_version, 3);
        assert_eq!(flat.audio_file_count, 3);
        assert_eq!(flat.total_bytes, 46);
        let flat_paths: HashSet<&str> = flat
            .files
            .iter()
            .map(|file| file.relative_path.as_str())
            .collect();
        assert_eq!(
            flat_paths,
            HashSet::from([
                "01 a.mp3",
                "02 b.mp3",
                "03 c.mp3",
                "01 a.mp3.vtt",
                "02 b.mp3.vtt",
                "03 c.vtt",
                "notes.txt",
                "cover.png",
            ])
        );
        assert!(flat.files.iter().all(|file| {
            !file.relative_path.contains(['/', '\\']) && !file.relative_path.contains("音频")
        }));
        let mut nested = flat.clone();
        nested.files[0].relative_path = "音频/01 a.mp3".into();
        assert!(!valid_plan(&nested));
        let mut claim = flat.clone();
        claim.audio_file_count = 0;
        assert!(!valid_plan(&claim));
        claim.audio_file_count = (flat.files.len() + 1) as u32;
        assert!(!valid_plan(&claim));
    }

    #[test]
    fn language_tagged_subtitles_select_one_per_track_and_name_the_omitted_candidates() {
        let tree: Value = serde_json::from_str(
            r#"[
              {"type":"folder","title":"01_mp3","children":[
                {"type":"audio","title":"01 a.mp3","size":10,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/a.mp3"},
                {"type":"text","title":"01 a.mp3.zh.vtt","size":5,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/a.zh.vtt"},
                {"type":"text","title":"01 a.mp3.vtt","size":4,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/a.vtt"},
                {"type":"text","title":"01 a.mp3.en.vtt","size":6,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/a.en.vtt"},
                {"type":"text","title":"01 a.mp3.commentary.vtt","size":7,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/a.commentary.vtt"},
                {"type":"audio","title":"02 b.mp3","size":11,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/b.mp3"},
                {"type":"text","title":"02 b.mp3.vtt","size":3,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/b.vtt"}
              ]}
            ]"#,
        )
        .unwrap();
        let catalog = build_catalog("RJ00000001", "Language fixture", &tree).unwrap();
        assert_eq!(catalog.options.len(), 1);
        let extras = &catalog.views[0].extras;
        assert_eq!(
            extras.subtitles, 2,
            "only the two actually selected captions"
        );
        assert_eq!(
            extras.skipped_subtitles,
            vec!["01 a.mp3.zh.vtt", "01 a.mp3.en.vtt"]
        );
        let scratch = Scratch::new("language-subtitles");
        let plan = plan_from_catalog(&scratch.0, &catalog, &catalog.views[0].id).unwrap();
        let subtitles: Vec<&str> = plan
            .files
            .iter()
            .filter(|file| file.relative_path.starts_with("字幕/"))
            .map(|file| file.relative_path.as_str())
            .collect();
        assert_eq!(subtitles, vec!["字幕/01 a.mp3.vtt", "字幕/02 b.mp3.vtt"]);
        assert!(plan.files.iter().all(|file| {
            !file.relative_path.contains(".zh.")
                && !file.relative_path.contains(".en.")
                && !file.relative_path.contains("commentary")
        }));
    }

    #[test]
    fn first_language_tagged_subtitle_wins_when_the_plain_track_caption_is_absent() {
        let tree: Value = serde_json::from_str(
            r#"[
              {"type":"folder","title":"01_mp3","children":[
                {"type":"audio","title":"01 a.mp3","size":10,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/a.mp3"},
                {"type":"text","title":"01 a.mp3.zh.vtt","size":5,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/a.zh.vtt"},
                {"type":"text","title":"01 a.mp3.en.vtt","size":6,"mediaDownloadUrl":"https://raw.kiko-play-niptan.one/a.en.vtt"}
              ]}
            ]"#,
        )
        .unwrap();
        let catalog = build_catalog("RJ00000002", "No plain caption fixture", &tree).unwrap();
        let extras = &catalog.views[0].extras;
        assert_eq!(
            extras.subtitles, 1,
            "only one language-tagged caption is kept"
        );
        assert_eq!(extras.skipped_subtitles, vec!["01 a.mp3.en.vtt"]);
        let scratch = Scratch::new("language-caption-without-plain");
        let plan = plan_from_catalog(&scratch.0, &catalog, &catalog.views[0].id).unwrap();
        let subtitles: Vec<&str> = plan
            .files
            .iter()
            .filter(|file| file.relative_path.starts_with("字幕/"))
            .map(|file| file.relative_path.as_str())
            .collect();
        assert_eq!(
            subtitles,
            vec!["字幕/01 a.mp3.zh.vtt"],
            "the old exact-name-only selector would have produced no subtitle here"
        );
    }

    #[test]
    fn chunk_plan_covers_every_byte_once_including_tiny_and_large_files() {
        for (total, ranges) in [
            (1u64, true),
            (1_048_577, true),
            (50_000_003, true),
            (17, false),
        ] {
            let directory = std::env::temp_dir().join(format!("muran-chunks-{total}-{ranges}"));
            let chunks = chunk_ranges(total, ranges, &directory);
            assert_eq!(chunks.first().unwrap().start, 0);
            assert_eq!(chunks.last().unwrap().end, total - 1);
            assert_eq!(chunks.iter().map(Chunk::len).sum::<u64>(), total);
            if ranges {
                assert!(chunks.len() <= MAX_CONNECTIONS);
            } else {
                assert_eq!(chunks.len(), 1);
            }
            for pair in chunks.windows(2) {
                assert_eq!(pair[0].end + 1, pair[1].start);
            }
        }
    }

    use std::collections::HashMap;
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;

    struct CdnState {
        routes: Mutex<HashMap<String, Vec<u8>>>,
        piece: usize,
        delay_ms: u64,
        etag_version: AtomicU64,
        weak_etag: AtomicBool,
        omit_etag: AtomicBool,
        omit_head_length: AtomicBool,
        stall: AtomicBool,
        broken: AtomicBool,
        ignore_ranges: AtomicBool,
        stop: AtomicBool,
        active: AtomicUsize,
        max_active: AtomicUsize,
        bytes_sent: AtomicU64,
        head_requests: AtomicUsize,
        get_requests: AtomicUsize,
        fail_next_head: AtomicUsize,
        fail_next_get: AtomicUsize,
        retry_after_head: Mutex<Option<String>>,
        truncate_once: AtomicUsize,
        hold_body: AtomicBool,
        pause_at: AtomicU64,
    }

    struct MockCdn {
        addr: String,
        state: Arc<CdnState>,
        worker: Option<thread::JoinHandle<()>>,
    }

    impl MockCdn {
        fn start(routes: HashMap<String, Vec<u8>>, piece: usize, delay_ms: u64) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let state = Arc::new(CdnState {
                routes: Mutex::new(routes),
                piece,
                delay_ms,
                etag_version: AtomicU64::new(1),
                weak_etag: AtomicBool::new(false),
                omit_etag: AtomicBool::new(false),
                omit_head_length: AtomicBool::new(false),
                stall: AtomicBool::new(false),
                broken: AtomicBool::new(false),
                ignore_ranges: AtomicBool::new(false),
                stop: AtomicBool::new(false),
                active: AtomicUsize::new(0),
                max_active: AtomicUsize::new(0),
                bytes_sent: AtomicU64::new(0),
                head_requests: AtomicUsize::new(0),
                get_requests: AtomicUsize::new(0),
                fail_next_head: AtomicUsize::new(0),
                fail_next_get: AtomicUsize::new(0),
                retry_after_head: Mutex::new(None),
                truncate_once: AtomicUsize::new(0),
                hold_body: AtomicBool::new(false),
                pause_at: AtomicU64::new(0),
            });
            let accepted = state.clone();
            let worker = thread::spawn(move || {
                while !accepted.stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let shared = accepted.clone();
                            thread::spawn(move || {
                                if let Err(error) = serve_cdn(shared, stream) {
                                    eprintln!("mock cdn handler error: {error}");
                                }
                            });
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                addr,
                state,
                worker: Some(worker),
            }
        }

        fn url(&self, path: &str) -> String {
            format!("http://{}{path}", self.addr)
        }
    }

    impl Drop for MockCdn {
        fn drop(&mut self) {
            self.state.stop.store(true, Ordering::Relaxed);
            let _ = TcpStream::connect(&self.addr);
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    fn serve_cdn(state: Arc<CdnState>, stream: TcpStream) -> std::io::Result<()> {
        use std::io::{BufRead, BufReader};
        // Accepted sockets inherit non-blocking mode on Windows.
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut header_lines = Vec::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Ok(());
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
            header_lines.push(line.trim_end().to_string());
        }
        let Some(request) = header_lines.first() else {
            return Ok(());
        };
        let mut fields = request.split_whitespace();
        let method = fields.next().unwrap_or("");
        let path = fields.next().unwrap_or("").split('?').next().unwrap_or("");
        let mut output = stream;
        let is_head = method == "HEAD";
        if is_head {
            state.head_requests.fetch_add(1, Ordering::SeqCst);
        } else {
            state.get_requests.fetch_add(1, Ordering::SeqCst);
        }
        let data = lock(&state.routes).get(path).cloned();
        let Some(data) = data else {
            output.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )?;
            return Ok(());
        };
        let transient_failure = if is_head {
            &state.fail_next_head
        } else {
            &state.fail_next_get
        };
        let remaining = transient_failure.load(Ordering::SeqCst);
        if remaining > 0
            && transient_failure
                .compare_exchange(remaining, remaining - 1, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            let status = if is_head {
                "503 Service Unavailable"
            } else {
                "429 Too Many Requests"
            };
            let retry_after = if is_head {
                lock(&state.retry_after_head)
                    .clone()
                    .unwrap_or_else(|| "0".to_owned())
            } else {
                "0".to_owned()
            };
            write!(
                output,
                "HTTP/1.1 {status}\r\nRetry-After: {retry_after}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )?;
            return Ok(());
        }
        let total = data.len();
        let tag = format!("\"muran-{}\"", state.etag_version.load(Ordering::Relaxed));
        let etag = if state.weak_etag.load(Ordering::Relaxed) {
            format!("W/{tag}")
        } else {
            tag
        };
        let etag_header = if state.omit_etag.load(Ordering::Relaxed) {
            String::new()
        } else {
            format!("ETag: {etag}\r\n")
        };
        let requested = header_lines.iter().skip(1).find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("range") {
                Some(value.trim().to_string())
            } else {
                None
            }
        });
        if state.broken.load(Ordering::Relaxed) {
            let wrong = total + 7;
            write!(
                output,
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/{wrong}\r\nContent-Length: 1\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n"
            )?;
            if method != "HEAD" {
                output.write_all(&data[..1])?;
            }
            return Ok(());
        }
        let ignore_ranges = state.ignore_ranges.load(Ordering::Relaxed);
        if method == "HEAD" {
            if state.omit_head_length.load(Ordering::Relaxed) {
                write!(
                    output,
                    "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\n{etag_header}Content-Type: application/octet-stream\r\nConnection: close\r\n\r\n"
                )?;
                return Ok(());
            }
            if !ignore_ranges && requested.is_some() {
                write!(
                    output,
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/{total}\r\nContent-Length: 1\r\nAccept-Ranges: bytes\r\n{etag_header}Content-Type: application/octet-stream\r\nConnection: close\r\n\r\n"
                )?;
            } else {
                write!(
                    output,
                    "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\n{etag_header}Content-Type: application/octet-stream\r\nConnection: close\r\n\r\n"
                )?;
            }
            return Ok(());
        }
        let if_range = header_lines.iter().skip(1).find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("if-range")
                .then(|| value.trim().to_string())
        });
        let range = if ignore_ranges || if_range.as_deref().is_some_and(|value| value != etag) {
            None
        } else {
            requested
                .as_deref()
                .and_then(|header| parse_range(header, total))
        };
        let (start, end, status) = match range {
            Some((start, end)) => (start, end, "206 Partial Content"),
            None => (0, total - 1, "200 OK"),
        };
        if range.is_some() {
            write!(
                output,
                "HTTP/1.1 {status}\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n{etag_header}Content-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                end - start + 1
            )?;
        } else {
            write!(
                output,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{etag_header}Content-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                end - start + 1
            )?;
        }
        let active = state.active.fetch_add(1, Ordering::SeqCst) + 1;
        state.max_active.fetch_max(active, Ordering::SeqCst);
        let truncate_after = state.truncate_once.swap(0, Ordering::SeqCst);
        let mut delivered = 0usize;
        for piece in data[start..=end].chunks(state.piece.max(1)) {
            if state.stop.load(Ordering::Relaxed) {
                break;
            }
            while state.hold_body.load(Ordering::Relaxed) && !state.stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(5));
            }
            if state.stop.load(Ordering::Relaxed) {
                break;
            }
            if state.stall.load(Ordering::Relaxed) {
                for _ in 0..500 {
                    if state.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                break;
            }
            if state.delay_ms > 0 {
                thread::sleep(Duration::from_millis(state.delay_ms));
            }
            if output.write_all(piece).is_err() {
                break;
            }
            state
                .bytes_sent
                .fetch_add(piece.len() as u64, Ordering::Relaxed);
            delivered += piece.len();
            let pause_at = state.pause_at.load(Ordering::SeqCst);
            if pause_at > 0 && delivered as u64 >= pause_at {
                state.pause_at.store(0, Ordering::SeqCst);
                state.hold_body.store(true, Ordering::SeqCst);
            }
            if truncate_after > 0 && delivered >= truncate_after {
                state.hold_body.store(true, Ordering::SeqCst);
                break;
            }
        }
        state.active.fetch_sub(1, Ordering::SeqCst);
        Ok(())
    }

    fn parse_range(header: &str, total: usize) -> Option<(usize, usize)> {
        let value = header.trim().strip_prefix("bytes=")?;
        let (start, end) = value.split_once('-')?;
        let start = start.parse::<usize>().ok()?;
        let end = if end.is_empty() {
            total - 1
        } else {
            end.parse::<usize>().ok()?.min(total - 1)
        };
        (start < total && end >= start).then_some((start, end))
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "muran-download-test-{name}-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn pattern(size: usize, seed: u8) -> Vec<u8> {
        let mut data = vec![0u8; size];
        for (index, byte) in data.iter_mut().enumerate() {
            *byte = ((index.wrapping_mul(31).wrapping_add(seed as usize * 17)) % 251) as u8;
        }
        data
    }

    fn imf_fixdate(epoch_seconds: i64) -> String {
        let days = epoch_seconds.div_euclid(86_400);
        let within_day = epoch_seconds.rem_euclid(86_400);
        let weekdays = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
        let months = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let mut year = 1970i32;
        while days_from_civil(year + 1, 1, 1) <= days {
            year += 1;
        }
        let mut month = 1i64;
        while month < 12 && days_from_civil(year, month + 1, 1) <= days {
            month += 1;
        }
        let day = days - days_from_civil(year, month, 1) + 1;
        format!(
            "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
            weekdays[days.rem_euclid(7) as usize],
            day,
            months[(month - 1) as usize],
            year,
            within_day / 3_600,
            within_day % 3_600 / 60,
            within_day % 60
        )
    }

    fn make_plan(id: &str, folder: &str, files: &[(&str, &str, u64)]) -> TransferPlan {
        let entries: Vec<TransferFilePlan> = files
            .iter()
            .map(|(relative, url, size)| TransferFilePlan {
                relative_path: relative.to_string(),
                url: url.to_string(),
                size: *size,
            })
            .collect();
        TransferPlan {
            task_id: id.into(),
            work_id: "RJ00000010".into(),
            title: "A harmless local test recording".into(),
            folder_name: folder.into(),
            option_label: "01_mp3".into(),
            total_bytes: entries.iter().map(|file| file.size).sum(),
            files: entries,
            layout_version: 0,
            audio_file_count: 0,
        }
    }

    fn wait_for(
        transfers: &Transfers,
        id: &str,
        predicate: impl Fn(&TransferView) -> bool,
    ) -> TransferView {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(view) = transfers.views().into_iter().find(|view| view.id == id) {
                if predicate(&view) {
                    return view;
                }
            }
            if Instant::now() >= deadline {
                panic!(
                    "timed out waiting for receive task; last view: {:?}",
                    transfers.views()
                );
            }
            thread::sleep(Duration::from_millis(8));
        }
    }

    fn sum_part_bytes(directory: &Path) -> u64 {
        let Ok(entries) = fs::read_dir(directory) else {
            return 0;
        };
        entries
            .filter_map(Result::ok)
            .map(|entry| {
                let path = entry.path();
                if path.is_dir() {
                    sum_part_bytes(&path)
                } else if path
                    .extension()
                    .is_some_and(|extension| extension == "part")
                {
                    entry.metadata().map(|meta| meta.len()).unwrap_or(0)
                } else {
                    0
                }
            })
            .sum()
    }

    #[test]
    fn local_cdn_parallel_receive_is_assembled_and_promoted_as_one_work() {
        let first = pattern(2_000_000, 3);
        let second = pattern(700_000, 7);
        let mut routes = HashMap::new();
        routes.insert("/media/first.wav".to_string(), first.clone());
        routes.insert("/media/second.wav".to_string(), second.clone());
        let cdn = MockCdn::start(routes, 16 * 1024, 4);
        let first_url = cdn.url("/media/first.wav");
        let second_url = cdn.url("/media/second.wav");
        let plan = make_plan(
            "receive-parallel",
            "RJ00000010 Harmless test",
            &[
                ("01_mp3/01 first.wav", &first_url, first.len() as u64),
                ("01_mp3/02 second.wav", &second_url, second.len() as u64),
            ],
        );
        let scratch = Scratch::new("parallel");
        let finished = Arc::new(AtomicBool::new(false));
        let flag = finished.clone();
        let transfers = Transfers::new();
        let initial = transfers
            .start(
                &scratch.0,
                plan.clone(),
                Some(Box::new(move || flag.store(true, Ordering::SeqCst))),
            )
            .unwrap();
        assert_eq!(initial.status, "downloading");
        let view = wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        assert_eq!(view.done_bytes, plan.total_bytes);
        assert_eq!(view.files_done, 2);
        assert!(
            finished.load(Ordering::SeqCst),
            "the promoted callback must run"
        );
        assert!(
            cdn.state.max_active.load(Ordering::SeqCst) >= 2,
            "expected several range streams at once, saw {}",
            cdn.state.max_active.load(Ordering::SeqCst)
        );
        let destination = scratch.0.join(&plan.folder_name);
        assert_eq!(
            fs::read(destination.join("音频/01_mp3/01 first.wav")).unwrap(),
            first
        );
        assert_eq!(
            fs::read(destination.join("音频/01_mp3/02 second.wav")).unwrap(),
            second
        );
        assert_eq!(
            fs::read_to_string(destination.join(".illustration-player-layout")).unwrap(),
            "illustration-player-layout=1\n"
        );
        assert!(
            !destination.join("01_mp3").exists(),
            "only the organized role tree should be published"
        );
        assert!(!destination.join("manifest.json").exists());
        assert!(
            !scratch.0.join(INCOMING_DIR).exists(),
            "staging must be gone after promotion"
        );
    }

    #[test]
    fn real_layout_receives_captions_illustration_and_documents_then_library_loads_them() {
        let first = pattern(26_000, 11);
        let second = pattern(13_000, 17);
        let caption_a = b"WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nfirst caption\n".to_vec();
        let caption_b = b"WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nsecond caption\n".to_vec();
        let cover = pattern(18_000, 5);
        let notes = b"public booklet notes\n".to_vec();
        let cdn = MockCdn::start(HashMap::new(), 4096, 1);
        {
            let mut routes = cdn.state.routes.lock().unwrap();
            routes.insert("/a.mp3".into(), first.clone());
            routes.insert("/b.mp3".into(), second.clone());
            routes.insert("/a.vtt".into(), caption_a.clone());
            routes.insert("/b.vtt".into(), caption_b.clone());
            routes.insert("/cover.jpg".into(), cover.clone());
            routes.insert("/notes.txt".into(), notes.clone());
            routes.insert("/not-chosen.wav".into(), pattern(9000, 2));
            routes.insert("/not-chosen.wav.vtt".into(), b"not selected".to_vec());
        }
        let tree = serde_json::json!([
            {"type":"folder","title":"SKU","children":[
                {"type":"folder","title":"01：【mp3】本篇","children":[
                    {"type":"audio","title":"01 a.mp3","size":first.len(),"mediaDownloadUrl":cdn.url("/a.mp3")},
                    {"type":"text","title":"01 a.mp3.vtt","size":caption_a.len(),"mediaDownloadUrl":cdn.url("/a.vtt")},
                    {"type":"image","title":"cover.jpg","size":cover.len(),"mediaDownloadUrl":cdn.url("/cover.jpg")},
                    {"type":"audio","title":"02 b.mp3","size":second.len(),"mediaDownloadUrl":cdn.url("/b.mp3")},
                    {"type":"text","title":"02 b.mp3.vtt","size":caption_b.len(),"mediaDownloadUrl":cdn.url("/b.vtt")},
                    {"type":"text","title":"notes.txt","size":notes.len(),"mediaDownloadUrl":cdn.url("/notes.txt")}
                ]},
                {"type":"folder","title":"02：【wav】本篇","children":[
                    {"type":"audio","title":"01 a.wav","size":9000,"mediaDownloadUrl":cdn.url("/not-chosen.wav")},
                    {"type":"text","title":"01 a.wav.vtt","size":12,"mediaDownloadUrl":cdn.url("/not-chosen.wav.vtt")}
                ]}
            ]}
        ]);
        let catalog = build_catalog("RJ00000010", "Harmless complete work", &tree).unwrap();
        let scratch = Scratch::new("complete-layout");
        let plan = plan_from_catalog(&scratch.0, &catalog, &catalog.views[0].id).unwrap();
        assert_eq!(plan.folder_name, "RJ00000010");
        assert_eq!(plan.files.len(), 6);
        assert_eq!(
            plan.total_bytes,
            (first.len()
                + second.len()
                + caption_a.len()
                + caption_b.len()
                + cover.len()
                + notes.len()) as u64
        );
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        let view = wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        assert_eq!(view.files_total, 6);
        assert_eq!(view.audio_files, 2);
        assert_eq!(view.supplementary_files, 4);
        let destination = scratch.0.join("RJ00000010");
        assert_eq!(
            fs::read(destination.join("音频/01：【mp3】本篇/01 a.mp3")).unwrap(),
            first
        );
        assert_eq!(
            fs::read(destination.join("音频/01：【mp3】本篇/02 b.mp3")).unwrap(),
            second
        );
        assert_eq!(
            fs::read(destination.join("字幕/01 a.mp3.vtt")).unwrap(),
            caption_a
        );
        assert_eq!(
            fs::read(destination.join("字幕/02 b.mp3.vtt")).unwrap(),
            caption_b
        );
        assert_eq!(fs::read(destination.join("封面/cover.jpg")).unwrap(), cover);
        assert_eq!(
            fs::read(destination.join("资料/SKU/01：【mp3】本篇/notes.txt")).unwrap(),
            notes
        );
        assert!(
            fs::read_to_string(destination.join(".illustration-player-layout")).unwrap()
                == "illustration-player-layout=1\n"
        );
        assert!(!destination.join("音频/02：【wav】本篇").exists());
        assert!(!destination.join(".muran-incoming").exists());
        let cache = scratch.0.join("bindings");
        fs::create_dir_all(&cache).unwrap();
        let library =
            crate::library::scan(&scratch.0, &crate::prefs::Persisted::default(), &cache).unwrap();
        assert_eq!(library.works.len(), 1);
        let work = &library.works[0];
        // The legacy scanner labels a single-child collection with the chosen
        // listening root's name; the work's actual directory stays plain RJ.
        assert!(Path::new(&work.directory).ends_with("RJ00000010"));
        assert_eq!(work.tracks.len(), 2);
        assert_eq!(
            work.tracks[0].subtitle_name.as_deref(),
            Some("01 a.mp3.vtt")
        );
        assert_eq!(work.tracks[0].subtitle_status, "loaded");
        assert_eq!(work.tracks[0].cues.len(), 1);
        assert_eq!(
            work.tracks[0].cues[0].lines,
            vec!["first caption".to_string()]
        );
        assert_eq!(
            work.tracks[1].subtitle_name.as_deref(),
            Some("02 b.mp3.vtt")
        );
        assert_eq!(work.tracks[1].subtitle_status, "loaded");
        assert_eq!(work.artworks.len(), 1);
        assert!(work.artworks[0].ends_with("cover.jpg"));
        assert!(work.selected_art.is_some());
    }

    #[test]
    fn opted_out_receive_publishes_flat_files_without_roles_marker_or_moving_existing_works() {
        let audio = pattern(26_000, 23);
        let caption = b"WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nflat caption\n".to_vec();
        let cover = pattern(18_000, 37);
        let notes = b"public booklet notes\n".to_vec();
        let cdn = MockCdn::start(HashMap::new(), 4096, 1);
        {
            let mut routes = cdn.state.routes.lock().unwrap();
            routes.insert("/a.mp3".into(), audio.clone());
            routes.insert("/a.vtt".into(), caption.clone());
            routes.insert("/cover.jpg".into(), cover.clone());
            routes.insert("/notes.txt".into(), notes.clone());
        }
        let scratch = Scratch::new("flat-receive");
        let existing = scratch.0.join("Already organized");
        fs::create_dir_all(existing.join("音频/01")).unwrap();
        fs::write(existing.join("音频/01/unchanged.mp3"), b"original").unwrap();
        fs::write(existing.join(".illustration-player-layout"), "keep\n").unwrap();
        let url_a = cdn.url("/a.mp3");
        let url_v = cdn.url("/a.vtt");
        let url_i = cdn.url("/cover.jpg");
        let url_d = cdn.url("/notes.txt");
        let mut plan = make_plan(
            "receive-flat",
            "RJ00000010 Flat",
            &[
                ("01 a.mp3", &url_a, audio.len() as u64),
                ("01 a.mp3.vtt", &url_v, caption.len() as u64),
                ("cover.jpg", &url_i, cover.len() as u64),
                ("notes.txt", &url_d, notes.len() as u64),
            ],
        );
        plan.layout_version = 3;
        plan.audio_file_count = 1;
        assert!(valid_plan(&plan));
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        let view = wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        assert_eq!(view.files_total, 4);
        assert_eq!(view.files_done, 4);
        assert_eq!(view.done_bytes, plan.total_bytes);
        assert!(view.error.is_none());
        let destination = scratch.0.join(&plan.folder_name);
        assert_eq!(fs::read(destination.join("01 a.mp3")).unwrap(), audio);
        assert_eq!(fs::read(destination.join("01 a.mp3.vtt")).unwrap(), caption);
        assert_eq!(fs::read(destination.join("cover.jpg")).unwrap(), cover);
        assert_eq!(fs::read(destination.join("notes.txt")).unwrap(), notes);
        assert!(!destination.join(".illustration-player-layout").exists());
        for role in ["音频", "封面", "字幕", "资料"] {
            assert!(!destination.join(role).exists());
        }
        assert!(!scratch.0.join(INCOMING_DIR).exists());
        // The preference concerns new receipts only. A work that was already
        // organized stays byte-for-byte as the listener left it.
        assert_eq!(
            fs::read(existing.join("音频/01/unchanged.mp3")).unwrap(),
            b"original"
        );
        assert_eq!(
            fs::read_to_string(existing.join(".illustration-player-layout")).unwrap(),
            "keep\n"
        );
        let cache = scratch.0.join("bindings");
        fs::create_dir_all(&cache).unwrap();
        let library =
            crate::library::scan(&scratch.0, &crate::prefs::Persisted::default(), &cache).unwrap();
        let work = library
            .works
            .iter()
            .find(|work| Path::new(&work.directory).ends_with("RJ00000010 Flat"))
            .expect("flat received files must still be discovered as one playable work");
        assert_eq!(work.tracks.len(), 1);
        assert_eq!(work.tracks[0].subtitle_status, "loaded");
        assert_eq!(work.artworks.len(), 1);
    }

    #[test]
    fn small_files_share_the_connection_budget_instead_of_waiting_for_each_other() {
        let mut routes = HashMap::new();
        let mut expected = Vec::new();
        for index in 0..8u8 {
            let data = pattern(150_000, 30 + index);
            let path = format!("/media/small-{index}.wav");
            routes.insert(path.clone(), data.clone());
            expected.push((format!("01_mp3/small-{index}.wav"), path, data));
        }
        let cdn = MockCdn::start(routes, 16 * 1024, 4);
        let owned: Vec<(String, String, u64)> = expected
            .iter()
            .map(|(relative, path, data)| (relative.clone(), cdn.url(path), data.len() as u64))
            .collect();
        let refs: Vec<(&str, &str, u64)> = owned
            .iter()
            .map(|(relative, url, size)| (relative.as_str(), url.as_str(), *size))
            .collect();
        let plan = make_plan("receive-small-files", "RJ00000010 Small files", &refs);
        let scratch = Scratch::new("small-files");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        let view = wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        assert_eq!(view.done_bytes, plan.total_bytes);
        assert_eq!(view.files_done, 8);
        let active = cdn.state.max_active.load(Ordering::SeqCst);
        assert!(
            active >= 4,
            "eight small files should fill more than one receive slot; peak was {active}"
        );
        assert!(
            active <= MAX_CONNECTIONS,
            "the shared budget must cap simultaneous bodies at {MAX_CONNECTIONS}, saw {active}"
        );
        let destination = scratch.0.join(&plan.folder_name);
        for (index, (relative, _, bytes)) in expected.iter().enumerate() {
            assert_eq!(
                fs::read(destination.join("音频").join(relative)).unwrap(),
                *bytes,
                "small file {index} changed during concurrent receive"
            );
        }
    }

    #[test]
    fn transient_probe_and_range_throttling_retry_without_user_action() {
        let data = pattern(2_000_000, 91);
        let mut routes = HashMap::new();
        routes.insert("/media/busy.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 32 * 1024, 1);
        cdn.state.fail_next_head.store(1, Ordering::SeqCst);
        cdn.state.fail_next_get.store(1, Ordering::SeqCst);
        let url = cdn.url("/media/busy.wav");
        let plan = make_plan(
            "receive-briefly-busy",
            "RJ00000010 Briefly busy",
            &[("01_mp3/busy.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("briefly-busy");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        assert_eq!(
            fs::read(
                scratch
                    .0
                    .join(&plan.folder_name)
                    .join("音频/01_mp3/busy.wav")
            )
            .unwrap(),
            data
        );
        assert!(
            cdn.state.head_requests.load(Ordering::SeqCst) >= 2,
            "the temporarily unavailable HEAD should be tried again"
        );
        assert!(
            cdn.state.get_requests.load(Ordering::SeqCst) >= 5,
            "four ranges plus the throttled first request should have been sent"
        );
    }

    #[test]
    fn http_date_retry_after_delays_the_next_probe_until_the_header_time() {
        let data = pattern(4096, 41);
        let mut routes = HashMap::new();
        routes.insert("/media/dated.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 2048, 0);
        let retry_at = SystemTime::now() + Duration::from_secs(4);
        let retry_epoch = retry_at
            .duration_since(UNIX_EPOCH)
            .expect("deadline is after the epoch")
            .as_secs() as i64;
        *lock(&cdn.state.retry_after_head) = Some(imf_fixdate(retry_epoch));
        cdn.state.fail_next_head.store(1, Ordering::SeqCst);
        let url = cdn.url("/media/dated.wav");
        let plan = make_plan(
            "receive-http-date-retry",
            "RJ00000010 Date retry",
            &[("01_mp3/dated.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("http-date-retry");
        let transfers = Transfers::new();
        let started = Instant::now();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        let done = wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        let elapsed = started.elapsed();
        eprintln!(
            "HTTP-date retry: elapsed={elapsed:?}, head_requests={}, get_requests={}",
            cdn.state.head_requests.load(Ordering::SeqCst),
            cdn.state.get_requests.load(Ordering::SeqCst)
        );
        assert_eq!(done.done_bytes, plan.total_bytes);
        assert_eq!(
            fs::read(
                scratch
                    .0
                    .join(&plan.folder_name)
                    .join("音频/01_mp3/dated.wav")
            )
            .unwrap(),
            data
        );
        assert!(
            cdn.state.head_requests.load(Ordering::SeqCst) >= 2,
            "the dated 503 must be followed by another real HEAD"
        );
        assert!(
            elapsed >= Duration::from_millis(2500),
            "the HTTP-date retry must wait for its second, not the 350ms fallback: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(8),
            "the capped retry and the tiny download must finish promptly: {elapsed:?}"
        );
    }

    #[test]
    fn a_missing_object_is_not_treated_as_a_temporary_server_busy_response() {
        let cdn = MockCdn::start(HashMap::new(), 16 * 1024, 0);
        let missing = cdn.url("/media/missing.wav");
        let plan = make_plan(
            "receive-missing",
            "RJ00000010 Missing",
            &[("01_mp3/missing.wav", &missing, 100)],
        );
        let scratch = Scratch::new("missing");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        let failed = wait_for(&transfers, &plan.task_id, |view| view.status == "failed");
        assert!(failed.error.as_deref().unwrap_or("").contains("404"));
        assert_eq!(cdn.state.head_requests.load(Ordering::SeqCst), 1);
        assert_eq!(
            cdn.state.get_requests.load(Ordering::SeqCst),
            1,
            "a permanent 404 gets at most the one fallback GET, never a retry loop"
        );
        assert!(!scratch.0.join(&plan.folder_name).exists());
    }

    #[test]
    fn pause_keeps_exact_partial_bytes_and_a_fresh_manager_can_resume_them() {
        let data = pattern(4_000_000, 9);
        let mut routes = HashMap::new();
        routes.insert("/media/long.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 16 * 1024, 18);
        let url = cdn.url("/media/long.wav");
        let plan = make_plan(
            "receive-resume",
            "RJ00000010 Resume",
            &[("01_mp3/long.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("resume");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        let live = wait_for(&transfers, &plan.task_id, |view| {
            view.status == "downloading"
                && view.done_bytes >= 250_000
                && view.done_bytes < view.total_bytes
        });
        transfers.pause(&plan.task_id).unwrap();
        let paused = wait_for(&transfers, &plan.task_id, |view| view.status == "paused");
        assert!(paused.done_bytes > 0 && paused.done_bytes < paused.total_bytes);
        assert!(paused.done_bytes >= live.done_bytes);
        let staging = scratch.0.join(INCOMING_DIR).join(&plan.task_id);
        let on_disk = sum_part_bytes(&staging.join("parts"));
        assert_eq!(
            on_disk, paused.done_bytes,
            "every counted byte must be in a resumable part"
        );
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(staging.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(saved["status"], "paused");
        assert!(
            saved["error"].is_null(),
            "a normal pause is serialized without an error diagnostic"
        );
        assert!(!scratch.0.join(&plan.folder_name).exists());

        // Simulate closing the app: a new manager has no in-memory task and
        // learns about the paused receive solely from the manifest + parts.
        let recovered = Transfers::new();
        recovered.recover(&scratch.0);
        let restored = recovered.views();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].status, "paused");
        assert_eq!(restored[0].done_bytes, paused.done_bytes);
        assert!(
            restored[0].error.is_none(),
            "a restored pause is resumable state, not a failed task with a notice in its error slot"
        );
        let mut duplicate = plan.clone();
        duplicate.task_id = "receive-resume-other-entry".into();
        let duplicate_result = recovered.start(&scratch.0, duplicate, None);
        assert!(
            duplicate_result.is_err(),
            "a recovered task must reserve its folder even if the saved root is not in canonical form"
        );

        let refreshed = Arc::new(AtomicBool::new(false));
        let refreshed_by_worker = refreshed.clone();
        recovered
            .resume(
                &plan.task_id,
                Some(Box::new(move || {
                    refreshed_by_worker.store(true, Ordering::SeqCst)
                })),
            )
            .unwrap();
        let done = wait_for(&recovered, &plan.task_id, |view| view.status == "done");
        assert_eq!(done.done_bytes, plan.total_bytes);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !refreshed.load(Ordering::SeqCst) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(8));
        }
        assert!(
            refreshed.load(Ordering::SeqCst),
            "a task resumed on a fresh worker must still announce its completed library"
        );
        let destination = scratch.0.join(&plan.folder_name);
        assert_eq!(
            fs::read(destination.join("音频/01_mp3/long.wav")).unwrap(),
            data
        );
        assert!(!scratch.0.join(INCOMING_DIR).exists());
        recovered.dismiss(&plan.task_id).unwrap();
        assert!(recovered.views().is_empty());
    }

    #[test]
    fn recovery_clears_legacy_pause_notes_but_keeps_recorded_failures_visible() {
        let scratch = Scratch::new("recovery-status");
        let incoming = scratch.0.join(INCOMING_DIR);
        let seed = |task_id: &str, status: &str, error: Option<&str>| {
            let plan = make_plan(
                task_id,
                "RJ00000010 Recovery status",
                &[(
                    "01_mp3/recovery.wav",
                    "https://raw.kiko-play-niptan.one/fixture.wav",
                    100,
                )],
            );
            let directory = incoming.join(&plan.task_id);
            fs::create_dir_all(&directory).unwrap();
            fs::write(
                directory.join("manifest.json"),
                serde_json::to_vec(&Manifest {
                    version: MANIFEST_VERSION,
                    plan: plan.clone(),
                    status: status.into(),
                    error: error.map(str::to_owned),
                })
                .unwrap(),
            )
            .unwrap();
            plan
        };
        let paused_plan = seed(
            "receive-legacy-pause",
            "paused",
            Some("上次离开时还没收完，已经替你留在原地。点「接着收」就能续上。"),
        );
        let interrupted_plan = seed(
            "receive-interrupted-pause",
            "downloading",
            Some(r"旧版误报 E:\music\incoming\RJ01717220\manifest.json"),
        );
        let failed_plan = seed(
            "receive-real-failure",
            "failed",
            Some("下载到一半断开了：连接被重置"),
        );
        let missing_error_plan = seed("receive-failure-without-detail", "failed", None);

        let recovered = Transfers::new();
        recovered.recover(&scratch.0);
        let views = recovered.views();
        let view = |plan: &TransferPlan| {
            views
                .iter()
                .find(|view| view.id == plan.task_id)
                .expect("every pending manifest must be relisted")
        };

        let paused = view(&paused_plan);
        assert_eq!(paused.status, "paused");
        assert!(
            paused.error.is_none(),
            "an old note on a paused manifest must not make the pause look failed"
        );
        let interrupted = view(&interrupted_plan);
        assert_eq!(interrupted.status, "paused");
        assert!(
            interrupted.error.is_none(),
            "an interrupted transfer is resumable, and its stale diagnostic is not an error"
        );
        let failed = view(&failed_plan);
        assert_eq!(failed.status, "failed");
        assert_eq!(
            failed.error.as_deref(),
            Some("下载到一半断开了：连接被重置")
        );
        let failed_without_detail = view(&missing_error_plan);
        assert_eq!(failed_without_detail.status, "failed");
        assert!(
            failed_without_detail
                .error
                .as_deref()
                .unwrap_or("")
                .contains("再试一次"),
            "a persisted failure without a diagnostic still stays visibly retryable"
        );
    }

    #[test]
    fn cancel_stops_active_range_streams_and_removes_every_partial() {
        let data = pattern(4_000_000, 11);
        let mut routes = HashMap::new();
        routes.insert("/media/cancel.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 16 * 1024, 8);
        let url = cdn.url("/media/cancel.wav");
        let plan = make_plan(
            "receive-cancel",
            "RJ00000010 Cancel",
            &[("01_mp3/cancel.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("cancel");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        wait_for(&transfers, &plan.task_id, |view| {
            view.status == "downloading"
                && view.done_bytes > 0
                && view.done_bytes < view.total_bytes
        });
        transfers.cancel(&plan.task_id).unwrap();
        let cancelled = wait_for(&transfers, &plan.task_id, |view| view.status == "cancelled");
        assert_eq!(cancelled.connections, 0);
        assert_eq!(cancelled.done_bytes, 0);
        assert_eq!(cancelled.files_done, 0);
        assert!(cancelled.error.is_none());
        assert!(!scratch.0.join(&plan.folder_name).exists());
        assert!(!scratch.0.join(INCOMING_DIR).join(&plan.task_id).exists());
        transfers.dismiss(&plan.task_id).unwrap();
        assert!(transfers.views().is_empty());
    }

    #[test]
    fn failed_size_check_retains_the_plan_and_retry_finishes_it() {
        let data = pattern(700_000, 17);
        let mut routes = HashMap::new();
        routes.insert("/media/retry.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 64 * 1024, 0);
        cdn.state.broken.store(true, Ordering::Relaxed);
        let url = cdn.url("/media/retry.wav");
        let plan = make_plan(
            "receive-retry",
            "RJ00000010 Retry",
            &[("01_mp3/retry.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("retry");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        let failed = wait_for(&transfers, &plan.task_id, |view| view.status == "failed");
        assert!(failed.error.as_deref().unwrap_or("").contains("大小"));
        assert!(!scratch.0.join(&plan.folder_name).exists());
        let mut another = plan.clone();
        another.task_id = "receive-retry-other-entry".into();
        assert!(
            transfers.start(&scratch.0, another, None).is_err(),
            "a retryable failed task still owns its planned folder"
        );
        assert!(scratch
            .0
            .join(INCOMING_DIR)
            .join(&plan.task_id)
            .join("manifest.json")
            .exists());
        cdn.state.broken.store(false, Ordering::Relaxed);
        transfers.resume(&plan.task_id, None).unwrap();
        wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        assert_eq!(
            fs::read(
                scratch
                    .0
                    .join(&plan.folder_name)
                    .join("音频/01_mp3/retry.wav"),
            )
            .unwrap(),
            data
        );
    }

    #[test]
    fn server_without_range_support_falls_back_to_one_plain_stream() {
        let data = pattern(900_000, 23);
        let mut routes = HashMap::new();
        routes.insert("/media/plain.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 64 * 1024, 0);
        cdn.state.ignore_ranges.store(true, Ordering::Relaxed);
        let url = cdn.url("/media/plain.wav");
        let plan = make_plan(
            "receive-plain",
            "RJ00000010 Plain",
            &[("01_mp3/plain.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("plain");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        assert_eq!(
            fs::read(
                scratch
                    .0
                    .join(&plan.folder_name)
                    .join("音频/01_mp3/plain.wav"),
            )
            .unwrap(),
            data
        );
    }

    #[test]
    fn a_read_that_outlives_one_timeout_slice_keeps_the_response_and_received_bytes() {
        let data = pattern(600_000, 41);
        let mut routes = HashMap::new();
        routes.insert("/media/paused.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 128 * 1024, 0);
        cdn.state.ignore_ranges.store(true, Ordering::Relaxed);
        cdn.state.pause_at.store(150_000, Ordering::SeqCst);
        let url = cdn.url("/media/paused.wav");
        let plan = make_plan(
            "receive-idle-slice",
            "RJ00000010 Paused slice",
            &[("01_mp3/paused.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("idle-slice");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while !cdn.state.hold_body.load(Ordering::SeqCst) {
            assert!(
                Instant::now() < deadline,
                "the mock did not reach the pause"
            );
            thread::sleep(Duration::from_millis(4));
        }
        let paused = wait_for(&transfers, &plan.task_id, |view| {
            view.status == "downloading" && view.connections > 0 && view.done_bytes >= 150_000
        });
        let held_bytes = paused.done_bytes;
        assert!(held_bytes >= 150_000, "the pause is after real progress");

        // Longer than the test client's 2 s per-read timeout, but well inside
        // the busy-source idle budget. The old loop abandoned this response
        // and issued another GET with progress reset to zero.
        thread::sleep(Duration::from_millis(2_800));
        let still_one = transfers
            .views()
            .into_iter()
            .find(|v| v.id == plan.task_id)
            .unwrap();
        assert_eq!(still_one.status, "downloading");
        // The snapshot above can catch the worker still flushing the piece
        // that reached the pause. More bytes already in that same response is
        // real progress; a retry that threw the response away would reset it.
        assert!(still_one.done_bytes >= held_bytes);
        assert_eq!(still_one.files_done, 0);
        assert_eq!(cdn.state.get_requests.load(Ordering::SeqCst), 1);

        cdn.state.hold_body.store(false, Ordering::SeqCst);
        wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        assert_eq!(cdn.state.get_requests.load(Ordering::SeqCst), 1);
        assert_eq!(
            fs::read(
                scratch
                    .0
                    .join(&plan.folder_name)
                    .join("音频/01_mp3/paused.wav")
            )
            .unwrap(),
            data
        );
    }

    #[test]
    fn plain_retry_drops_discarded_bytes_from_progress_without_hiding_transferred_traffic() {
        let data = pattern(1_000_000, 53);
        let mut routes = HashMap::new();
        routes.insert("/media/restart.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 100_000, 0);
        cdn.state.ignore_ranges.store(true, Ordering::Relaxed);
        cdn.state.truncate_once.store(500_000, Ordering::SeqCst);
        let url = cdn.url("/media/restart.wav");
        let plan = make_plan(
            "receive-plain-restart",
            "RJ00000010 Plain restart",
            &[("01_mp3/restart.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("plain-restart");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while !cdn.state.hold_body.load(Ordering::SeqCst) {
            assert!(
                Instant::now() < deadline,
                "the mock should finish the truncated first response"
            );
            thread::sleep(Duration::from_millis(4));
        }
        // The second GET has its headers but is deliberately held before its
        // first body byte. Only the retried bytes are useful progress now.
        let retrying = wait_for(&transfers, &plan.task_id, |view| {
            view.status == "downloading" && view.connections > 0 && view.done_bytes == 0
        });
        assert_eq!(retrying.files_done, 0);
        assert_eq!(retrying.total_bytes, data.len() as u64);
        assert!(
            cdn.state.bytes_sent.load(Ordering::SeqCst) >= 500_000,
            "the discarded first response really went over the wire"
        );
        cdn.state.hold_body.store(false, Ordering::SeqCst);
        wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        assert_eq!(
            fs::read(
                scratch
                    .0
                    .join(&plan.folder_name)
                    .join("音频/01_mp3/restart.wav")
            )
            .unwrap(),
            data
        );
        assert!(
            cdn.state.bytes_sent.load(Ordering::SeqCst) >= data.len() as u64 + 500_000,
            "progress is current useful bytes, not a cap on what the network carried"
        );
    }

    #[test]
    fn media_urls_are_limited_and_range_response_metadata_is_strict() {
        assert!(valid_media_url(
            "https://raw.kiko-play-niptan.one/media/synthetic.wav?token=fixture"
        ));
        assert!(valid_media_url(
            "https://large.kiko-play-niptan.one/media/synthetic.wav"
        ));
        assert!(valid_media_url(
            "http://127.0.0.1:37221/media/synthetic.wav"
        ));
        assert!(!valid_media_url(
            "https://127.0.0.1:37221/media/synthetic.wav"
        ));
        assert!(!valid_media_url("https://example.invalid/media.wav"));
        assert!(!valid_media_url(
            "https://kiko-play-niptan.one.evil.invalid/a.wav"
        ));
        assert!(!valid_media_url(
            "http://raw.kiko-play-niptan.one/media.wav"
        ));
        assert!(!valid_media_url(
            "https://user:password@raw.kiko-play-niptan.one/media.wav"
        ));
        assert_eq!(content_range("bytes 7-17/100"), Some((7, 17, 100)));
        assert_eq!(content_range("bytes 7-100/100"), None);
        assert_eq!(content_range("bytes 7-17/*"), None);
        assert_eq!(content_range("bytes 17-7/100"), None);
        assert_eq!(content_range("items 7-17/100"), None);

        let mut headers = HeaderMap::new();
        headers.insert(ETAG, "\"version-1\"".parse().unwrap());
        let strong = Validator::from_headers(&headers).unwrap();
        assert_eq!(strong.if_range(), Some("\"version-1\""));
        assert!(strong.matches(&headers));
        headers.insert(ETAG, "\"version-2\"".parse().unwrap());
        assert!(!strong.matches(&headers));
        headers.insert(ETAG, " \"version-3\" ".parse().unwrap());
        assert!(Validator::from_headers(&headers).is_some());
        headers.insert(
            reqwest::header::LAST_MODIFIED,
            "Wed, 21 Oct 2015 07:28:00 GMT".parse().unwrap(),
        );
        headers.insert(ETAG, "W/\"version-1\"".parse().unwrap());
        assert!(Validator::from_headers(&headers).is_none());
        headers.remove(ETAG);
        assert!(
            Validator::from_headers(&headers).is_none(),
            "Last-Modified alone is not a strong byte-range validator"
        );
        headers.insert(ETAG, "W/\"version-1\"".parse().unwrap());
        assert!(Validator::from_headers(&headers).is_none());
        for malformed in ["", "unquoted", "\"unfinished", "w/\"version-1\""] {
            headers.insert(ETAG, malformed.parse().unwrap());
            assert!(Validator::from_headers(&headers).is_none());
        }
    }

    #[test]
    fn restored_or_assembled_bytes_never_count_as_network_speed() {
        let live = Live::new();
        live.done.store(4_000_000, Ordering::Relaxed);
        live.traffic.store(4_000_000, Ordering::Relaxed);
        live.reset_sampler();
        // A resumed worker resets the per-run display and only later restores
        // the saved bytes from disk. During probing the callback can sample.
        live.done.store(0, Ordering::Relaxed);
        live.traffic.store(0, Ordering::Relaxed);
        thread::sleep(Duration::from_millis(145));
        assert_eq!(live.sample(), (0, 0));
        live.done.store(3_950_000, Ordering::Relaxed);
        thread::sleep(Duration::from_millis(145));
        assert_eq!(
            live.sample(),
            (0, 0),
            "bytes restored from disk are not traffic in this run"
        );
        live.traffic.fetch_add(65_536, Ordering::Relaxed);
        live.done.fetch_add(65_536, Ordering::Relaxed);
        thread::sleep(Duration::from_millis(145));
        let (speed, peak) = live.sample();
        assert!(speed > 0 && speed <= 65_536 * 10);
        assert_eq!(speed, peak);
    }

    #[test]
    fn late_pause_and_cancel_never_replace_a_committed_outcome() {
        let data = pattern(350_000, 41);
        let mut routes = HashMap::new();
        routes.insert("/media/finished.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 128 * 1024, 0);
        let url = cdn.url("/media/finished.wav");
        let plan = make_plan(
            "receive-committed",
            "RJ00000010 Committed",
            &[("01_mp3/finished.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("committed");
        let transfers = Transfers::new();
        let callback = Arc::new(AtomicBool::new(false));
        let flag = callback.clone();
        transfers
            .start(
                &scratch.0,
                plan.clone(),
                Some(Box::new(move || flag.store(true, Ordering::SeqCst))),
            )
            .unwrap();
        wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        transfers.pause(&plan.task_id).unwrap();
        transfers.cancel(&plan.task_id).unwrap();
        assert_eq!(transfers.views()[0].status, "done");
        assert!(callback.load(Ordering::SeqCst));
        assert!(scratch
            .0
            .join(&plan.folder_name)
            .join("音频/01_mp3/finished.wav")
            .exists());
        transfers.dismiss(&plan.task_id).unwrap();
        assert!(transfers.views().is_empty());
    }

    #[test]
    fn stalled_body_can_be_cancelled_while_pausing_and_never_commits() {
        let data = pattern(1_200_000, 43);
        let mut routes = HashMap::new();
        routes.insert("/media/stall.wav".to_string(), data);
        let cdn = MockCdn::start(routes, 16 * 1024, 0);
        cdn.state.stall.store(true, Ordering::Relaxed);
        let url = cdn.url("/media/stall.wav");
        let plan = make_plan(
            "receive-stall",
            "RJ00000010 Stall",
            &[("01_mp3/stall.wav", &url, 1_200_000)],
        );
        let scratch = Scratch::new("stall");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        wait_for(&transfers, &plan.task_id, |view| {
            view.status == "downloading" && view.connections > 0
        });
        transfers.pause(&plan.task_id).unwrap();
        assert_eq!(transfers.views()[0].status, "pausing");
        // There is no server response timeout to wait for in the product's
        // terms; the per-request bound (shortened under cfg(test)) ends the
        // blocking read. Cancel is accepted even before that returns.
        transfers.cancel(&plan.task_id).unwrap();
        let cancelled = wait_for(&transfers, &plan.task_id, |view| {
            view.status == "cancelled" || view.status == "failed"
        });
        assert_eq!(cancelled.status, "cancelled", "{:?}", cancelled.error);
        assert_eq!(cancelled.connections, 0);
        assert_eq!(cancelled.done_bytes, 0);
        assert_eq!(cancelled.files_done, 0);
        assert!(!scratch.0.join(&plan.folder_name).exists());
        assert!(!scratch.0.join(INCOMING_DIR).join(&plan.task_id).exists());
    }

    #[test]
    fn changed_http_validator_discards_old_parts_before_resuming() {
        let old = pattern(2_000_000, 47);
        let replacement = pattern(2_000_000, 73);
        let mut routes = HashMap::new();
        routes.insert("/media/revised.wav".to_string(), old.clone());
        let cdn = MockCdn::start(routes, 16 * 1024, 14);
        let url = cdn.url("/media/revised.wav");
        let plan = make_plan(
            "receive-revised",
            "RJ00000010 Revised",
            &[("01_mp3/revised.wav", &url, old.len() as u64)],
        );
        let scratch = Scratch::new("revised");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        wait_for(&transfers, &plan.task_id, |view| {
            view.status == "downloading"
                && view.done_bytes >= 150_000
                && view.done_bytes < view.total_bytes
        });
        transfers.pause(&plan.task_id).unwrap();
        let paused = wait_for(&transfers, &plan.task_id, |view| view.status == "paused");
        assert!(paused.done_bytes > 0);
        *lock(&cdn.state.routes)
            .get_mut("/media/revised.wav")
            .unwrap() = replacement.clone();
        cdn.state.etag_version.fetch_add(1, Ordering::SeqCst);
        transfers.resume(&plan.task_id, None).unwrap();
        wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        let finished = fs::read(
            scratch
                .0
                .join(&plan.folder_name)
                .join("音频/01_mp3/revised.wav"),
        )
        .unwrap();
        assert_eq!(finished.len(), replacement.len());
        assert_eq!(
            finished, replacement,
            "old-version partial bytes must not be mixed into the new version"
        );
        assert_ne!(old, replacement);
    }

    #[test]
    fn unchanged_weak_etag_never_authorizes_reusing_partial_bytes() {
        let old = pattern(2_000_000, 45);
        let replacement = pattern(2_000_000, 91);
        let mut routes = HashMap::new();
        routes.insert("/media/weak.wav".to_string(), old.clone());
        let cdn = MockCdn::start(routes, 16 * 1024, 14);
        cdn.state.weak_etag.store(true, Ordering::SeqCst);
        let url = cdn.url("/media/weak.wav");
        let plan = make_plan(
            "receive-weak-etag",
            "RJ00000010 Weak tag",
            &[("01_mp3/weak.wav", &url, old.len() as u64)],
        );
        let scratch = Scratch::new("weak-etag");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        wait_for(&transfers, &plan.task_id, |view| {
            view.status == "downloading"
                && view.done_bytes >= 150_000
                && view.done_bytes < view.total_bytes
        });
        transfers.pause(&plan.task_id).unwrap();
        let paused = wait_for(&transfers, &plan.task_id, |view| view.status == "paused");
        assert!(paused.done_bytes > 0);
        let staging = scratch.0.join(INCOMING_DIR).join(&plan.task_id);
        assert_eq!(
            cdn.state.get_requests.load(Ordering::SeqCst),
            1,
            "a weak ETag must not split the file into parallel ranges, even in one run"
        );
        assert_eq!(cdn.state.max_active.load(Ordering::SeqCst), 1);
        assert_eq!(
            fs::read_to_string(staging.join("parts/0.validator")).unwrap(),
            "none"
        );
        // Same length AND the very same weak ETag. It still cannot prove that
        // an old prefix and a new suffix are byte-identical.
        *lock(&cdn.state.routes).get_mut("/media/weak.wav").unwrap() = replacement.clone();
        assert_eq!(cdn.state.etag_version.load(Ordering::SeqCst), 1);
        transfers.resume(&plan.task_id, None).unwrap();
        wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        assert_eq!(
            cdn.state.get_requests.load(Ordering::SeqCst),
            2,
            "the resumed ordinary response must start from zero"
        );
        let finished = fs::read(
            scratch
                .0
                .join(&plan.folder_name)
                .join("音频/01_mp3/weak.wav"),
        )
        .unwrap();
        assert_eq!(
            finished, replacement,
            "a weak validator must force this file to be received from zero"
        );
        assert_ne!(old, replacement);
    }

    #[cfg(windows)]
    #[test]
    fn failed_version_wipe_keeps_the_old_marker_and_retry_replaces_the_file() {
        use std::os::windows::fs::OpenOptionsExt;

        let old = pattern(2_000_000, 47);
        let replacement = pattern(2_000_000, 73);
        let mut routes = HashMap::new();
        routes.insert("/media/locked.wav".to_string(), old.clone());
        let cdn = MockCdn::start(routes, 16 * 1024, 14);
        let url = cdn.url("/media/locked.wav");
        let plan = make_plan(
            "receive-locked-wipe",
            "RJ00000010 Locked wipe",
            &[("01_mp3/locked.wav", &url, old.len() as u64)],
        );
        let scratch = Scratch::new("locked-wipe");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        wait_for(&transfers, &plan.task_id, |view| {
            view.status == "downloading"
                && view.done_bytes >= 150_000
                && view.done_bytes < view.total_bytes
        });
        transfers.pause(&plan.task_id).unwrap();
        let paused = wait_for(&transfers, &plan.task_id, |view| view.status == "paused");
        assert!(paused.done_bytes > 0);
        let staging = scratch.0.join(INCOMING_DIR).join(&plan.task_id);
        let marker_path = staging.join("parts/0.validator");
        let old_marker = fs::read_to_string(&marker_path).unwrap();
        assert!(old_marker.contains("muran-1"));
        let locked_path = fs::read_dir(staging.join("parts/0"))
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|ext| ext == "part"))
            .expect("a partial chunk should exist while paused");
        // No sharing: deleting or overwriting this part fails like a file held
        // by an indexer or antivirus. The marker itself remains writable.
        let locked = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked_path)
            .unwrap();
        *lock(&cdn.state.routes)
            .get_mut("/media/locked.wav")
            .unwrap() = replacement.clone();
        cdn.state.etag_version.fetch_add(1, Ordering::SeqCst);
        transfers.resume(&plan.task_id, None).unwrap();
        let failed = wait_for(&transfers, &plan.task_id, |view| view.status == "failed");
        assert!(
            failed.error.as_deref().unwrap_or("").contains("没能清干净"),
            "unexpected failure: {:?}",
            failed.error
        );
        assert!(locked_path.exists(), "the injected lock kept the old part");
        assert_eq!(
            fs::read_to_string(&marker_path).unwrap(),
            old_marker,
            "failed cleanup must not label stale parts as the new version"
        );
        assert!(!scratch.0.join(&plan.folder_name).exists());
        drop(locked);
        transfers.resume(&plan.task_id, None).unwrap();
        wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        assert_eq!(
            fs::read(
                scratch
                    .0
                    .join(&plan.folder_name)
                    .join("音频/01_mp3/locked.wav"),
            )
            .unwrap(),
            replacement
        );
    }

    #[test]
    fn stale_completion_marker_is_retired_before_a_forced_redownload() {
        let data = pattern(200_000, 37);
        let mut routes = HashMap::new();
        routes.insert("/media/partial.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 16 * 1024, 0);
        let url = cdn.url("/media/partial.wav");
        let plan = make_plan(
            "receive-stale-complete",
            "RJ00000010 Stale complete",
            &[("01_mp3/partial.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("stale-complete");
        let staging = scratch.0.join(INCOMING_DIR).join(&plan.task_id);
        let target = staging.join("work/01_mp3/partial.wav");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"not the whole file").unwrap();
        fs::create_dir_all(staging.join("parts/0")).unwrap();
        let complete_path = staging.join("parts/0.complete");
        fs::write(&complete_path, "complete").unwrap();
        fs::write(
            staging.join("manifest.json"),
            serde_json::to_vec(&Manifest {
                version: MANIFEST_VERSION,
                plan: plan.clone(),
                status: "paused".into(),
                error: None,
            })
            .unwrap(),
        )
        .unwrap();
        let recovered = Transfers::new();
        recovered.recover(&scratch.0);
        assert_eq!(recovered.views().len(), 1);
        cdn.state.broken.store(true, Ordering::SeqCst);
        recovered.resume(&plan.task_id, None).unwrap();
        let failed = wait_for(&recovered, &plan.task_id, |view| view.status == "failed");
        assert!(failed.error.is_some());
        assert!(
            !complete_path.exists(),
            "an untrusted partial target must not inherit an older completion marker"
        );
        cdn.state.broken.store(false, Ordering::SeqCst);
        recovered.resume(&plan.task_id, None).unwrap();
        wait_for(&recovered, &plan.task_id, |view| view.status == "done");
        assert_eq!(
            fs::read(
                scratch
                    .0
                    .join(&plan.folder_name)
                    .join("音频/01_mp3/partial.wav"),
            )
            .unwrap(),
            data
        );
    }

    #[test]
    fn folder_created_during_receive_is_preserved_and_promotion_gets_a_suffix() {
        let data = pattern(270_000, 79);
        let mut routes = HashMap::new();
        routes.insert("/media/suffix.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 64 * 1024, 0);
        let url = cdn.url("/media/suffix.wav");
        let plan = make_plan(
            "receive-suffix",
            "RJ00000010 A harmless local test recording",
            &[("01_mp3/suffix.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("suffix");
        let occupied = scratch.0.join(&plan.folder_name);
        fs::create_dir_all(&occupied).unwrap();
        fs::write(occupied.join("someone-else.txt"), b"preserve me").unwrap();
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        let finished = wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        assert_ne!(finished.folder_name, plan.folder_name);
        assert_eq!(
            fs::read(occupied.join("someone-else.txt")).unwrap(),
            b"preserve me"
        );
        assert_eq!(
            fs::read(
                scratch
                    .0
                    .join(&finished.folder_name)
                    .join("音频/01_mp3/suffix.wav")
            )
            .unwrap(),
            data
        );
        assert!(!scratch.0.join(INCOMING_DIR).join(&plan.task_id).exists());
    }

    #[cfg(windows)]
    #[test]
    fn failed_organization_keeps_complete_raw_audio_and_retry_continues_without_another_download() {
        use std::os::windows::fs::OpenOptionsExt;

        let data = pattern(1_000_000, 83);
        let mut routes = HashMap::new();
        routes.insert("/media/arrange.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 16 * 1024, 4);
        let url = cdn.url("/media/arrange.wav");
        let plan = make_plan(
            "receive-arrange-retry",
            "RJ00000010 Arrange retry",
            &[("01_mp3/arrange.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("arrange-retry");
        let staging = scratch.0.join(INCOMING_DIR).join(&plan.task_id);
        fs::create_dir_all(staging.join("ready")).unwrap();
        let obstacle = staging.join("ready/held-by-an-indexer");
        fs::write(&obstacle, b"obstructs the first arranging pass").unwrap();
        // Deny delete/rename while allowing reads. The audio has already been
        // assembled and fsynced when organizing tries to clear its old tree.
        let locked = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&obstacle)
            .unwrap();
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        let failed = wait_for(&transfers, &plan.task_id, |view| view.status == "failed");
        assert!(
            failed.error.as_deref().unwrap_or("").contains("还没整理好"),
            "unexpected failure: {:?}",
            failed.error
        );
        assert_eq!(failed.done_bytes, plan.total_bytes);
        let raw = staging.join("work/01_mp3/arrange.wav");
        assert_eq!(fs::read(&raw).unwrap(), data);
        assert!(staging.join("parts/0.complete").is_file());
        assert!(!scratch.0.join(&plan.folder_name).exists());
        let sent_before = cdn.state.bytes_sent.load(Ordering::SeqCst);
        assert_eq!(sent_before, plan.total_bytes);

        drop(locked);
        transfers.resume(&plan.task_id, None).unwrap();
        wait_for(&transfers, &plan.task_id, |view| view.status == "done");
        let destination = scratch.0.join(&plan.folder_name);
        assert_eq!(
            fs::read(destination.join("音频/01_mp3/arrange.wav")).unwrap(),
            data
        );
        assert!(destination.join(".illustration-player-layout").exists());
        assert!(!scratch.0.join(INCOMING_DIR).exists());
        assert_eq!(
            cdn.state.bytes_sent.load(Ordering::SeqCst),
            sent_before,
            "retrying the silent arrangement must use the complete local audio, not refetch it"
        );
    }

    #[test]
    fn recovery_cleans_committed_or_already_promoted_leftovers_without_ghost_tasks() {
        let scratch = Scratch::new("recovery-cleanup");
        let incoming = scratch.0.join(INCOMING_DIR);
        let promoted_plan = make_plan(
            "receive-promoted-before-marker",
            "RJ00000010 Promoted",
            &[(
                "01_mp3/kept.wav",
                "https://raw.kiko-play-niptan.one/fixture.wav",
                100,
            )],
        );
        let promoted = incoming.join(&promoted_plan.task_id);
        fs::create_dir_all(promoted.join("parts")).unwrap();
        fs::write(promoted.join("parts/orphan.part"), b"unneeded").unwrap();
        fs::write(
            promoted.join("manifest.json"),
            serde_json::to_vec(&Manifest {
                version: MANIFEST_VERSION,
                plan: promoted_plan.clone(),
                status: "downloading".into(),
                error: None,
            })
            .unwrap(),
        )
        .unwrap();
        // No work directory remains: the crash happened after promotion but
        // before a committed manifest could be written.
        fs::create_dir_all(scratch.0.join(&promoted_plan.folder_name).join("committed")).unwrap();
        let marked_plan = make_plan(
            "receive-marked-done",
            "RJ00000010 Marked",
            &[(
                "01_mp3/kept.wav",
                "https://raw.kiko-play-niptan.one/fixture.wav",
                100,
            )],
        );
        let marked = incoming.join(&marked_plan.task_id);
        fs::create_dir_all(marked.join("parts")).unwrap();
        fs::write(marked.join("parts/orphan.part"), b"unneeded").unwrap();
        fs::write(
            marked.join("manifest.json"),
            serde_json::to_vec(&Manifest {
                version: MANIFEST_VERSION,
                plan: marked_plan,
                status: "done".into(),
                error: None,
            })
            .unwrap(),
        )
        .unwrap();
        let recovered = Transfers::new();
        recovered.recover(&scratch.0);
        assert!(recovered.views().is_empty());
        assert!(!promoted.exists());
        assert!(!marked.exists());
        assert!(!incoming.exists());
    }

    #[cfg(windows)]
    #[test]
    fn recovery_keeps_a_visible_done_card_when_terminal_cleanup_still_fails() {
        use std::os::windows::fs::OpenOptionsExt;

        let scratch = Scratch::new("recovery-locked");
        let incoming = scratch.0.join(INCOMING_DIR);
        let plan = make_plan(
            "receive-terminal-locked",
            "RJ00000010 Terminal cleanup",
            &[(
                "01_mp3/kept.wav",
                "https://raw.kiko-play-niptan.one/fixture.wav",
                100,
            )],
        );
        let staging = incoming.join(&plan.task_id);
        fs::create_dir_all(staging.join("parts")).unwrap();
        fs::write(staging.join("parts/orphan.part"), b"unneeded").unwrap();
        let manifest_path = staging.join("manifest.json");
        fs::write(
            &manifest_path,
            serde_json::to_vec(&Manifest {
                version: MANIFEST_VERSION,
                plan: plan.clone(),
                status: "done".into(),
                error: None,
            })
            .unwrap(),
        )
        .unwrap();
        // Readers (including recovery) may open the manifest, but removal is
        // denied. This is the persistent-lock case across an app restart.
        let locked = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&manifest_path)
            .unwrap();
        let recovered = Transfers::new();
        recovered.recover(&scratch.0);
        let visible = recovered.views();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, plan.task_id);
        assert_eq!(visible[0].status, "done");
        assert_eq!(visible[0].done_bytes, plan.total_bytes);
        assert!(visible[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("临时文件"));
        assert!(recovered.dismiss(&plan.task_id).is_err());
        assert_eq!(
            recovered.views().len(),
            1,
            "a failed dismiss must keep the warning and its retry entry"
        );

        let after_second_restart = Transfers::new();
        after_second_restart.recover(&scratch.0);
        let visible_again = after_second_restart.views();
        assert_eq!(visible_again.len(), 1);
        assert_eq!(visible_again[0].status, "done");
        assert!(visible_again[0].error.is_some());
        assert!(staging.exists());

        drop(locked);
        recovered.dismiss(&plan.task_id).unwrap();
        assert!(recovered.views().is_empty());
        assert!(!staging.exists());
    }

    #[test]
    fn atomic_manifest_replacement_keeps_exactly_one_complete_file() {
        let scratch = Scratch::new("atomic-manifest");
        let path = scratch.0.join("manifest.json");
        write_atomic(&path, br#"{"revision":1}"#).unwrap();
        write_atomic(&path, br#"{"revision":2}"#).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            r#"{"revision":2}"#,
            "replacing an existing manifest must not remove it first"
        );
        assert!(!path.with_extension("json.tmp").exists());
        assert_eq!(fs::read_dir(&scratch.0).unwrap().count(), 1);
    }

    #[test]
    fn missing_etag_uses_one_ordinary_response_for_the_entire_run() {
        let data = pattern(1_500_000, 12);
        let mut routes = HashMap::new();
        routes.insert("/media/no-validator.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 16 * 1024, 14);
        cdn.state.omit_etag.store(true, Ordering::SeqCst);
        let url = cdn.url("/media/no-validator.wav");
        let plan = make_plan(
            "receive-no-validator",
            "RJ00000010 No validator",
            &[("01_mp3/no-validator.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("no-validator");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        let finished = wait_for(&transfers, &plan.task_id, |view| {
            view.status == "failed" || view.status == "done"
        });
        assert_eq!(finished.status, "done", "{:?}", finished.error);
        assert_eq!(
            cdn.state.get_requests.load(Ordering::SeqCst),
            1,
            "without a strong version one connection must carry the whole file"
        );
        assert_eq!(
            cdn.state.max_active.load(Ordering::SeqCst),
            1,
            "multiple range connections could mix two versions even in one run"
        );
        assert_eq!(
            fs::read(
                scratch
                    .0
                    .join(&plan.folder_name)
                    .join("音频/01_mp3/no-validator.wav"),
            )
            .unwrap(),
            data
        );
    }

    #[test]
    fn head_without_length_falls_back_to_a_ranged_get_probe() {
        let data = pattern(1_200_000, 21);
        let mut routes = HashMap::new();
        routes.insert("/media/head-length.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 32 * 1024, 0);
        cdn.state.omit_head_length.store(true, Ordering::SeqCst);
        let url = cdn.url("/media/head-length.wav");
        let plan = make_plan(
            "receive-head-length",
            "RJ00000010 Head length",
            &[("01_mp3/head-length.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("head-length");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        let finished = wait_for(&transfers, &plan.task_id, |view| {
            view.status == "failed" || view.status == "done"
        });
        assert_eq!(finished.status, "done", "{:?}", finished.error);
        assert!(
            cdn.state.get_requests.load(Ordering::SeqCst) > 1,
            "the probe must use GET after a length-less HEAD, then receive"
        );
        assert_eq!(
            fs::read(
                scratch
                    .0
                    .join(&plan.folder_name)
                    .join("音频/01_mp3/head-length.wav"),
            )
            .unwrap(),
            data
        );
    }

    #[cfg(windows)]
    #[test]
    fn cancelling_paused_task_with_locked_staging_is_terminal_cleanup_only() {
        use std::os::windows::fs::OpenOptionsExt;

        let data = pattern(1_500_000, 29);
        let mut routes = HashMap::new();
        routes.insert("/media/cancel-locked.wav".to_string(), data.clone());
        let cdn = MockCdn::start(routes, 16 * 1024, 14);
        let url = cdn.url("/media/cancel-locked.wav");
        let plan = make_plan(
            "receive-cancel-locked",
            "RJ00000010 Cancel locked",
            &[("01_mp3/cancel-locked.wav", &url, data.len() as u64)],
        );
        let scratch = Scratch::new("cancel-locked");
        let transfers = Transfers::new();
        transfers.start(&scratch.0, plan.clone(), None).unwrap();
        wait_for(&transfers, &plan.task_id, |view| {
            view.status == "downloading"
                && view.done_bytes >= 100_000
                && view.done_bytes < view.total_bytes
        });
        transfers.pause(&plan.task_id).unwrap();
        wait_for(&transfers, &plan.task_id, |view| {
            view.status == "paused" && view.done_bytes > 0
        });
        let staging = scratch.0.join(INCOMING_DIR).join(&plan.task_id);
        let part = fs::read_dir(staging.join("parts/0"))
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|ext| ext == "part"))
            .expect("a paused range must leave a part");
        let locked = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&part)
            .unwrap();

        let error = transfers.cancel(&plan.task_id).unwrap_err();
        assert!(error.contains("重试清理"), "{error}");
        let warning = transfers.views().remove(0);
        assert_eq!(warning.status, "cancelled");
        assert_eq!(warning.connections, 0);
        let warning_text = warning.error.unwrap_or_default();
        assert!(warning_text.contains("重试清理"), "{warning_text}");
        transfers.resume(&plan.task_id, None).unwrap();
        let still_warning = transfers.views().remove(0);
        assert_eq!(still_warning.status, "cancelled");
        assert!(still_warning.error.unwrap_or_default().contains("重试清理"));
        assert_eq!(still_warning.connections, 0);
        let saved: Value =
            serde_json::from_slice(&fs::read(staging.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(saved["status"], "cancelled");
        assert!(saved["error"].as_str().unwrap_or("").contains("重试清理"));

        drop(locked);
        transfers.dismiss(&plan.task_id).unwrap();
        assert!(transfers.views().is_empty());
        assert!(!staging.exists());
    }

    #[test]
    fn retry_after_parses_http_dates_and_caps_the_wait() {
        // RFC 9110's own HTTP-date example, independently converted to Unix
        // seconds: 1994-11-06 08:49:37 UTC = 784111777.
        let target = UNIX_EPOCH + Duration::from_secs(784_111_777);
        let mut headers = HeaderMap::new();
        let retry_after_header = reqwest::header::RETRY_AFTER;
        for date in [
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
        ] {
            headers.insert(retry_after_header.clone(), date.parse().unwrap());
            assert_eq!(
                retry_after_at(&headers, target - Duration::from_secs(4)),
                Some(Duration::from_secs(4))
            );
            assert_eq!(
                retry_after_at(&headers, target + Duration::from_secs(1)),
                Some(Duration::ZERO)
            );
        }
        headers.insert(retry_after_header.clone(), "0".parse().unwrap());
        assert_eq!(retry_after_at(&headers, target), Some(Duration::ZERO));
        headers.insert(retry_after_header.clone(), "99".parse().unwrap());
        assert_eq!(
            retry_after_at(&headers, target),
            Some(Duration::from_secs(RETRY_AFTER_CAP_SECS as u64))
        );
        for invalid in [
            "",
            "later",
            "Sun, 06 Nov 1994 08:49:37",
            "Sun, 31 Feb 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 24:00:00 GMT",
            "Sun, 06 Nov 1994 08:49:37 PST",
        ] {
            headers.insert(retry_after_header.clone(), invalid.parse().unwrap());
            assert_eq!(retry_after_at(&headers, target), None, "{invalid}");
        }
        headers.remove(retry_after_header);
        assert_eq!(retry_after_at(&headers, target), None);
    }

    #[test]
    fn same_format_option_ids_are_content_based_and_multiple_choices_merge_once() {
        let audio = |folder: &str, name: &str, size: u64| {
            serde_json::json!({
                "type": "audio",
                "title": name,
                "size": size,
                "mediaDownloadUrl": format!("https://raw.kiko-play-niptan.one/{folder}/{name}")
            })
        };
        let tree = serde_json::json!([
            {"type":"folder","title":"本篇","children":[
                audio("main", "main-01.mp3", 1_001),
                {"type":"text","title":"main-01.mp3.vtt","size":11,
                 "mediaDownloadUrl":"https://raw.kiko-play-niptan.one/main/main-01.vtt"}
            ]},
            {"type":"folder","title":"特典","children":[
                audio("bonus", "bonus-01.mp3", 2_002),
                {"type":"text","title":"bonus-01.mp3.vtt","size":22,
                 "mediaDownloadUrl":"https://raw.kiko-play-niptan.one/bonus/bonus-01.vtt"}
            ]},
            {"type":"image","title":"cover.png","size":33,
             "mediaDownloadUrl":"https://raw.kiko-play-niptan.one/cover.png"},
            {"type":"text","title":"notes.txt","size":44,
             "mediaDownloadUrl":"https://raw.kiko-play-niptan.one/notes.txt"}
        ]);
        let catalog = build_catalog("RJ00000011", "Synthetic same format", &tree).unwrap();
        assert_eq!(
            catalog.options.len(),
            2,
            "two MP3 directories stay separate"
        );
        let main = catalog
            .views
            .iter()
            .find(|view| view.label == "本篇")
            .unwrap();
        let bonus = catalog
            .views
            .iter()
            .find(|view| view.label == "特典")
            .unwrap();
        assert_ne!(main.id, bonus.id);
        assert!(main.id.starts_with("opt-") && bonus.id.starts_with("opt-"));
        let scratch = Scratch::new("options-multi");

        let only_bonus = plan_from_catalog(&scratch.0, &catalog, &bonus.id).unwrap();
        assert_eq!(only_bonus.audio_file_count, 1);
        assert!(only_bonus
            .files
            .iter()
            .filter(|file| file.relative_path.starts_with("音频/"))
            .all(|file| file.relative_path.contains("特典/")));
        assert_eq!(
            only_bonus
                .files
                .iter()
                .filter(|file| file.relative_path.starts_with("字幕/"))
                .count(),
            1
        );

        let both = format!("{},{}", main.id, bonus.id);
        let plan = plan_from_catalog(&scratch.0, &catalog, &both).unwrap();
        assert_eq!(plan.audio_file_count, 2);
        assert!(plan.option_label.contains("本篇") && plan.option_label.contains("特典"));
        let audio_paths: Vec<_> = plan
            .files
            .iter()
            .filter(|file| file.relative_path.starts_with("音频/"))
            .map(|file| file.relative_path.as_str())
            .collect();
        assert_eq!(audio_paths.len(), 2);
        assert!(audio_paths.iter().any(|path| path.contains("本篇/")));
        assert!(audio_paths.iter().any(|path| path.contains("特典/")));
        assert_eq!(
            plan.files
                .iter()
                .filter(|file| file.relative_path.starts_with("字幕/"))
                .count(),
            2
        );
        assert_eq!(
            plan.files
                .iter()
                .filter(|file| file.relative_path.ends_with("cover.png"))
                .count(),
            1,
            "shared illustration is collected once for a multi-selection"
        );
        assert_eq!(
            plan.files
                .iter()
                .filter(|file| file.relative_path.ends_with("notes.txt"))
                .count(),
            1,
            "shared document is collected once for a multi-selection"
        );
        assert!(plan
            .files
            .iter()
            .filter(|file| file.relative_path.starts_with("字幕/"))
            .any(|file| file.relative_path.contains("main-01.mp3.vtt")));
        assert!(plan
            .files
            .iter()
            .filter(|file| file.relative_path.starts_with("字幕/"))
            .any(|file| file.relative_path.contains("bonus-01.mp3.vtt")));
    }

    #[test]
    fn option_ids_follow_content_not_sort_position_and_a_changed_choice_is_stale() {
        let audio = |folder: &str, index: usize| {
            let name = format!("{folder}-{index}.mp3");
            serde_json::json!({
                "type": "audio",
                "title": name.clone(),
                "size": 1_000 + index as u64,
                "mediaDownloadUrl": format!("https://raw.kiko-play-niptan.one/{folder}/{name}")
            })
        };
        let make = |main_count: usize, bonus_count: usize, extra: bool| {
            let main: Vec<Value> = (0..main_count).map(|i| audio("main", i)).collect();
            let bonus: Vec<Value> = (0..bonus_count).map(|i| audio("bonus", i)).collect();
            let mut roots = vec![
                serde_json::json!({"type":"folder","title":"本篇","children":main}),
                serde_json::json!({"type":"folder","title":"特典","children":bonus}),
            ];
            if extra {
                let many: Vec<Value> = (0..5).map(|i| audio("extra", i)).collect();
                roots.push(
                    serde_json::json!({"type":"folder","title":"00_新增目录","children":many}),
                );
            }
            Value::Array(roots)
        };
        let initial =
            build_catalog("RJ00000012", "Synthetic ordering", &make(1, 2, false)).unwrap();
        assert_eq!(initial.views[0].label, "特典");
        assert_eq!(initial.views[1].label, "本篇");
        let bonus_id = initial.views[0].id.clone();
        let main_id = initial.views[1].id.clone();

        // A new directory joins at position 0. Both older options shift index
        // without changing their content, so their identities stay valid and
        // selecting the old first id must still mean 特典, not the new first row.
        let added = build_catalog("RJ00000012", "Synthetic ordering", &make(1, 2, true)).unwrap();
        assert_eq!(added.views.len(), 3);
        assert_eq!(added.views[0].label, "00_新增目录");
        assert_eq!(added.views[1].label, "特典");
        assert_eq!(added.views[2].label, "本篇");
        assert_eq!(added.views[1].id, bonus_id);
        assert_eq!(added.views[2].id, main_id);
        let scratch = Scratch::new("options-order");
        let still_bonus = plan_from_catalog(&scratch.0, &added, &bonus_id).unwrap();
        assert_eq!(still_bonus.audio_file_count, 2);
        assert!(still_bonus
            .files
            .iter()
            .filter(|file| file.relative_path.starts_with("音频/"))
            .all(|file| file.relative_path.contains("特典/")));

        // Adding a leaf to the originally selected directory changes that
        // choice. Its old id is rejected rather than silently resolving to a
        // different directory that now occupies the former sort position.
        let changed =
            build_catalog("RJ00000012", "Synthetic ordering", &make(1, 3, false)).unwrap();
        assert_eq!(changed.views[0].label, "特典");
        assert_ne!(changed.views[0].id, bonus_id);
        let error = plan_from_catalog(&scratch.0, &changed, &bonus_id).unwrap_err();
        assert!(error.starts_with("请重新选择音频："), "{error}");
        assert_eq!(
            fs::read_dir(&scratch.0).unwrap().count(),
            0,
            "a stale selection produces no plan files"
        );
        assert!(plan_from_catalog(&scratch.0, &changed, &main_id).is_ok());
    }
}
