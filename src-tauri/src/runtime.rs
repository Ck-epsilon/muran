use crate::audio::{AudioEngine, AudioParams, PROFILE_ASMR, PROFILE_ORIGINAL};
use crate::download::{self, TransferInspection, TransferPlan, TransferView, Transfers};
use crate::library;
use crate::model::{
    Annotation, Caption, LibraryView, PlaybackView, PreferencesView, SentenceLoopView,
    SentenceSettings, Snapshot, TrackView, WorkView,
};
use crate::moments;
use crate::prefs::{self, Persisted};
use crate::subtitles;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

struct Inner {
    data: Mutex<Data>,
    engine: AudioEngine,
    stopping: AtomicBool,
    transfers: Transfers,
}

#[derive(Clone)]
pub struct Runtime {
    inner: Arc<Inner>,
}

struct Data {
    directory: PathBuf,
    prefs: Persisted,
    works: Vec<WorkView>,
    work_index: usize,
    track_index: usize,
    playing: bool,
    position_ms: f64,
    duration_ms: f64,
    error: Option<String>,
    window_mode: WindowMode,
    breath_rest: f32,
    last_save: Instant,
    /// When the playback loop last accounted for listening time. A sleeping
    /// computer must not turn its suspended hours into listening time.
    last_listen_tick: Option<Instant>,
    sentence_loop: Option<LoopState>,
    storage_warning: Option<String>,
    storage_blocked: bool,
    /// Monotonic token for folder changes. A scan started before a newer
    /// folder choice must never commit over that newer choice.
    root_epoch: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowMode {
    Main,
    Floating,
    Sill,
    Tray,
}

impl WindowMode {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "main" => Some(Self::Main),
            "floating" => Some(Self::Floating),
            "sill" => Some(Self::Sill),
            "tray" => Some(Self::Tray),
            _ => None,
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Floating => "floating",
            Self::Sill => "sill",
            Self::Tray => "tray",
        }
    }
}

/// Live session state for "一句之间". Only one pass is scheduled at a time;
/// the subtitle itself is read freshly from the track on every tick, so
/// nudging its offset moves both boundaries of an already active loop.
struct LoopState {
    cue_index: usize,
    pass: u32,
    waiting_until: Option<Instant>,
}

static NOTE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
static DELETE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn tone_name(profile: u8) -> &'static str {
    if profile == PROFILE_ORIGINAL {
        "original"
    } else {
        "tuned"
    }
}

fn tone_profile(tone: &str) -> u8 {
    if tone == "original" {
        PROFILE_ORIGINAL
    } else {
        PROFILE_ASMR
    }
}

fn current_track(data: &Data) -> Option<&TrackView> {
    data.works
        .get(data.work_index)
        .and_then(|w| w.tracks.get(data.track_index))
}

fn caption_for(data: &Data) -> Option<Caption> {
    let track = current_track(data)?;
    if let Some(state) = data.sentence_loop.as_ref() {
        if let Some(cue) = track.cues.get(state.cue_index) {
            return Some(Caption {
                lines: cue.lines.clone(),
                start_ms: cue.start.max(0.0) as u64,
                end_ms: cue.end.max(cue.start + 1.0) as u64,
            });
        }
    }
    let cue = subtitles::active_cue(&track.cues, data.position_ms, track.offset_ms)?;
    Some(Caption {
        lines: cue.lines,
        start_ms: cue.start.max(0.0) as u64,
        end_ms: cue.end.max(cue.start + 1.0) as u64,
    })
}

fn sentence_loop_view(data: &Data) -> SentenceLoopView {
    let Some(state) = data.sentence_loop.as_ref() else {
        return SentenceLoopView::default();
    };
    let now = Instant::now();
    SentenceLoopView {
        active: true,
        cue_index: Some(state.cue_index),
        pass: state.pass,
        repeats: data.prefs.sentence_repeats,
        waiting: state.waiting_until.is_some(),
        waiting_ms: state
            .waiting_until
            .map(|until| until.saturating_duration_since(now).as_millis() as u64)
            .unwrap_or(0),
    }
}

fn playback_view(data: &Data, params: &AudioParams, audio_recovering: bool) -> PlaybackView {
    let work = data.works.get(data.work_index);
    let track = current_track(data);
    let phase = if data.works.is_empty() {
        "empty"
    } else if data.error.is_some() {
        "error"
    } else if data.playing {
        "playing"
    } else {
        "paused"
    };
    PlaybackView {
        phase: phase.into(),
        work_id: work.map(|w| w.id.clone()),
        track_id: track.map(|t| t.id.clone()),
        title: track.map(|t| t.title.clone()).unwrap_or_default(),
        playing: data.playing,
        position_ms: data.position_ms.max(0.0).round() as u64,
        duration_ms: data.duration_ms.max(0.0).round() as u64,
        volume: params.volume(),
        muted: params.muted(),
        tone: tone_name(params.profile()).into(),
        breath: if data.playing && !sentence_loop_view(data).waiting {
            params.breath()
        } else {
            data.breath_rest
        },
        caption: if data.error.is_none() {
            caption_for(data)
        } else {
            None
        },
        error: data.error.clone(),
        audio_recovering: data.playing && audio_recovering,
        storage_warning: data.storage_warning.clone(),
        floating: data.window_mode == WindowMode::Floating,
        window_mode: data.window_mode.as_str().into(),
        sentence_loop: sentence_loop_view(data),
    }
}

