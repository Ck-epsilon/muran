//! Open Scores: a small, curated shelf of recordings that their makers opened.
//!
//! The catalogue is compiled into the application. A person chooses a whole
//! album; its audio, original sleeve and attribution are downloaded into a
//! hidden staging folder, checked byte-for-byte against this catalogue, then
//! renamed into the library as one ordinary work. Nothing unfinished is ever
//! visible to the scanner, and an existing folder is never overwritten.

use crate::events::AppEvents;
use crate::library;
use crate::runtime::Runtime;
use reqwest::blocking::Client;
use reqwest::header::{CONTENT_RANGE, RANGE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

pub const STAGING_DIR: &str = ".muran-classical-incoming";
const OWNER_FILE: &str = ".muran-open-classical.json";
const OWNER_FORMAT: &str = "muran.open-classical/1";
const CREDITS_FILE: &str = "OPEN-CLASSICAL.txt";
const COVER_FILE: &str = "cover.png";
const PROGRESS_EVENT: &str = "classical-progress";
const LIBRARY_EVENT: &str = "library-changed";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassicalCatalog {
    pub schema: u32,
    pub volume: u32,
    pub title_zh: String,
    pub title_en: String,
    pub editions: Vec<ClassicalEdition>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassicalEdition {
    pub id: String,
    pub folder: String,
    pub cover: String,
    pub title_zh: String,
    pub title_en: String,
    pub composer_zh: String,
    pub composer_en: String,
    pub performer: String,
    pub role_zh: String,
    pub role_en: String,
    pub year: String,
    pub recording_zh: String,
    pub recording_en: String,
    pub license: String,
    pub license_url: String,
    pub source: String,
    pub source_url: String,
    pub source_page_url: String,
    pub rights_note: String,
    pub rights_note_en: String,
    pub transfer_note_zh: String,
    pub transfer_note_en: String,
    pub tagline_zh: String,
    pub tagline_en: String,
    /// Stable browse hierarchy: composer → series → individual work.
    pub series_zh: String,
    pub series_en: String,
    pub item_id: String,
    pub tracks: Vec<ClassicalTrack>,
    #[serde(default)]
    pub track_count: usize,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub total_duration_ms: u64,
    #[serde(default)]
    pub installed_work_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassicalTrack {
    pub title: String,
    pub filename: String,
    pub duration_ms: u64,
    pub bytes: u64,
    pub sha256: String,
    /// Newer single-work entries are checked against the source-published
    /// MD5 until a locally received file lets us record SHA-256 as well.
    #[serde(default)]
    pub source_md5: String,
    pub archive_path: String,
    pub url: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassicalProgress {
    pub edition_id: String,
    /// downloading → finishing → done, or failed / cancelling / cancelled.
    pub phase: String,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub tracks_done: usize,
    pub total_tracks: usize,
    pub current_title: Option<String>,
    pub error: Option<String>,
    pub work_id: Option<String>,
}

impl ClassicalProgress {
    fn new(edition: &ClassicalEdition) -> Self {
        Self {
            edition_id: edition.id.clone(),
            phase: "downloading".into(),
            bytes_done: 0,
            total_bytes: edition.total_bytes,
            tracks_done: 0,
            total_tracks: edition.tracks.len(),
            current_title: edition.tracks.first().map(|track| track.title.clone()),
            error: None,
            work_id: None,
        }
    }
}

fn active_phase(phase: &str) -> bool {
    matches!(phase, "downloading" | "finishing" | "cancelling")
}

struct Running {
    cancel: Arc<AtomicBool>,
    progress: ClassicalProgress,
}

#[derive(Clone)]
pub struct ClassicalManager {
    inner: Arc<Mutex<Option<Running>>>,
}

impl Default for ClassicalManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ClassicalManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(None)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Running>> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn progress(&self) -> Option<ClassicalProgress> {
        self.lock().as_ref().map(|running| running.progress.clone())
    }

    pub fn is_active(&self) -> bool {
        self.lock()
            .as_ref()
            .map(|running| active_phase(&running.progress.phase))
            .unwrap_or(false)
    }

    /// Update a live job and announce it. A cancel request made while a read
    /// was blocked is preserved until the terminal state, so the worker's next
    /// ordinary progress tick cannot make the button flicker back to "running".
    fn publish<E: AppEvents>(&self, app: &E, mut next: ClassicalProgress) -> ClassicalProgress {
        {
            let mut guard = self.lock();
            if let Some(running) = guard.as_mut() {
                if running.progress.edition_id != next.edition_id {
                    return next;
                }
                if running.progress.phase == "cancelling"
                    && !matches!(next.phase.as_str(), "done" | "failed" | "cancelled")
                {
                    next.phase = "cancelling".into();
                }
                running.progress = next.clone();
            }
        }
        app.classical_progress_changed(&next);
        next
    }

    pub fn cancel<E: AppEvents>(
        &self,
        app: &E,
        edition_id: &str,
    ) -> Result<ClassicalProgress, String> {
        let next;
        {
            let mut guard = self.lock();
            let running = guard
                .as_mut()
                .filter(|running| active_phase(&running.progress.phase))
                .ok_or_else(|| "这一次入馆已经停下，不需要再取消。".to_string())?;
            if running.progress.edition_id != edition_id {
                return Err("这张唱片不在入馆途中。".into());
            }
            if running.progress.phase == "finishing" {
                return Err("唱片已经收全，正在落座；这一步不再中止。".into());
            }
            running.cancel.store(true, Ordering::SeqCst);
            running.progress.phase = "cancelling".into();
            next = running.progress.clone();
        }
        app.classical_progress_changed(&next);
        Ok(next)
    }

    pub fn start<E: AppEvents>(
        &self,
        app: E,
        runtime: Runtime,
        edition_id: &str,
    ) -> Result<ClassicalProgress, String> {
        let catalog = catalog();
        let edition = catalog
            .editions
            .iter()
            .find(|edition| edition.id == edition_id)
            .cloned()
            .ok_or_else(|| "这一册节目单里没有这张唱片。".to_string())?;
        if !safe_leaf(&edition.folder) || !edition_is_sane(&edition) {
            return Err("这张唱片的节目单印记有误，已停止入馆。".into());
        }
        let root = runtime.classical_root()?;
        if installed_work_id(&root, &edition).is_some() {
            return Err("这张唱片已经在馆藏里，直接去听吧。".into());
        }
        let target = root.join(&edition.folder);
        if fs::symlink_metadata(&target).is_ok() {
            return Err(
                "馆藏里已有同名的文件夹，幕间不会覆盖它。先给它换个名字，或在馆藏里处理它，再来收下这张唱片。"
                    .into(),
            );
        }

        let mut guard = self.lock();
        if let Some(running) = guard.as_ref() {
            if active_phase(&running.progress.phase) {
                let waiting = catalog
                    .editions
                    .iter()
                    .find(|other| other.id == running.progress.edition_id)
                    .map(|other| other.title_zh.as_str())
                    .unwrap_or("另一张唱片");
                return Err(format!("《{waiting}》还在入馆。等它落座，或先让它停下。"));
            }
        }
        let progress = ClassicalProgress::new(&edition);
        let cancel = Arc::new(AtomicBool::new(false));
        *guard = Some(Running {
            cancel: cancel.clone(),
            progress: progress.clone(),
        });
        drop(guard);

        let manager = self.clone();
        let worker_app = app.clone();
        let worker_cancel = cancel.clone();
        let spawned = std::thread::Builder::new()
            .name("muran-open-classical".into())
            .spawn(move || run_worker(manager, worker_app, runtime, root, edition, worker_cancel));
        if let Err(error) = spawned {
            let mut guard = self.lock();
            if let Some(running) = guard.as_ref() {
                if Arc::ptr_eq(&running.cancel, &cancel) {
                    *guard = None;
                }
            }
            return Err(format!("没能开始入馆：{error}"));
        }
        Ok(progress)
    }
}

#[derive(Debug)]
enum RunError {
    Cancelled,
    Failed(String),
}

impl From<String> for RunError {
    fn from(value: String) -> Self {
        RunError::Failed(value)
    }
}

fn run_worker<E: AppEvents>(
    manager: ClassicalManager,
    app: E,
    runtime: Runtime,
    root: PathBuf,
    edition: ClassicalEdition,
    cancel: Arc<AtomicBool>,
) {
    let mut progress = ClassicalProgress::new(&edition);
    let result = run_job(&manager, &app, &root, &edition, &cancel, &mut progress);
    match result {
        Ok(work_id) => {
            progress.phase = "done".into();
            progress.current_title = None;
            progress.error = None;
            progress.bytes_done = edition.total_bytes;
            progress.tracks_done = edition.tracks.len();
            progress.work_id = Some(work_id);
            // The artwork lives under the newly installed folder. The WebView
            // shell admits it to its asset protocol; native reads it directly.
            app.allow_artwork_root(&root);
            match runtime.rescan() {
                Ok(snapshot) => app.library_changed(snapshot),
                Err(error) => {
                    eprintln!("installed open classical work but refresh failed: {error}")
                }
            }
            manager.publish(&app, progress);
        }
        Err(RunError::Cancelled) => {
            progress.current_title = None;
            match cleanup_staging(&root, &edition.id) {
                Ok(()) => {
                    progress.phase = "cancelled".into();
                    progress.error = None;
                }
                Err(error) => {
                    eprintln!("failed to clean cancelled open classical staging: {error}");
                    progress.phase = "failed".into();
                    progress.error = Some(format!(
                        "已经停下，但暂存片段没能清掉：{error}。先关掉占用它的程序，再按一次重新请进。"
                    ));
                }
            }
            manager.publish(&app, progress);
        }
        Err(RunError::Failed(error)) => {
            eprintln!("open classical import failed: {error}");
            progress.phase = "failed".into();
            progress.error = Some(error);
            manager.publish(&app, progress);
        }
    }
}

fn run_job<E: AppEvents>(
    manager: &ClassicalManager,
    app: &E,
    root: &Path,
    edition: &ClassicalEdition,
    cancel: &AtomicBool,
    progress: &mut ClassicalProgress,
) -> Result<String, RunError> {
    let incoming = root.join(STAGING_DIR);
    let staging = incoming.join(&edition.id);
    ensure_plain_dir(&incoming)?;
    ensure_plain_dir(&staging)?;

    let (mut bytes_done, mut tracks_done) = inspect_staging(&staging, &edition.tracks)?;
    progress.bytes_done = bytes_done;
    progress.tracks_done = tracks_done;
    progress.phase = "downloading".into();
    progress.error = None;
    manager.publish(app, progress.clone());
    check_cancel(cancel)?;

    let client = http_client()?;
    let mut last_emit = Instant::now();
    for track in &edition.tracks {
        check_cancel(cancel)?;
        let final_path = staging.join(&track.filename);
        if regular_file_len(&final_path)?.is_some() {
            // `inspect_staging` has just checked both its length and digest.
            continue;
        }
        progress.current_title = Some(track.title.clone());
        progress.phase = "downloading".into();
        manager.publish(app, progress.clone());
        let part_path = staging.join(format!("{}.part", track.filename));
        let receive = receive_track(&client, track, &part_path, cancel, &mut |delta: i64| {
            bytes_done = ((bytes_done as i128) + i128::from(delta)).max(0) as u64;
            progress.bytes_done = bytes_done;
            if last_emit.elapsed() >= Duration::from_millis(160) {
                manager.publish(app, progress.clone());
                last_emit = Instant::now();
            }
        });
        if let Err(error) = receive {
            return Err(error);
        }
        if regular_file_len(&part_path)? != Some(track.bytes) {
            return Err(RunError::Failed(format!(
                "《{}》收下的长度与节目单不符，已停在这一轨；再按一次会重新核对并接着来。",
                track.title
            )));
        }
        if !verify_record(&part_path, track)? {
            bytes_done = bytes_done.saturating_sub(track.bytes);
            progress.bytes_done = bytes_done;
            return match remove_plain_file(&part_path) {
                Ok(()) => Err(RunError::Failed(format!(
                    "《{}》的校验印记不合。已清掉这一轨的残缺文件，重试会从头收下它。",
                    track.title
                ))),
                Err(RunError::Failed(error)) => Err(RunError::Failed(format!(
                    "《{}》的校验印记不合，这一轨不会入馆；但没能清掉这一轨的残片：{error}。先关掉占用暂存的程序，再按一次重新核对。",
                    track.title
                ))),
                Err(RunError::Cancelled) => Err(RunError::Cancelled),
            };
        }
        fs::rename(&part_path, &final_path).map_err(|error| {
            RunError::Failed(format!(
                "《{}》已经收全，但没能放好：{error}。再按一次会接着核对，不会整张重下。",
                track.title
            ))
        })?;
        tracks_done += 1;
        progress.tracks_done = tracks_done;
        manager.publish(app, progress.clone());
        last_emit = Instant::now();
    }
    check_cancel(cancel)?;
    if tracks_done != edition.tracks.len() || bytes_done != edition.total_bytes {
        return Err(RunError::Failed(
            "唱片还没有收全，暂存区不会入馆。再按一次接着收。".into(),
        ));
    }

    progress.phase = "finishing".into();
    progress.current_title = None;
    manager.publish(app, progress.clone());
    let cover = cover_bytes(&edition.id)
        .ok_or_else(|| RunError::Failed("这张唱片的封套没有随节目单一起抵达，暂不入馆。".into()))?;
    write_fresh(&staging.join(COVER_FILE), cover)?;
    let ownership = Ownership::new(edition);
    let marker = serde_json::to_string_pretty(&ownership)
        .map_err(|error| RunError::Failed(format!("没能写下唱片归属：{error}")))?;
    write_fresh(&staging.join(OWNER_FILE), format!("{marker}\n").as_bytes())?;
    write_fresh(
        &staging.join(CREDITS_FILE),
        credits_text(edition).as_bytes(),
    )?;
    check_cancel(cancel)?;

    let target = root.join(&edition.folder);
    if fs::symlink_metadata(&target).is_ok() {
        return Err(RunError::Failed(
            "入馆前发现同名文件夹已经出现。幕间不会覆盖它，唱片仍留在暂存区。".into(),
        ));
    }
    fs::rename(&staging, &target).map_err(|error| {
        RunError::Failed(format!(
            "唱片在入馆前的最后一步停住了：{error}。已经校验的内容仍在暂存区，可以再试。"
        ))
    })?;
    let _ = fs::remove_dir(&incoming);
    Ok(library::work_id(root, &target))
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), RunError> {
    if cancel.load(Ordering::SeqCst) {
        Err(RunError::Cancelled)
    } else {
        Ok(())
    }
}

/// A directory we are willing to descend into. On this toolchain,
/// `symlink_metadata` already reports a Windows junction as a symlink rather
/// than a directory. Check both that result and the reparse attribute as
/// defense in depth; callers must not pass the metadata of a followed link.
pub(crate) fn is_plain_dir(metadata: &fs::Metadata) -> bool {
    if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x0400 != 0 {
            return false;
        }
    }
    true
}

fn is_plain_file(metadata: &fs::Metadata) -> bool {
    if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x0400 != 0 {
            return false;
        }
    }
    true
}

fn ensure_plain_dir(path: &Path) -> Result<(), RunError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if is_plain_dir(&metadata) => Ok(()),
        Ok(_) => Err(RunError::Failed(
            "暂存位置出现了不是文件夹的东西，幕间没有越过它继续写入。".into(),
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(path)
                .map_err(|error| RunError::Failed(format!("没能准备暂存文件夹：{error}")))?;
            let metadata = fs::symlink_metadata(path)
                .map_err(|error| RunError::Failed(format!("没能核对暂存文件夹：{error}")))?;
            if is_plain_dir(&metadata) {
                Ok(())
            } else {
                Err(RunError::Failed(
                    "暂存位置出现了不是普通文件夹的东西，幕间没有越过它继续写入。".into(),
                ))
            }
        }
        Err(error) => Err(RunError::Failed(format!("没能读取暂存位置：{error}"))),
    }
}

