use crate::audio::{AudioEngine, AudioParams};
use crate::library;
use crate::model::{Caption, LibraryView, PlaybackView, Snapshot, TrackView, WorkView};
use crate::prefs::{self, Persisted};
use crate::subtitles;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

struct Inner {
    data: Mutex<Data>,
    engine: AudioEngine,
    stopping: AtomicBool,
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
    floating: bool,
    breath_rest: f32,
    last_save: Instant,
    storage_warning: Option<String>,
    storage_blocked: bool,
    /// Monotonic token for folder changes. A scan started before a newer
    /// folder choice must never commit over that newer choice.
    root_epoch: u64,
}

fn current_track(data: &Data) -> Option<&TrackView> {
    data.works
        .get(data.work_index)
        .and_then(|w| w.tracks.get(data.track_index))
}

fn caption_for(data: &Data) -> Option<Caption> {
    let track = current_track(data)?;
    let cue = subtitles::active_cue(&track.cues, data.position_ms, track.offset_ms)?;
    Some(Caption {
        lines: cue.lines,
        start_ms: cue.start.max(0.0) as u64,
        end_ms: cue.end.max(cue.start + 1.0) as u64,
    })
}

fn playback_view(data: &Data, params: &AudioParams) -> PlaybackView {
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
        tone: if params.tuned() {
            "tuned".into()
        } else {
            "original".into()
        },
        breath: if data.playing {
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
        storage_warning: data.storage_warning.clone(),
        floating: data.floating,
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
        let engine = AudioEngine::new(prefs.volume, prefs.muted, prefs.tone == "tuned");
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
            floating: false,
            breath_rest: 0.0,
            last_save: Instant::now(),
            storage_warning,
            storage_blocked,
            root_epoch: 0,
        };
        let runtime = Self {
            inner: Arc::new(Inner {
                data: Mutex::new(data),
                engine,
                stopping: AtomicBool::new(false),
            }),
        };
        let root = runtime.lock().prefs.root.clone().map(PathBuf::from);
        if let Some(root) = root {
            let resume = runtime.lock().prefs.clone();
            let _ = runtime.open_root(
                &root,
                Some((resume.work_id, resume.track_id, resume.position_ms)),
            );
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
            .set_tuned(data.prefs.tone == "tuned");
    }

    fn open_root(
        &self,
        root: &Path,
        restore: Option<(Option<String>, Option<String>, f64)>,
    ) -> Result<(), String> {
        let new_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let display_root = library::display_path(&new_root);
        let (mut scan_prefs, binding_cache, epoch, old_ids) = {
            let mut data = self.lock();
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
                    data.floating = false;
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
                        data.error = Some(message.clone());
                        self.save(&mut data);
                    }
                    if data.works.is_empty() {
                        data.error = Some(message.clone());
                    }
                    return Err(message);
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
        data.work_index = work_index;
        data.track_index = track_index;
        data.playing = false;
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
        Snapshot {
            playback: playback_view(&data, &params),
            library: if data.works.is_empty() {
                None
            } else {
                Some(LibraryView {
                    root: data.prefs.root.clone().unwrap_or_default(),
                    works: data.works.clone(),
                })
            },
        }
    }

    pub fn emit(&self, app: &AppHandle) -> PlaybackView {
        let view = {
            let data = self.lock();
            playback_view(&data, &self.inner.engine.params())
        };
        let _ = app.emit("playback", &view);
        view
    }

    pub fn choose_folder(&self) -> Result<Snapshot, String> {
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
            let data = self.lock();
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
                        data.playing = was_playing && self.inner.engine.is_playing();
                    } else {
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
            self.inner.engine.pause();
            data.playing = false;
        } else {
            match self.inner.engine.play() {
                Ok(()) => {
                    data.playing = true;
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
        if tone != "tuned" && tone != "original" {
            return Err("没有这个声音风格".into());
        }
        let mut data = self.lock();
        data.prefs.tone = tone.into();
        self.inner.engine.params().set_tuned(tone == "tuned");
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
                let mut view = playback_view(data, &self.inner.engine.params());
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

    pub fn set_floating_flag(&self, value: bool) {
        self.lock().floating = value;
    }

    pub fn tick(&self, app: &AppHandle) {
        if self.inner.stopping.load(Ordering::Relaxed) {
            return;
        }
        let mut data = self.lock();
        if data.works.is_empty() {
            return;
        }
        if self.inner.engine.take_output_error().is_some() {
            data.position_ms = self.inner.engine.position_ms();
            self.inner.engine.release();
            data.playing = false;
            data.error = Some("声音输出中断了。请检查耳机或扬声器，再点「再试一次」。".into());
            self.save(&mut data);
        } else if data.playing {
            data.breath_rest = self.inner.engine.params().breath();
            if self.inner.engine.ended() {
                let count = data.works[data.work_index].tracks.len();
                let next = (data.track_index + 1) % count;
                let wi = data.work_index;
                self.load_track_locked(&mut data, wi, next, true, 0.0);
            } else {
                data.position_ms = self
                    .inner
                    .engine
                    .position_ms()
                    .clamp(0.0, data.duration_ms.max(0.0));
                if data.last_save.elapsed() >= Duration::from_secs(4) {
                    self.save(&mut data);
                }
            }
        } else {
            data.breath_rest *= 0.86;
            if data.breath_rest.abs() < 0.002 {
                data.breath_rest = 0.0;
            }
        }
        let view = playback_view(&data, &self.inner.engine.params());
        drop(data);
        let _ = app.emit("playback", &view);
    }

    pub fn shutdown(&self) -> Result<(), String> {
        self.inner.stopping.store(true, Ordering::SeqCst);
        let mut data = self.lock();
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