fn preferences_view(prefs: &Persisted) -> PreferencesView {
    PreferencesView {
        glow_enabled: prefs.glow_enabled,
        glow_intensity: prefs.glow_intensity,
        relief_enabled: prefs.relief_enabled,
        relief_depth: prefs.relief_depth,
        auto_organize: prefs.auto_organize,
        sentence: SentenceSettings {
            before_ms: prefs.sentence_before_ms,
            after_ms: prefs.sentence_after_ms,
            pause_ms: prefs.sentence_pause_ms,
            repeats: prefs.sentence_repeats,
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SentenceWindow {
    start_ms: f64,
    end_ms: f64,
}

/// Both edges are recalculated from the track's subtitle and current offset.
/// The forward buffer is capped slightly before the file's end so the loop
/// scheduler always sees its boundary before the decoder reports exhaustion.
fn sentence_window(
    track: &TrackView,
    cue_index: usize,
    prefs: &Persisted,
    duration_ms: f64,
) -> Option<SentenceWindow> {
    let cue = track.cues.get(cue_index)?;
    let offset = if track.offset_ms.is_finite() {
        track.offset_ms
    } else {
        0.0
    };
    let duration = duration_ms.max(0.0);
    let maximum_start = (duration - 1_200.0).max(0.0);
    let start = (cue.start + offset - prefs.sentence_before_ms as f64).clamp(0.0, maximum_start);
    let safe_end = (duration - 180.0).max(start + 1.0);
    let raw_end = cue.end + offset + prefs.sentence_after_ms as f64;
    let end = raw_end.clamp(start + 1.0, safe_end.max(start + 1.0));
    Some(SentenceWindow {
        start_ms: start,
        end_ms: end,
    })
}

fn rescanned_loop_is_valid(
    state: Option<&LoopState>,
    track: &TrackView,
    prefs: &Persisted,
    duration_ms: f64,
) -> bool {
    state.is_none_or(|state| sentence_window(track, state.cue_index, prefs, duration_ms).is_some())
}

fn append_storage_warning(data: &mut Data, warning: &str) {
    match data.storage_warning.as_mut() {
        Some(existing) => {
            existing.push(' ');
            existing.push_str(warning);
        }
        None => data.storage_warning = Some(warning.to_string()),
    }
}

impl Runtime {
    pub fn new(app_data: Option<PathBuf>) -> Self {
        let directory = prefs::data_directory(app_data);
        let state_path = directory.join("state.json");
        let mut storage_warning = None;
        let mut storage_blocked = false;
        let mut prefs = if state_path.exists() {
            match Persisted::read_checked(&state_path) {
                Ok(existing) => existing,
                Err(reason) => {
                    match prefs::quarantine_unreadable(&state_path) {
                        Ok(saved) => {
                            let name = saved
                                .file_name()
                                .map(|value| value.to_string_lossy().to_string())
                                .unwrap_or_else(|| "state.unreadable.json".into());
                            eprintln!("[muran] unreadable settings preserved as {name}: {reason}");
                            storage_warning = Some(format!(
                                "上次的设置没能读懂（{reason}）。原文件已保留为「{name}」，本次先用默认设置。"
                            ));
                        }
                        Err(error) => {
                            storage_blocked = true;
                            storage_warning = Some(format!(
                                "上次的设置没能读懂，也没能安全移开（{error}）。为免覆盖它，本次不会写入设置；请检查数据目录权限。"
                            ));
                        }
                    }
                    Persisted::default()
                }
            }
        } else {
            let legacy = std::env::var("MURAN_LEGACY_STATE")
                .ok()
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::current_exe()
                        .ok()
                        .and_then(|p| p.parent().map(|d| d.join("播放器设置.txt")))
                });
            legacy
                .and_then(|p| prefs::import_legacy(&p))
                .map(|(p, _)| p)
                .unwrap_or_default()
        };
        if let Ok(explicit) = std::env::var("MURAN_ROOT") {
            if !explicit.trim().is_empty() {
                prefs.root = Some(explicit);
            }
        }
        let engine = AudioEngine::new(prefs.volume, prefs.muted, false);
        engine.params().set_profile(tone_profile(&prefs.tone));
        let transfers = Transfers::new();
        let data = Data {
            directory: directory.clone(),
            prefs,
            works: Vec::new(),
            work_index: 0,
            track_index: 0,
            playing: false,
            position_ms: 0.0,
            duration_ms: 0.0,
            error: None,
            window_mode: WindowMode::Main,
            breath_rest: 0.0,
            last_save: Instant::now(),
            last_listen_tick: Some(Instant::now()),
            sentence_loop: None,
            storage_warning,
            storage_blocked,
            root_epoch: 0,
        };
        let runtime = Self {
            inner: Arc::new(Inner {
                data: Mutex::new(data),
                engine,
                stopping: AtomicBool::new(false),
                transfers: transfers.clone(),
            }),
        };
        let root = runtime.lock().prefs.root.clone().map(PathBuf::from);
        if let Some(root) = root {
            let resume = runtime.lock().prefs.clone();
            let _ = runtime.open_root(
                &root,
                Some((resume.work_id, resume.track_id, resume.position_ms)),
            );
            // A previous process may have left received bytes behind. Their
            // manifests live beside those bytes; recovery only ever pauses
            // them for a one-click resume.
            let recovered = runtime
                .lock()
                .prefs
                .root
                .clone()
                .map(PathBuf::from)
                .unwrap_or(root);
            let cleanup_warnings = runtime.inner.transfers.recover(&recovered);
            if !cleanup_warnings.is_empty() {
                let mut data = runtime.lock();
                for warning in cleanup_warnings {
                    append_storage_warning(&mut data, &warning);
                }
            }
        }
        runtime
    }

    fn lock(&self) -> MutexGuard<'_, Data> {
        self.inner
            .data
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn is_stopping(&self) -> bool {
        self.inner.stopping.load(Ordering::Relaxed)
    }

    fn save(&self, data: &mut Data) {
        if !data.works.is_empty() {
            data.prefs.work_id = data.works.get(data.work_index).map(|w| w.id.clone());
            data.prefs.track_id = current_track(data).map(|t| t.id.clone());
            data.prefs.position_ms = data.position_ms.max(0.0);
        } else if data.error.is_none() {
            // An explicitly empty, successfully scanned folder is not a
            // temporary unavailability; only then is there nothing to resume.
            data.prefs.work_id = None;
            data.prefs.track_id = None;
            data.prefs.position_ms = 0.0;
        }
        data.last_save = Instant::now();
        if data.storage_blocked {
            // Keep the original warning; never touch a state file we could
            // neither read nor move aside.
        } else if let Err(error) = data.prefs.write(&data.directory) {
            eprintln!("[muran] settings save failed: {error}");
            data.storage_warning = Some(format!(
                "{error}。当前听到的声音不受影响，但这次更改可能无法在重启后保留；请检查磁盘空间或数据目录权限。"
            ));
        }
        self.inner.engine.params().set_volume(data.prefs.volume);
        self.inner.engine.params().set_muted(data.prefs.muted);
        self.inner
            .engine
            .params()
            .set_profile(tone_profile(&data.prefs.tone));
    }

    /// Convert wall-clock intervals into listening time only while the engine
    /// is actually advancing. Paused, buffering-like loop rests and error
    /// states contribute nothing. The upper bound prevents a suspended
    /// computer from crediting hours in a single tick.
    fn flush_listening(&self, data: &mut Data) {
        let now = Instant::now();
        let last = data.last_listen_tick.replace(now);
        let Some(last) = last else {
            return;
        };
        if !data.playing || !self.inner.engine.is_playing() || data.works.is_empty() {
            return;
        }
        let elapsed = now.saturating_duration_since(last);
        let milliseconds = (elapsed.as_secs_f64() * 1000.0).round().clamp(0.0, 500.0) as u64;
        if milliseconds == 0 {
            return;
        }
        let position = self.inner.engine.position_ms().max(0.0);
        let position = if position.is_finite() {
            position.min(data.duration_ms.max(0.0))
        } else {
            data.position_ms.max(0.0)
        };
        let Some(work) = data.works.get(data.work_index) else {
            return;
        };
        let Some(track) = work.tracks.get(data.track_index) else {
            return;
        };
        let day = moments::current_local_day();
        moments::record_listening(&mut data.prefs, work, track, &day, milliseconds, position);
    }

    fn mark_played(data: &mut Data) {
        let Some(track) = current_track(data) else {
            return;
        };
        let id = track.id.clone();
        data.prefs.played.insert(id);
        if let Some(track) = data
            .works
            .get_mut(data.work_index)
            .and_then(|work| work.tracks.get_mut(data.track_index))
        {
            track.played = true;
        }
    }

    /// Recompute the current sentence from fresh cue/offset values and start
    /// that pass again. Used both for an offset change and for a changed
    /// pre/post buffer while a loop is already running.
    fn reanchor_sentence_loop(&self, data: &mut Data) {
        let Some(state) = data.sentence_loop.take() else {
            return;
        };
        let Some(window) = current_track(data).and_then(|track| {
            sentence_window(track, state.cue_index, &data.prefs, data.duration_ms)
        }) else {
            return;
        };
        if let Err(message) = self.inner.engine.seek(window.start_ms) {
            let _ = self.inner.engine.pause();
            data.playing = false;
            data.error = Some(message);
            return;
        }
        data.position_ms = window.start_ms;
        data.sentence_loop = Some(LoopState {
            cue_index: state.cue_index,
            pass: state.pass,
            waiting_until: None,
        });
        if data.playing {
            match self.inner.engine.play() {
                Ok(()) => data.last_listen_tick = Some(Instant::now()),
                Err(message) => {
                    data.playing = false;
                    data.error = Some(message);
                    data.sentence_loop = None;
                }
            }
        }
    }

    fn open_root(
        &self,
        root: &Path,
        restore: Option<(Option<String>, Option<String>, f64)>,
    ) -> Result<(), String> {
        let new_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let display_root = library::display_path(&new_root);
        let resuming_saved_root = restore.is_some();
        let (mut scan_prefs, binding_cache, epoch, old_ids) = {
            let mut data = self.lock();
            self.flush_listening(&mut data);
            data.root_epoch = data.root_epoch.wrapping_add(1);
            let epoch = data.root_epoch;
            let ids = restore.or_else(|| {
                Some((
                    data.prefs.work_id.clone(),
                    data.prefs.track_id.clone(),
                    data.prefs.position_ms,
                ))
            });
            (
                data.prefs.clone(),
                data.directory.join("字幕绑定"),
                epoch,
                ids,
            )
        };
        // Reading a large or remote collection can take seconds. Keep the
        // playback lock free while doing it; ticks and keyboard controls stay
        // live. Only the short commit below holds the lock.
        for _ in 0..4 {
            let scanned = library::scan(&new_root, &scan_prefs, &binding_cache);
            let mut data = self.lock();
            if data.root_epoch != epoch {
                // A newer folder choice superseded this scan.
                return Ok(());
            }
            if scan_prefs_changed(&scan_prefs, &data.prefs) {
                // The subtitle or artwork selection changed during the scan.
                // Read again with the newer preferences instead of reverting it.
                scan_prefs = data.prefs.clone();
                drop(data);
                continue;
            }
            match scanned {
                Ok(mut library) => {
                    merge_live_track_state(&mut library.works, &data.prefs);
                    data.prefs.root = Some(library.root.clone());
                    data.works = library.works;
                    data.error = None;
                    let ids = old_ids.unwrap_or((None, None, 0.0));
                    let matched_work = ids
                        .0
                        .as_ref()
                        .and_then(|id| data.works.iter().position(|w| &w.id == id));
                    let matched_track = matched_work.and_then(|wi| {
                        ids.1.as_ref().and_then(|id| {
                            current_work_tracks(&data.works, wi)
                                .iter()
                                .position(|t| &t.id == id)
                                .map(|ti| (wi, ti))
                        })
                    });
                    let (wi, ti) = matched_track.unwrap_or((matched_work.unwrap_or(0), 0));
                    data.work_index = wi;
                    data.track_index = ti;
                    data.window_mode = WindowMode::Main;
                    // A position belongs to the track it was recorded for. Never
                    // apply it to an unrelated first track after changing folders.
                    let start = if matched_track.is_some() {
                        ids.2.max(0.0)
                    } else {
                        0.0
                    };
                    self.load_track_locked(&mut data, wi, ti, true, start);
                    self.save(&mut data);
                    return Ok(());
                }
                Err(message) => {
                    // Deleting the last work can leave a readable, intentionally
                    // empty root saved in settings. On a later launch that is
                    // an empty library, not a folder failure. An explicit
                    // rescan or choosing an empty folder still reports why it
                    // has nothing to play.
                    let calmly_empty = resuming_saved_root
                        && data.works.is_empty()
                        && message == library::NO_AUDIO_MESSAGE
                        && new_root.is_dir();
                    // A failed folder change must not erase a library that is still playable.
                    // On a cold start there is nothing loaded, but the resume ids
                    // and position stay in prefs for when a removable/network
                    // drive comes back.
                    if data.works.is_empty() {
                        self.inner.engine.stop();
                        data.work_index = 0;
                        data.track_index = 0;
                        data.playing = false;
                        data.position_ms = 0.0;
                        data.duration_ms = 0.0;
                        data.prefs.root = Some(display_root);
                        data.error = if calmly_empty {
                            None
                        } else {
                            Some(message.clone())
                        };
                        self.save(&mut data);
                    }
                    if data.works.is_empty() && !calmly_empty {
                        data.error = Some(message.clone());
                    }
                    return if calmly_empty { Ok(()) } else { Err(message) };
                }
            }
        }
        Err("馆藏在读取时发生了变化，请再扫描一次。".into())
    }

    fn load_track_locked(
        &self,
        data: &mut Data,
        work_index: usize,
        track_index: usize,
        autoplay: bool,
        start_ms: f64,
    ) {
        let Some(track) = data
            .works
            .get(work_index)
            .and_then(|w| w.tracks.get(track_index))
            .cloned()
        else {
            data.error = Some("没有找到这一首".into());
            data.playing = false;
            return;
        };
        let work_id = data.works[work_index].id.clone();
        self.flush_listening(data);
        data.work_index = work_index;
        data.track_index = track_index;
        data.sentence_loop = None;
        data.playing = false;
        data.last_listen_tick = Some(Instant::now());
        data.position_ms = 0.0;
        data.duration_ms = 0.0;
        data.breath_rest = 0.0;
        data.error = None;
        data.prefs.work_id = Some(work_id);
        data.prefs.track_id = Some(track.id.clone());
        data.prefs.position_ms = start_ms.max(0.0);
        match self.inner.engine.open(Path::new(&track.audio_path)) {
            Ok(duration) => {
                data.duration_ms = duration;
                let maximum_start = if duration > 0.0 {
                    (duration - 1200.0).max(0.0)
                } else {
                    0.0
                };
                let start = start_ms.clamp(0.0, maximum_start);
                if start > 1.0 {
                    if let Err(message) = self.inner.engine.seek(start) {
                        let _ = self.inner.engine.pause();
                        data.error = Some(message);
                        self.save(data);
                        return;
                    }
                }
                data.position_ms = start;
                if autoplay {
                    match self.inner.engine.play() {
                        Ok(()) => {
                            data.playing = true;
                            data.last_listen_tick = Some(Instant::now());
                            data.prefs.played.insert(track.id.clone());
                            if let Some(t) = data
                                .works
                                .get_mut(work_index)
                                .and_then(|w| w.tracks.get_mut(track_index))
                            {
                                t.played = true;
                            }
                        }
                        Err(message) => data.error = Some(message),
                    }
                } else {
                    self.inner.engine.pause();
                }
            }
            Err(message) => {
                data.error = Some(message);
            }
        }
        self.save(data);
    }

    pub fn snapshot(&self) -> Snapshot {
        let data = self.lock();
        let params = self.inner.engine.params();
        let audio_recovering = self.inner.engine.is_recovering();
        Snapshot {
            playback: playback_view(&data, &params, audio_recovering),
            library: if data.works.is_empty() {
                None
            } else {
                Some(LibraryView {
                    root: data.prefs.root.clone().unwrap_or_default(),
                    works: data.works.clone(),
                })
            },
            root: data.prefs.root.clone(),
            notes: data.prefs.notes.clone(),
            journal: data.prefs.journal.clone(),
            preferences: preferences_view(&data.prefs),
        }
    }

    pub fn emit(&self, app: &AppHandle) -> PlaybackView {
        let view = {
            let data = self.lock();
            playback_view(
                &data,
                &self.inner.engine.params(),
                self.inner.engine.is_recovering(),
            )
        };
        let _ = app.emit("playback", &view);
        view
    }

    fn transfer_root(&self) -> Result<PathBuf, String> {
        let root = self
            .lock()
            .prefs
            .root
            .clone()
            .map(PathBuf::from)
            .ok_or_else(|| "先选一个有音频的聆听文件夹，再把作品拖进来。".to_string())?;
        if !root.is_dir() {
            return Err("聆听文件夹现在打不开，先把收件台留在这里，重新选择文件夹后再试。".into());
        }
        Ok(root)
    }

    pub fn inspect_transfer(&self, input: &str) -> Result<TransferInspection, String> {
        let root = self.transfer_root()?;
        download::inspect_work(&root, input)
    }

    pub fn plan_transfer(&self, input: &str, option_id: &str) -> Result<TransferPlan, String> {
        let (root, auto_organize) =
            {
                let data = self.lock();
                (
                    data.prefs.root.clone().map(PathBuf::from).ok_or_else(|| {
                        "先选一个有音频的聆听文件夹，再把作品拖进来。".to_string()
                    })?,
                    data.prefs.auto_organize,
                )
            };
        if !root.is_dir() {
            return Err("聆听文件夹现在打不开，先把收件台留在这里，重新选择文件夹后再试。".into());
        }
        download::plan_work(&root, input, option_id, auto_organize)
    }

    pub fn begin_transfer(
        &self,
        app: &AppHandle,
        plan: TransferPlan,
    ) -> Result<TransferView, String> {
        let root = self.transfer_root()?;
        self.inner
            .transfers
            .start(&root, plan, Some(self.transfer_completion(app)))
    }

    /// A promotion changes the library, so refresh it and tell the main view.
    /// The worker gets a fresh callback for each run: a paused or failed task
    /// later continues on a new worker, and a task restored at launch had no
    /// worker at all until the person pressed "接着收".
    fn transfer_completion(&self, app: &AppHandle) -> Box<dyn FnOnce() + Send> {
        let runtime = self.clone();
        let handle = app.clone();
        Box::new(move || match runtime.rescan() {
            Ok(snapshot) => {
                if let Err(error) = handle.emit("library-changed", snapshot) {
                    eprintln!("failed to announce received library work: {error}");
                }
            }
            Err(error) => eprintln!("failed to refresh library after receive: {error}"),
        })
    }

    pub fn transfers(&self) -> Vec<TransferView> {
        self.inner.transfers.views()
    }

    pub fn pause_transfer(&self, id: &str) -> Result<(), String> {
        self.inner.transfers.pause(id)
    }

    pub fn resume_transfer(&self, app: &AppHandle, id: &str) -> Result<(), String> {
        self.inner
            .transfers
            .resume(id, Some(self.transfer_completion(app)))
    }

    pub fn cancel_transfer(&self, id: &str) -> Result<(), String> {
        self.inner.transfers.cancel(id)
    }

    /// The one library folder into which a chosen Open Scores album can be
    /// installed. Choosing a folder is generic; no ASMR transfer is required.
    pub(crate) fn clone_handle(&self) -> Runtime {
        self.clone()
    }

    pub fn classical_root(&self) -> Result<PathBuf, String> {
        let root = self
            .lock()
            .prefs
            .root
            .clone()
            .map(PathBuf::from)
            .ok_or_else(|| "先选一个地方安放音乐，再把这张唱片请进来。".to_string())?;
        if !root.is_dir() {
            return Err("聆听文件夹现在打不开。重新选择一个地方安放音乐，再回来收下唱片。".into());
        }
        std::fs::canonicalize(&root).map_err(|error| format!("聆听文件夹现在打不开：{error}"))
    }

    pub fn dismiss_transfer(&self, id: &str) -> Result<(), String> {
        self.inner.transfers.dismiss(id)
    }

    pub fn choose_folder(&self) -> Result<Snapshot, String> {
        if !self.transfers().is_empty() {
            return Err(
                "收件台还有记录。先等收件入馆，或在收件台取消、清理并用「知道了」关闭卡片，再更换聆听文件夹。"
                    .into(),
            );
        }
        let Some(folder) = rfd::FileDialog::new()
            .set_title("选择聆听收藏")
            .pick_folder()
        else {
            return Ok(self.snapshot());
        };
        self.open_root(&folder, Some((None, None, 0.0)))?;
        Ok(self.snapshot())
    }

    pub fn rescan(&self) -> Result<Snapshot, String> {
        let (root, mut scan_prefs, binding_cache, epoch) = {
            let mut data = self.lock();
            self.flush_listening(&mut data);
            let Some(root) = data.prefs.root.clone().map(PathBuf::from) else {
                return Ok(self.snapshot_from(&data));
            };
            if data.works.is_empty() && data.error.is_some() {
                // The previous start could not reach its media. Try the saved
                // resume identity again rather than treating the empty view
                // as a selection with nothing to restore.
                let resume = (
                    data.prefs.work_id.clone(),
                    data.prefs.track_id.clone(),
                    data.prefs.position_ms,
                );
                drop(data);
                self.open_root(&root, Some(resume))?;
                return Ok(self.snapshot());
            }
            (
                root,
                data.prefs.clone(),
                data.directory.join("字幕绑定"),
                data.root_epoch,
            )
        };
        for _ in 0..4 {
            let scanned = library::scan(&root, &scan_prefs, &binding_cache);
            let mut data = self.lock();
            if data.root_epoch != epoch {
                return Ok(self.snapshot_from(&data));
            }
            if scan_prefs_changed(&scan_prefs, &data.prefs) {
                scan_prefs = data.prefs.clone();
                drop(data);
                continue;
            }
            match scanned {
                Ok(mut library) => {
                    let current_work = data.works.get(data.work_index).map(|w| w.id.clone());
                    let current_track = current_track(&data).map(|t| t.id.clone());
                    let was_playing = data.playing;
                    let had_error = data.error.is_some();
                    let position = data.position_ms;
                    let same = current_work.is_some()
                        && current_track.is_some()
                        && library.works.iter().any(|w| {
                            Some(&w.id) == current_work.as_ref()
                                && w.tracks
                                    .iter()
                                    .any(|t| Some(&t.id) == current_track.as_ref())
                        });
                    if had_error && !same {
                        // F5 is still the recovery action for the same broken
                        // track. Its file has not returned yet: keep that selection
                        // and its error visible instead of quietly starting another
                        // work. Choosing another track explicitly remains possible.
                        return Ok(self.snapshot_from(&data));
                    }
                    merge_live_track_state(&mut library.works, &data.prefs);
                    data.prefs.root = Some(library.root.clone());
                    data.works = library.works;
                    if same {
                        data.work_index = current_work
                            .as_ref()
                            .and_then(|id| data.works.iter().position(|w| &w.id == id))
                            .unwrap_or(0);
                        data.track_index = current_track
                            .as_ref()
                            .and_then(|id| {
                                current_work_tracks(&data.works, data.work_index)
                                    .iter()
                                    .position(|t| &t.id == id)
                            })
                            .unwrap_or(0);
                        if had_error {
                            data.sentence_loop = None;
                            // F5 after fixing a missing or damaged file is a recovery action:
                            // reopen the same selection and try again instead of merely hiding the error.
                            let (wi, ti) = (data.work_index, data.track_index);
                            self.load_track_locked(&mut data, wi, ti, true, position);
                            self.save(&mut data);
                            return Ok(self.snapshot_from(&data));
                        }
                        data.error = None;
                        data.position_ms = position;
                        // Apply fresh cues and offsets without interrupting sound.
                        if let Some(track) = data
                            .works
                            .get(data.work_index)
                            .and_then(|w| w.tracks.get(data.track_index))
                        {
                            data.prefs.track_id = Some(track.id.clone());
                        }
                        // A rescan refreshes metadata in place. If the engine
                        // still owns this track, preserve a live sentence loop
                        // and a scheduled rest instead of turning either into
                        // an ordinary pause.
                        data.playing = was_playing;
                        let loop_is_valid = data.sentence_loop.is_none()
                            || current_work_tracks(&data.works, data.work_index)
                                .get(data.track_index)
                                .is_some_and(|track| {
                                    rescanned_loop_is_valid(
                                        data.sentence_loop.as_ref(),
                                        track,
                                        &data.prefs,
                                        data.duration_ms,
                                    )
                                });
                        if !loop_is_valid {
                            // This subtitle disappeared or its cue list changed
                            // during the scan. End the stale loop, and revive
                            // ordinary playback if it was resting in the engine.
                            data.sentence_loop = None;
                            if was_playing
                                && !self.inner.engine.is_playing()
                                && !self.inner.engine.ended()
                            {
                                if let Err(message) = self.inner.engine.play() {
                                    data.playing = false;
                                    data.error = Some(message);
                                }
                            }
                        }
                    } else {
                        data.sentence_loop = None;
                        data.error = None;
                        let (wi, ti) = (0, 0);
                        self.load_track_locked(&mut data, wi, ti, true, 0.0);
                    }
                    self.save(&mut data);
                    return Ok(self.snapshot_from(&data));
                }
                Err(message) => {
                    // A failed rescan must leave the current sound and selection alone.
                    return Err(message);
                }
            }
        }
        Err("馆藏在读取时发生了变化，请再扫描一次。".into())
    }

    pub fn select_work(&self, id: &str) -> Result<(), String> {
        let mut data = self.lock();
        let Some(index) = data.works.iter().position(|w| w.id == id) else {
            return Err("这部作品已经不在馆藏里".into());
        };
        if index == data.work_index && data.error.is_none() {
            return Ok(());
        }
        let autoplay = data.playing || data.error.is_some();
        self.load_track_locked(&mut data, index, 0, autoplay, 0.0);
        self.save(&mut data);
        Ok(())
    }

    pub fn select_track(&self, id: &str) -> Result<(), String> {
        let mut data = self.lock();
        let Some(index) = current_work_tracks(&data.works, data.work_index)
            .iter()
            .position(|t| t.id == id)
        else {
            return Err("这一首已经不在当前作品里".into());
        };
        if index == data.track_index && data.error.is_none() {
            return self.toggle_play_locked(&mut data);
        }
        let autoplay = data.playing || data.error.is_some();
        let wi = data.work_index;
        self.load_track_locked(&mut data, wi, index, autoplay, 0.0);
        self.save(&mut data);
        Ok(())
    }

    pub fn step(&self, delta: i32) -> Result<(), String> {
        let mut data = self.lock();
        let Some(work) = data.works.get(data.work_index) else {
            return Ok(());
        };
        if work.tracks.is_empty() {
            return Ok(());
        }
        let count = work.tracks.len() as i32;
        let next = ((data.track_index as i32 + delta) % count + count) % count;
        let autoplay = data.playing || data.error.is_some();
        let wi = data.work_index;
        self.load_track_locked(&mut data, wi, next as usize, autoplay, 0.0);
        self.save(&mut data);
        Ok(())
    }

    fn toggle_play_locked(&self, data: &mut Data) -> Result<(), String> {
        if data.works.is_empty() {
            return Ok(());
        }
        if data.error.is_some() {
            self.load_track_locked(data, data.work_index, data.track_index, true, 0.0);
        } else if data.playing {
            data.position_ms = self.inner.engine.position_ms();
            let breath_before_pause = self.inner.engine.params().breath();
            self.flush_listening(data);
            self.inner.engine.pause();
            if breath_before_pause.is_finite() {
                data.breath_rest = breath_before_pause.clamp(0.0, 1.0);
            }
            data.playing = false;
        } else {
            let resting = data
                .sentence_loop
                .as_ref()
                .and_then(|state| state.waiting_until)
                .map(|until| until > Instant::now())
                .unwrap_or(false);
            if resting {
                // The UI still calls this "playing" (the person did not
                // pause); only the scheduled short rest keeps the engine
                // silent until its deadline.
                data.playing = true;
                data.last_listen_tick = Some(Instant::now());
                self.save(data);
                return Ok(());
            }
            match self.inner.engine.play() {
                Ok(()) => {
                    data.playing = true;
                    data.last_listen_tick = Some(Instant::now());
                    if let Some(track) = current_track(data) {
                        let id = track.id.clone();
                        data.prefs.played.insert(id);
                    }
                    if let Some(track) = data
                        .works
                        .get_mut(data.work_index)
                        .and_then(|w| w.tracks.get_mut(data.track_index))
                    {
                        track.played = true;
                    }
                }
                Err(message) => {
                    data.error = Some(message);
                    data.playing = false;
                }
            }
        }
        self.save(data);
        Ok(())
    }

    pub fn toggle_play(&self) -> Result<(), String> {
        let mut data = self.lock();
        self.toggle_play_locked(&mut data)
    }

    pub fn seek(&self, position_ms: f64) -> Result<(), String> {
        if !position_ms.is_finite() {
            return Ok(());
        }
        let mut data = self.lock();
        if data.duration_ms <= 0.0 {
            return Ok(());
        }
        self.flush_listening(&mut data);
        data.sentence_loop = None;
        let target = position_ms.clamp(0.0, (data.duration_ms - 60.0).max(0.0));
        if let Err(message) = self.inner.engine.seek(target) {
            let _ = self.inner.engine.pause();
            data.playing = false;
            data.error = Some(message.clone());
            self.save(&mut data);
            return Err(message);
        }
        data.position_ms = target;
        self.save(&mut data);
        Ok(())
    }

    pub fn set_volume(&self, value: f32) {
        if !value.is_finite() {
            return;
        }
        let mut data = self.lock();
        data.prefs.volume = value.clamp(0.0, 1.0);
        if data.prefs.volume > 0.0 && data.prefs.muted {
            data.prefs.muted = false;
            self.inner.engine.params().set_muted(false);
        }
        self.inner.engine.params().set_volume(data.prefs.volume);
        self.save(&mut data);
    }

    pub fn toggle_mute(&self) {
        let mut data = self.lock();
        data.prefs.muted = !data.prefs.muted;
        self.inner.engine.params().set_muted(data.prefs.muted);
        self.save(&mut data);
    }

    pub fn set_tone(&self, tone: &str) -> Result<(), String> {
        let tone = match tone {
            "original" => "original",
            "tuned" | "asmr" => "tuned",
            _ => return Err("没有这个声音风格".into()),
        };
        let mut data = self.lock();
        data.prefs.tone = tone.into();
        self.inner.engine.params().set_profile(tone_profile(tone));
        self.save(&mut data);
        Ok(())
    }

    pub fn select_art(&self, work_id: &str, artwork: &str) -> Result<Snapshot, String> {
        let mut data = self.lock();
        let Some(work) = data.works.iter_mut().find(|w| w.id == work_id) else {
            return Err("这部作品已经不在馆藏里".into());
        };
        let Some(chosen) = work
            .artworks
            .iter()
            .find(|p| p.eq_ignore_ascii_case(artwork))
            .cloned()
        else {
            return Err("这张插画已经不在作品目录里".into());
        };
        work.selected_art = Some(chosen.clone());
        if let Some(relative) = library::artwork_relative(work, Path::new(&chosen)) {
            data.prefs.artworks.insert(work_id.to_string(), relative);
        }
        self.save(&mut data);
        Ok(self.snapshot_from(&data))
    }

    fn snapshot_from(&self, data: &Data) -> Snapshot {
        Snapshot {
            playback: {
                let mut view = playback_view(
                    data,
                    &self.inner.engine.params(),
                    self.inner.engine.is_recovering(),
                );
                if data.playing && !data.works.is_empty() {
                    view.position_ms = self.inner.engine.position_ms().max(0.0).round() as u64;
                }
                view
            },
            library: if data.works.is_empty() {
                None
            } else {
                Some(LibraryView {
                    root: data.prefs.root.clone().unwrap_or_default(),
                    works: data.works.clone(),
                })
            },
            root: data.prefs.root.clone(),
            notes: data.prefs.notes.clone(),
            journal: data.prefs.journal.clone(),
            preferences: preferences_view(&data.prefs),
        }
    }

    pub fn nudge_offset(&self, delta_ms: f64) -> Result<(), String> {
        if !delta_ms.is_finite() {
            return Ok(());
        }
        let mut data = self.lock();
        let (wi, ti) = (data.work_index, data.track_index);
        let (id, value) = {
            let Some(track) = data.works.get_mut(wi).and_then(|w| w.tracks.get_mut(ti)) else {
                return Ok(());
            };
            track.offset_ms = (track.offset_ms + delta_ms).clamp(-30_000.0, 30_000.0);
            if track.offset_ms.abs() < 0.5 {
                track.offset_ms = 0.0;
            }
            (track.id.clone(), track.offset_ms)
        };
        if value.abs() < 0.5 {
            data.prefs.offsets.remove(&id);
        } else {
            data.prefs.offsets.insert(id, value);
        }
        self.reanchor_sentence_loop(&mut data);
        self.save(&mut data);
        Ok(())
    }

    pub fn reset_offset(&self) -> Result<(), String> {
        let mut data = self.lock();
        let id = current_track(&data).map(|t| t.id.clone());
        if let Some(id) = id {
            data.prefs.offsets.remove(&id);
            let (wi, ti) = (data.work_index, data.track_index);
            if let Some(track) = data.works.get_mut(wi).and_then(|w| w.tracks.get_mut(ti)) {
                track.offset_ms = 0.0;
            }
            self.reanchor_sentence_loop(&mut data);
            self.save(&mut data);
        }
        Ok(())
    }

    /// Pick a subtitle explicitly for the current track. The source stays
    /// untouched; a content-addressed copy lives beside the app state so the
    /// binding survives the original being moved or removed.
    pub fn choose_subtitle(&self) -> Result<Option<String>, String> {
        let (track, directory) = {
            let data = self.lock();
            let Some(track) = current_track(&data).cloned() else {
                return Ok(None);
            };
            (track, data.directory.clone())
        };
        let mut dialog = rfd::FileDialog::new()
            .set_title("为当前曲目选择字幕（原文件只读）")
            .add_filter("字幕文件", &["vtt", "srt", "ass", "ssa", "sbv", "lrc"]);
        if let Some(parent) = Path::new(&track.audio_path).parent() {
            dialog = dialog.set_directory(parent);
        }
        let Some(chosen) = dialog.pick_file() else {
            return Ok(None);
        };
        let size = std::fs::metadata(&chosen)
            .map(|m| m.len())
            .unwrap_or(u64::MAX);
        if size > 64 * 1024 * 1024 {
            return Err("这份字幕文件过大，暂时没有读取。当前字幕没有改变。".into());
        }
        let cues = subtitles::load(&chosen)
            .map_err(|reason| format!("{reason}本次未更改当前字幕，原文件未被修改。"))?;
        if cues.is_empty() {
            return Err("这份字幕里没有带时间的句子，本次未更改当前字幕。原文件未被修改。".into());
        }
        let original_name = chosen
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("手动选择的字幕")
            .to_string();
        let bytes = std::fs::read(&chosen).map_err(|error| format!("无法读取这份字幕：{error}"))?;
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let source_extension = chosen
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("srt")
            .to_ascii_lowercase();
        // The cached copy must be read by the same format parser as the source.
        // Unknown extensions are already parsed as arrow-timed subtitles above.
        let extension = if subtitles::EXTENSIONS
            .iter()
            .any(|allowed| allowed.trim_start_matches('.') == source_extension)
        {
            source_extension
        } else {
            "srt".to_string()
        };
        let cache_directory = directory.join("字幕绑定");
        let cached = cache_directory.join(format!("{}.{}", hash, extension));
        let cache_ready = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(&cache_directory)?;
            if let Ok(existing) = std::fs::read(&cached) {
                if existing == bytes {
                    return Ok(());
                }
            }
            let temp = cache_directory.join(format!("{}.{}.tmp", hash, std::process::id()));
            std::fs::write(&temp, &bytes)?;
            if std::fs::rename(&temp, &cached).is_err() {
                let _ = std::fs::remove_file(&cached);
                std::fs::rename(&temp, &cached)?;
            }
            Ok(())
        })();
        if let Err(error) = cache_ready {
            return Err(format!(
                "字幕读取成功，但无法保存手动副本：{error}。当前字幕没有改变。"
            ));
        }
        // Do not hold the playback lock while a native picker is open: the
        // current track may keep playing and advance before the choice returns.
        let mut data = self.lock();
        let tid = track.id.clone();
        let Some(target) = data
            .works
            .iter_mut()
            .flat_map(|work| work.tracks.iter_mut())
            .find(|item| item.id == tid)
        else {
            return Err("这首曲目已经不在馆藏里，本次未更改字幕。".into());
        };
        target.subtitle_name = Some(original_name.clone());
        target.subtitle_status = "loaded".into();
        target.subtitle_error = None;
        target.cues = cues;
        data.prefs.bindings.insert(tid.clone(), hash);
        data.prefs
            .binding_names
            .insert(tid.clone(), original_name.clone());
        data.prefs.legacy_bindings.remove(&tid);
        self.save(&mut data);
        Ok(Some(original_name))
    }

    pub fn set_sentence_settings(
        &self,
        before_ms: u32,
        after_ms: u32,
        pause_ms: u32,
        repeats: u32,
    ) -> Snapshot {
        let mut data = self.lock();
        let previous_before = data.prefs.sentence_before_ms;
        let previous_after = data.prefs.sentence_after_ms;
        let previous_pause = data.prefs.sentence_pause_ms;
        data.prefs.sentence_before_ms = before_ms.min(2_000);
        data.prefs.sentence_after_ms = after_ms.min(3_000);
        data.prefs.sentence_pause_ms = pause_ms.min(5_000);
        data.prefs.sentence_repeats = repeats.clamp(1, 20);
        if data.prefs.sentence_before_ms != previous_before
            || data.prefs.sentence_after_ms != previous_after
        {
            self.reanchor_sentence_loop(&mut data);
        } else if data.prefs.sentence_pause_ms != previous_pause {
            let pause = Duration::from_millis(data.prefs.sentence_pause_ms as u64);
            if let Some(state) = data.sentence_loop.as_mut() {
                if state.waiting_until.is_some() {
                    state.waiting_until = Some(Instant::now() + pause);
                }
            }
        }
        self.save(&mut data);
        self.snapshot_from(&data)
    }

    pub fn set_glow(&self, enabled: bool, intensity: f32) -> Result<Snapshot, String> {
        if !intensity.is_finite() {
            return Err("微光浓淡需要一个有效的数值".into());
        }
        let mut data = self.lock();
        data.prefs.glow_enabled = enabled;
        data.prefs.glow_intensity = intensity.clamp(0.0, 1.0);
        self.save(&mut data);
        Ok(self.snapshot_from(&data))
    }

    pub fn set_relief(&self, enabled: bool, depth: f32) -> Result<Snapshot, String> {
        if !depth.is_finite() {
            return Err("画片起伏需要一个有效的数值".into());
        }
        let mut data = self.lock();
        data.prefs.relief_enabled = enabled;
        data.prefs.relief_depth = depth.clamp(0.0, 100.0);
        self.save(&mut data);
        Ok(self.snapshot_from(&data))
    }

    pub fn set_auto_organize(&self, enabled: bool) -> Result<Snapshot, String> {
        let mut data = self.lock();
        data.prefs.auto_organize = enabled;
        self.save(&mut data);
        Ok(self.snapshot_from(&data))
    }

    /// Delete exactly the work the listener confirmed, addressed by the id in
    /// the live library. Paths never come from the frontend.
    ///
    /// A child work is one folder directly inside the chosen listening root.
    /// That folder is renamed into the app's incoming area first: the rename
    /// is the commit point, so a locked or half-deleted directory can never
    /// stay visible as a damaged work. Only app-owned staging is then removed.
    pub fn delete_work(&self, id: &str) -> Result<crate::model::DeleteOutcome, String> {
        let mut data = self.lock();
        self.flush_listening(&mut data);
        let index = data
            .works
            .iter()
            .position(|work| work.id == id)
            .ok_or_else(|| "这部作品已经不在馆藏里，可能刚刚被另一处操作移除了。".to_string())?;
        let root_text = data
            .prefs
            .root
            .clone()
            .ok_or_else(|| "当前没有打开聆听文件夹。".to_string())?;
        let root = std::fs::canonicalize(&root_text)
            .map_err(|_| "聆听文件夹现在打不开，没有删除任何文件。".to_string())?;
        let work = data.works[index].clone();
        let target = std::fs::canonicalize(Path::new(&work.directory)).map_err(|_| {
            "这部作品的文件夹已经不在原处，馆藏没有改动；点「重新扫描」更新后再试。".to_string()
        })?;
        if target == root {
            return Err(
                "整个聆听文件夹本身也是一部作品，不能当成普通作品删除。请在系统文件管理器里处理它，或把作品放进单独的子文件夹。"
                    .into(),
            );
        }
        if target.parent() != Some(root.as_path())
            || !std::fs::metadata(&target)
                .map(|meta| meta.is_dir())
                .unwrap_or(false)
        {
            return Err("这部作品不在当前聆听文件夹的直接子目录里，为安全起见没有删除。".into());
        }
        let incoming = root.join(download::INCOMING_DIR);
        std::fs::create_dir_all(&incoming)
            .map_err(|error| format!("没能准备删除所需的临时位置，没有删除作品：{error}"))?;
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tombstone = loop {
            let candidate = incoming.join(format!(
                "{}{}-{unique}-{}",
                download::PENDING_DELETE_PREFIX,
                std::process::id(),
                DELETE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            if !candidate.exists() {
                break candidate;
            }
        };
        let deleting_current = index == data.work_index;
        let was_playing = data.playing;
        let resume_track = data.track_index;
        let mut resume_position = if was_playing {
            self.inner.engine.position_ms().max(0.0)
        } else {
            data.position_ms
        };
        let resume_loop = if deleting_current {
            data.sentence_loop.take()
        } else {
            None
        };
        if resume_loop
            .as_ref()
            .is_some_and(|state| state.waiting_until.is_some())
        {
            // During a rest the decoder is already paused at its rear buffer
            // edge. That is not the canonical spoken endpoint: the loop UI
            // shows the window end saved with the waiting state. Reopen at
            // that displayed position rather than carrying decoder overshoot
            // into the next pass.
            resume_position = data.position_ms;
        }
        let resume_breath_rest = data.breath_rest;
        if deleting_current {
            // Release the decoder and its file handle before the rename. The
            // playback loop is paused until a remaining work is reopened. Keep
            // its sentence state aside so a refused rename can put it back.
            self.inner.engine.release();
            data.playing = false;
        }
        if let Err(error) = std::fs::rename(&target, &tombstone) {
            if deleting_current {
                // Nothing changed on disk. Put the listener back where they
                // were, including the same track and position where possible.
                let waiting_in_loop = resume_loop
                    .as_ref()
                    .is_some_and(|state| state.waiting_until.is_some());
                self.load_track_locked(
                    &mut data,
                    index,
                    resume_track,
                    was_playing && !waiting_in_loop,
                    resume_position,
                );
                if data.error.is_none() {
                    if waiting_in_loop && was_playing {
                        // A sentence rest keeps playing intent but no output.
                        // Reload paused, then restore the intent and its last
                        // displayed breath without making a sound during rest.
                        data.playing = true;
                        data.last_listen_tick = Some(Instant::now());
                        data.breath_rest = resume_breath_rest;
                    }
                    data.sentence_loop = resume_loop;
                }
            }
            return Err(format!(
                "没能删除《{}》：文件夹里有文件正被占用或没有写入权限（{error}）。作品还在原处，请关闭占用它的程序后再试。",
                work.title
            ));
        }

        let removed = data.works.remove(index);
        for track in &removed.tracks {
            data.prefs.played.remove(&track.id);
            data.prefs.offsets.remove(&track.id);
            data.prefs.bindings.remove(&track.id);
            data.prefs.binding_names.remove(&track.id);
            data.prefs.legacy_bindings.remove(&track.id);
        }
        data.prefs.artworks.remove(&removed.id);
        data.prefs.legacy_artworks.remove(&removed.id);
        if deleting_current {
            if data.works.is_empty() {
                data.work_index = 0;
                data.track_index = 0;
                data.position_ms = 0.0;
                data.duration_ms = 0.0;
                data.error = None;
                data.breath_rest = 0.0;
                data.last_listen_tick = Some(Instant::now());
            } else {
                let next_work = index.min(data.works.len().saturating_sub(1));
                self.load_track_locked(&mut data, next_work, 0, false, 0.0);
            }
        } else if index < data.work_index {
            data.work_index -= 1;
        }
        self.save(&mut data);
        let snapshot = self.snapshot_from(&data);
        drop(data);

        // The work is already out of the library and its persisted selection
        // points only at surviving files. Finishing the physical removal does
        // not need to hold the runtime lock and interrupt other controls.
        if let Err(error) = std::fs::remove_dir_all(&tombstone) {
            let mut data = self.lock();
            let warning = format!(
                "《{}》已从馆藏删除，但原文件暂时没能全部清理（{error}）。下次启动会再试；如果仍然失败，请检查聆听文件夹的权限。",
                removed.title
            );
            self.save(&mut data);
            append_storage_warning(&mut data, &warning);
            // The library change already committed. Return the refreshed
            // snapshot with its warning rather than a command
            // error: the confirmation must close for a removed work, while
            // the alert still says that physical cleanup is incomplete.
            return Ok(crate::model::DeleteOutcome {
                snapshot: self.snapshot_from(&data),
                cleanup_warning: Some(warning),
            });
        } else {
            let _ = std::fs::remove_dir(&incoming);
        }
        Ok(crate::model::DeleteOutcome {
            snapshot,
            cleanup_warning: None,
        })
    }

    pub fn add_note(&self, text: &str) -> Result<Snapshot, String> {
        if text.chars().count() > prefs::MAX_NOTE_CHARS {
            return Err(format!(
                "旁注最多 {} 个字，当前内容没有保存。",
                prefs::MAX_NOTE_CHARS
            ));
        }
        let mut data = self.lock();
        if data.works.is_empty() {
            return Err("先开始聆听，再把此刻夹进旁注。".into());
        }
        let Some(work) = data.works.get(data.work_index) else {
            return Err("这首曲目已经不在馆藏里".into());
        };
        let Some(track) = work.tracks.get(data.track_index) else {
            return Err("这首曲目已经不在馆藏里".into());
        };
        let position = if data.playing {
            self.inner.engine.position_ms()
        } else {
            data.position_ms
        };
        let position = if position.is_finite() {
            position.clamp(0.0, data.duration_ms.max(0.0))
        } else {
            0.0
        };
        let now = moments::unix_ms();
        let sequence = NOTE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let mut line = caption_for(&data)
            .map(|caption| caption.lines.join("\n"))
            .unwrap_or_default();
        let mut work_title = work.title.clone();
        let mut track_title = track.title.clone();
        prefs::trim_chars(&mut line, 240);
        prefs::trim_chars(&mut work_title, 100);
        prefs::trim_chars(&mut track_title, 100);
        let note = Annotation {
            id: format!("n{now}-{sequence}"),
            work_id: work.id.clone(),
            track_id: track.id.clone(),
            position_ms: position.round(),
            work_title,
            track_title,
            artwork: work.selected_art.clone(),
            line,
            note: text.trim().to_string(),
            day: moments::current_local_day(),
            created_at_ms: now,
        };
        data.prefs.notes.push(note);
        if data.prefs.notes.len() > prefs::MAX_NOTES {
            let remove = data.prefs.notes.len() - prefs::MAX_NOTES;
            data.prefs.notes.drain(..remove);
        }
        self.save(&mut data);
        Ok(self.snapshot_from(&data))
    }

    pub fn update_note(&self, id: &str, text: &str) -> Result<Snapshot, String> {
        if text.chars().count() > prefs::MAX_NOTE_CHARS {
            return Err(format!(
                "旁注最多 {} 个字，当前修改没有保存。",
                prefs::MAX_NOTE_CHARS
            ));
        }
        let mut data = self.lock();
        let Some(note) = data.prefs.notes.iter_mut().find(|note| note.id == id) else {
            return Err("这则旁注已经不在了".into());
        };
        note.note = text.trim().to_string();
        self.save(&mut data);
        Ok(self.snapshot_from(&data))
    }

    pub fn delete_note(&self, id: &str) -> Result<Snapshot, String> {
        let mut data = self.lock();
        let before = data.prefs.notes.len();
        data.prefs.notes.retain(|note| note.id != id);
        if data.prefs.notes.len() == before {
            return Err("这则旁注已经不在了".into());
        }
        self.save(&mut data);
        Ok(self.snapshot_from(&data))
    }

    pub fn jump_to_note(&self, id: &str) -> Result<Snapshot, String> {
        let mut data = self.lock();
        let Some(note) = data.prefs.notes.iter().find(|note| note.id == id).cloned() else {
            return Err("这则旁注已经不在了".into());
        };
        let Some(work_index) = data.works.iter().position(|work| work.id == note.work_id) else {
            return Err("这则旁注对应的作品已经不在当前馆藏里。原音频和旁注都没有改变。".into());
        };
        let Some(track_index) = data.works[work_index]
            .tracks
            .iter()
            .position(|track| track.id == note.track_id)
        else {
            return Err("这则旁注对应的曲目已经不在当前作品里。原音频和旁注都没有改变。".into());
        };
        self.load_track_locked(&mut data, work_index, track_index, true, note.position_ms);
        if let Some(message) = data.error.clone() {
            return Err(message);
        }
        Ok(self.snapshot_from(&data))
    }

    pub fn delete_journal_day(&self, date: &str) -> Result<Snapshot, String> {
        let mut data = self.lock();
        let before = data.prefs.journal.len();
        data.prefs.journal.retain(|day| day.date != date);
        if data.prefs.journal.len() == before {
            return Err("这一天的聆听记录已经不在".into());
        }
        self.save(&mut data);
        Ok(self.snapshot_from(&data))
    }

    pub fn clear_journal(&self) -> Result<Snapshot, String> {
        let mut data = self.lock();
        data.prefs.journal.clear();
        self.save(&mut data);
        Ok(self.snapshot_from(&data))
    }

    pub fn set_window_mode(&self, mode: &str) -> Result<(), String> {
        let mode = WindowMode::parse(mode).ok_or_else(|| "没有这个窗口状态".to_string())?;
        self.lock().window_mode = mode;
        Ok(())
    }

    pub fn toggle_sentence_loop(&self) -> Result<(), String> {
        let mut data = self.lock();
        if data.works.is_empty() || data.error.is_some() {
            return Err("先让这一刻的声音准备好，再设为循环。".into());
        }
        if let Some(state) = data.sentence_loop.take() {
            if state.waiting_until.is_some() && data.playing {
                match self.inner.engine.play() {
                    Ok(()) => data.last_listen_tick = Some(Instant::now()),
                    Err(message) => {
                        data.playing = false;
                        data.error = Some(message);
                    }
                }
            }
            self.save(&mut data);
            return Ok(());
        }
        let track = current_track(&data).cloned().ok_or("还没有选中的曲目")?;
        let at = data.position_ms - track.offset_ms;
        let Some(index) = track
            .cues
            .iter()
            .position(|cue| at >= cue.start && (at < cue.end || cue.open_ended))
        else {
            return Err("这一刻没有字幕。等一句出现，再点它设为循环。".into());
        };
        let Some(window) = sentence_window(&track, index, &data.prefs, data.duration_ms) else {
            return Err("这句字幕暂时没有可播放的时间".into());
        };
        if let Err(message) = self.inner.engine.seek(window.start_ms) {
            let _ = self.inner.engine.pause();
            data.playing = false;
            data.error = Some(message);
            self.save(&mut data);
            return Err("没能回到这一句的起点，循环没有开启。".into());
        }
        data.position_ms = window.start_ms;
        data.sentence_loop = Some(LoopState {
            cue_index: index,
            pass: 1,
            waiting_until: None,
        });
        if !data.playing {
            match self.inner.engine.play() {
                Ok(()) => {
                    data.playing = true;
                    Self::mark_played(&mut data);
                }
                Err(message) => {
                    data.playing = false;
                    data.error = Some(message);
                    data.sentence_loop = None;
                    self.save(&mut data);
                    return Err("声音没能开始，循环没有开启。".into());
                }
            }
        }
        data.last_listen_tick = Some(Instant::now());
        self.save(&mut data);
        Ok(())
    }

    /// Seek to a neighbouring subtitle while leaving the choice to loop or not
    /// to the existing state. In a loop the new sentence begins at pass one.
    pub fn sentence_step(&self, delta: i32) -> Result<(), String> {
        if delta == 0 {
            return Ok(());
        }
        let mut data = self.lock();
        if data.works.is_empty() || data.error.is_some() {
            return Ok(());
        }
        let track = current_track(&data).cloned().ok_or("还没有选中的曲目")?;
        if track.cues.is_empty() {
            return Ok(());
        }
        let active = data
            .sentence_loop
            .as_ref()
            .map(|state| state.cue_index)
            .or_else(|| {
                let at = data.position_ms - track.offset_ms;
                track
                    .cues
                    .iter()
                    .position(|cue| at >= cue.start && (at < cue.end || cue.open_ended))
            });
        let target = if delta > 0 {
            match active {
                Some(index) => index.checked_add(delta as usize),
                None => {
                    let at = data.position_ms - track.offset_ms;
                    track
                        .cues
                        .iter()
                        .position(|cue| cue.end > at || cue.open_ended)
                }
            }
        } else {
            match active {
                Some(index) => index.checked_sub(delta.unsigned_abs() as usize),
                None => {
                    let at = data.position_ms - track.offset_ms;
                    track
                        .cues
                        .iter()
                        .rposition(|cue| cue.end <= at && !cue.open_ended)
                }
            }
        };
        let Some(target) = target.filter(|index| *index < track.cues.len()) else {
            return Ok(());
        };
        let Some(window) = sentence_window(&track, target, &data.prefs, data.duration_ms) else {
            return Ok(());
        };
        self.flush_listening(&mut data);
        if let Err(message) = self.inner.engine.seek(window.start_ms) {
            let _ = self.inner.engine.pause();
            data.playing = false;
            data.error = Some(message.clone());
            self.save(&mut data);
            return Err(message);
        }
        data.position_ms = window.start_ms;
        if let Some(state) = data.sentence_loop.as_mut() {
            state.cue_index = target;
            state.pass = 1;
            state.waiting_until = None;
        }
        if data.playing {
            match self.inner.engine.play() {
                Ok(()) => {
                    data.last_listen_tick = Some(Instant::now());
                    if data.sentence_loop.is_some() {
                        Self::mark_played(&mut data);
                    }
                }
                Err(message) => {
                    data.playing = false;
                    data.error = Some(message);
                    data.sentence_loop = None;
                }
            }
        }
        self.save(&mut data);
        Ok(())
    }

    fn advance_sentence_loop(&self, data: &mut Data) {
        if !data.playing {
            return;
        }
        let Some(state) = data.sentence_loop.as_ref() else {
            return;
        };
        let cue_index = state.cue_index;
        let pass = state.pass;
        let waiting_until = state.waiting_until;
        let Some(track) = current_track(data).cloned() else {
            data.sentence_loop = None;
            return;
        };
        let Some(window) = sentence_window(&track, cue_index, &data.prefs, data.duration_ms) else {
            data.sentence_loop = None;
            return;
        };
        let now = Instant::now();
        if let Some(until) = waiting_until {
            if now < until {
                return;
            }
            let repeats = data.prefs.sentence_repeats.clamp(1, 20);
            let next = if pass < repeats {
                Some((cue_index, pass + 1))
            } else if cue_index + 1 < track.cues.len() {
                Some((cue_index + 1, 1))
            } else {
                None
            };
            if let Some((next_index, next_pass)) = next {
                let Some(next_window) =
                    sentence_window(&track, next_index, &data.prefs, data.duration_ms)
                else {
                    data.sentence_loop = None;
                    return;
                };
                if let Err(message) = self.inner.engine.seek(next_window.start_ms) {
                    let _ = self.inner.engine.pause();
                    data.playing = false;
                    data.error = Some(message);
                    data.sentence_loop = None;
                    self.save(data);
                    return;
                }
                data.position_ms = next_window.start_ms;
                match self.inner.engine.play() {
                    Ok(()) => {
                        data.last_listen_tick = Some(now);
                        data.sentence_loop = Some(LoopState {
                            cue_index: next_index,
                            pass: next_pass,
                            waiting_until: None,
                        });
                    }
                    Err(message) => {
                        data.playing = false;
                        data.error = Some(message);
                        data.sentence_loop = None;
                        self.save(data);
                    }
                }
            } else {
                // The last sentence has had all its passes. End the loop and
                // let normal playback continue from the rear buffer edge.
                data.sentence_loop = None;
                match self.inner.engine.play() {
                    Ok(()) => data.last_listen_tick = Some(now),
                    Err(message) => {
                        if self.inner.engine.ended() {
                            // The normal end-of-track branch below advances
                            // to the next local track.
                            data.last_listen_tick = Some(now);
                        } else {
                            data.playing = false;
                            data.error = Some(message);
                            self.save(data);
                        }
                    }
                }
            }
            return;
        }
        let position = self.inner.engine.position_ms().max(0.0);
        if self.inner.engine.ended() || position >= window.end_ms {
            let breath_before_rest = self.inner.engine.params().breath();
            self.inner.engine.pause();
            data.position_ms = window.end_ms;
            data.breath_rest = if breath_before_rest.is_finite() {
                breath_before_rest.clamp(0.0, 1.0)
            } else {
                0.0
            };
            self.inner.engine.params().reset_breath();
            data.sentence_loop = Some(LoopState {
                cue_index,
                pass,
                waiting_until: Some(
                    now + Duration::from_millis(data.prefs.sentence_pause_ms as u64),
                ),
            });
            data.last_listen_tick = Some(now);
        }
    }

    pub fn tick(&self, app: &AppHandle) {
        if self.inner.stopping.load(Ordering::Relaxed) {
            return;
        }
        let mut data = self.lock();
        if data.works.is_empty() {
            return;
        }
        self.flush_listening(&mut data);
        if let Err(message) = self.inner.engine.maintain_output() {
            data.playing = false;
            data.sentence_loop = None;
            data.position_ms = self.inner.engine.position_ms();
            data.error = Some(message);
            self.save(&mut data);
        } else if data.playing {
            self.advance_sentence_loop(&mut data);
            let waiting = data
                .sentence_loop
                .as_ref()
                .map(|state| state.waiting_until.is_some())
                .unwrap_or(false);
            if waiting && data.playing {
                // A loop rest is not sound: extinguish the light deliberately
                // while waiting instead of holding a stale breath value.
                data.breath_rest = (data.breath_rest * 0.86).clamp(0.0, 1.0);
                if data.breath_rest.abs() < 0.002 {
                    data.breath_rest = 0.0;
                }
            } else if data.playing {
                data.breath_rest = self.inner.engine.params().breath();
            }
            if data.playing && !waiting && !self.inner.engine.ended() {
                data.position_ms = self
                    .inner
                    .engine
                    .position_ms()
                    .clamp(0.0, data.duration_ms.max(0.0));
            } else if data.playing && !waiting && self.inner.engine.ended() {
                let count = data.works[data.work_index].tracks.len();
                let next = (data.track_index + 1) % count;
                let wi = data.work_index;
                self.load_track_locked(&mut data, wi, next, true, 0.0);
            }
        } else {
            data.breath_rest *= 0.86;
            if data.breath_rest.abs() < 0.002 {
                data.breath_rest = 0.0;
            }
        }
        if data.playing && data.last_save.elapsed() >= Duration::from_secs(4) {
            self.save(&mut data);
        }
        let view = playback_view(
            &data,
            &self.inner.engine.params(),
            self.inner.engine.is_recovering(),
        );
        drop(data);
        let _ = app.emit("playback", &view);
    }

    pub fn shutdown(&self) -> Result<(), String> {
        self.inner.stopping.store(true, Ordering::SeqCst);
        self.inner.transfers.pause_for_shutdown();
        let mut data = self.lock();
        self.flush_listening(&mut data);
        if data.playing {
            data.position_ms = self.inner.engine.position_ms();
        }
        data.playing = false;
        data.prefs.position_ms = data.position_ms;
        self.inner.engine.release();
        if data.storage_blocked {
            return Ok(());
        }
        data.prefs.write(&data.directory).inspect_err(|error| {
            eprintln!("[muran] final settings save failed: {error}");
        })
    }
}

fn scan_prefs_changed(scanned: &Persisted, current: &Persisted) -> bool {
    scanned.bindings != current.bindings
        || scanned.binding_names != current.binding_names
        || scanned.legacy_bindings != current.legacy_bindings
        || scanned.artworks != current.artworks
        || scanned.legacy_artworks != current.legacy_artworks
}

fn merge_live_track_state(works: &mut [WorkView], prefs: &Persisted) {
    for track in works.iter_mut().flat_map(|work| work.tracks.iter_mut()) {
        track.offset_ms = prefs.offsets.get(&track.id).copied().unwrap_or(0.0);
        track.played = prefs.played.contains(&track.id);
    }
}

fn current_work_tracks(works: &[WorkView], index: usize) -> &[TrackView] {
    works.get(index).map(|w| w.tracks.as_slice()).unwrap_or(&[])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Cue;

    fn track(start: f64, end: f64, open_ended: bool, offset_ms: f64) -> TrackView {
        TrackView {
            id: "synthetic-track".into(),
            title: "合成样本".into(),
            audio_path: String::new(),
            subtitle_name: None,
            subtitle_status: String::new(),
            subtitle_error: None,
            cues: vec![Cue {
                start,
                end,
                lines: vec!["合成句子".into()],
                open_ended,
            }],
            offset_ms,
            played: false,
        }
    }

    #[test]
    fn sentence_window_contains_both_buffers_and_moves_with_the_offset() {
        let prefs = Persisted::default();
        let window =
            sentence_window(&track(10_000.0, 12_000.0, false, 0.0), 0, &prefs, 60_000.0).unwrap();
        assert_eq!(
            window,
            SentenceWindow {
                start_ms: 9_750.0,
                end_ms: 12_400.0
            }
        );
        let moved = sentence_window(
            &track(10_000.0, 12_000.0, false, 500.0),
            0,
            &prefs,
            60_000.0,
        )
        .unwrap();
        assert_eq!(
            moved,
            SentenceWindow {
                start_ms: 10_250.0,
                end_ms: 12_900.0
            }
        );
        // A negative offset is valid too; the leading buffer cannot go before
        // the start of the file.
        let at_start =
            sentence_window(&track(50.0, 900.0, false, -500.0), 0, &prefs, 60_000.0).unwrap();
        assert_eq!(at_start.start_ms, 0.0);
        assert_eq!(at_start.end_ms, 800.0);
    }

    #[test]
    fn sentence_window_respects_custom_buffers_and_stops_before_decoder_end() {
        let mut prefs = Persisted::default();
        prefs.sentence_before_ms = 900;
        prefs.sentence_after_ms = 1_100;
        let near_end = track(29_000.0, 35_000.0, true, 0.0);
        let window = sentence_window(&near_end, 0, &prefs, 30_000.0).unwrap();
        assert_eq!(window.start_ms, 28_100.0);
        assert_eq!(window.end_ms, 29_820.0);
        assert!(window.end_ms < 30_000.0);
        assert!(sentence_window(&near_end, 1, &prefs, 30_000.0).is_none());
    }

    #[test]
    fn a_rescanned_track_keeps_only_a_loop_whose_cue_still_exists() {
        let prefs = Persisted::default();
        let fresh_track = track(10_000.0, 12_000.0, false, 0.0);
        let live = LoopState {
            cue_index: 0,
            pass: 2,
            waiting_until: Some(Instant::now()),
        };
        assert!(rescanned_loop_is_valid(
            Some(&live),
            &fresh_track,
            &prefs,
            60_000.0
        ));
        let removed_cue = LoopState {
            cue_index: 1,
            pass: 1,
            waiting_until: None,
        };
        assert!(!rescanned_loop_is_valid(
            Some(&removed_cue),
            &fresh_track,
            &prefs,
            60_000.0
        ));
        assert!(rescanned_loop_is_valid(
            None,
            &fresh_track,
            &prefs,
            60_000.0
        ));
    }

    #[test]
    fn public_tone_names_have_only_original_and_tuned_and_tuned_selects_the_near_ear_chain() {
        use crate::audio::PROFILE_TUNED;

        assert_eq!(tone_profile("original"), PROFILE_ORIGINAL);
        assert_eq!(tone_profile("tuned"), PROFILE_ASMR);
        assert_ne!(PROFILE_ASMR, PROFILE_TUNED);
        assert_eq!(tone_name(PROFILE_ORIGINAL), "original");
        assert_eq!(tone_name(PROFILE_ASMR), "tuned");
        assert_eq!(tone_name(PROFILE_TUNED), "tuned");
        for profile in 0..=u8::MAX {
            let name = tone_name(profile);
            assert!(name == "original" || name == "tuned");
            assert!(!name.contains("asmr") && !name.contains("人声"));
        }
    }

    #[test]
    fn saved_empty_root_reopens_calm_but_explicit_empty_folder_still_explains_error() {
        use std::fs;

        let base = std::env::temp_dir().join(format!(
            "muran-v132-saved-empty-root-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("emptied-listening-root");
        fs::create_dir_all(&root).unwrap();
        let saved_root = library::display_path(&fs::canonicalize(&root).unwrap());
        let app_data = base.join("saved");
        let mut prefs = Persisted::default();
        prefs.root = Some(saved_root.clone());
        prefs.write(&app_data).unwrap();

        let restored = Runtime::new(Some(app_data));
        let snapshot = restored.snapshot();
        assert!(snapshot.library.is_none());
        assert_eq!(snapshot.root.as_deref(), Some(saved_root.as_str()));
        assert_eq!(snapshot.playback.phase, "empty");
        assert_eq!(snapshot.playback.error, None);
        {
            let data = restored.lock();
            assert!(data.works.is_empty());
            assert_eq!(data.prefs.root.as_deref(), Some(saved_root.as_str()));
        }
        drop(restored);

        let manual = Runtime::new(Some(base.join("fresh")));
        assert_eq!(manual.snapshot().root, None);
        assert_eq!(
            manual.open_root(&root, None).unwrap_err(),
            library::NO_AUDIO_MESSAGE
        );
        assert_eq!(
            manual.lock().error.as_deref(),
            Some(library::NO_AUDIO_MESSAGE)
        );
        drop(manual);
        let _ = fs::remove_dir_all(&base);
    }
}