fn regular_file_len(path: &Path) -> Result<Option<u64>, RunError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if is_plain_file(&metadata) => Ok(Some(metadata.len())),
        Ok(_) => Err(RunError::Failed(
            "暂存位置里出现了不是普通文件的东西，幕间没有读取它。".into(),
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(RunError::Failed(format!("没能检查暂存文件：{error}"))),
    }
}

fn remove_plain_file(path: &Path) -> Result<(), RunError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() || metadata.file_type().is_symlink() => {
            fs::remove_file(path)
                .map_err(|error| RunError::Failed(format!("没能清理暂存文件：{error}")))
        }
        Ok(_) => Err(RunError::Failed(
            "暂存位置意外出现了文件夹，幕间没有清理它。".into(),
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(RunError::Failed(format!("没能检查暂存文件：{error}"))),
    }
}

fn cleanup_staging(root: &Path, edition_id: &str) -> Result<(), String> {
    let incoming = root.join(STAGING_DIR);
    let staging = incoming.join(edition_id);
    match fs::symlink_metadata(&incoming) {
        Ok(metadata) if is_plain_dir(&metadata) => {}
        Ok(_) => return Err("暂存位置里出现了不是普通文件夹的东西".into()),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("读不到暂存文件夹（{error}）")),
    }
    match fs::symlink_metadata(&staging) {
        Ok(metadata) if is_plain_dir(&metadata) => {
            fs::remove_dir_all(&staging)
                .map_err(|error| format!("删不掉这次的暂存文件夹（{error}）"))?;
        }
        Ok(_) => return Err("暂存位置里出现了不是普通文件夹的东西".into()),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(format!("读不到这次的暂存文件夹（{error}）")),
    }
    let _ = fs::remove_dir(&incoming);
    Ok(())
}

fn inspect_staging(staging: &Path, tracks: &[ClassicalTrack]) -> Result<(u64, usize), RunError> {
    let mut bytes_done = 0u64;
    let mut tracks_done = 0usize;
    for track in tracks {
        let final_path = staging.join(&track.filename);
        if let Some(length) = regular_file_len(&final_path)? {
            if length == track.bytes && verify_record(&final_path, track)? {
                // A stray fragment beside a completed track is only waste.
                remove_plain_file(&staging.join(format!("{}.part", track.filename)))?;
                bytes_done = bytes_done.saturating_add(length);
                tracks_done += 1;
                continue;
            }
            remove_plain_file(&final_path)?;
        }
        let part_path = staging.join(format!("{}.part", track.filename));
        let Some(length) = regular_file_len(&part_path)? else {
            continue;
        };
        if length > track.bytes {
            remove_plain_file(&part_path)?;
            continue;
        }
        if length == track.bytes {
            if verify_record(&part_path, track)? {
                fs::rename(&part_path, &final_path).map_err(|error| {
                    RunError::Failed(format!(
                        "已收全的《{}》没能归位：{error}。再按一次会重新核对。",
                        track.title
                    ))
                })?;
                bytes_done = bytes_done.saturating_add(length);
                tracks_done += 1;
                continue;
            }
            remove_plain_file(&part_path)?;
            continue;
        }
        // Bytes already on disk count: a retry starts where the last read
        // stopped, including after an interrupted read or a restart.
        bytes_done = bytes_done.saturating_add(length);
    }
    Ok((bytes_done, tracks_done))
}

fn verify_sha256(path: &Path, expected: &str) -> Result<bool, RunError> {
    let mut file =
        File::open(path).map_err(|error| RunError::Failed(format!("没能读取暂存音频：{error}")))?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| RunError::Failed(format!("读取暂存音频时出错：{error}")))?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hash.finalize()).eq_ignore_ascii_case(expected))
}

/// Verify a newly received track. Curated legacy albums retain SHA-256.
/// Individual works may instead carry the checksum published beside them by
/// the source (plus the exact byte length checked by every caller).
fn verify_record(path: &Path, track: &ClassicalTrack) -> Result<bool, RunError> {
    if !track.sha256.is_empty() {
        return verify_sha256(path, &track.sha256);
    }
    if track.source_md5.len() != 32 || !track.source_md5.chars().all(|c| c.is_ascii_hexdigit()) {
        return Ok(false);
    }
    verify_md5(path, &track.source_md5)
}

fn verify_md5(path: &Path, expected: &str) -> Result<bool, RunError> {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut file =
        File::open(path).map_err(|e| RunError::Failed(format!("没能读取暂存音频：{e}")))?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)
        .map_err(|e| RunError::Failed(format!("读取暂存音频时出错：{e}")))?;
    let bit_len = (data.len() as u64).wrapping_mul(8);
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0) =
        (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in data.chunks_exact(64) {
        let m: Vec<u32> = chunk
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = if i < 16 {
                ((b & c) | (!b & d), i)
            } else if i < 32 {
                ((d & b) | (!d & c), (5 * i + 1) % 16)
            } else if i < 48 {
                (b ^ c ^ d, (3 * i + 5) % 16)
            } else {
                (c ^ (b | !d), (7 * i) % 16)
            };
            let next = b.wrapping_add(
                a.wrapping_add(f)
                    .wrapping_add(K[i])
                    .wrapping_add(m[g])
                    .rotate_left(S[i]),
            );
            a = d;
            d = c;
            c = b;
            b = next;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let digest = [a0, b0, c0, d0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect::<Vec<u8>>();
    Ok(digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        .eq_ignore_ascii_case(expected))
}

fn write_fresh(path: &Path, content: &[u8]) -> Result<(), RunError> {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if !(metadata.file_type().is_file() || metadata.file_type().is_symlink()) {
            return Err(RunError::Failed(
                "暂存区里出现了不属于这张唱片的文件夹，幕间没有覆盖它。".into(),
            ));
        }
        remove_plain_file(path)?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| RunError::Failed(format!("没能写下入馆资料：{error}")))?;
    file.write_all(content)
        .and_then(|_| file.flush())
        .map_err(|error| RunError::Failed(format!("没能写完入馆资料：{error}")))
}

fn http_client() -> Result<Client, RunError> {
    let redirects = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 8 {
            return attempt.error("唱片地址转接次数太多");
        }
        let allowed = attempt.url().scheme() == "https"
            && attempt
                .url()
                .host_str()
                .map(|host| host == "archive.org" || host.ends_with(".archive.org"))
                .unwrap_or(false);
        if allowed {
            attempt.follow()
        } else {
            attempt.error("唱片地址转到了未获允许的来源")
        }
    });
    Client::builder()
        .user_agent(concat!(
            "Muran/",
            env!("CARGO_PKG_VERSION"),
            " (Open Scores)"
        ))
        .connect_timeout(Duration::from_secs(15))
        // In reqwest's blocking client this timeout applies to waiting for
        // headers and to each individual body read, not to a whole album.
        .timeout(Duration::from_secs(35))
        .redirect(redirects)
        .build()
        .map_err(|error| RunError::Failed(format!("没能准备网络连接：{}", error.without_url())))
}

fn receive_track(
    client: &Client,
    track: &ClassicalTrack,
    part_path: &Path,
    cancel: &AtomicBool,
    on_delta: &mut dyn FnMut(i64),
) -> Result<(), RunError> {
    if let Some(parent) = part_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| RunError::Failed(format!("没能准备这一轨的暂存位置：{error}")))?;
    }
    let mut existing = regular_file_len(part_path)?.unwrap_or(0);
    if existing > track.bytes {
        remove_plain_file(part_path)?;
        on_delta(-(existing as i64));
        existing = 0;
    }
    if existing == track.bytes {
        if verify_record(part_path, track)? {
            return Ok(());
        }
        remove_plain_file(part_path)?;
        on_delta(-(existing as i64));
        existing = 0;
    }

    for attempt in 0..2 {
        check_cancel(cancel)?;
        let mut request = client.get(&track.url);
        if existing > 0 {
            request = request.header(RANGE, format!("bytes={existing}-"));
        }
        let mut response = match request.send() {
            Ok(response) => response,
            Err(error) => {
                if cancel.load(Ordering::SeqCst) {
                    return Err(RunError::Cancelled);
                }
                // After a partial body fails, reqwest can still try its next
                // request on that aborted HTTP/1 connection. The server has
                // not seen this GET (and GET with the same Range is
                // idempotent), so retry it once on a fresh connection before
                // telling the listener that the connection broke again.
                if attempt == 0 && error.is_request() && !error.is_timeout() && !error.is_connect()
                {
                    continue;
                }
                return Err(if error.is_timeout() {
                    RunError::Failed(format!(
                        "网络等待《{}》太久了。已经收到的片段留着，再按一次会接着收。",
                        track.title
                    ))
                } else if error.is_connect() {
                    RunError::Failed(format!(
                        "此刻连不上唱片来源，《{}》还没开始。检查网络后再按一次。",
                        track.title
                    ))
                } else {
                    RunError::Failed(format!(
                        "《{}》的连接中途断了。已经收到的片段留着，再按一次接着来。",
                        track.title
                    ))
                });
            }
        };
        // A click can land while the request is waiting for its response. It
        // must not go on to create a fragment after the stop request.
        check_cancel(cancel)?;
        let status = response.status();
        if status == StatusCode::RANGE_NOT_SATISFIABLE && existing > 0 && attempt == 0 {
            // The server no longer recognises our old fragment. Drop just this
            // track and start it again without touching any verified tracks.
            let file = OpenOptions::new()
                .write(true)
                .open(part_path)
                .map_err(|error| RunError::Failed(format!("没能重开这一轨的暂存文件：{error}")))?;
            file.set_len(0)
                .map_err(|error| RunError::Failed(format!("没能清掉过期的下载片段：{error}")))?;
            on_delta(-(existing as i64));
            existing = 0;
            continue;
        }
        if !status.is_success() {
            return Err(RunError::Failed(format!(
                "唱片来源暂时没有送出《{}》（HTTP {}）。已保存的片段不会丢，稍后再试。",
                track.title,
                status.as_u16()
            )));
        }
        if status != StatusCode::OK && status != StatusCode::PARTIAL_CONTENT {
            return Err(RunError::Failed(format!(
                "唱片来源回答了一件幕间不会当作音频保存的内容（HTTP {}）。",
                status.as_u16()
            )));
        }
        let restart_from_zero = status == StatusCode::OK && existing > 0;
        let expected_before: u64;
        if status == StatusCode::PARTIAL_CONTENT {
            let content_range = response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .and_then(parse_content_range);
            let Some((start, end, total)) = content_range else {
                return Err(RunError::Failed(format!(
                    "唱片来源没有说清《{}》续传的是哪一段，幕间没有把字节拼错位置。",
                    track.title
                )));
            };
            if start != existing || end + 1 != track.bytes || total != track.bytes {
                return Err(RunError::Failed(format!(
                    "唱片来源给出的《{}》续传段落与节目单不合，幕间没有继续拼接。",
                    track.title
                )));
            }
            expected_before = existing;
            if response
                .content_length()
                .map(|length| length != track.bytes - existing)
                .unwrap_or(false)
            {
                return Err(RunError::Failed(format!(
                    "《{}》这一段的长度提前对不上，幕间没有继续写盘。",
                    track.title
                )));
            }
        } else {
            expected_before = 0;
            if response
                .content_length()
                .map(|length| length != track.bytes)
                .unwrap_or(false)
            {
                return Err(RunError::Failed(format!(
                    "《{}》的来源长度与节目单不合，幕间没有把它当作这一版录音保存。",
                    track.title
                )));
            }
        }

        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .open(part_path)
            .map_err(|error| {
                RunError::Failed(format!("没能打开《{}》的暂存文件：{error}", track.title))
            })?;
        if restart_from_zero {
            file.set_len(0).map_err(|error| {
                RunError::Failed(format!("没能重新开始保存《{}》：{error}", track.title))
            })?;
            on_delta(-(existing as i64));
        }
        file.seek(SeekFrom::Start(expected_before))
            .map_err(|error| {
                RunError::Failed(format!("没能定位《{}》的续传位置：{error}", track.title))
            })?;
        let mut written = expected_before;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            check_cancel(cancel)?;
            match response.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    // A read may have been blocked while Stop was pressed. Do
                    // not append bytes that arrived after that request.
                    check_cancel(cancel)?;
                    let read = read as u64;
                    if written.saturating_add(read) > track.bytes {
                        drop(file);
                        return if fs::remove_file(part_path).is_ok() {
                            on_delta(-(written as i64));
                            Err(RunError::Failed(format!(
                                "《{}》送来的字节比节目单多，幕间已经拦下并清掉这一轨的残片；再按一次会从这一轨开头重收。",
                                track.title
                            )))
                        } else {
                            Err(RunError::Failed(format!(
                                "《{}》送来的字节比节目单多，幕间已经拦下，但没能清掉这一轨的残片；先关掉占用暂存的程序，再按一次。",
                                track.title
                            )))
                        };
                    }
                    file.write_all(&buffer[..read as usize]).map_err(|error| {
                        if cancel.load(Ordering::SeqCst) {
                            RunError::Cancelled
                        } else {
                            RunError::Failed(format!(
                                "《{}》写到暂存区时停住了：{error}。已经写下的片段会保留。",
                                track.title
                            ))
                        }
                    })?;
                    check_cancel(cancel)?;
                    written += read;
                    on_delta(read as i64);
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => {
                    return if cancel.load(Ordering::SeqCst) {
                        Err(RunError::Cancelled)
                    } else {
                        Err(RunError::Failed(format!(
                            "《{}》读到一半断了（{error}）。已经收到的片段会保留，再按一次接着收。",
                            track.title
                        )))
                    };
                }
            }
        }
        check_cancel(cancel)?;
        file.flush().map_err(|error| {
            if cancel.load(Ordering::SeqCst) {
                RunError::Cancelled
            } else {
                RunError::Failed(format!("《{}》还没写完：{error}", track.title))
            }
        })?;
        check_cancel(cancel)?;
        drop(file);
        if written != track.bytes {
            return Err(RunError::Failed(format!(
                "《{}》还差 {} 字节没有送抵。已经收到的片段会保留，再按一次接着收。",
                track.title,
                track.bytes - written
            )));
        }
        return Ok(());
    }
    Err(RunError::Failed(format!(
        "《{}》的续传片段被来源拒绝两次。幕间没有继续重试，稍后再来。",
        track.title
    )))
}

fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let total: u64 = total.parse().ok()?;
    let (start, end) = range.split_once('-')?;
    let start: u64 = start.parse().ok()?;
    let end: u64 = end.parse().ok()?;
    (start <= end && end < total).then_some((start, end, total))
}

static CATALOG: OnceLock<ClassicalCatalog> = OnceLock::new();

pub fn catalog() -> &'static ClassicalCatalog {
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("open_classical.json"))
            .expect("embedded open classical catalogue must be valid JSON")
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ownership {
    format: String,
    edition_id: String,
    volume: u32,
}

impl Ownership {
    fn new(edition: &ClassicalEdition) -> Self {
        Self {
            format: OWNER_FORMAT.into(),
            edition_id: edition.id.clone(),
            volume: 1,
        }
    }
}

fn read_ownership(folder: &Path) -> Option<Ownership> {
    let text = fs::read_to_string(folder.join(OWNER_FILE)).ok()?;
    let owner: Ownership = serde_json::from_str(&text).ok()?;
    (owner.format == OWNER_FORMAT && owner.volume == 1).then_some(owner)
}

pub fn installed_display_title(folder: &Path) -> Option<String> {
    let owner = read_ownership(folder)?;
    catalog()
        .editions
        .iter()
        .find(|edition| edition.id == owner.edition_id)
        .map(|edition| edition.title_zh.clone())
}

/// A fast, non-network description of what is already safely on disk.
pub fn catalog_view(root: Option<&Path>) -> ClassicalCatalog {
    let mut view = catalog().clone();
    if let Some(root) = root {
        for edition in &mut view.editions {
            edition.installed_work_id = installed_work_id(root, edition);
        }
    }
    view
}

fn installed_work_id(root: &Path, edition: &ClassicalEdition) -> Option<String> {
    let target = root.join(&edition.folder);
    let metadata = fs::symlink_metadata(&target).ok()?;
    if !is_plain_dir(&metadata) {
        return None;
    }
    let owner = read_ownership(&target)?;
    if owner.edition_id != edition.id {
        return None;
    }
    if !cover_bytes(&edition.id).is_some_and(|bytes| {
        regular_file_len(&target.join(COVER_FILE))
            .map(|length| length == Some(bytes.len() as u64))
            .unwrap_or(false)
    }) {
        return None;
    }
    for track in &edition.tracks {
        if regular_file_len(&target.join(&track.filename)).ok()?? != track.bytes {
            return None;
        }
    }
    Some(library::work_id(root, &target))
}

fn cover_bytes(id: &str) -> Option<&'static [u8]> {
    Some(match id {
        "goldberg" => include_bytes!("../../src/assets/classical/goldberg.png"),
        "coriolan" => include_bytes!("../../src/assets/classical/coriolan.png"),
        "peer-gynt" => include_bytes!("../../src/assets/classical/peer-gynt.png"),
        "symphony-40" => include_bytes!("../../src/assets/classical/symphony-40.png"),
        "steppes" => include_bytes!("../../src/assets/classical/steppes.png"),
        "vltava" => include_bytes!("../../src/assets/classical/vltava.png"),
        "schubert-664" => include_bytes!("../../src/assets/classical/schubert-664.png"),
        "american-quartet" => include_bytes!("../../src/assets/classical/american-quartet.png"),
        // New single works use eight newly drawn, unlabelled Muran house
        // sleeves. The older covers name their own works, so they must not
        // illustrate unrelated additions. Nothing is fetched for a sleeve.
        _ => {
            let mut hash = 0usize;
            for b in id.bytes() {
                hash = hash.wrapping_mul(31).wrapping_add(b as usize);
            }
            match hash % 8 {
                0 => include_bytes!("../../src/assets/classical/muran-01.png"),
                1 => include_bytes!("../../src/assets/classical/muran-02.png"),
                2 => include_bytes!("../../src/assets/classical/muran-03.png"),
                3 => include_bytes!("../../src/assets/classical/muran-04.png"),
                4 => include_bytes!("../../src/assets/classical/muran-05.png"),
                5 => include_bytes!("../../src/assets/classical/muran-06.png"),
                6 => include_bytes!("../../src/assets/classical/muran-07.png"),
                _ => include_bytes!("../../src/assets/classical/muran-08.png"),
            }
        }
    })
}

/// Native shells can show the catalogue sleeve before a work is installed.
/// The WebView shell receives the same bytes through the protocol handler.
pub fn embedded_cover(id: &str) -> Option<&'static [u8]> {
    cover_bytes(id)
}

fn safe_leaf(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 180
        && value.trim() == value
        && value != "."
        && value != ".."
        && !value.ends_with('.')
        && !value.chars().any(|ch| {
            matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control()
        })
}

fn edition_is_sane(edition: &ClassicalEdition) -> bool {
    if !safe_leaf(&edition.id)
        || !safe_leaf(&edition.cover)
        || edition.tracks.is_empty()
        || cover_bytes(&edition.id).is_none()
    {
        return false;
    }
    let prefix = format!("https://archive.org/download/{}/", edition.item_id);
    edition.tracks.iter().all(|track| {
        safe_leaf(&track.filename)
            && track.filename.ends_with(".mp3")
            && track.bytes > 0
            && track.duration_ms > 0
            && ((track.sha256.len() == 64 && track.sha256.chars().all(|c| c.is_ascii_hexdigit()))
                || (track.sha256.is_empty()
                    && track.source_md5.len() == 32
                    && track.source_md5.chars().all(|c| c.is_ascii_hexdigit())))
            && track.url.starts_with(&prefix)
            && !track.archive_path.is_empty()
    })
}

fn credits_text(edition: &ClassicalEdition) -> String {
    let mut text = String::new();
    text.push_str("幕间 · 开放古典 / MURAN · OPEN SCORES\n第一册 / Volume I\n\n");
    text.push_str(&format!("{}\n{}\n\n", edition.title_zh, edition.title_en));
    let recording = if edition.recording_zh == edition.recording_en {
        edition.recording_en.clone()
    } else {
        format!("{} · {}", edition.recording_zh, edition.recording_en)
    };
    text.push_str(&format!(
        "作曲家 / Composer: {} · {}\n演奏 / Performer: {} · {} / {}\n录音 / Recording: {} · {}\n\n",
        edition.composer_zh,
        edition.composer_en,
        edition.performer,
        edition.role_zh,
        edition.role_en,
        recording,
        edition.year
    ));
    text.push_str(&format!(
        "许可 / License: {}\n{}\n\n{}\n{}\n\n来源条目 / Source item: {}\n{}\n来源主页 / Source home: {}\n\n",
        edition.license,
        edition.license_url,
        edition.rights_note,
        edition.rights_note_en,
        edition.item_id,
        edition.source_url,
        edition.source_page_url
    ));
    text.push_str(&format!(
        "来源提供的文件 / Files supplied by the source\n{}\n{}\n\n",
        edition.transfer_note_zh, edition.transfer_note_en
    ));
    text.push_str("逐轨来源与完整性印记 / Per-track source and integrity\n");
    for (index, track) in edition.tracks.iter().enumerate() {
        let fingerprint = if track.sha256.is_empty() {
            format!("source MD5: {}", track.source_md5)
        } else {
            format!("SHA-256: {}", track.sha256)
        };
        text.push_str(&format!(
            "{:02}. {}\n    {} bytes · {} ms\n    archive.org: {}\n    {}\n    {}\n",
            index + 1,
            track.title,
            track.bytes,
            track.duration_ms,
            track.archive_path,
            track.url,
            fingerprint
        ));
    }
    text.push_str(
        "\n封面取自幕间原创的抽象版画系列，不是历史肖像或原版发行封面。\nThe sleeve is an original Muran abstract print from its open-classical series; it is not a historical portrait or the original release cover.\n",
    );
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;

    fn hex(bytes: &[u8]) -> String {
        let mut hash = Sha256::new();
        hash.update(bytes);
        format!("{:x}", hash.finalize())
    }

    fn scratch(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "muran-open-classical-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn small_track(title: &str, payload: &[u8], url: &str) -> ClassicalTrack {
        ClassicalTrack {
            title: title.into(),
            filename: format!("{title}.mp3"),
            duration_ms: 1234,
            bytes: payload.len() as u64,
            sha256: hex(payload),
            source_md5: String::new(),
            archive_path: title.into(),
            url: url.into(),
        }
    }

    #[test]
    fn embedded_catalogue_is_curated_consistent_and_already_normalised() {
        let catalogue = catalog();
        assert_eq!(catalogue.schema, 2);
        assert_eq!(catalogue.volume, 1);
        assert_eq!(catalogue.editions.len(), 454);
        assert_eq!(
            catalogue
                .editions
                .iter()
                .map(|e| e.tracks.len())
                .sum::<usize>(),
            578
        );
        assert_eq!(
            catalogue
                .editions
                .iter()
                .map(|e| e.total_bytes)
                .sum::<u64>(),
            3_916_726_937
        );
        let mut ids = std::collections::HashSet::new();
        let mut folders = std::collections::HashSet::new();
        for edition in &catalogue.editions {
            assert!(ids.insert(edition.id.clone()));
            assert!(folders.insert(edition.folder.clone()));
            assert!(safe_leaf(&edition.folder));
            assert!(edition_is_sane(edition));
            assert_eq!(edition.track_count, edition.tracks.len());
            assert_eq!(
                edition.total_bytes,
                edition.tracks.iter().map(|t| t.bytes).sum::<u64>()
            );
            assert_eq!(
                edition.total_duration_ms,
                edition.tracks.iter().map(|t| t.duration_ms).sum::<u64>()
            );
            let legacy = edition.id.len() <= 16
                && !edition.id.starts_with("mk")
                && !edition.id.starts_with("ch")
                && !edition.id.starts_with("wtc")
                && !edition.id.starts_with("aof")
                && !edition.id.starts_with("bson")
                && !edition.id.starts_with("ext");
            if legacy {
                assert!(edition.total_duration_ms > 6 * 60 * 1000);
                assert!(edition.total_bytes > 10_000_000);
            } else {
                assert!(
                    (edition.tracks.len() == 1
                        || edition.id.starts_with("bson")
                        || edition.id.starts_with("ext"))
                        && edition.total_duration_ms > 5_000
                );
                assert!(!edition.series_zh.is_empty() && !edition.series_en.is_empty());
                let mut slot = 0usize;
                for byte in edition.id.bytes() {
                    slot = (slot * 31 + byte as usize) % 8;
                }
                assert_eq!(edition.cover, format!("muran-{:02}.png", slot + 1));
                let own_cover = cover_bytes(&edition.id).unwrap();
                for legacy_id in [
                    "goldberg",
                    "coriolan",
                    "peer-gynt",
                    "symphony-40",
                    "steppes",
                    "vltava",
                    "schubert-664",
                    "american-quartet",
                ] {
                    assert_ne!(own_cover, cover_bytes(legacy_id).unwrap());
                }
                assert!(!edition.title_zh.starts_with("Chopin - "));
            }
            assert!(!edition.tagline_zh.is_empty() && !edition.tagline_en.is_empty());
            assert!(!edition.performer.is_empty() && !edition.composer_en.is_empty());
            assert!(!edition.transfer_note_zh.is_empty() && !edition.transfer_note_en.is_empty());
            let credits = credits_text(edition);
            assert!(credits.contains(&format!(
                "录音 / Recording: {} · {}",
                edition.recording_zh, edition.year
            )));
            assert!(!credits.contains("Musopen Kickstarter Project · Musopen Kickstarter Project"));
            assert!(credits.contains(&edition.transfer_note_zh));
            assert!(credits.contains(&edition.transfer_note_en));
            assert!(!credits.contains("原始音轨"));
            if edition.id == "goldberg" {
                assert!(edition.transfer_note_en.contains("MP3"));
                assert!(!edition.transfer_note_en.contains("FLAC"));
            } else if edition.id.starts_with("bson") || edition.id.starts_with("ext") {
                assert!(edition.transfer_note_zh.contains("VBR MP3"));
                assert!(!edition.transfer_note_zh.contains("转制"));
                assert!(!edition.transfer_note_zh.contains("FLAC"));
            } else {
                assert!(edition.transfer_note_zh.contains("FLAC"));
                assert!(edition
                    .transfer_note_en
                    .to_lowercase()
                    .contains("derivative"));
            }
            for track in &edition.tracks {
                if track.sha256.is_empty() {
                    assert!(credits.contains(&format!("source MD5: {}", track.source_md5)));
                } else {
                    assert!(credits.contains(&track.sha256));
                }
                assert!(credits.contains(&track.url));
            }
            let expected_cc0 = edition.id == "goldberg"
                || edition.recording_zh.starts_with("Musopen · The Complete")
                || edition.id.starts_with("aof")
                || (edition.id.starts_with("ext") && edition.id != "ext001");
            assert_eq!(edition.license == "CC0 1.0", expected_cc0);
            assert!(edition
                .license_url
                .starts_with("https://creativecommons.org/"));
            for text in [
                &edition.title_zh,
                &edition.title_en,
                &edition.composer_zh,
                &edition.composer_en,
            ] {
                assert!(
                    !text.contains('Ã') && !text.contains('Â') && !text.contains('Å'),
                    "{text}"
                );
            }
            let cover = cover_bytes(&edition.id).expect("every cover is embedded");
            assert!(cover.starts_with(b"\x89PNG\r\n\x1a\n"));
            assert!(cover.len() > 100_000);
            let mut files = std::collections::HashSet::new();
            for (index, track) in edition.tracks.iter().enumerate() {
                assert!(files.insert(track.filename.clone()));
                assert!(track.filename.starts_with(&format!("{:02} ", index + 1)));
                if legacy {
                    assert!(track.duration_ms > 30_000 && track.bytes > 1_000_000);
                } else {
                    assert!(track.duration_ms > 5_000 && track.bytes > 200_000);
                }
                assert!(track.url.starts_with("https://archive.org/download/"));
                assert!(track.url.ends_with(".mp3") || track.url.contains(".mp3?"));
                // Legitimate archive names can contain a literal ellipsis
                // (e.g. two Schnabel Op. 90 files end in "....mp3"). Reject
                // traversal as path components rather than banning two dots.
                assert!(!track.archive_path.contains('\\'));
                assert!(track
                    .archive_path
                    .split('/')
                    .all(|part| part != ".." && part != "."));
                if track.sha256.is_empty() {
                    assert_eq!(track.source_md5.len(), 32);
                    assert!(track.source_md5.chars().all(|c| c.is_ascii_hexdigit()));
                } else {
                    assert_eq!(track.sha256.len(), 64);
                    assert!(track.sha256.chars().all(|c| c.is_ascii_hexdigit()));
                }
            }
        }
        assert!(catalogue
            .editions
            .iter()
            .any(|e| e.id == "goldberg" && e.tracks.len() == 32));
        assert!(catalogue
            .editions
            .iter()
            .any(|e| e.id == "american-quartet" && e.composer_en == "Antonín Dvořák"));
        // Regression for a real metadata defect: Chopin display titles had
        // come from embedded tags that disagreed with the archive object.
        // The object name is now the only title authority for that source.
        let chopin: Vec<_> = catalogue
            .editions
            .iter()
            .filter(|e| e.id.starts_with("ch"))
            .collect();
        assert_eq!(chopin.len(), 213);
        assert_eq!(
            chopin.iter().filter(|e| e.series_en == "Scherzi").count(),
            4
        );
        assert_eq!(
            chopin.iter().filter(|e| e.series_en == "Sonatas").count(),
            8
        );
        for e in &chopin {
            assert!(e.series_en != "Scherzi" || e.title_en.starts_with("Scherzo"));
            assert!(!e.title_en.to_lowercase().ends_with(".m4a"));
            assert!(!e.title_en.to_lowercase().ends_with(".mp3"));
            assert!(!e.title_en.contains("no. 19, 20"));
        }
        assert!(catalogue.editions.iter().any(|e| e.id == "wtc001"
            && e.title_en == "Prelude No. 1 in C major, BWV 846"
            && e.tracks[0]
                .archive_path
                .ends_with("01 Prelude No. 1 in C major, BWV 846.mp3")));
        assert_eq!(
            catalogue
                .editions
                .iter()
                .filter(|e| e.id.starts_with("wtc"))
                .count(),
            48
        );
        assert_eq!(
            catalogue
                .editions
                .iter()
                .filter(|e| e.id.starts_with("aof"))
                .count(),
            20
        );
        let sonatas: Vec<_> = catalogue
            .editions
            .iter()
            .filter(|e| e.id.starts_with("bson"))
            .collect();
        assert_eq!(sonatas.len(), 32);
        assert_eq!(sonatas.iter().map(|e| e.tracks.len()).sum::<usize>(), 102);
        assert_eq!(
            sonatas
                .iter()
                .map(|e| e.title_en.as_str())
                .collect::<std::collections::HashSet<_>>()
                .len(),
            32
        );
        for (index, edition) in sonatas.iter().enumerate() {
            assert_eq!(edition.id, format!("bson{:03}", index + 1));
            assert!(edition
                .title_en
                .starts_with(&format!("Piano Sonata No. {}", index + 1)));
            assert_eq!(edition.composer_en, "Ludwig van Beethoven");
            assert_eq!(edition.series_en, "Piano Sonatas");
            assert_eq!(edition.performer, "Artur Schnabel");
            assert_eq!(edition.license, "Public Domain Mark 1.0");
            assert!(edition.tracks.iter().all(|t| t.sha256.is_empty()));
        }
        let sonata20 = sonatas[19]
            .tracks
            .iter()
            .map(|t| t.title.as_str())
            .collect::<Vec<_>>();
        assert_eq!(sonata20[0], "01 I. Allegro ma non troppo");
        assert_eq!(sonata20[1], "02 II. Tempo di menuetto");
        let extras: Vec<_> = catalogue
            .editions
            .iter()
            .filter(|e| e.id.starts_with("ext"))
            .collect();
        assert_eq!(
            extras
                .iter()
                .map(|e| (e.id.as_str(), e.tracks.len()))
                .collect::<Vec<_>>(),
            vec![
                ("ext001", 3),
                ("ext002", 7),
                ("ext003", 5),
                ("ext004", 1),
                ("ext005", 1),
                ("ext006", 1),
            ]
        );
        assert_eq!(extras.iter().map(|e| e.tracks.len()).sum::<usize>(), 18);
        assert!(extras.iter().any(|e| e.composer_en == "Muzio Clementi"));
        assert!(extras.iter().any(|e| e.composer_en == "Modest Mussorgsky"));
        assert!(extras.iter().any(|e| e.composer_en == "Rick Tocce"));
        assert_eq!(extras[0].license, "Public Domain Mark 1.0");
        assert!(extras[1..].iter().all(|e| e.license == "CC0 1.0"));
        assert_eq!(
            catalogue
                .editions
                .iter()
                .filter(|e| e.id.starts_with("mk"))
                .count(),
            127
        );
    }

    #[test]
    fn catalogue_helpers_reject_traversal_and_malformed_fragments() {
        for invalid in [
            "",
            ".",
            "..",
            "../take",
            "a/b",
            "a\\b",
            "c:name",
            "tail.",
            "line\nbreak",
        ] {
            assert!(!safe_leaf(invalid), "{invalid:?}");
        }
        for valid in [
            "01 晨景 Morning.mp3",
            "Aria da Capo è Fine.mp3",
            "哥德堡变奏曲 · Kimiko Ishizaka",
        ] {
            assert!(safe_leaf(valid), "{valid:?}");
        }
        assert_eq!(parse_content_range("bytes 10-19/20"), Some((10, 19, 20)));
        assert_eq!(parse_content_range("bytes 20-19/20"), None);
        assert_eq!(parse_content_range("bytes 10-20/20"), None);
        assert_eq!(parse_content_range("items 10-19/20"), None);
        let mut edition = catalog().editions[0].clone();
        edition.tracks[0].filename = "../escape.mp3".into();
        assert!(!edition_is_sane(&edition));
        edition.tracks[0].filename = "safe.mp3".into();
        edition.tracks[0].url = "https://elsewhere.invalid/safe.mp3".into();
        assert!(!edition_is_sane(&edition));
    }

    #[test]
    fn installed_status_requires_our_marker_cover_and_every_full_track() {
        let root = scratch("installed");
        let mut edition = catalog().editions[1].clone();
        edition.folder = "trusted sleeve".into();
        for track in &mut edition.tracks {
            track.bytes = 5;
        }
        let target = root.join(&edition.folder);
        fs::create_dir_all(&target).unwrap();
        assert_eq!(installed_work_id(&root, &edition), None);
        fs::write(
            target.join(OWNER_FILE),
            format!(
                "{{\"format\":\"{}\",\"editionId\":\"{}\",\"volume\":1}}",
                OWNER_FORMAT, edition.id
            ),
        )
        .unwrap();
        fs::write(target.join(COVER_FILE), cover_bytes(&edition.id).unwrap()).unwrap();
        for track in &edition.tracks {
            fs::write(target.join(&track.filename), b"12345").unwrap();
        }
        assert_eq!(
            installed_work_id(&root, &edition),
            Some(library::work_id(&root, &target))
        );
        assert_eq!(
            installed_display_title(&target),
            Some(edition.title_zh.clone())
        );
        fs::write(target.join(&edition.tracks[0].filename), b"1234").unwrap();
        assert_eq!(installed_work_id(&root, &edition), None);
        assert_eq!(
            installed_display_title(&target),
            Some(edition.title_zh.clone())
        );
        fs::write(target.join(&edition.tracks[0].filename), b"12345").unwrap();
        fs::write(
            target.join(OWNER_FILE),
            "{\"format\":\"another-app\",\"editionId\":\"coriolan\",\"volume\":1}",
        )
        .unwrap();
        assert_eq!(installed_work_id(&root, &edition), None);
        assert_eq!(installed_display_title(&target), None);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn staging_inspection_keeps_only_verified_bytes_and_finishes_complete_parts() {
        let dir = scratch("inspect");
        let a = b"alpha-bytes-first";
        let b = b"beta-bytes-second-longer";
        let c = b"gamma-bytes-third";
        let tracks = vec![
            small_track("a", a, "https://archive.org/download/i/a.mp3"),
            small_track("b", b, "https://archive.org/download/i/b.mp3"),
            small_track("c", c, "https://archive.org/download/i/c.mp3"),
        ];
        fs::write(dir.join("a.mp3"), b"wrong length but full?").unwrap();
        fs::write(dir.join("b.mp3.part"), &b[..7]).unwrap();
        fs::write(dir.join("c.mp3.part"), c).unwrap();
        fs::write(dir.join("c.mp3.part.extra"), b"not ours").unwrap();
        let (bytes, done) = inspect_staging(&dir, &tracks).unwrap();
        assert_eq!(bytes, 7 + c.len() as u64);
        assert_eq!(done, 1);
        assert!(dir.join("b.mp3.part").exists());
        assert!(dir.join("c.mp3").exists());
        assert!(!dir.join("c.mp3.part").exists());
        assert!(!dir.join("a.mp3").exists());
        // A full-length but wrong fragment is discarded rather than trusted.
        fs::write(dir.join("a.mp3.part"), b"totally wrong content").unwrap();
        let (bytes, done) = inspect_staging(&dir, &tracks).unwrap();
        assert_eq!(bytes, 7 + c.len() as u64);
        assert_eq!(done, 1);
        assert!(!dir.join("a.mp3.part").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn staging_accepts_a_new_track_verified_by_its_published_source_md5() {
        let dir = scratch("source-md5");
        let payload = b"muran-metadata-only-source-md5-regression";
        let mut track = small_track("md5", payload, "https://archive.org/download/i/md5.mp3");
        track.sha256.clear();
        track.source_md5 = "f9d631df579ab78e09dfdfeacb1434a9".into();
        let name = dir.join(&track.filename);
        fs::write(name.with_extension("mp3.part"), &payload[..15]).unwrap();
        let (bytes, done) = inspect_staging(&dir, std::slice::from_ref(&track)).unwrap();
        assert_eq!((bytes, done), (15, 0));
        fs::write(&name, payload).unwrap();
        let (bytes, done) = inspect_staging(&dir, std::slice::from_ref(&track)).unwrap();
        assert_eq!((bytes, done), (payload.len() as u64, 1));
        assert!(name.exists());
        fs::write(&name, b"muran-metadata-only-source-md5-regressioN").unwrap();
        let (bytes, done) = inspect_staging(&dir, std::slice::from_ref(&track)).unwrap();
        assert_eq!((bytes, done), (0, 0));
        assert!(!name.exists());
        let _ = fs::remove_dir_all(dir);
    }

    fn start_fixture_server(
        payload: Vec<u8>,
        cut_first_at: Option<usize>,
        ignore_range: bool,
    ) -> (
        String,
        Arc<AtomicBool>,
        Arc<AtomicUsize>,
        std::thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let ranges = Arc::new(AtomicUsize::new(0));
        let thread_stop = stop.clone();
        let thread_ranges = ranges.clone();
        let handle = std::thread::spawn(move || {
            let mut cut = cut_first_at;
            let payload = Arc::new(payload);
            while !thread_stop.load(Ordering::SeqCst) {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(3));
                        continue;
                    }
                    Err(_) => break,
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).is_err() {
                    continue;
                }
                let range_start: Option<usize> = loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break None;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        if let Some(start) = value
                            .trim()
                            .split('-')
                            .next()
                            .and_then(|v| v.parse::<usize>().ok())
                        {
                            break Some(start);
                        }
                    }
                };
                let use_range = range_start.is_some() && !ignore_range;
                if use_range {
                    thread_ranges.fetch_add(1, Ordering::SeqCst);
                }
                let start = if use_range {
                    range_start.unwrap().min(payload.len())
                } else {
                    0
                };
                let slice = &payload[start..];
                let reason = if use_range { "Partial Content" } else { "OK" };
                let range_header = if use_range {
                    format!(
                        "Content-Range: bytes {}-{}/{}\r\n",
                        start,
                        payload.len() - 1,
                        payload.len()
                    )
                } else {
                    String::new()
                };
                let headers = format!(
                    "HTTP/1.1 {} {}\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n{}Connection: close\r\n\r\n",
                    if use_range { 206 } else { 200 }, reason, slice.len(), range_header
                );
                stream.write_all(headers.as_bytes()).unwrap();
                if let Some(limit) = cut.take() {
                    let take = limit.min(slice.len());
                    stream.write_all(&slice[..take]).unwrap();
                    let _ = stream.flush();
                    drop(reader);
                    drop(stream);
                } else {
                    stream.write_all(slice).unwrap();
                    let _ = stream.flush();
                }
            }
        });
        (format!("http://{address}/track.mp3"), stop, ranges, handle)
    }

    fn stop_fixture_server(stop: Arc<AtomicBool>, handle: std::thread::JoinHandle<()>) {
        stop.store(true, Ordering::SeqCst);
        let _ = handle.join();
    }

    #[test]
    fn partial_transfer_survives_dropped_connection_and_resumes_with_range() {
        let payload: Vec<u8> = (0..262_144u32)
            .map(|i| ((i * 37 + i / 257 * 11) % 251) as u8)
            .collect();
        let total = payload.len() as u64;
        let (url, stop, ranges, handle) =
            start_fixture_server(payload.clone(), Some(91_337), false);
        let track = small_track("resumable", &payload, &url);
        let dir = scratch("resume");
        let part = dir.join("resumable.mp3.part");
        let client = http_client().unwrap();
        let cancel = AtomicBool::new(false);
        let mut received = 0i64;
        let first = receive_track(&client, &track, &part, &cancel, &mut |delta| {
            received += delta
        });
        assert!(
            matches!(first, Err(RunError::Failed(_))),
            "the cut must not look complete: {first:?}"
        );
        assert_eq!(received, 91_337);
        assert_eq!(fs::metadata(&part).unwrap().len(), 91_337);
        let second = receive_track(&client, &track, &part, &cancel, &mut |delta| {
            received += delta
        });
        assert!(second.is_ok(), "resume failed: {second:?}");
        assert_eq!(received, total as i64);
        assert_eq!(fs::read(&part).unwrap(), payload);
        assert_eq!(ranges.load(Ordering::SeqCst), 1);
        assert!(verify_sha256(&part, &track.sha256).unwrap());
        stop_fixture_server(stop, handle);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn server_ignoring_range_restarts_cleanly_instead_of_appending_wrong_bytes() {
        let payload: Vec<u8> = (0..96_000u32).map(|i| ((i * 19 + 7) % 251) as u8).collect();
        let (url, stop, _ranges, handle) = start_fixture_server(payload.clone(), None, true);
        let track = small_track("ignored-range", &payload, &url);
        let dir = scratch("range-ignored");
        let part = dir.join("ignored-range.mp3.part");
        fs::write(&part, &payload[..37_000]).unwrap();
        let client = http_client().unwrap();
        let cancel = AtomicBool::new(false);
        // The caller counted the inspected 37,000-byte prefix before asking
        // receive_track to continue. Its progress ledger must return to the
        // exact final byte count even when the server ignores Range.
        let mut deltas = Vec::new();
        let mut counted = 37_000i64;
        let result = receive_track(&client, &track, &part, &cancel, &mut |delta| {
            deltas.push(delta);
            counted += delta;
        });
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(fs::read(&part).unwrap(), payload);
        assert_eq!(
            deltas[0], -37_000,
            "the abandoned prefix is subtracted first"
        );
        assert_eq!(counted, payload.len() as i64);
        stop_fixture_server(stop, handle);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn cancellation_is_checked_before_network_or_disk_work() {
        let track = small_track("never", b"never", "http://127.0.0.1:9/never.mp3");
        let client = Client::builder().build().unwrap();
        let cancel = AtomicBool::new(true);
        let dir = scratch("cancel");
        let result = receive_track(
            &client,
            &track,
            &dir.join("never.mp3.part"),
            &cancel,
            &mut |_| {},
        );
        assert!(matches!(result, Err(RunError::Cancelled)));
        assert!(!dir.join("never.mp3.part").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn stop_during_a_blocked_read_is_cancelled_and_its_staged_fragment_can_be_cleaned() {
        let payload: Vec<u8> = (0..100_000u32)
            .map(|i| ((i * 31 + 5) % 251) as u8)
            .collect();
        let prefix_len = 32_768usize;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (sent, received_signal) = std::sync::mpsc::channel();
        let release = Arc::new(AtomicBool::new(false));
        let server_release = release.clone();
        let server_payload = payload.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = [0u8; 2048];
            let _ = stream.read(&mut request).unwrap();
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                server_payload.len()
            );
            stream.write_all(headers.as_bytes()).unwrap();
            stream.write_all(&server_payload[..prefix_len]).unwrap();
            stream.flush().unwrap();
            sent.send(()).unwrap();
            while !server_release.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let track = small_track(
            "interrupted by Stop",
            &payload,
            &format!("http://{address}/track.mp3"),
        );
        let root = scratch("cancel-blocked");
        let edition_id = "coriolan";
        let staging = root.join(STAGING_DIR).join(edition_id);
        fs::create_dir_all(&staging).unwrap();
        let part = staging.join("interrupted by Stop.mp3.part");
        let cancel = Arc::new(AtomicBool::new(false));
        let received = Arc::new(AtomicUsize::new(0));
        let worker_cancel = cancel.clone();
        let worker_received = received.clone();
        let worker_part = part.clone();
        let worker = std::thread::spawn(move || {
            // The production client waits 35 seconds for one blocked read; a
            // short read timeout makes the same error branch quick to exercise.
            let client = Client::builder()
                .timeout(Duration::from_millis(220))
                .build()
                .unwrap();
            let mut counted = 0i64;
            let result = receive_track(
                &client,
                &track,
                &worker_part,
                &worker_cancel,
                &mut |delta| {
                    counted += delta;
                    worker_received.fetch_add(delta as usize, Ordering::SeqCst);
                },
            );
            (result, counted)
        });
        received_signal
            .recv_timeout(Duration::from_secs(3))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while received.load(Ordering::SeqCst) < prefix_len && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(received.load(Ordering::SeqCst), prefix_len);
        // The client is now blocked waiting for more body bytes. Press Stop.
        cancel.store(true, Ordering::SeqCst);
        let (result, counted) = worker.join().unwrap();
        release.store(true, Ordering::SeqCst);
        server.join().unwrap();
        assert!(matches!(result, Err(RunError::Cancelled)), "{result:?}");
        assert_eq!(counted, prefix_len as i64);
        assert_eq!(fs::read(&part).unwrap(), payload[..prefix_len]);
        cleanup_staging(&root, edition_id).unwrap();
        assert!(!staging.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(windows)]
    #[test]
    fn windows_directory_junction_is_never_treated_as_plain_staging() {
        let root = scratch("junction");
        let target = root.join("outside-target");
        let edition_id = "coriolan";
        fs::create_dir_all(target.join(edition_id)).unwrap();
        let witness = target.join(edition_id).join("must-survive.txt");
        fs::write(&witness, b"do not follow").unwrap();
        let incoming = root.join(STAGING_DIR);
        let made = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&incoming)
            .arg(&target)
            .output()
            .unwrap();
        assert!(
            made.status.success(),
            "could not create junction: {}",
            String::from_utf8_lossy(&made.stderr)
        );
        let metadata = fs::symlink_metadata(&incoming).unwrap();
        assert!(
            !is_plain_dir(&metadata),
            "its reparse attribute must still reject it"
        );
        // On this Rust/Windows pair symlink_metadata already reports the
        // junction as a symlink. Keep the attribute check as defense in depth
        // and pin the no-follow behavior that all staging call sites use.
        assert!(metadata.file_type().is_symlink());
        assert!(fs::metadata(&incoming).unwrap().file_type().is_dir());
        assert!(ensure_plain_dir(&incoming).is_err());
        assert!(cleanup_staging(&root, edition_id).is_err());
        assert_eq!(fs::read(&witness).unwrap(), b"do not follow");
        fs::remove_dir(&incoming).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn source_md5_verifier_matches_published_vectors_and_rejects_a_changed_byte() {
        let dir = scratch("md5-vectors");
        let file = dir.join("payload.mp3");
        for (bytes, expected) in [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
        ] {
            fs::write(&file, bytes).unwrap();
            assert!(verify_md5(&file, expected).unwrap());
        }
        fs::write(&file, "abd").unwrap();
        assert!(!verify_md5(&file, "900150983cd24fb0d6963f7d28e17f72").unwrap());
        let _ = fs::remove_dir_all(dir);
    }
}
