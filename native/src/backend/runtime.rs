use crate::audio::{AudioEngine, AudioParams, PROFILE_ASMR, PROFILE_ORIGINAL};
use crate::download::{self, TransferInspection, TransferPlan, TransferView, Transfers};
use crate::events::AppEvents;
use crate::identity;
use crate::library;
use crate::model::{
    Annotation, Caption, LibraryView, PlayMode, PlaybackView, PreferencesView, SentenceLoopView,
    SentenceSettings, Snapshot, TrackView, WorkView,
};
use crate::moments;
use crate::prefs::{self, Persisted};
use crate::subtitles;
use sha2::{Digest, Sha256};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
    sentence_loop: Option<LoopState>,
    storage_warning: Option<String>,
    /// Exact message produced by the most recent failed settings write. A
    /// later successful write removes only this text from `storage_warning`;
    /// load-time recovery and cleanup warnings keep their original lifetime.
    storage_save_warning: Option<String>,
    storage_blocked: bool,
    /// Monotonic token for folder changes. A scan started before a newer
    /// folder choice must never commit over that newer choice.
    root_epoch: u64,
    /// Session-only shuffle round. Entries are stable work/track IDs so a
    /// rescan can invalidate the round rather than ever opening the wrong
    /// file by a stale numeric index.
    shuffle_order: Vec<(String, String)>,
    shuffle_index: usize,
    shuffle_seed: u64,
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
    let cues = subtitles::active_cues(&track.cues, data.position_ms, track.offset_ms);
    if cues.is_empty() {
        return None;
    }
    let lines = cues
        .iter()
        .flat_map(|cue| cue.lines.iter().cloned())
        .collect();
    let start = cues
        .iter()
        .map(|cue| cue.start)
        .fold(f64::INFINITY, f64::min)
        .max(0.0);
    let end = cues
        .iter()
        .map(|cue| cue.end.max(cue.start + 1.0))
        .fold(f64::NEG_INFINITY, f64::max);
    Some(Caption {
        lines,
        start_ms: start as u64,
        end_ms: end as u64,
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
        shape_hz: if data.playing && !sentence_loop_view(data).waiting {
            params.shape_hz()
        } else {
            0.0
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
        play_mode: current_play_mode(data).as_str().into(),
    }
}

fn current_play_mode(data: &Data) -> PlayMode {
    PlayMode::parse(&data.prefs.play_mode).unwrap_or(PlayMode::ListLoop)
}

fn flat_queue(works: &[WorkView]) -> Vec<(usize, usize)> {
    works
        .iter()
        .enumerate()
        .flat_map(|(wi, work)| (0..work.tracks.len()).map(move |ti| (wi, ti)))
        .collect()
}

fn queue_position(works: &[WorkView], work_index: usize, track_index: usize) -> Option<usize> {
    let mut at = 0;
    for (wi, work) in works.iter().enumerate() {
        if wi == work_index {
            return (track_index < work.tracks.len()).then_some(at + track_index);
        }
        at += work.tracks.len();
    }
    None
}

fn find_queue_track(data: &Data, work_id: &str, track_id: &str) -> Option<(usize, usize)> {
    for (wi, work) in data.works.iter().enumerate() {
        if work.id != work_id {
            continue;
        }
        if let Some(ti) = work.tracks.iter().position(|track| track.id == track_id) {
            return Some((wi, ti));
        }
    }
    None
}

fn shuffle_round_ok(data: &Data) -> bool {
    let current = current_track(data);
    let Some(current) = current else {
        return false;
    };
    if data.shuffle_index >= data.shuffle_order.len()
        || data.shuffle_order.get(data.shuffle_index)
            != Some(&(data.works[data.work_index].id.clone(), current.id.clone()))
    {
        return false;
    }
    let mut in_round: Vec<(&str, &str)> = data
        .shuffle_order
        .iter()
        .map(|(work, track)| (work.as_str(), track.as_str()))
        .collect();
    in_round.sort_unstable();
    let mut library: Vec<(&str, &str)> = data
        .works
        .iter()
        .flat_map(|work| {
            work.tracks
                .iter()
                .map(move |track| (work.id.as_str(), track.id.as_str()))
        })
        .collect();
    library.sort_unstable();
    in_round == library
}

fn next_random(seed: &mut u64) -> u64 {
    // SplitMix64: tiny, dependency-free, and independent of pointer timing.
    *seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *seed;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Keep the current track at the head, then randomly order every other track
/// in the flattened library. Advancing walks this round to its end before it
/// starts another freshly shuffled round.
fn anchor_shuffle_round(data: &mut Data) {
    let Some(current) = current_track(data).map(|track| track.id.clone()) else {
        data.shuffle_order.clear();
        data.shuffle_index = 0;
        return;
    };
    let work = data.works[data.work_index].id.clone();
    let current_work = work.clone();
    let mut rest: Vec<(String, String)> = data
        .works
        .iter()
        .flat_map(|work| {
            work.tracks.iter().filter_map(|track| {
                (!(work.id == current_work && track.id == current))
                    .then(|| (work.id.clone(), track.id.clone()))
            })
        })
        .collect();
    for i in (1..rest.len()).rev() {
        let j = (next_random(&mut data.shuffle_seed) % (i + 1) as u64) as usize;
        rest.swap(i, j);
    }
    data.shuffle_order = Vec::with_capacity(rest.len() + 1);
    data.shuffle_order.push((work, current));
    data.shuffle_order.extend(rest);
    data.shuffle_index = 0;
}

fn ensure_shuffle_round(data: &mut Data) {
    if !shuffle_round_ok(data) {
        anchor_shuffle_round(data);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PlannedMove {
    work_index: usize,
    track_index: usize,
    autoplay: bool,
    /// The selected track is the first of a newly shuffled round. Anchoring
    /// happens after loading, when that track is the current one.
    fresh_round: bool,
}

fn plan_manual_step(data: &mut Data, delta: i32) -> Option<PlannedMove> {
    let queue = flat_queue(&data.works);
    if queue.is_empty() || delta == 0 {
        return None;
    }
    let autoplay = data.playing || data.error.is_some();
    if current_play_mode(data) == PlayMode::Shuffle {
        ensure_shuffle_round(data);
        let count = data.shuffle_order.len() as i64;
        let next = (data.shuffle_index as i64 + delta as i64).rem_euclid(count) as usize;
        let (work_id, track_id) = data.shuffle_order[next].clone();
        let Some((work_index, track_index)) = find_queue_track(data, &work_id, &track_id) else {
            data.shuffle_order.clear();
            return None;
        };
        let fresh_round = delta > 0 && next == 0;
        if !fresh_round {
            data.shuffle_index = next;
        }
        Some(PlannedMove {
            work_index,
            track_index,
            autoplay,
            fresh_round,
        })
    } else {
        let position = queue_position(&data.works, data.work_index, data.track_index)? as i64;
        let next = (position + delta as i64).rem_euclid(queue.len() as i64) as usize;
        let (work_index, track_index) = queue[next];
        Some(PlannedMove {
            work_index,
            track_index,
            autoplay,
            fresh_round: false,
        })
    }
}

fn plan_track_end(data: &mut Data) -> Option<PlannedMove> {
    let queue = flat_queue(&data.works);
    let position = queue_position(&data.works, data.work_index, data.track_index)?;
    let current = PlannedMove {
        work_index: data.work_index,
        track_index: data.track_index,
        autoplay: true,
        fresh_round: false,
    };
    let other = |(work_index, track_index)| PlannedMove {
        work_index,
        track_index,
        ..current
    };
    match current_play_mode(data) {
        PlayMode::RepeatOne => Some(current),
        PlayMode::Sequence => Some(queue.get(position + 1).copied().map(other).unwrap_or(
            PlannedMove {
                autoplay: false,
                ..current
            },
        )),
        PlayMode::ListLoop => Some(other(queue[(position + 1) % queue.len()])),
        PlayMode::Shuffle => {
            ensure_shuffle_round(data);
            let count = data.shuffle_order.len();
            if count <= 1 {
                return Some(current);
            }
            let next = (data.shuffle_index + 1) % count;
            let (work_id, track_id) = data.shuffle_order[next].clone();
            let Some((work_index, track_index)) = find_queue_track(data, &work_id, &track_id)
            else {
                data.shuffle_order.clear();
                return None;
            };
            let fresh_round = next == 0;
            if !fresh_round {
                data.shuffle_index = next;
            }
            Some(PlannedMove {
                work_index,
                track_index,
                autoplay: true,
                fresh_round,
            })
        }
    }
}

fn preferences_view(prefs: &Persisted) -> PreferencesView {
    PreferencesView {
        glow_enabled: prefs.glow_enabled,
        glow_intensity: prefs.glow_intensity,
        relief_enabled: prefs.relief_enabled,
        relief_depth: prefs.relief_depth,
        spatial_amount: prefs.spatial_amount,
        auto_organize: prefs.auto_organize,
        identity_migration_notice: if prefs.collision_migration.notices.is_empty() {
            None
        } else {
            Some(prefs.collision_migration.notices.join("\n"))
        },
        sentence: SentenceSettings {
            before_ms: prefs.sentence_before_ms,
            after_ms: prefs.sentence_after_ms,
            pause_ms: prefs.sentence_pause_ms,
            repeats: prefs.sentence_repeats,
        },
    }
}

/// Cheap identity for the catalogue-facing part of a snapshot. The listening
/// UI polls playback several times a second; deep-cloning every subtitle cue
/// on each poll would make a large library progressively more expensive.
fn library_hash(root: &str, works: &[WorkView]) -> u64 {
    let mut hasher = DefaultHasher::new();
    root.hash(&mut hasher);
    works.len().hash(&mut hasher);
    for work in works {
        work.id.hash(&mut hasher);
        work.title.hash(&mut hasher);
        work.directory.hash(&mut hasher);
        work.selected_art.hash(&mut hasher);
        work.artworks.hash(&mut hasher);
        work.tracks.len().hash(&mut hasher);
        for track in &work.tracks {
            track.id.hash(&mut hasher);
            track.title.hash(&mut hasher);
            track.audio_path.hash(&mut hasher);
            track.subtitle_name.hash(&mut hasher);
            track.subtitle_status.hash(&mut hasher);
            track.subtitle_error.hash(&mut hasher);
            track.offset_ms.to_bits().hash(&mut hasher);
            track.played.hash(&mut hasher);
            for cue in &track.cues {
                cue.start.to_bits().hash(&mut hasher);
                cue.end.to_bits().hash(&mut hasher);
                cue.lines.hash(&mut hasher);
                cue.open_ended.hash(&mut hasher);
            }
        }
    }
    hasher.finish()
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StateSource {
    Primary,
    Backup,
    LegacyText,
    FreshDefault,
}

struct LoadedState {
    prefs: Persisted,
    #[allow(dead_code)]
    source: StateSource,
    warning: Option<String>,
    storage_blocked: bool,
}

fn state_label(path: &Path) -> String {
    path.file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| "state.unreadable.json".into())
}

/// `Path::exists()` collapses "missing" and "could not check" into `false`,
/// which would let a metadata error look like a missing file and risk
/// overwriting the still-present settings. Keep those cases distinct.
fn state_probe_blocked(label: &str, error: &std::io::Error) -> LoadedState {
    LoadedState {
        prefs: Persisted::default(),
        source: StateSource::FreshDefault,
        warning: Some(format!(
            "无法确认{label}是否存在（{error}）。为免覆盖可能仍在的原设置，本次先用默认设置，并且不会写入设置；请检查数据目录的权限或路径。"
        )),
        storage_blocked: true,
    }
}

/// Resolve the one settings snapshot this launch will use, in this order:
/// valid primary, valid backup, legacy text, defaults. A damaged copy is
/// moved aside before it could ever be overwritten, and when it cannot be
/// moved aside the launch is read-only instead of clobbering it.
fn load_state(directory: &Path, legacy: Option<&Path>) -> LoadedState {
    let primary = directory.join("state.json");
    let backup = directory.join("state.json.bak");
    let primary_exists = match primary.try_exists() {
        Ok(exists) => exists,
        Err(error) => return state_probe_blocked("主设置文件", &error),
    };
    if primary_exists {
        match Persisted::read_checked(&primary) {
            Ok(prefs) => {
                return LoadedState {
                    prefs,
                    source: StateSource::Primary,
                    warning: None,
                    storage_blocked: false,
                };
            }
            Err(reason) => match prefs::quarantine_unreadable(&primary) {
                Ok(saved) => {
                    let name = state_label(&saved);
                    eprintln!("[muran] unreadable settings preserved as {name}: {reason}");
                    let backup_exists = match backup.try_exists() {
                        Ok(exists) => exists,
                        Err(error) => return state_probe_blocked("备份设置", &error),
                    };
                    if backup_exists {
                        match Persisted::read_checked(&backup) {
                            Ok(prefs) => {
                                return LoadedState {
                                    prefs,
                                    source: StateSource::Backup,
                                    warning: Some(format!(
                                        "上次的设置没能读懂（{reason}）。原文件已保留为「{name}」，本次已从上一份可用备份恢复。"
                                    )),
                                    storage_blocked: false,
                                };
                            }
                            Err(backup_reason) => {
                                return match prefs::quarantine_unreadable(&backup) {
                                    Ok(saved_backup) => {
                                        let backup_name = state_label(&saved_backup);
                                        eprintln!("[muran] unreadable settings backup preserved as {backup_name}: {backup_reason}");
                                        LoadedState {
                                            prefs: Persisted::default(),
                                            source: StateSource::FreshDefault,
                                            warning: Some(format!(
                                                "上次的设置与备份都没能读懂（主设置：{reason}；备份：{backup_reason}）。两份原文件已分别保留为「{name}」和「{backup_name}」，本次先用默认设置。"
                                            )),
                                            storage_blocked: false,
                                        }
                                    }
                                    Err(error) => LoadedState {
                                        prefs: Persisted::default(),
                                        source: StateSource::FreshDefault,
                                        warning: Some(format!(
                                            "上次的设置与备份都没能读懂（主设置：{reason}；备份：{backup_reason}）。主设置原文件已保留为「{name}」，但备份没能安全移开（{error}）。为免覆盖它，本次不会写入设置；请检查数据目录权限。"
                                        )),
                                        storage_blocked: true,
                                    },
                                };
                            }
                        }
                    }
                    return LoadedState {
                        prefs: Persisted::default(),
                        source: StateSource::FreshDefault,
                        warning: Some(format!(
                            "上次的设置没能读懂（{reason}）。原文件已保留为「{name}」，本次先用默认设置。"
                        )),
                        storage_blocked: false,
                    };
                }
                Err(error) => {
                    eprintln!("[muran] could not preserve unreadable settings: {error}");
                    let backup_exists = match backup.try_exists() {
                        Ok(exists) => exists,
                        Err(probe_error) => return state_probe_blocked("备份设置", &probe_error),
                    };
                    if backup_exists {
                        if let Ok(prefs) = Persisted::read_checked(&backup) {
                            return LoadedState {
                                prefs,
                                source: StateSource::Backup,
                                warning: Some(format!(
                                    "上次的设置没能读懂（{reason}），也没能安全移开（{error}）。已改用上一份可用备份只读打开；为免覆盖原设置，本次不会写入设置。请检查数据目录权限。"
                                )),
                                storage_blocked: true,
                            };
                        }
                    }
                    return LoadedState {
                        prefs: Persisted::default(),
                        source: StateSource::FreshDefault,
                        warning: Some(format!(
                            "上次的设置没能读懂（{reason}），也没能安全移开（{error}）。为免覆盖它，本次不会写入设置；请检查数据目录权限。"
                        )),
                        storage_blocked: true,
                    };
                }
            },
        }
    }
    // A missing primary must not fall through to the legacy text importer or
    // defaults while a backup exists; that would also overwrite the backup
    // with defaults on the first save.
    let backup_exists = match backup.try_exists() {
        Ok(exists) => exists,
        Err(error) => return state_probe_blocked("备份设置", &error),
    };
    if backup_exists {
        return match Persisted::read_checked(&backup) {
            Ok(prefs) => LoadedState {
                prefs,
                source: StateSource::Backup,
                warning: Some(
                    "上次的主设置文件不见了，本次已从上一份可用备份恢复。".into(),
                ),
                storage_blocked: false,
            },
            Err(reason) => match prefs::quarantine_unreadable(&backup) {
                Ok(saved) => {
                    let name = state_label(&saved);
                    eprintln!("[muran] unreadable settings backup preserved as {name}: {reason}");
                    LoadedState {
                        prefs: Persisted::default(),
                        source: StateSource::FreshDefault,
                        warning: Some(format!(
                            "上次的主设置文件不见了，备份也没能读懂（{reason}）。原备份已保留为「{name}」，本次先用默认设置。"
                        )),
                        storage_blocked: false,
                    }
                }
                Err(error) => LoadedState {
                    prefs: Persisted::default(),
                    source: StateSource::FreshDefault,
                    warning: Some(format!(
                        "上次的主设置文件不见了，备份也没能读懂（{reason}），也没能安全移开（{error}）。为免覆盖它，本次不会写入设置；请检查数据目录权限。"
                    )),
                    storage_blocked: true,
                },
            },
        };
    }
    if let Some(path) = legacy {
        if let Some((prefs, _)) = prefs::import_legacy(path) {
            eprintln!("[muran] imported legacy settings from {}", path.display());
            return LoadedState {
                prefs,
                source: StateSource::LegacyText,
                warning: None,
                storage_blocked: false,
            };
        }
    }
    LoadedState {
        prefs: Persisted::default(),
        source: StateSource::FreshDefault,
        warning: None,
        storage_blocked: false,
    }
}

fn legacy_state_path() -> Option<PathBuf> {
    std::env::var("MURAN_LEGACY_STATE")
        .ok()
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("播放器设置.txt")))
        })
}

/// Work/track ids only identify a track inside one listening root. Resolving
/// links and Win32 path spelling keeps "choose the same folder again" working
/// without letting an identical relative layout in another collection inherit
/// the old track and its position.
fn root_identity(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let display = library::display_path(&canonical);
    if cfg!(windows) {
        display.to_lowercase()
    } else {
        display
    }
}

fn same_listening_root(recorded: Option<&str>, candidate: &Path) -> bool {
    let Some(recorded) = recorded else {
        return false;
    };
    root_identity(Path::new(recorded)) == root_identity(candidate)
}

impl Runtime {
    pub fn new(app_data: Option<PathBuf>) -> Self {
        let directory = prefs::data_directory(app_data);
        let loaded = load_state(&directory, legacy_state_path().as_deref());
        let storage_warning = loaded.warning;
        let storage_blocked = loaded.storage_blocked;
        let mut prefs = loaded.prefs;
        if let Ok(explicit) = std::env::var("MURAN_ROOT") {
            if !explicit.trim().is_empty() {
                if !same_listening_root(prefs.root.as_deref(), Path::new(&explicit)) {
                    // Work/track ids and their position only describe a track
                    // inside the root that produced them. A debugging root
                    // override is a different collection unless it resolves to
                    // the saved directory itself.
                    prefs.work_id = None;
                    prefs.track_id = None;
                    prefs.position_ms = 0.0;
                }
                prefs.root = Some(explicit);
            }
        }
        let engine = AudioEngine::new(prefs.volume, prefs.muted, false);
        engine.params().set_profile(tone_profile(&prefs.tone));
        engine.params().set_spatial(prefs.spatial_amount);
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
            sentence_loop: None,
            storage_warning,
            storage_save_warning: None,
            storage_blocked,
            root_epoch: 0,
            shuffle_order: Vec::new(),
            shuffle_index: 0,
            shuffle_seed: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos() as u64)
                .unwrap_or(0x4D55_5241_4E31_3138),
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
            let hold_ambiguous_resume = resume.collision_migration.resume_choice_pending;
            let _ = runtime.open_root(
                &root,
                Some((resume.work_id, resume.track_id, resume.position_ms)),
                !hold_ambiguous_resume,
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
            let warning = format!(
                "{error}。当前听到的声音不受影响，但这次更改可能无法在重启后保留；请检查磁盘空间或数据目录权限。"
            );
            data.storage_warning = Some(warning.clone());
            data.storage_save_warning = Some(warning);
        } else if let Some(save_warning) = data.storage_save_warning.take() {
            if let Some(current) = data.storage_warning.clone() {
                data.storage_warning = if current == save_warning {
                    None
                } else if let Some(rest) = current.strip_prefix(save_warning.as_str()) {
                    let rest = rest.trim_start();
                    (!rest.is_empty()).then(|| rest.to_string())
                } else {
                    Some(current)
                };
            }
        }
        self.inner.engine.params().set_volume(data.prefs.volume);
        self.inner.engine.params().set_muted(data.prefs.muted);
        self.inner
            .engine
            .params()
            .set_profile(tone_profile(&data.prefs.tone));
        self.inner
            .engine
            .params()
            .set_spatial(data.prefs.spatial_amount);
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
            // The loop is gone because its window can no longer be resolved.
            // Do not leave a play intent pointing at a paused decoder.
            self.resume_play_intent_if_lost(data);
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
        self.resume_play_intent_if_lost(data);
    }

    /// A seek, loop exit/re-anchor or subtitle replacement can remove the
    /// sentence rest that justified a paused decoder while `playing` still
    /// expresses the user's intent. Restore the engine (or surface an error)
    /// instead of leaving the icon and the audio disagreeing. A legitimate
    /// waiting loop and a natural end are left alone; during recovery
    /// `AudioEngine::ensure_playing` records the intent without touching the
    /// output-retry schedule. Only an explicit play click retries immediately.
    fn resume_play_intent_if_lost(&self, data: &mut Data) {
        if !data.playing || data.error.is_some() || data.works.is_empty() {
            return;
        }
        if data
            .sentence_loop
            .as_ref()
            .is_some_and(|state| state.waiting_until.is_some())
        {
            return;
        }
        if self.inner.engine.is_playing() || self.inner.engine.ended() {
            return;
        }
        match self.inner.engine.ensure_playing() {
            Ok(()) => {}
            Err(message) => {
                data.playing = false;
                data.error = Some(message);
                data.sentence_loop = None;
            }
        }
    }

    fn open_root(
        &self,
        root: &Path,
        restore: Option<(Option<String>, Option<String>, f64)>,
        autoplay: bool,
    ) -> Result<(), String> {
        let mut autoplay = autoplay;
        let new_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let display_root = library::display_path(&new_root);
        let resuming_saved_root = restore.is_some();
        let (mut scan_prefs, binding_cache, epoch, mut old_ids) = {
            let mut data = self.lock();
            data.root_epoch = data.root_epoch.wrapping_add(1);
            let epoch = data.root_epoch;
            // Work/track ids are hashes of root-relative paths. They collide
            // across different collections (even when both hold the same
            // content), so a resume identity and its position may only be
            // applied inside the root that recorded them.
            let ids = if same_listening_root(data.prefs.root.as_deref(), &new_root) {
                restore.or_else(|| {
                    Some((
                        data.prefs.work_id.clone(),
                        data.prefs.track_id.clone(),
                        data.prefs.position_ms,
                    ))
                })
            } else {
                None
            };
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
                    let migration = identity::migrate_legacy_collisions(
                        &new_root,
                        &mut data.prefs,
                        &library.works,
                    );
                    if migration.changed {
                        match migration.resume {
                            identity::ResumeOutcome::Remapped {
                                work_id,
                                track_id,
                                position_ms,
                            } => {
                                if track_id.is_none() {
                                    autoplay = false;
                                }
                                old_ids = Some((work_id, track_id, position_ms))
                            }
                            identity::ResumeOutcome::Ambiguous => {
                                old_ids = None;
                                autoplay = false;
                            }
                            identity::ResumeOutcome::Untouched => {}
                        }
                        scan_prefs = data.prefs.clone();
                        drop(data);
                        continue;
                    }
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
                    self.load_track_locked(&mut data, wi, ti, autoplay, start);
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
        // An ambiguous old resume is held until the listener chooses or starts
        // playback explicitly. Those actions clear this flag before loading;
        // every other caller (launch fallback, rescan recovery, a failed
        // decoder's retry) must not turn that hold into autoplay by accident.
        let autoplay = autoplay && !data.prefs.collision_migration.resume_choice_pending;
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
        data.sentence_loop = None;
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
                    match self.inner.engine.ensure_playing() {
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
            preferences: preferences_view(&data.prefs),
        }
    }

    /// Identity of the runtime's catalogue view, or `None` when it is empty.
    /// Callers compare this cheap token with the one from their last full
    /// snapshot before deciding whether another deep clone is necessary.
    pub fn library_token(&self) -> Option<u64> {
        let data = self.lock();
        if data.works.is_empty() {
            return None;
        }
        Some(library_hash(
            data.prefs.root.as_deref().unwrap_or_default(),
            &data.works,
        ))
    }

    pub fn library_view_token(library: &LibraryView) -> u64 {
        library_hash(&library.root, &library.works)
    }

    /// Refresh the frequently changing fields in an existing snapshot without
    /// cloning `works` or its subtitle cues. The caller first verifies that
    /// `library_token` still equals the library already held in the snapshot.
    pub fn refresh_live(&self, snapshot: &mut Snapshot) {
        let data = self.lock();
        let params = self.inner.engine.params();
        let audio_recovering = self.inner.engine.is_recovering();
        snapshot.playback = playback_view(&data, &params, audio_recovering);
        snapshot.root = data.prefs.root.clone();
        snapshot.notes = data.prefs.notes.clone();
        snapshot.preferences = preferences_view(&data.prefs);
    }

    /// Latest window of the processed stereo output for the tuner page. It is
    /// intentionally read directly from the engine rather than copied into
    /// every playback snapshot: only the visualizer needs this detail.
    pub fn audio_analysis(&self) -> crate::audio::AudioAnalysis {
        self.inner.engine.params().analysis()
    }

    pub fn emit<E: AppEvents>(&self, app: &E) -> PlaybackView {
        let view = {
            let data = self.lock();
            playback_view(
                &data,
                &self.inner.engine.params(),
                self.inner.engine.is_recovering(),
            )
        };
        app.playback_changed(&view);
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

    pub fn begin_transfer<E: AppEvents>(
        &self,
        app: &E,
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
    fn transfer_completion<E: AppEvents>(&self, app: &E) -> Box<dyn FnOnce() + Send> {
        let runtime = self.clone();
        let events = app.clone();
        Box::new(move || match runtime.rescan() {
            Ok(snapshot) => events.library_changed(snapshot),
            Err(error) => eprintln!("failed to refresh library after receive: {error}"),
        })
    }

    pub fn transfers(&self) -> Vec<TransferView> {
        self.inner.transfers.views()
    }

    pub fn pause_transfer(&self, id: &str) -> Result<(), String> {
        self.inner.transfers.pause(id)
    }

    pub fn resume_transfer<E: AppEvents>(&self, app: &E, id: &str) -> Result<(), String> {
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
        self.select_folder(&folder)
    }

    /// Choose the next listening folder while keeping the intent the user
    /// actually left behind. A paused pick stays paused and a playing pick
    /// keeps playing. The old track and position are only restored when the
    /// folder resolves to the same root; another collection (even with the
    /// same relative names) starts its first track at zero.
    fn select_folder(&self, folder: &Path) -> Result<Snapshot, String> {
        let (restore, autoplay) = {
            let mut data = self.lock();
            let waiting = data
                .sentence_loop
                .as_ref()
                .is_some_and(|state| state.waiting_until.is_some());
            let position = if data.playing && !waiting {
                self.inner.engine.position_ms().max(0.0)
            } else {
                data.position_ms
            };
            let work = data.works.get(data.work_index).map(|work| work.id.clone());
            let track = current_track(&data).map(|track| track.id.clone());
            (
                if work.is_some() && track.is_some() {
                    Some((work, track, position))
                } else {
                    // An explicit choice with nothing to restore is not a
                    // saved-root resume. `open_root` must report an empty
                    // folder instead of accepting it silently.
                    None
                },
                data.playing,
            )
        };
        self.open_root(folder, restore, autoplay)?;
        Ok(self.snapshot())
    }

    pub fn rescan(&self) -> Result<Snapshot, String> {
        let (root, mut scan_prefs, binding_cache, epoch) = {
            let mut data = self.lock();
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
                self.open_root(&root, Some(resume), true)?;
                return Ok(self.snapshot());
            }
            (
                root,
                data.prefs.clone(),
                data.directory.join("字幕绑定"),
                data.root_epoch,
            )
        };
        let mut pending_migration_resume = None;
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
                    let migration =
                        identity::migrate_legacy_collisions(&root, &mut data.prefs, &library.works);
                    if migration.changed {
                        if !matches!(&migration.resume, identity::ResumeOutcome::Untouched) {
                            pending_migration_resume = Some(migration.resume);
                        }
                        scan_prefs = data.prefs.clone();
                        drop(data);
                        continue;
                    }
                    let mut current_work = data.works.get(data.work_index).map(|w| w.id.clone());
                    let mut current_track = current_track(&data).map(|t| t.id.clone());
                    let mut position = data.position_ms;
                    let mut migration_blocked_autoplay = false;
                    let migration_intervened = pending_migration_resume.is_some();
                    if let Some(resume) = pending_migration_resume.take() {
                        match resume {
                            identity::ResumeOutcome::Remapped {
                                work_id,
                                track_id,
                                position_ms,
                            } => {
                                if track_id.is_none() {
                                    migration_blocked_autoplay = true;
                                }
                                current_work = work_id;
                                current_track = track_id;
                                position = position_ms;
                            }
                            identity::ResumeOutcome::Ambiguous => {
                                current_work = None;
                                current_track = None;
                                migration_blocked_autoplay = true;
                            }
                            identity::ResumeOutcome::Untouched => {}
                        }
                    }
                    let was_playing = data.playing && !migration_blocked_autoplay;
                    let had_error = data.error.is_some();
                    let same = current_work.is_some()
                        && current_track.is_some()
                        && library.works.iter().any(|w| {
                            Some(&w.id) == current_work.as_ref()
                                && w.tracks
                                    .iter()
                                    .any(|t| Some(&t.id) == current_track.as_ref())
                        });
                    if had_error && !same && !migration_intervened {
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
                            self.resume_play_intent_if_lost(&mut data);
                        }
                    } else {
                        data.sentence_loop = None;
                        data.error = None;
                        let (wi, ti) = (0, 0);
                        self.load_track_locked(&mut data, wi, ti, !migration_blocked_autoplay, 0.0);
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
            if data.prefs.collision_migration.resume_choice_pending {
                data.prefs.collision_migration.resume_choice_pending = false;
                self.save(&mut data);
            }
            return Ok(());
        }
        data.prefs.collision_migration.resume_choice_pending = false;
        let autoplay = data.playing || data.error.is_some();
        self.load_track_locked(&mut data, index, 0, autoplay, 0.0);
        if current_play_mode(&data) == PlayMode::Shuffle {
            data.shuffle_order.clear();
            anchor_shuffle_round(&mut data);
        }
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
        data.prefs.collision_migration.resume_choice_pending = false;
        let autoplay = data.playing || data.error.is_some();
        let wi = data.work_index;
        self.load_track_locked(&mut data, wi, index, autoplay, 0.0);
        if current_play_mode(&data) == PlayMode::Shuffle {
            data.shuffle_order.clear();
            anchor_shuffle_round(&mut data);
        }
        self.save(&mut data);
        Ok(())
    }

    pub fn step(&self, delta: i32) -> Result<(), String> {
        let mut data = self.lock();
        self.step_locked(&mut data, delta)?;
        Ok(())
    }

    fn step_locked(&self, data: &mut Data, delta: i32) -> Result<(), String> {
        let Some(plan) = plan_manual_step(data, delta) else {
            return Ok(());
        };
        data.prefs.collision_migration.resume_choice_pending = false;
        self.load_track_locked(data, plan.work_index, plan.track_index, plan.autoplay, 0.0);
        if plan.fresh_round {
            // Walking onto the head of the queue starts a new shuffled round.
            anchor_shuffle_round(data);
        }
        self.save(data);
        Ok(())
    }

    /// Change the end-of-track order live. Selecting a mode never pauses,
    /// seeks, changes the current track or alters the sound profile.
    pub fn set_play_mode(&self, mode: &str) -> Result<PlayMode, String> {
        let mode = PlayMode::parse(mode).ok_or_else(|| "没有这种播放顺序".to_string())?;
        let mut data = self.lock();
        let previous = current_play_mode(&data);
        data.prefs.play_mode = mode.as_str().into();
        if mode == PlayMode::Shuffle && previous != PlayMode::Shuffle {
            data.shuffle_order.clear();
            data.shuffle_index = 0;
            ensure_shuffle_round(&mut data);
        }
        self.save(&mut data);
        Ok(mode)
    }

    pub fn cycle_play_mode(&self) -> Result<PlayMode, String> {
        let next = current_play_mode(&self.lock()).next();
        self.set_play_mode(next.as_str())
    }

    /// Called only after the decoder has signalled exhaustion and any active
    /// subtitle repeats have finished. Manual previous/next goes through
    /// `step_locked`, so repeat-one never traps an explicit skip.
    fn advance_after_end_locked(&self, data: &mut Data) {
        let Some(plan) = plan_track_end(data) else {
            data.playing = false;
            return;
        };
        self.load_track_locked(data, plan.work_index, plan.track_index, plan.autoplay, 0.0);
        if plan.fresh_round {
            // Never replay the same track twice in a row while the library
            // has another track: the new round begins with the one just loaded.
            anchor_shuffle_round(data);
        }
    }

    fn toggle_play_locked(&self, data: &mut Data) -> Result<(), String> {
        if data.works.is_empty() {
            return Ok(());
        }
        data.prefs.collision_migration.resume_choice_pending = false;
        if data.error.is_some() {
            self.load_track_locked(data, data.work_index, data.track_index, true, 0.0);
        } else if data.playing {
            data.position_ms = self.inner.engine.position_ms();
            let breath_before_pause = self.inner.engine.params().breath();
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
                self.save(data);
                return Ok(());
            }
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
        // Dropping the loop also drops its rest excuse. If play was intended,
        // the decoder must be running again after this seek, not on the next
        // click or the next tick.
        self.resume_play_intent_if_lost(&mut data);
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
            preferences: preferences_view(&data.prefs),
        }
    }

    pub fn nudge_offset(&self, delta_ms: f64) -> Result<(), String> {
        self.nudge_offset_changed(delta_ms).map(|_| ())
    }

    /// Nudge one track's subtitle offset and report whether the clamped value
    /// actually changed. Callers use this to avoid announcing an adjustment at
    /// the bounds. Keeping the older method as a wrapper preserves its
    /// existing callers.
    pub fn nudge_offset_changed(&self, delta_ms: f64) -> Result<bool, String> {
        if !delta_ms.is_finite() {
            return Ok(false);
        }
        let mut data = self.lock();
        let (wi, ti) = (data.work_index, data.track_index);
        let (id, value, previous) = {
            let Some(track) = data.works.get_mut(wi).and_then(|w| w.tracks.get_mut(ti)) else {
                return Ok(false);
            };
            let previous = track.offset_ms;
            track.offset_ms = (track.offset_ms + delta_ms).clamp(-30_000.0, 30_000.0);
            if track.offset_ms.abs() < 0.5 {
                track.offset_ms = 0.0;
            }
            (track.id.clone(), track.offset_ms, previous)
        };
        if value.abs() < 0.5 {
            data.prefs.offsets.remove(&id);
        } else {
            data.prefs.offsets.insert(id, value);
        }
        self.reanchor_sentence_loop(&mut data);
        self.save(&mut data);
        Ok(value != previous)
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
        self.apply_chosen_subtitle(&track.id, original_name, cues, hash)
    }

    fn apply_chosen_subtitle(
        &self,
        track_id: &str,
        original_name: String,
        cues: Vec<crate::model::Cue>,
        hash: String,
    ) -> Result<Option<String>, String> {
        let mut data = self.lock();
        let Some(target) = data
            .works
            .iter_mut()
            .flat_map(|work| work.tracks.iter_mut())
            .find(|item| item.id == track_id)
        else {
            return Err("这首曲目已经不在馆藏里，本次未更改字幕。".into());
        };
        target.subtitle_name = Some(original_name.clone());
        target.subtitle_status = "loaded".into();
        target.subtitle_error = None;
        target.cues = cues;
        data.prefs.bindings.insert(track_id.to_string(), hash);
        data.prefs
            .binding_names
            .insert(track_id.to_string(), original_name.clone());
        data.prefs.legacy_bindings.remove(track_id);
        // A loop's cue index belongs to the list it was chosen from. Once
        // that list is replaced the index is meaningless, so end the loop in
        // this same action and restore ordinary playback if it was resting.
        // A dialog can return after another track became current; never clear
        // a loop that belongs to that newer track.
        let still_current = current_track(&data).is_some_and(|track| track.id == track_id);
        if still_current {
            data.sentence_loop = None;
            self.resume_play_intent_if_lost(&mut data);
        }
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

    pub fn set_spatial_amount(&self, amount: f32) -> Result<Snapshot, String> {
        if !amount.is_finite() {
            return Err("颅内声场强度需要一个有效的数值".into());
        }
        let mut data = self.lock();
        data.prefs.spatial_amount = amount.clamp(0.0, 1.0);
        self.inner
            .engine
            .params()
            .set_spatial(data.prefs.spatial_amount);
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
        data.prefs.collision_migration.resume_choice_pending = false;
        self.load_track_locked(&mut data, work_index, track_index, true, note.position_ms);
        if let Some(message) = data.error.clone() {
            return Err(message);
        }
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
        if data.sentence_loop.take().is_some() {
            // Turning the loop off (including during its pause) keeps the
            // play intent alive only if the engine is actually running again.
            self.resume_play_intent_if_lost(&mut data);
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
        data.prefs.collision_migration.resume_choice_pending = false;
        self.save(&mut data);
        Ok(())
    }

    /// Seek to a neighbouring subtitle while leaving the choice to loop or not
    /// to the existing state. In a loop the new sentence begins at pass one.
    pub fn sentence_step(&self, delta: i32) -> Result<(), String> {
        self.sentence_step_moved(delta).map(|_| ())
    }

    /// Seek to a neighbouring subtitle and report whether it found and moved
    /// to a configured sentence window. An unavailable neighbour is a quiet
    /// no-op, not a success worth announcing.
    pub fn sentence_step_moved(&self, delta: i32) -> Result<bool, String> {
        if delta == 0 {
            return Ok(false);
        }
        let mut data = self.lock();
        if data.works.is_empty() || data.error.is_some() {
            return Ok(false);
        }
        let track = current_track(&data).cloned().ok_or("还没有选中的曲目")?;
        if track.cues.is_empty() {
            return Ok(false);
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
            return Ok(false);
        };
        let Some(window) = sentence_window(&track, target, &data.prefs, data.duration_ms) else {
            return Ok(false);
        };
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
        Ok(true)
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
                match self.inner.engine.ensure_playing() {
                    Ok(()) => {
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
                match self.inner.engine.ensure_playing() {
                    Ok(()) => {}
                    Err(message) => {
                        if self.inner.engine.ended() {
                            // The normal end-of-track branch below advances
                            // to the next local track.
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
        }
    }

    pub fn tick<E: AppEvents>(&self, app: &E) {
        if self.inner.stopping.load(Ordering::Relaxed) {
            return;
        }
        let mut data = self.lock();
        if data.works.is_empty() {
            return;
        }
        if let Err(message) = self.inner.engine.maintain_output() {
            data.playing = false;
            data.sentence_loop = None;
            data.position_ms = self.inner.engine.position_ms();
            data.error = Some(message);
            self.save(&mut data);
        } else if data.playing {
            self.advance_sentence_loop(&mut data);
            // `advance_sentence_loop` can end a stale loop because its cue,
            // window or next pass no longer exists. Whatever removed the rest
            // excuse, a surviving play intent must be backed by the engine.
            let had_error = data.error.is_some();
            self.resume_play_intent_if_lost(&mut data);
            if !had_error && data.error.is_some() {
                // A failed revival is a user-visible error state like the
                // other engine failures in this tick; keep it across restart.
                self.save(&mut data);
            }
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
                self.advance_after_end_locked(&mut data);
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
        app.playback_changed(&view);
    }

    pub fn shutdown(&self) -> Result<(), String> {
        self.inner.stopping.store(true, Ordering::SeqCst);
        self.inner.transfers.pause_for_shutdown();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Cue;
    use std::collections::HashSet;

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

    /// A real Runtime over an isolated temp profile. The synthetic work/track
    /// views let the queue planners be exercised without decoding audio; the
    /// end-to-end short-WAV playback check lives in selftest.rs.
    fn queue_runtime(label: &str) -> (Runtime, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!("muran-v118-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let runtime = Runtime::new(Some(base.clone()));
        let make_track = |id: &str| {
            let mut value = track(0.0, 1.0, false, 0.0);
            value.id = id.into();
            value.title = id.into();
            value
        };
        let make_work = |id: &str, tracks: &[&str]| WorkView {
            id: id.into(),
            title: id.into(),
            directory: String::new(),
            tracks: tracks.iter().map(|id| make_track(id)).collect(),
            artworks: Vec::new(),
            selected_art: None,
        };
        let mut data = runtime.lock();
        data.works = vec![
            make_work("w-a", &["a1", "a2"]),
            make_work("w-b", &["b1", "b2", "b3"]),
        ];
        data.work_index = 0;
        data.track_index = 0;
        data.prefs.work_id = Some("w-a".into());
        data.prefs.track_id = Some("a1".into());
        drop(data);
        (runtime, base)
    }

    fn cursor(data: &Data) -> (usize, usize) {
        (data.work_index, data.track_index)
    }

    #[test]
    fn unavailable_sentence_step_and_clamped_offset_report_no_change() {
        let (runtime, base) = queue_runtime("noop-feedback");
        assert!(!runtime.sentence_step_moved(1).unwrap());
        assert!(!runtime.sentence_step_moved(-1).unwrap());
        assert!(!runtime.sentence_step_moved(0).unwrap());

        {
            let mut data = runtime.lock();
            data.works[0].tracks[0].offset_ms = 30_000.0;
            data.prefs.offsets.insert("a1".into(), 30_000.0);
        }
        assert!(!runtime.nudge_offset_changed(25.0).unwrap());
        assert!(!runtime.nudge_offset_changed(f64::NEG_INFINITY).unwrap());
        assert_eq!(runtime.lock().works[0].tracks[0].offset_ms, 30_000.0);

        assert!(runtime.nudge_offset_changed(-25.0).unwrap());
        assert_eq!(runtime.lock().works[0].tracks[0].offset_ms, 29_975.0);
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn sentence_step_reports_a_real_move_and_refreshes_the_loop_window() {
        let (runtime, base) = audio_runtime("sentence-step-moved", 12);
        {
            let mut data = runtime.lock();
            data.works[0].tracks[0].cues = vec![
                Cue {
                    start: 0.0,
                    end: 250.0,
                    lines: vec!["first".into()],
                    open_ended: false,
                },
                Cue {
                    start: 700.0,
                    end: 1_100.0,
                    lines: vec!["second".into()],
                    open_ended: false,
                },
            ];
            data.position_ms = 100.0;
        }
        runtime
            .toggle_sentence_loop()
            .expect("the first cue can enter sentence loop");
        assert!(runtime.sentence_step_moved(1).unwrap());
        {
            let data = runtime.lock();
            assert_eq!(data.position_ms, 700.0);
            let state = data.sentence_loop.as_ref().expect("loop follows the move");
            assert_eq!(
                (state.cue_index, state.pass, state.waiting_until),
                (1, 1, None)
            );
        }
        assert!(!runtime.sentence_step_moved(1).unwrap());
        assert!(runtime.sentence_step_moved(-1).unwrap());
        {
            let data = runtime.lock();
            assert_eq!(data.position_ms, 0.0);
            let state = data.sentence_loop.as_ref().expect("loop follows the move");
            assert_eq!(
                (state.cue_index, state.pass, state.waiting_until),
                (0, 1, None)
            );
        }
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn playback_modes_parse_cycle_persist_and_leave_playback_untouched() {
        for (mode, name) in [
            (PlayMode::Sequence, "sequence"),
            (PlayMode::ListLoop, "list_loop"),
            (PlayMode::RepeatOne, "repeat_one"),
            (PlayMode::Shuffle, "shuffle"),
        ] {
            assert_eq!(PlayMode::parse(name), Some(mode));
            assert_eq!(mode.as_str(), name);
        }
        assert_eq!(PlayMode::parse("random"), None);
        assert_eq!(PlayMode::parse(""), None);
        assert_eq!(PlayMode::ListLoop.next(), PlayMode::RepeatOne);
        assert_eq!(PlayMode::RepeatOne.next(), PlayMode::Shuffle);
        assert_eq!(PlayMode::Shuffle.next(), PlayMode::Sequence);
        assert_eq!(PlayMode::Sequence.next(), PlayMode::ListLoop);

        let (runtime, base) = queue_runtime("modes");
        assert_eq!(current_play_mode(&runtime.lock()), PlayMode::ListLoop);
        {
            let mut data = runtime.lock();
            data.playing = true;
            data.position_ms = 1234.0;
            data.prefs.volume = 0.31;
            data.prefs.muted = true;
            data.prefs.sentence_repeats = 7;
        }
        assert_eq!(runtime.cycle_play_mode().unwrap(), PlayMode::RepeatOne);
        assert_eq!(runtime.cycle_play_mode().unwrap(), PlayMode::Shuffle);
        {
            let data = runtime.lock();
            assert_eq!(cursor(&data), (0, 0));
            assert!(data.playing);
            assert_eq!(data.position_ms, 1234.0);
            assert_eq!(data.prefs.volume, 0.31);
            assert!(data.prefs.muted);
            assert_eq!(data.prefs.sentence_repeats, 7);
            assert_eq!(data.shuffle_order.len(), 5);
            assert_eq!(data.shuffle_index, 0);
            assert_eq!(data.shuffle_order[0], ("w-a".into(), "a1".into()));
        }
        assert_eq!(runtime.cycle_play_mode().unwrap(), PlayMode::Sequence);
        assert_eq!(runtime.cycle_play_mode().unwrap(), PlayMode::ListLoop);
        assert!(runtime.set_play_mode("random").is_err());
        assert_eq!(current_play_mode(&runtime.lock()), PlayMode::ListLoop);
        assert_eq!(runtime.set_play_mode("shuffle").unwrap(), PlayMode::Shuffle);
        drop(runtime);
        let reopened = Runtime::new(Some(base.clone()));
        assert_eq!(reopened.snapshot().playback.play_mode, "shuffle");
        assert_eq!(current_play_mode(&reopened.lock()), PlayMode::Shuffle);
        drop(reopened);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn manual_next_and_previous_walk_the_whole_library_in_every_mode() {
        let (runtime, base) = queue_runtime("manual");
        // Repeat one applies only to natural endings; an explicit skip still
        // crosses from the end of a work into the next work.
        runtime.set_play_mode("repeat_one").unwrap();
        {
            let mut data = runtime.lock();
            data.work_index = 0;
            data.track_index = 1;
            data.error = None;
        }
        runtime.step(1).unwrap();
        assert_eq!(cursor(&runtime.lock()), (1, 0));
        runtime.step(-1).unwrap();
        assert_eq!(cursor(&runtime.lock()), (0, 1));
        runtime.step(1).unwrap();
        runtime.step(1).unwrap();
        runtime.step(1).unwrap();
        assert_eq!(cursor(&runtime.lock()), (1, 2));
        runtime.step(1).unwrap();
        assert_eq!(cursor(&runtime.lock()), (0, 0));
        runtime.step(-1).unwrap();
        assert_eq!(cursor(&runtime.lock()), (1, 2));

        for mode in ["list_loop", "sequence"] {
            runtime.set_play_mode(mode).unwrap();
            {
                let mut data = runtime.lock();
                data.work_index = 0;
                data.track_index = 1;
            }
            runtime.step(1).unwrap();
            assert_eq!(cursor(&runtime.lock()), (1, 0), "{mode} crosses works");
            runtime.step(-1).unwrap();
            assert_eq!(
                cursor(&runtime.lock()),
                (0, 1),
                "{mode} previous crosses back"
            );
            {
                let mut data = runtime.lock();
                data.work_index = 1;
                data.track_index = 2;
            }
            runtime.step(1).unwrap();
            assert_eq!(cursor(&runtime.lock()), (0, 0), "{mode} manual wrap");
            runtime.step(-1).unwrap();
            assert_eq!(cursor(&runtime.lock()), (1, 2));
        }

        let mut data = runtime.lock();
        data.playing = false;
        data.error = None;
        data.work_index = 0;
        data.track_index = 0;
        let paused = plan_manual_step(&mut data, 1).unwrap();
        assert_eq!((paused.work_index, paused.track_index), (0, 1));
        assert!(!paused.autoplay, "a paused manual skip must stay paused");
        assert!(!paused.fresh_round);
        drop(data);
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn natural_endings_follow_each_modes_explicit_policy() {
        let (runtime, base) = queue_runtime("ending");
        let mut data = runtime.lock();
        data.playing = true;
        data.work_index = 0;
        data.track_index = 1;

        data.prefs.play_mode = "repeat_one".into();
        let one = plan_track_end(&mut data).unwrap();
        assert_eq!(
            (
                one.work_index,
                one.track_index,
                one.autoplay,
                one.fresh_round
            ),
            (0, 1, true, false)
        );

        data.prefs.play_mode = "sequence".into();
        let next = plan_track_end(&mut data).unwrap();
        assert_eq!(
            (
                next.work_index,
                next.track_index,
                next.autoplay,
                next.fresh_round
            ),
            (1, 0, true, false)
        );
        data.work_index = 1;
        data.track_index = 2;
        let last = plan_track_end(&mut data).unwrap();
        assert_eq!(
            (
                last.work_index,
                last.track_index,
                last.autoplay,
                last.fresh_round
            ),
            (1, 2, false, false),
            "the final track rewinds paused and replayable"
        );

        data.prefs.play_mode = "list_loop".into();
        let wrap = plan_track_end(&mut data).unwrap();
        assert_eq!(
            (
                wrap.work_index,
                wrap.track_index,
                wrap.autoplay,
                wrap.fresh_round
            ),
            (0, 0, true, false)
        );
        drop(data);
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    fn apply_end_plan(data: &mut Data, plan: PlannedMove) {
        data.work_index = plan.work_index;
        data.track_index = plan.track_index;
        data.playing = plan.autoplay;
        if plan.fresh_round {
            anchor_shuffle_round(data);
        }
    }

    #[test]
    fn shuffle_plays_every_library_track_once_per_round_without_immediate_repeat() {
        let (runtime, base) = queue_runtime("shuffle-rounds");
        let expected: HashSet<(String, String)> = [
            ("w-a", "a1"),
            ("w-a", "a2"),
            ("w-b", "b1"),
            ("w-b", "b2"),
            ("w-b", "b3"),
        ]
        .into_iter()
        .map(|(w, t)| (w.into(), t.into()))
        .collect();
        let mut data = runtime.lock();
        data.prefs.play_mode = "shuffle".into();
        data.playing = true;
        // Enter shuffle from the middle of the second work, as a listener would.
        data.work_index = 1;
        data.track_index = 1;
        data.shuffle_order.clear();
        data.shuffle_index = 0;
        ensure_shuffle_round(&mut data);
        let first_round = data.shuffle_order.clone();
        assert_eq!(first_round.len(), 5);
        assert_eq!(first_round[0], ("w-b".into(), "b2".into()));
        assert_eq!(
            first_round.iter().cloned().collect::<HashSet<_>>(),
            expected
        );
        let mut played = vec![first_round[0].clone()];
        for step in 1..first_round.len() {
            let plan = plan_track_end(&mut data).unwrap();
            assert!(!plan.fresh_round);
            assert!(plan.autoplay);
            assert_eq!(
                (
                    &data.works[plan.work_index].id,
                    &data.works[plan.work_index].tracks[plan.track_index].id
                ),
                (&first_round[step].0, &first_round[step].1)
            );
            assert_eq!(data.shuffle_index, step);
            apply_end_plan(&mut data, plan);
            played.push(first_round[step].clone());
        }
        assert_eq!(
            played.iter().cloned().collect::<HashSet<_>>(),
            expected,
            "one full round visits every track in the flattened library exactly once"
        );
        assert_eq!(played.len(), expected.len());
        let finished_last = first_round[first_round.len() - 1].clone();
        assert_ne!(finished_last, first_round[0], "no immediate repeat at wrap");
        let wrapped = plan_track_end(&mut data).unwrap();
        assert!(wrapped.fresh_round);
        assert!(wrapped.autoplay);
        assert_eq!(
            (
                &data.works[wrapped.work_index].id,
                &data.works[wrapped.work_index].tracks[wrapped.track_index].id
            ),
            (&first_round[0].0, &first_round[0].1),
            "the new round starts with the track that was selected at the wrap"
        );
        apply_end_plan(&mut data, wrapped);
        assert_eq!(data.shuffle_index, 0);
        assert_eq!(data.shuffle_order[0], first_round[0]);
        assert_eq!(data.shuffle_order.len(), 5);
        assert_eq!(
            data.shuffle_order.iter().cloned().collect::<HashSet<_>>(),
            expected,
            "the fresh rounded order still covers the whole library once"
        );
        // The old round's last track is allowed to return later in the fresh
        // shuffle.  What must never happen is the same track on both sides of
        // a boundary.  Check the whole heard order across the wrap, rather
        // than requiring an unrelated position in the new random order.
        let mut heard = played;
        heard.extend(data.shuffle_order.iter().cloned());
        assert!(
            heard.windows(2).all(|pair| pair[0] != pair[1]),
            "a track cannot play twice in a row across a round boundary"
        );

        // A single-track library has nowhere else to go: repeat the track.
        data.works.truncate(1);
        data.works[0].tracks.truncate(1);
        data.work_index = 0;
        data.track_index = 0;
        data.shuffle_order.clear();
        let only = plan_track_end(&mut data).unwrap();
        assert_eq!((only.work_index, only.track_index), (0, 0));
        assert!(only.autoplay);
        assert!(!only.fresh_round);
        assert_eq!(data.shuffle_order.len(), 1);
        drop(data);
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn shuffle_previous_retraces_and_explicit_selection_anchors_a_fresh_round() {
        let (runtime, base) = queue_runtime("shuffle-manual");
        runtime.set_play_mode("shuffle").unwrap();
        let mut data = runtime.lock();
        data.playing = true;
        let order = data.shuffle_order.clone();
        assert_eq!(order.len(), 5);
        let forward = plan_manual_step(&mut data, 1).unwrap();
        assert_eq!((forward.work_index, forward.track_index), {
            let id = &order[1];
            let wi = data.works.iter().position(|w| &w.id == &id.0).unwrap();
            let ti = data.works[wi]
                .tracks
                .iter()
                .position(|t| &t.id == &id.1)
                .unwrap();
            (wi, ti)
        });
        assert!(!forward.fresh_round);
        assert!(forward.autoplay);
        assert_eq!(data.shuffle_index, 1);
        apply_end_plan(&mut data, forward);
        let second = plan_manual_step(&mut data, 1).unwrap();
        assert_eq!(data.shuffle_index, 2);
        apply_end_plan(&mut data, second);
        let back = plan_manual_step(&mut data, -1).unwrap();
        assert_eq!(data.shuffle_index, 1);
        assert_eq!(
            (back.work_index, back.track_index),
            (forward.work_index, forward.track_index)
        );
        // Previous from the first track in the round follows the same round's
        // tail; next from that tail starts a fresh round without a jump.
        data.work_index = 0;
        data.track_index = 0;
        data.shuffle_index = 0;
        let before = plan_manual_step(&mut data, -1).unwrap();
        assert_eq!(data.shuffle_index, 4);
        assert_eq!(
            (
                &data.works[before.work_index].id,
                &data.works[before.work_index].tracks[before.track_index].id
            ),
            (&order[4].0, &order[4].1)
        );
        apply_end_plan(&mut data, before);
        let round = plan_manual_step(&mut data, 1).unwrap();
        assert!(round.fresh_round);
        assert_eq!(
            (
                &data.works[round.work_index].id,
                &data.works[round.work_index].tracks[round.track_index].id
            ),
            (&order[0].0, &order[0].1)
        );
        apply_end_plan(&mut data, round);
        assert_eq!(data.shuffle_index, 0);
        assert_eq!(data.shuffle_order[0], order[0]);
        assert_eq!(
            data.shuffle_order
                .iter()
                .cloned()
                .collect::<HashSet<_>>()
                .len(),
            5
        );
        drop(data);

        // Selecting a specific track or work is an explicit re-anchor: the
        // chosen track is heard now and becomes the head of the new round.
        runtime.select_track("a2").unwrap();
        {
            let data = runtime.lock();
            assert_eq!(cursor(&data), (0, 1));
            assert_eq!(data.shuffle_order[0], ("w-a".into(), "a2".into()));
            assert_eq!(data.shuffle_index, 0);
            assert_eq!(data.shuffle_order.len(), 5);
        }
        runtime.select_work("w-b").unwrap();
        {
            let data = runtime.lock();
            assert_eq!(cursor(&data), (1, 0));
            assert_eq!(data.shuffle_order[0], ("w-b".into(), "b1".into()));
            assert_eq!(data.shuffle_index, 0);
            assert_eq!(data.shuffle_order.len(), 5);
        }
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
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
            manual.open_root(&root, None, true).unwrap_err(),
            library::NO_AUDIO_MESSAGE
        );
        assert_eq!(
            manual.lock().error.as_deref(),
            Some(library::NO_AUDIO_MESSAGE)
        );
        drop(manual);

        // The real chooser route must report the same failure. Previously it
        // fabricated a resume tuple, which made the empty folder look like a
        // saved root and produced no feedback at all.
        let chosen = Runtime::new(Some(base.join("fresh-choice")));
        assert_eq!(
            chosen.select_folder(&root).unwrap_err(),
            library::NO_AUDIO_MESSAGE
        );
        let after = chosen.snapshot();
        assert!(after.library.is_none());
        assert_eq!(
            after.playback.error.as_deref(),
            Some(library::NO_AUDIO_MESSAGE)
        );
        assert_eq!(after.root.as_deref(), Some(saved_root.as_str()));
        drop(chosen);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn caption_merges_every_active_overlap_but_sentence_loop_stays_on_one_cue() {
        let (runtime, base) = queue_runtime("caption-overlap");
        {
            let mut data = runtime.lock();
            let track = &mut data.works[0].tracks[0];
            track.offset_ms = 0.0;
            track.cues = vec![
                Cue {
                    start: 0.0,
                    end: 2_000.0,
                    lines: vec!["first".into()],
                    open_ended: false,
                },
                Cue {
                    start: 1_000.0,
                    end: 3_000.0,
                    lines: vec!["second".into(), "translation".into()],
                    open_ended: false,
                },
                Cue {
                    start: 5_000.0,
                    end: 6_000.0,
                    lines: vec!["later".into()],
                    open_ended: false,
                },
            ];
            data.position_ms = 1_500.0;
            let caption = caption_for(&data).expect("overlap should be visible");
            assert_eq!(caption.lines, vec!["first", "second", "translation"]);
            assert_eq!(caption.start_ms, 0);
            assert_eq!(caption.end_ms, 3_000);

            data.sentence_loop = Some(LoopState {
                cue_index: 1,
                pass: 0,
                waiting_until: None,
            });
            let looped = caption_for(&data).expect("loop cue should stay visible");
            assert_eq!(looped.lines, vec!["second", "translation"]);
            assert_eq!(looped.start_ms, 1_000);
            assert_eq!(looped.end_ms, 3_000);
        }
        let _ = std::fs::remove_dir_all(base);
    }

    #[derive(Clone)]
    struct QuietEvents;

    impl AppEvents for QuietEvents {
        fn playback_changed(&self, _view: &PlaybackView) {}
        fn library_changed(&self, _snapshot: Snapshot) {}
        fn classical_progress_changed(&self, _progress: &crate::classical::ClassicalProgress) {}
    }

    fn skip_without_audio_endpoint() -> bool {
        let available = crate::audio::audio_output_is_available_for_test();
        if !available {
            use std::io::Write as _;
            let test_name = std::thread::current()
                .name()
                .unwrap_or("audio playback test")
                .to_owned();
            // libtest hides print output from passing tests. Write directly to
            // the console so the hosted runner's log names every skipped test.
            let _ = writeln!(
                std::io::stderr(),
                "SKIPPED (test environment; no usable Windows audio output endpoint): {test_name}"
            );
        }
        !available
    }

    fn silent_wav(path: &Path, seconds: u32) {
        let sample_rate: u32 = 8_000;
        let frames = sample_rate * seconds;
        let data_len = frames * 2;
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.resize(44 + data_len as usize, 0);
        std::fs::write(path, wav).unwrap();
    }

    #[test]
    fn a_restart_migrates_colliding_preferences_once_and_does_not_guess_the_shared_resume() {
        if skip_without_audio_endpoint() {
            return;
        }
        let base = std::env::temp_dir().join(format!(
            "muran-r21-runtime-collision-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("library");
        let data_dir = base.join("data");
        let first = root.join("Straße");
        let second = root.join("STRASSE");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        for folder in [&first, &second] {
            silent_wav(&folder.join("01.wav"), 3);
            std::fs::write(folder.join("cover.png"), b"image fixture").unwrap();
        }
        let old_work = library::work_id(&root, &first);
        let old_track = library::track_id(&old_work, &first, &first.join("01.wav"));
        let mut prefs = Persisted::default();
        prefs.root = Some(library::normalized(&root));
        prefs.volume = 0.0;
        prefs.muted = true;
        prefs.artworks.insert(old_work.clone(), "cover.png".into());
        prefs.offsets.insert(old_track.clone(), 420.0);
        prefs.played.insert(old_track.clone());
        prefs.work_id = Some(old_work.clone());
        prefs.track_id = Some(old_track.clone());
        prefs.position_ms = 1_234.0;
        prefs.write(&data_dir).unwrap();
        let before = library::scan(&root, &prefs, &data_dir.join("字幕绑定")).unwrap();
        let first_before = before
            .works
            .iter()
            .find(|work| work.title == "Straße")
            .unwrap();
        let second_before = before
            .works
            .iter()
            .find(|work| work.title == "STRASSE")
            .unwrap();
        assert_ne!(first_before.id, old_work);
        assert_ne!(second_before.id, old_work);

        let runtime = Runtime::new(Some(data_dir.clone()));
        {
            let data = runtime.lock();
            assert_eq!(data.works.len(), 2);
            assert!(
                !data.playing,
                "a shared old track id may not auto-play an arbitrary work"
            );
            assert_eq!(data.position_ms, 0.0);
            assert_eq!(data.prefs.collision_migration.notices.len(), 1);
            assert!(data
                .prefs
                .collision_migration
                .archived_resume
                .as_ref()
                .is_some_and(|resume| resume.work_id.as_deref() == Some(old_work.as_str())));
            assert_eq!(
                data.prefs
                    .collision_migration
                    .archived_resume
                    .as_ref()
                    .unwrap()
                    .position_ms,
                1_234.0
            );
            for view in &data.works {
                assert!(view.id != old_work);
                assert_eq!(view.tracks[0].offset_ms, 420.0);
                assert!(view.tracks[0].played);
                assert!(view
                    .selected_art
                    .as_deref()
                    .is_some_and(|art| art.ends_with("cover.png")));
            }
        }
        assert!(runtime
            .snapshot()
            .preferences
            .identity_migration_notice
            .as_deref()
            .is_some_and(|notice| notice.contains("待处理项")));
        drop(runtime);
        let saved = Persisted::read_checked(&data_dir.join("state.json")).unwrap();
        assert_eq!(saved.collision_migration.notices.len(), 1);
        assert_eq!(saved.collision_migration.handled_work_ids.len(), 1);
        assert_eq!(saved.notes.len(), 0);
        assert!(saved.artworks.get(&first_before.id).is_some());
        assert!(saved.artworks.get(&second_before.id).is_some());
        assert_eq!(saved.offsets.get(&first_before.tracks[0].id), Some(&420.0));
        assert_eq!(saved.offsets.get(&second_before.tracks[0].id), Some(&420.0));

        let reopened = Runtime::new(Some(data_dir.clone()));
        {
            let data = reopened.lock();
            assert_eq!(data.works.len(), 2);
            assert_eq!(
                data.prefs.collision_migration.notices.len(),
                1,
                "the handled group is not copied a second time on restart"
            );
            assert_eq!(data.prefs.collision_migration.handled_work_ids.len(), 1);
            assert!(data.prefs.collision_migration.resume_choice_pending);
            assert!(
                !data.playing,
                "the ambiguous resume must stay held after a second process launch"
            );
            assert!(data
                .prefs
                .collision_migration
                .archived_resume
                .as_ref()
                .is_some_and(|resume| resume.position_ms == 1_234.0));
        }
        assert!(reopened
            .snapshot()
            .preferences
            .identity_migration_notice
            .as_deref()
            .is_some_and(|notice| notice.contains("Straße") && notice.contains("STRASSE")));
        drop(reopened);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Start with one ordinary (legacy-id) work, then introduce a second work
    /// whose folded path shares its old identity while the app is running.
    fn collision_rescan_runtime(
        label: &str,
        second_track: &str,
    ) -> (Runtime, std::path::PathBuf, String) {
        let base =
            std::env::temp_dir().join(format!("muran-r21-rescan-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("library");
        let data_dir = base.join("data");
        let first = root.join("Straße");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        silent_wav(&first.join("01.wav"), 3);
        std::fs::write(first.join("cover.png"), b"image fixture").unwrap();
        let old_work = library::work_id(&root, &first);
        let old_track = library::track_id(&old_work, &first, &first.join("01.wav"));
        let mut prefs = Persisted::default();
        prefs.root = Some(library::normalized(&root));
        prefs.volume = 0.0;
        prefs.muted = true;
        prefs.artworks.insert(old_work.clone(), "cover.png".into());
        prefs.offsets.insert(old_track.clone(), 420.0);
        prefs.played.insert(old_track.clone());
        prefs.work_id = Some(old_work.clone());
        prefs.track_id = Some(old_track.clone());
        prefs.position_ms = 1_234.0;
        prefs.write(&data_dir).unwrap();

        let runtime = Runtime::new(Some(data_dir));
        {
            let data = runtime.lock();
            assert_eq!(data.works.len(), 1);
            assert!(data.playing, "the ordinary one-work startup should play");
            assert_eq!(data.position_ms, 1_234.0);
        }
        let second = root.join("STRASSE");
        std::fs::create_dir_all(&second).unwrap();
        silent_wav(&second.join(second_track), 3);
        std::fs::write(second.join("cover.png"), b"image fixture").unwrap();
        (runtime, base, old_work)
    }

    #[test]
    fn rescan_remaps_a_uniquely_identified_resume_when_a_collision_appears() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base, old_work) = collision_rescan_runtime("unique", "02.wav");
        let snapshot = runtime.rescan().unwrap();
        let (expected_work_id, expected_track_id) = {
            let data = runtime.lock();
            assert_eq!(data.works.len(), 2);
            assert!(data.playing, "the identified track should continue playing");
            let view = &data.works[data.work_index];
            assert_eq!(view.title, "Straße");
            assert_ne!(view.id, old_work);
            assert_eq!(data.position_ms, 1_234.0);
            assert_eq!(data.prefs.work_id.as_deref(), Some(view.id.as_str()));
            assert_eq!(
                data.prefs.track_id.as_deref(),
                Some(view.tracks[data.track_index].id.as_str())
            );
            assert!(data
                .prefs
                .collision_migration
                .handled_work_ids
                .contains(&old_work));
            assert!(!data
                .prefs
                .collision_migration
                .notices
                .join("\n")
                .contains("待处理项"));
            (view.id.clone(), view.tracks[data.track_index].id.clone())
        };
        assert!(snapshot
            .preferences
            .identity_migration_notice
            .as_deref()
            .is_some_and(|notice| notice.contains("Straße") && notice.contains("STRASSE")));
        drop(runtime);
        let saved = Persisted::read_checked(&base.join("data").join("state.json")).unwrap();
        assert_eq!(saved.collision_migration.handled_work_ids.len(), 1);
        assert_eq!(saved.work_id.as_deref(), Some(expected_work_id.as_str()));
        assert_eq!(saved.track_id.as_deref(), Some(expected_track_id.as_str()));
        assert_eq!(saved.position_ms, 1_234.0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn rescan_leaves_a_shared_resume_paused_when_a_collision_appears() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base, old_work) = collision_rescan_runtime("ambiguous", "01.wav");
        let snapshot = runtime.rescan().unwrap();
        let default_work_id = {
            let data = runtime.lock();
            assert_eq!(data.works.len(), 2);
            assert!(!data.playing, "a shared old track id must not pick a work");
            assert_eq!(data.position_ms, 0.0);
            assert_eq!(data.prefs.position_ms, 0.0);
            assert!(data.prefs.collision_migration.resume_choice_pending);
            let selected = &data.works[data.work_index];
            assert_eq!(data.prefs.work_id.as_deref(), Some(selected.id.as_str()));
            assert_eq!(
                data.prefs.track_id.as_deref(),
                Some(selected.tracks[data.track_index].id.as_str())
            );
            assert!(data
                .prefs
                .collision_migration
                .handled_work_ids
                .contains(&old_work));
            assert!(data
                .prefs
                .collision_migration
                .notices
                .join("\n")
                .contains("待处理项"));
            for view in &data.works {
                assert_ne!(view.id, old_work);
                assert_eq!(view.tracks[0].offset_ms, 420.0);
                assert!(view.tracks[0].played);
                assert!(view
                    .selected_art
                    .as_deref()
                    .is_some_and(|art| art.ends_with("cover.png")));
            }
            selected.id.clone()
        };
        assert!(snapshot
            .preferences
            .identity_migration_notice
            .as_deref()
            .is_some_and(|notice| notice.contains("待处理项")));
        drop(runtime);
        let saved = Persisted::read_checked(&base.join("data").join("state.json")).unwrap();
        assert_eq!(saved.collision_migration.handled_work_ids.len(), 1);
        assert!(saved.collision_migration.resume_choice_pending);
        assert_eq!(saved.work_id.as_deref(), Some(default_work_id.as_str()));
        assert!(saved
            .collision_migration
            .archived_resume
            .as_ref()
            .is_some_and(|resume| resume.position_ms == 1_234.0));

        // Merely showing the default first entry is not a choice. A second
        // process launch must still hold the pause until the listener acts.
        let reopened = Runtime::new(Some(base.join("data")));
        {
            let data = reopened.lock();
            assert!(!data.playing);
            assert_eq!(data.position_ms, 0.0);
            assert!(data.prefs.collision_migration.resume_choice_pending);
            assert_eq!(
                data.prefs.work_id.as_deref(),
                Some(default_work_id.as_str())
            );
        }
        reopened.toggle_play().unwrap();
        {
            let data = reopened.lock();
            assert!(data.playing);
            assert!(!data.prefs.collision_migration.resume_choice_pending);
        }
        drop(reopened);
        let chosen = Runtime::new(Some(base.join("data")));
        {
            let data = chosen.lock();
            assert!(data.playing, "an explicit play choice ends the hold");
            assert_eq!(
                data.prefs.work_id.as_deref(),
                Some(default_work_id.as_str())
            );
        }
        drop(chosen);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_explicit_sentence_loop_play_releases_the_ambiguous_resume_hold() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base, _old_work) = collision_rescan_runtime("sentence-hold", "01.wav");
        runtime.rescan().unwrap();
        drop(runtime);
        let reopened = Runtime::new(Some(base.join("data")));
        {
            let mut data = reopened.lock();
            assert!(!data.playing);
            assert!(data.prefs.collision_migration.resume_choice_pending);
            data.works[0].tracks[0].cues = vec![
                Cue {
                    start: 0.0,
                    end: 250.0,
                    lines: vec!["first".into()],
                    open_ended: false,
                },
                Cue {
                    start: 700.0,
                    end: 1_100.0,
                    lines: vec!["second".into()],
                    open_ended: false,
                },
            ];
            // Cue times are relative to the migrated 420 ms track offset.
            data.position_ms = 520.0;
        }
        reopened
            .toggle_sentence_loop()
            .expect("the explicit loop action may start playback");
        {
            let data = reopened.lock();
            assert!(data.playing);
            assert!(data.sentence_loop.is_some());
            assert!(!data.prefs.collision_migration.resume_choice_pending);
        }
        drop(reopened);
        let after_play = Runtime::new(Some(base.join("data")));
        assert!(
            after_play.lock().playing,
            "a later launch must remember that the listener explicitly started playback"
        );
        drop(after_play);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn rescan_recovery_cannot_autoplay_a_held_ambiguous_resume() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base, _old_work) = collision_rescan_runtime("rescan-hold", "01.wav");
        runtime.rescan().unwrap();
        {
            let mut data = runtime.lock();
            assert!(!data.playing);
            assert!(data.prefs.collision_migration.resume_choice_pending);
            // Model a decoder that failed after the held first entry was
            // loaded. F5 normally retries the same selection with autoplay.
            data.error = Some("fixture decoder failure".into());
        }
        runtime.rescan().unwrap();
        {
            let data = runtime.lock();
            assert!(!data.playing, "retrying the decoder must keep the hold");
            assert!(data.error.is_none());
            assert!(data.prefs.collision_migration.resume_choice_pending);
        }
        {
            let mut data = runtime.lock();
            data.works.clear();
            data.error = Some("fixture library temporarily unavailable".into());
        }
        runtime.rescan().unwrap();
        {
            let data = runtime.lock();
            assert_eq!(data.works.len(), 2);
            assert!(
                !data.playing,
                "reopening a failed library must keep the hold"
            );
            assert!(data.prefs.collision_migration.resume_choice_pending);
        }
        drop(runtime);
        let reopened = Runtime::new(Some(base.join("data")));
        assert!(!reopened.lock().playing);
        drop(reopened);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A real decoder and a real (muted) audio endpoint over an isolated temp
    /// profile. The sentence-loop tests below must observe the engine, not
    /// just the intent flag that used to disagree with it.
    fn audio_runtime(label: &str, seconds: u32) -> (Runtime, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!("muran-high4-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let wav = base.join("high4-fixture.wav");
        silent_wav(&wav, seconds);
        let runtime = Runtime::new(Some(base.clone()));
        runtime.set_volume(0.0);
        {
            let mut data = runtime.lock();
            let mut value = track(0.0, 400.0, false, 0.0);
            value.id = "high4-audio-track".into();
            value.title = "high4 audio fixture".into();
            value.audio_path = wav.to_string_lossy().to_string();
            data.works = vec![WorkView {
                id: "high4-audio-work".into(),
                title: "high4 audio work".into(),
                directory: base.to_string_lossy().to_string(),
                tracks: vec![value],
                artworks: Vec::new(),
                selected_art: None,
            }];
            data.work_index = 0;
            data.track_index = 0;
            data.prefs.sentence_before_ms = 0;
            data.prefs.sentence_after_ms = 0;
            data.prefs.sentence_pause_ms = 5_000;
            data.prefs.sentence_repeats = 1;
            runtime.load_track_locked(&mut data, 0, 0, false, 0.0);
            assert!(
                data.error.is_none(),
                "fixture failed to load: {:?}",
                data.error
            );
            assert!(
                data.duration_ms > 0.0,
                "the WAV fixture has a decodable duration"
            );
        }
        (runtime, base)
    }

    fn wait_for_loop_rest(runtime: &Runtime) {
        let events = QuietEvents;
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            runtime.tick(&events);
            let resting = runtime
                .lock()
                .sentence_loop
                .as_ref()
                .is_some_and(|state| state.waiting_until.is_some());
            if resting {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the sentence loop never reached its rest"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn seeking_during_a_sentence_rest_resumes_real_playback_without_a_second_click() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base) = audio_runtime("seek-rest", 12);
        {
            let mut data = runtime.lock();
            data.works[0].tracks[0].cues = vec![Cue {
                start: 0.0,
                end: 500.0,
                lines: vec!["一句".into()],
                open_ended: false,
            }];
        }
        runtime
            .toggle_sentence_loop()
            .expect("the cue under the cursor can loop");
        wait_for_loop_rest(&runtime);
        {
            let data = runtime.lock();
            assert!(data.playing, "a rest keeps the play intent");
            assert!(data
                .sentence_loop
                .as_ref()
                .is_some_and(|state| state.waiting_until.is_some()));
            assert!(
                !runtime.inner.engine.is_playing(),
                "the fixture must really be resting at this point"
            );
        }
        // A tick inside the legitimate pause must not be mistaken for a lost engine.
        std::thread::sleep(Duration::from_millis(60));
        runtime.tick(&QuietEvents);
        {
            let data = runtime.lock();
            assert!(data.playing);
            assert!(data
                .sentence_loop
                .as_ref()
                .is_some_and(|state| state.waiting_until.is_some()));
            assert!(!runtime.inner.engine.is_playing());
        }

        runtime.seek(6_000.0).expect("the fixture can seek");
        {
            let data = runtime.lock();
            assert!(data.playing, "seek keeps the play intent that was true");
            assert!(
                data.sentence_loop.is_none(),
                "the old window is left behind"
            );
            assert!(
                runtime.inner.engine.is_playing() || runtime.inner.engine.is_recovering(),
                "playing=true must be backed by a running (or recovering) engine"
            );
        }
        let view = runtime.snapshot().playback;
        assert!(view.playing);
        assert!(!view.sentence_loop.active);
        assert!(view.position_ms >= 6_000, "position: {}", view.position_ms);
        let before = runtime.inner.engine.position_ms();
        std::thread::sleep(Duration::from_millis(250));
        runtime.tick(&QuietEvents);
        let after = runtime.inner.engine.position_ms();
        assert!(
            after > before + 100.0,
            "the engine must really advance after the seek: {before} -> {after}"
        );
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn tick_revives_playback_when_a_shorter_subtitle_removes_the_loop_window() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base) = audio_runtime("tick-invalid-loop", 12);
        {
            let mut data = runtime.lock();
            data.works[0].tracks[0].cues = vec![
                Cue {
                    start: 0.0,
                    end: 250.0,
                    lines: vec!["first".into()],
                    open_ended: false,
                },
                Cue {
                    start: 700.0,
                    end: 1_100.0,
                    lines: vec!["second".into()],
                    open_ended: false,
                },
            ];
            data.position_ms = 800.0;
        }
        runtime.toggle_sentence_loop().expect("second cue can loop");
        wait_for_loop_rest(&runtime);
        {
            let mut data = runtime.lock();
            let state = data
                .sentence_loop
                .as_ref()
                .expect("loop is still scheduled");
            assert_eq!(state.cue_index, 1);
            assert!(state.waiting_until.is_some());
            // The successful effect of choosing a new, shorter subtitle: the
            // old cue index no longer exists in the track's cue list.
            data.works[0].tracks[0].cues = vec![Cue {
                start: 0.0,
                end: 200.0,
                lines: vec!["replacement".into()],
                open_ended: false,
            }];
        }
        runtime.tick(&QuietEvents);
        {
            let data = runtime.lock();
            assert!(data.sentence_loop.is_none(), "the stale loop is dropped");
            assert!(data.playing, "the play intent survives the invalid loop");
            assert!(
                runtime.inner.engine.is_playing() || runtime.inner.engine.is_recovering(),
                "tick must revive the engine instead of leaving a frozen pause icon"
            );
        }
        let before = runtime.inner.engine.position_ms();
        std::thread::sleep(Duration::from_millis(250));
        runtime.tick(&QuietEvents);
        let after = runtime.inner.engine.position_ms();
        assert!(
            after > before + 100.0,
            "ordinary playback should advance after the loop is gone: {before} -> {after}"
        );
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn a_paused_loop_stays_paused_after_seeking_until_the_first_click() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base) = audio_runtime("paused-seek", 12);
        {
            let mut data = runtime.lock();
            data.works[0].tracks[0].cues = vec![Cue {
                start: 0.0,
                end: 500.0,
                lines: vec!["一句".into()],
                open_ended: false,
            }];
        }
        runtime.toggle_sentence_loop().expect("cue can loop");
        wait_for_loop_rest(&runtime);
        runtime
            .toggle_play()
            .expect("pausing during a rest is allowed");
        {
            let data = runtime.lock();
            assert!(!data.playing);
        }
        runtime.seek(6_000.0).expect("the fixture can seek");
        {
            let data = runtime.lock();
            assert!(!data.playing, "an explicit pause must win over the seek");
            assert!(data.sentence_loop.is_none());
            assert!(!runtime.inner.engine.is_playing());
        }
        runtime.toggle_play().expect("the first click must resume");
        {
            let data = runtime.lock();
            assert!(
                data.playing,
                "the first click after a paused seek starts play"
            );
            assert!(runtime.inner.engine.is_playing() || runtime.inner.engine.is_recovering());
        }
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn a_legitimate_sentence_rest_still_resumes_by_itself_after_its_pause() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base) = audio_runtime("rest-auto-resume", 12);
        {
            let mut data = runtime.lock();
            data.works[0].tracks[0].cues = vec![
                Cue {
                    start: 0.0,
                    end: 300.0,
                    lines: vec!["first".into()],
                    open_ended: false,
                },
                Cue {
                    start: 450.0,
                    end: 800.0,
                    lines: vec!["second".into()],
                    open_ended: false,
                },
            ];
            data.prefs.sentence_pause_ms = 150;
        }
        runtime.toggle_sentence_loop().expect("first cue can loop");
        wait_for_loop_rest(&runtime);
        let events = QuietEvents;
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            runtime.tick(&events);
            let resumed = {
                let data = runtime.lock();
                data.sentence_loop
                    .as_ref()
                    .filter(|state| state.waiting_until.is_none())
                    .map(|state| (state.cue_index, state.pass))
            };
            if let Some((cue_index, pass)) = resumed {
                assert_eq!(cue_index, 1, "the next sentence starts after the rest");
                assert_eq!(pass, 1);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "a legitimate rest never resumed after its pause elapsed"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        {
            let data = runtime.lock();
            assert!(data.playing);
            assert!(runtime.inner.engine.is_playing() || runtime.inner.engine.is_recovering());
        }
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn seeking_with_unready_audio_reports_an_error_and_clears_the_loop_intent() {
        let (runtime, base) = queue_runtime("seek-unready");
        {
            let mut data = runtime.lock();
            data.duration_ms = 10_000.0;
            data.playing = true;
            data.sentence_loop = Some(LoopState {
                cue_index: 0,
                pass: 1,
                waiting_until: Some(Instant::now() + Duration::from_secs(60)),
            });
        }
        assert!(runtime.seek(1_000.0).is_err());
        {
            let data = runtime.lock();
            assert!(
                !data.playing,
                "a failed seek cannot keep claiming play intent"
            );
            assert!(data.sentence_loop.is_none());
            assert!(data.error.is_some());
        }
        let view = runtime.snapshot().playback;
        assert!(!view.playing);
        assert_eq!(view.phase, "error");
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    fn unreadable_count(dir: &Path) -> usize {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                let name = entry.file_name().to_string_lossy().to_string();
                name.starts_with("state.unreadable-") && name.ends_with(".json")
            })
            .count()
    }

    fn marked_state(label: &str) -> (std::path::PathBuf, Persisted) {
        let dir = std::env::temp_dir().join(format!("muran-high4-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut saved = Persisted::default();
        saved.volume = 0.27;
        saved.glow_enabled = false;
        saved.glow_intensity = 0.21;
        saved.auto_organize = false;
        saved.sentence_before_ms = 123;
        saved.sentence_after_ms = 234;
        saved.sentence_pause_ms = 345;
        saved.sentence_repeats = 4;
        saved.write(&dir).unwrap();
        (dir, saved)
    }

    #[test]
    fn corrupt_primary_restores_the_valid_backup_instead_of_defaults() {
        let (dir, _) = marked_state("backup-restores");
        std::fs::copy(dir.join("state.json"), dir.join("state.json.bak")).unwrap();
        std::fs::write(dir.join("state.json"), b"{ not json").unwrap();
        let runtime = Runtime::new(Some(dir.clone()));
        {
            let data = runtime.lock();
            assert_eq!(
                data.prefs.volume, 0.27,
                "the valid backup wins over defaults"
            );
            assert_eq!(data.prefs.sentence_repeats, 4);
            assert!(!data.prefs.auto_organize);
            assert!(!data.storage_blocked);
            let warning = data.storage_warning.clone().expect("recovery is reported");
            assert!(warning.contains("state.unreadable-"), "{warning}");
            assert!(warning.contains("备份"), "{warning}");
        }
        assert_eq!(unreadable_count(&dir), 1);
        assert!(
            !dir.join("state.json").exists(),
            "the bad primary was moved aside"
        );
        assert_eq!(
            Persisted::read_checked(&dir.join("state.json.bak"))
                .unwrap()
                .volume,
            0.27
        );
        drop(runtime);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_primary_restores_the_valid_backup_instead_of_legacy_defaults() {
        let (dir, _) = marked_state("backup-missing-primary");
        std::fs::rename(dir.join("state.json"), dir.join("state.json.bak")).unwrap();
        let runtime = Runtime::new(Some(dir.clone()));
        {
            let data = runtime.lock();
            assert_eq!(
                data.prefs.volume, 0.27,
                "a valid backup is used when the primary is absent"
            );
            assert_eq!(data.prefs.sentence_repeats, 4);
            assert!(!data.storage_blocked);
        }
        assert!(!dir.join("state.json").exists());
        assert!(Persisted::read_checked(&dir.join("state.json.bak")).is_ok());
        drop(runtime);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn two_unreadable_copies_are_both_quarantined_before_defaults_are_saved() {
        let (dir, _) = marked_state("backup-both-bad");
        std::fs::copy(dir.join("state.json"), dir.join("state.json.bak")).unwrap();
        std::fs::write(dir.join("state.json"), b"{ broken primary").unwrap();
        std::fs::write(dir.join("state.json.bak"), b"{ broken backup").unwrap();
        let runtime = Runtime::new(Some(dir.clone()));
        assert_eq!(
            unreadable_count(&dir),
            2,
            "both damaged copies must be preserved instead of overwritten"
        );
        assert!(!dir.join("state.json").exists());
        assert!(
            !dir.join("state.json.bak").exists(),
            "a damaged backup must not survive beside the new defaults"
        );
        {
            let data = runtime.lock();
            assert!(!data.storage_blocked);
            let warning = data
                .storage_warning
                .clone()
                .expect("both names are reported");
            assert!(warning.contains("state.unreadable-"), "{warning}");
        }
        let _ = runtime.set_glow(false, 0.3);
        assert!(Persisted::read_checked(&dir.join("state.json")).is_ok());
        assert!(
            !dir.join("state.json.bak").exists(),
            "the first save after recovery must not rotate a damaged copy back in"
        );
        drop(runtime);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    #[test]
    fn an_unmovable_corrupt_primary_uses_the_backup_but_never_writes_over_anything() {
        use std::os::windows::fs::OpenOptionsExt;
        let (dir, _) = marked_state("backup-blocked");
        std::fs::copy(dir.join("state.json"), dir.join("state.json.bak")).unwrap();
        std::fs::write(dir.join("state.json"), b"{ broken primary").unwrap();
        let original = std::fs::read(dir.join("state.json")).unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(dir.join("state.json"))
            .unwrap();
        let runtime = Runtime::new(Some(dir.clone()));
        {
            let data = runtime.lock();
            assert_eq!(
                data.prefs.volume, 0.27,
                "the readable backup is shown read-only"
            );
            assert_eq!(data.prefs.sentence_repeats, 4);
            assert!(
                data.storage_blocked,
                "an unmovable primary blocks all writes"
            );
            let warning = data.storage_warning.clone().unwrap();
            assert!(warning.contains("不会写入"), "{warning}");
        }
        let _ = runtime.set_glow(true, 0.33);
        runtime.shutdown().unwrap();
        drop(held);
        assert_eq!(
            std::fs::read(dir.join("state.json")).unwrap(),
            original,
            "the unreadable primary is still byte-for-byte intact"
        );
        assert_eq!(unreadable_count(&dir), 0);
        assert_eq!(
            Persisted::read_checked(&dir.join("state.json.bak"))
                .unwrap()
                .volume,
            0.27
        );
        drop(runtime);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_valid_state_just_over_the_old_eight_megabyte_limit_loads_intact() {
        let (dir, mut saved) = marked_state("oversize-valid");
        for index in 0..130_000u32 {
            saved.played.insert(format!("{index:064x}"));
        }
        saved.write(&dir).unwrap();
        let bytes = std::fs::metadata(dir.join("state.json")).unwrap().len();
        assert!(
            bytes > 8 * 1024 * 1024,
            "fixture is over the old limit: {bytes}"
        );
        let runtime = Runtime::new(Some(dir.clone()));
        {
            let data = runtime.lock();
            assert_eq!(
                data.prefs.played.len(),
                130_000,
                "all listening history survives"
            );
            assert_eq!(data.prefs.volume, 0.27);
            assert_eq!(data.prefs.glow_intensity, 0.21);
            assert!(!data.prefs.auto_organize);
            assert!(
                data.storage_warning.is_none(),
                "a state this build wrote is not corrupt: {:?}",
                data.storage_warning
            );
        }
        assert_eq!(unreadable_count(&dir), 0);
        drop(runtime);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn two_album_listening_root(label: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!("muran-high4-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("collection");
        std::fs::create_dir_all(root.join("Alpha")).unwrap();
        std::fs::create_dir_all(root.join("Beta")).unwrap();
        silent_wav(&root.join("Alpha").join("one.wav"), 12);
        silent_wav(&root.join("Beta").join("two.wav"), 8);
        (base, root)
    }

    /// A full parallel test run can delay the output thread. Tick while
    /// waiting for real progress instead of assuming a fixed sleep is enough.
    fn wait_for_engine_progress(runtime: &Runtime, goal_ms: f64, context: &str) -> f64 {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            runtime.tick(&QuietEvents);
            let (position, playing, error) = {
                let data = runtime.lock();
                (
                    runtime.inner.engine.position_ms(),
                    data.playing,
                    data.error.clone(),
                )
            };
            if position >= goal_ms {
                return position;
            }
            if !playing || error.is_some() {
                panic!(
                    "{context}: play intent lost at {position} ms (playing={playing}, error={error:?})"
                );
            }
            if Instant::now() >= deadline {
                panic!(
                    "{context}: engine stayed at {position} ms (goal {goal_ms}); playing={playing}"
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for_engine_position(runtime: &Runtime, expected: f64, context: &str) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let position = runtime.inner.engine.position_ms();
            if (position - expected).abs() <= 30.0 {
                return;
            }
            if Instant::now() >= deadline {
                panic!("{context}: engine is at {position} ms, expected about {expected} ms");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn choosing_the_same_folder_while_paused_keeps_the_track_at_its_place_and_stays_paused() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (base, root) = two_album_listening_root("paused-reselect");
        let runtime = Runtime::new(Some(base.join("data")));
        runtime.set_volume(0.0);
        let first = runtime.select_folder(&root).expect("first folder choice");
        assert_eq!(first.playback.phase, "paused");
        assert_eq!(first.playback.position_ms, 0);
        assert_eq!(first.library.as_ref().unwrap().works.len(), 2);
        {
            let data = runtime.lock();
            assert!(
                !data.playing,
                "a folder chosen while silent does not start playing"
            );
            assert!(data.error.is_none(), "{:?}", data.error);
            assert_eq!(data.position_ms, 0.0);
        }

        runtime.toggle_play().expect("the chosen track can start");
        wait_for_engine_progress(&runtime, 200.0, "the pausing fixture must play");
        runtime.toggle_play().expect("and pause again");
        let (paused, paused_work, paused_track) = {
            let data = runtime.lock();
            assert!(!data.playing);
            (
                data.position_ms,
                data.works[data.work_index].id.clone(),
                data.works[data.work_index].tracks[data.track_index]
                    .id
                    .clone(),
            )
        };
        assert!(
            paused > 150.0,
            "the fixture played before pausing: {paused}"
        );

        let second = runtime.select_folder(&root).expect("same folder again");
        assert_eq!(second.playback.phase, "paused");
        assert!(
            !second.playback.playing,
            "a paused choice must not auto-play"
        );
        assert!(
            second.playback.position_ms.abs_diff(paused.round() as u64) <= 1,
            "saved position {} vs restored {}",
            paused,
            second.playback.position_ms
        );
        wait_for_engine_position(&runtime, paused, "the paused re-selection seeks back");
        {
            let data = runtime.lock();
            assert!(!data.playing);
            assert!(
                !runtime.inner.engine.is_playing(),
                "the decoder must stay paused"
            );
            assert_eq!(data.works[data.work_index].id, paused_work);
            assert_eq!(
                data.works[data.work_index].tracks[data.track_index].id,
                paused_track
            );
            assert!((data.position_ms - paused).abs() < 1.0);
            assert!(data.sentence_loop.is_none());
            assert!((runtime.inner.engine.position_ms() - paused).abs() < 30.0);
        }
        let before = runtime.inner.engine.position_ms();
        std::thread::sleep(Duration::from_millis(220));
        runtime.tick(&QuietEvents);
        assert!(
            (runtime.inner.engine.position_ms() - before).abs() < 1.0,
            "ticks alone must not start a paused re-selection"
        );

        runtime
            .toggle_play()
            .expect("the first click after re-selection resumes");
        {
            let data = runtime.lock();
            assert!(data.playing);
            assert!(runtime.inner.engine.is_playing() || runtime.inner.engine.is_recovering());
        }
        let before = runtime.inner.engine.position_ms();
        let after = wait_for_engine_progress(&runtime, before + 150.0, "the first click resumes");
        assert!(
            after > before + 80.0,
            "the first click resumes from the kept position: {before} -> {after}"
        );
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn choosing_the_same_folder_while_playing_keeps_playing_from_the_current_place() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (base, root) = two_album_listening_root("playing-reselect");
        let runtime = Runtime::new(Some(base.join("data")));
        runtime.set_volume(0.0);
        runtime.select_folder(&root).expect("first folder choice");
        runtime.toggle_play().expect("start playing");
        wait_for_engine_progress(&runtime, 200.0, "the playing fixture must play");
        let (playing, playing_work, playing_track) = {
            let data = runtime.lock();
            assert!(data.playing);
            (
                data.position_ms,
                data.works[data.work_index].id.clone(),
                data.works[data.work_index].tracks[data.track_index]
                    .id
                    .clone(),
            )
        };
        assert!(playing > 150.0, "the player was moving: {playing}");

        let chosen = runtime
            .select_folder(&root)
            .expect("same folder while playing");
        assert!(chosen.playback.playing, "a playing choice keeps playing");
        assert_eq!(chosen.playback.phase, "playing");
        assert!(
            chosen.playback.position_ms + 50 >= playing.round() as u64,
            "playing position {} was not reset to zero (was {})",
            chosen.playback.position_ms,
            playing
        );
        {
            let data = runtime.lock();
            assert!(data.playing);
            assert_eq!(data.works[data.work_index].id, playing_work);
            assert_eq!(
                data.works[data.work_index].tracks[data.track_index].id,
                playing_track
            );
            assert!(runtime.inner.engine.is_playing() || runtime.inner.engine.is_recovering());
        }
        let before = runtime.inner.engine.position_ms();
        let after =
            wait_for_engine_progress(&runtime, before + 150.0, "the reselected track plays on");
        assert!(after > before + 80.0);
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn choosing_a_different_folder_while_paused_stays_paused_at_zero() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (base, root) = two_album_listening_root("different-folder-paused");
        let other = base.join("another");
        std::fs::create_dir_all(&other).unwrap();
        silent_wav(&other.join("solo.wav"), 6);
        let runtime = Runtime::new(Some(base.join("data")));
        runtime.set_volume(0.0);
        runtime.select_folder(&root).expect("first folder choice");
        runtime.toggle_play().expect("start playing");
        wait_for_engine_progress(&runtime, 200.0, "the paused fixture must play");
        runtime.toggle_play().expect("pause");
        let (old_work, old_track) = {
            let data = runtime.lock();
            assert!(!data.playing);
            (
                data.works[data.work_index].id.clone(),
                data.works[data.work_index].tracks[data.track_index]
                    .id
                    .clone(),
            )
        };

        let chosen = runtime.select_folder(&other).expect("another folder");
        assert_eq!(chosen.playback.phase, "paused");
        assert!(!chosen.playback.playing);
        assert_eq!(
            chosen.playback.position_ms, 0,
            "a different track starts at its beginning"
        );
        {
            let data = runtime.lock();
            assert!(!data.playing);
            assert!(!runtime.inner.engine.is_playing());
            assert_eq!(data.position_ms, 0.0);
            assert_ne!(data.works[data.work_index].id, old_work);
            assert_ne!(
                data.works[data.work_index].tracks[data.track_index].id,
                old_track
            );
            assert!(data.error.is_none(), "{:?}", data.error);
        }
        let before = runtime.inner.engine.position_ms();
        std::thread::sleep(Duration::from_millis(220));
        runtime.tick(&QuietEvents);
        assert!((runtime.inner.engine.position_ms() - before).abs() < 1.0);
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn choosing_a_shorter_subtitle_during_a_rest_ends_the_stale_loop_and_resumes_now() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base) = audio_runtime("subtitle-shorter", 12);
        {
            let mut data = runtime.lock();
            data.works[0].tracks[0].cues = vec![
                Cue {
                    start: 0.0,
                    end: 500.0,
                    lines: vec!["old first".into()],
                    open_ended: false,
                },
                Cue {
                    start: 1_500.0,
                    end: 1_900.0,
                    lines: vec!["old second".into()],
                    open_ended: false,
                },
            ];
        }
        runtime.toggle_sentence_loop().expect("first cue can loop");
        wait_for_loop_rest(&runtime);
        let chosen = runtime
            .apply_chosen_subtitle(
                "high4-audio-track",
                "short.srt".into(),
                vec![Cue {
                    start: 7_000.0,
                    end: 7_400.0,
                    lines: vec!["new".into()],
                    open_ended: false,
                }],
                "high4-subtitle-hash".into(),
            )
            .expect("the new cue list is applied");
        assert_eq!(chosen.as_deref(), Some("short.srt"));
        {
            let data = runtime.lock();
            assert_eq!(
                data.works[0].tracks[0].subtitle_name.as_deref(),
                Some("short.srt")
            );
            assert_eq!(data.works[0].tracks[0].subtitle_status, "loaded");
            assert_eq!(data.works[0].tracks[0].cues.len(), 1);
            assert!(
                data.sentence_loop.is_none(),
                "the old cue index is meaningless"
            );
            assert!(data.playing);
            assert_eq!(
                data.prefs
                    .bindings
                    .get("high4-audio-track")
                    .map(String::as_str),
                Some("high4-subtitle-hash")
            );
            assert_eq!(
                data.prefs
                    .binding_names
                    .get("high4-audio-track")
                    .map(String::as_str),
                Some("short.srt")
            );
            assert!(runtime.inner.engine.is_playing() || runtime.inner.engine.is_recovering());
        }
        let view = runtime.snapshot().playback;
        assert!(!view.sentence_loop.active);
        assert!(
            view.caption.is_none(),
            "the rest position is outside the new cue"
        );
        let before = runtime.inner.engine.position_ms();
        std::thread::sleep(Duration::from_millis(250));
        runtime.tick(&QuietEvents);
        assert!(runtime.inner.engine.position_ms() > before + 80.0);
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn choosing_a_subtitle_for_another_track_leaves_the_current_tracks_loop_alone() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base) = audio_runtime("subtitle-other-track", 12);
        {
            let mut data = runtime.lock();
            data.works[0].tracks[0].cues = vec![Cue {
                start: 0.0,
                end: 500.0,
                lines: vec!["current".into()],
                open_ended: false,
            }];
            let mut other = data.works[0].tracks[0].clone();
            other.id = "high4-other-track".into();
            other.title = "another track".into();
            data.works[0].tracks.push(other);
            data.track_index = 0;
        }
        runtime
            .toggle_sentence_loop()
            .expect("current cue can loop");
        wait_for_loop_rest(&runtime);
        let chosen = runtime
            .apply_chosen_subtitle(
                "high4-other-track",
                "other.srt".into(),
                vec![Cue {
                    start: 0.0,
                    end: 300.0,
                    lines: vec!["other".into()],
                    open_ended: false,
                }],
                "high4-other-hash".into(),
            )
            .expect("the other track gets its subtitle");
        assert_eq!(chosen.as_deref(), Some("other.srt"));
        {
            let data = runtime.lock();
            assert_eq!(
                data.works[0].tracks[1].subtitle_name.as_deref(),
                Some("other.srt")
            );
            assert_eq!(data.works[0].tracks[1].cues.len(), 1);
            assert!(
                data.sentence_loop
                    .as_ref()
                    .is_some_and(|state| state.waiting_until.is_some()),
                "another track's subtitle must not clear the current track's loop"
            );
            assert!(data.playing);
            assert!(
                !runtime.inner.engine.is_playing(),
                "the still-valid rest remains silent"
            );
        }
        runtime.tick(&QuietEvents);
        assert!(runtime
            .lock()
            .sentence_loop
            .as_ref()
            .is_some_and(|state| state.waiting_until.is_some()));
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn reanchoring_a_loop_during_its_rest_resumes_playback_immediately() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base) = audio_runtime("rest-reanchor", 12);
        {
            let mut data = runtime.lock();
            data.works[0].tracks[0].cues = vec![Cue {
                start: 100.0,
                end: 600.0,
                lines: vec!["一句".into()],
                open_ended: false,
            }];
            data.position_ms = 200.0;
        }
        runtime.toggle_sentence_loop().expect("cue can loop");
        wait_for_loop_rest(&runtime);
        let _ = runtime.set_sentence_settings(60, 60, 5_000, 1);
        {
            let data = runtime.lock();
            assert!(data.playing);
            let state = data
                .sentence_loop
                .as_ref()
                .expect("loop survives re-anchor");
            assert!(state.waiting_until.is_none(), "re-anchor starts a new pass");
            assert_eq!(state.cue_index, 0);
            assert_eq!(state.pass, 1);
            assert!(
                data.position_ms < 100.0,
                "back to the new window start: {}",
                data.position_ms
            );
            assert!(runtime.inner.engine.is_playing() || runtime.inner.engine.is_recovering());
        }
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn turning_a_loop_off_during_its_rest_resumes_ordinary_playback() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base) = audio_runtime("rest-toggle-off", 12);
        {
            let mut data = runtime.lock();
            data.works[0].tracks[0].cues = vec![Cue {
                start: 0.0,
                end: 500.0,
                lines: vec!["一句".into()],
                open_ended: false,
            }];
        }
        runtime.toggle_sentence_loop().expect("cue can loop");
        wait_for_loop_rest(&runtime);
        runtime
            .toggle_sentence_loop()
            .expect("the second click turns the loop off");
        {
            let data = runtime.lock();
            assert!(data.sentence_loop.is_none());
            assert!(data.playing);
            assert!(runtime.inner.engine.is_playing() || runtime.inner.engine.is_recovering());
        }
        let before = runtime.inner.engine.position_ms();
        std::thread::sleep(Duration::from_millis(250));
        runtime.tick(&QuietEvents);
        assert!(runtime.inner.engine.position_ms() > before + 80.0);
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn automatic_play_intent_does_not_restart_an_active_output_recovery_schedule() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base) = audio_runtime("recovery-schedule-held", 12);
        runtime.toggle_play().expect("the fixture starts playing");
        wait_for_engine_progress(&runtime, 150.0, "the recovery fixture plays");
        crate::audio::reset_output_open_attempts_for_test();
        let outage = crate::audio::force_output_outage_for_test();
        runtime
            .inner
            .engine
            .test_simulate_output_loss("test endpoint loss");
        assert!(runtime.inner.engine.is_recovering());
        // Hold the next open far away so scheduler speed cannot make this
        // assertion racy. Ticks must still preserve the intent and deadline.
        runtime
            .inner
            .engine
            .test_hold_recovery_for(Duration::from_secs(3600));
        let before = runtime
            .inner
            .engine
            .test_recovery_schedule()
            .expect("recovering");
        assert_eq!(before.1, 0);
        assert!(before.2, "losing an output during playback keeps intent");
        for _ in 0..2 {
            runtime.tick(&QuietEvents);
        }
        assert_eq!(
            crate::audio::output_open_attempts_for_test(),
            0,
            "a tick must not open an output before its scheduled retry"
        );
        assert_eq!(runtime.inner.engine.test_recovery_schedule(), Some(before));
        assert!(runtime.inner.engine.is_recovering());
        {
            let data = runtime.lock();
            assert!(data.playing, "the play intent must survive output recovery");
            assert!(data.error.is_none(), "{:?}", data.error);
        }
        // Bring the held attempt due. It fails against the simulated empty
        // endpoint and arms the real retry interval exactly once.
        runtime.inner.engine.test_hold_recovery_for(Duration::ZERO);
        runtime.tick(&QuietEvents);
        assert_eq!(crate::audio::output_open_attempts_for_test(), 1);
        let after_failure = runtime
            .inner
            .engine
            .test_recovery_schedule()
            .expect("still recovering");
        assert_eq!(after_failure.1, 1);
        assert!(after_failure.2);
        assert!(after_failure.0 > Instant::now());
        // Hold the new retry again and repeat the fast ticks: they still must
        // not count as extra attempts or replace the scheduled deadline.
        runtime
            .inner
            .engine
            .test_hold_recovery_for(Duration::from_secs(3600));
        let held = runtime
            .inner
            .engine
            .test_recovery_schedule()
            .expect("still recovering");
        for _ in 0..2 {
            runtime.tick(&QuietEvents);
        }
        assert_eq!(
            crate::audio::output_open_attempts_for_test(),
            1,
            "ticks during backoff must not probe the device"
        );
        assert_eq!(runtime.inner.engine.test_recovery_schedule(), Some(held));
        assert!(runtime.inner.engine.is_recovering());
        assert!(runtime.lock().playing);
        drop(outage);
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn output_recovery_keeps_its_first_delay_and_retry_interval_then_resumes_sound() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base) = audio_runtime("recovery-real-interval", 12);
        runtime.toggle_play().expect("the fixture starts playing");
        wait_for_engine_progress(&runtime, 150.0, "the recovery fixture plays");
        crate::audio::reset_output_open_attempts_for_test();
        let outage = crate::audio::force_output_outage_for_test();
        let lost_at = Instant::now();
        runtime
            .inner
            .engine
            .test_simulate_output_loss("test endpoint loss");
        let first_attempt = loop {
            assert!(
                lost_at.elapsed() < Duration::from_secs(5),
                "the first scheduled output rebuild never happened"
            );
            std::thread::sleep(Duration::from_millis(5));
            runtime.tick(&QuietEvents);
            let schedule = runtime
                .inner
                .engine
                .test_recovery_schedule()
                .expect("recovery stays active while no endpoint is present");
            let opens = crate::audio::output_open_attempts_for_test();
            if schedule.1 > 0 {
                assert_eq!(
                    schedule.1, 1,
                    "one tick performs at most one output rebuild"
                );
                assert_eq!(
                    opens, 1,
                    "only the tick at the deadline may open the output"
                );
                break Instant::now();
            }
            assert_eq!(
                opens, 0,
                "a tick opened the output before the 80 ms rebuild delay elapsed"
            );
        };
        let first_delay = first_attempt.saturating_duration_since(lost_at);
        assert!(
            first_delay >= Duration::from_millis(60),
            "the first output rebuild was only {first_delay:?} after the loss"
        );
        let first_schedule = runtime
            .inner
            .engine
            .test_recovery_schedule()
            .expect("still recovering");
        assert_eq!(first_schedule.1, 1);
        assert!(
            first_schedule.0 >= first_attempt + Duration::from_millis(450),
            "the retry deadline was only {:?} after the failed attempt",
            first_schedule.0.saturating_duration_since(first_attempt)
        );
        let retry_deadline = first_schedule.0;
        let second_attempt = loop {
            runtime.tick(&QuietEvents);
            let schedule = runtime
                .inner
                .engine
                .test_recovery_schedule()
                .expect("recovery stays active while no endpoint is present");
            if schedule.1 >= 2 {
                assert_eq!(
                    schedule.1, 2,
                    "one tick performs at most one output rebuild"
                );
                break Instant::now();
            }
            assert_eq!(schedule.1, 1);
            assert_eq!(
                schedule.0, retry_deadline,
                "a tick inside the retry window moved the deadline"
            );
            assert!(
                first_attempt.elapsed() < Duration::from_secs(8),
                "the 500 ms output retry never happened"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let retry_gap = second_attempt.saturating_duration_since(first_attempt);
        assert!(
            retry_gap >= Duration::from_millis(450),
            "the output was retried after only {retry_gap:?}"
        );
        drop(outage);
        let recovery_deadline = Instant::now() + Duration::from_secs(6);
        while runtime.inner.engine.is_recovering() {
            runtime.tick(&QuietEvents);
            if runtime.inner.engine.is_recovering() {
                assert!(
                    Instant::now() < recovery_deadline,
                    "the output never recovered after the endpoint returned"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(
            runtime.inner.engine.is_playing(),
            "a successful output rebuild must resume playback"
        );
        {
            let data = runtime.lock();
            assert!(data.playing);
            assert!(data.error.is_none(), "{:?}", data.error);
        }
        let before = runtime.inner.engine.position_ms();
        let after = wait_for_engine_progress(
            &runtime,
            before + 120.0,
            "playback continues after output recovery",
        );
        assert!(after > before + 80.0);
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn automatic_resume_from_a_sentence_rest_keeps_its_intent_through_output_recovery() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base) = audio_runtime("recovery-rest-intent", 12);
        {
            let mut data = runtime.lock();
            data.works[0].tracks[0].cues = vec![Cue {
                start: 0.0,
                end: 500.0,
                lines: vec!["一句".into()],
                open_ended: false,
            }];
        }
        runtime.toggle_sentence_loop().expect("the cue can loop");
        wait_for_loop_rest(&runtime);
        assert!(runtime.lock().playing);
        assert!(
            !runtime.inner.engine.is_playing(),
            "the rest is a real paused decoder"
        );
        crate::audio::reset_output_open_attempts_for_test();
        let outage = crate::audio::force_output_outage_for_test();
        runtime
            .inner
            .engine
            .test_simulate_output_loss("test endpoint loss during a rest");
        assert!(
            !runtime
                .inner
                .engine
                .test_recovery_schedule()
                .expect("recovering")
                .2,
            "the resting decoder had no active play intent when the endpoint vanished"
        );
        runtime
            .inner
            .engine
            .test_hold_recovery_for(Duration::from_secs(3600));
        let held = runtime.inner.engine.test_recovery_schedule().unwrap();
        // The seek drops the loop/rest; the automatic helper must turn the
        // surviving `playing` into engine intent without opening the endpoint.
        runtime.seek(250.0).expect("a seek ends the rest");
        let after = runtime
            .inner
            .engine
            .test_recovery_schedule()
            .expect("still recovering");
        assert!(
            after.2,
            "the automatic continuation records intent in the waiting recovery"
        );
        assert_eq!(
            after.0, held.0,
            "recording intent must not move the retry deadline"
        );
        assert_eq!(after.1, 0);
        assert_eq!(
            crate::audio::output_open_attempts_for_test(),
            0,
            "recording intent must not open the endpoint"
        );
        runtime.tick(&QuietEvents);
        runtime.tick(&QuietEvents);
        assert_eq!(crate::audio::output_open_attempts_for_test(), 0);
        assert_eq!(runtime.inner.engine.test_recovery_schedule(), Some(after));
        {
            let data = runtime.lock();
            assert!(data.playing);
            assert!(data.sentence_loop.is_none());
            assert!(data.error.is_none(), "{:?}", data.error);
        }
        runtime.inner.engine.test_hold_recovery_for(Duration::ZERO);
        drop(outage);
        runtime
            .inner
            .engine
            .maintain_output()
            .expect("the returned endpoint can be rebuilt");
        assert!(!runtime.inner.engine.is_recovering());
        assert!(
            runtime.inner.engine.is_playing(),
            "the recovery must play because the automatic path recorded intent"
        );
        runtime.tick(&QuietEvents);
        {
            let data = runtime.lock();
            assert!(data.playing);
            assert!(data.error.is_none(), "{:?}", data.error);
        }
        let before = runtime.inner.engine.position_ms();
        let after_progress = wait_for_engine_progress(
            &runtime,
            before + 120.0,
            "ordinary playback resumes after the rest and recovery",
        );
        assert!(after_progress > before + 80.0);
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn output_recovery_surfaces_a_missing_track_error_and_drops_the_play_intent() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (runtime, base) = audio_runtime("recovery-missing-track", 12);
        runtime.toggle_play().expect("the fixture starts playing");
        wait_for_engine_progress(&runtime, 150.0, "the recovery fixture plays");
        runtime
            .inner
            .engine
            .test_simulate_output_loss("test endpoint loss");
        std::fs::remove_file(base.join("high4-fixture.wav"))
            .expect("the playing file can be removed after the decoder was dropped");
        runtime.inner.engine.test_hold_recovery_for(Duration::ZERO);
        runtime.tick(&QuietEvents);
        let error = {
            let data = runtime.lock();
            assert!(
                !data.playing,
                "a missing file must not keep pretending to play"
            );
            assert!(data.sentence_loop.is_none());
            assert!(!runtime.inner.engine.is_recovering());
            assert!(
                data.error
                    .as_deref()
                    .is_some_and(|message| message.contains("找不到这首音频")),
                "unexpected error: {:?}",
                data.error
            );
            data.error.clone().unwrap()
        };
        runtime.tick(&QuietEvents);
        let data = runtime.lock();
        assert_eq!(
            data.error.as_deref(),
            Some(error.as_str()),
            "a tick must not erase the visible recovery failure"
        );
        assert!(!data.playing);
        drop(data);
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    fn two_roots_with_the_same_track_name(
        label: &str,
    ) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!("muran-high4-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let first = base.join("first");
        let second = base.join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        silent_wav(&first.join("solo.wav"), 30);
        silent_wav(&second.join("solo.wav"), 6);
        (base, first, second)
    }

    #[test]
    fn switching_roots_with_the_same_relative_track_name_does_not_restore_the_old_position() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (base, first, second) = two_roots_with_the_same_track_name("cross-root-paused");
        let runtime = Runtime::new(Some(base.join("data")));
        runtime.set_volume(0.0);
        runtime.select_folder(&first).expect("first collection");
        runtime.toggle_play().expect("first collection starts");
        wait_for_engine_progress(&runtime, 200.0, "first collection plays");
        runtime
            .seek(20_000.0)
            .expect("first collection jumps to 20 s");
        wait_for_engine_position(&runtime, 20_000.0, "first collection is at 20 s");
        runtime.toggle_play().expect("pause at 20 s");
        let (old_work, old_track, old_position) = {
            let data = runtime.lock();
            assert!(!data.playing);
            (
                data.works[data.work_index].id.clone(),
                data.works[data.work_index].tracks[data.track_index]
                    .id
                    .clone(),
                data.position_ms,
            )
        };
        assert!(
            old_position > 19_000.0,
            "the first collection paused near 20 s: {old_position}"
        );

        let chosen = runtime.select_folder(&second).expect("second collection");
        assert_eq!(chosen.playback.phase, "paused");
        assert!(!chosen.playback.playing);
        assert_eq!(
            chosen.playback.position_ms, 0,
            "the other collection starts at its own beginning"
        );
        {
            let data = runtime.lock();
            assert!(!data.playing);
            assert!(!runtime.inner.engine.is_playing());
            assert_eq!(data.position_ms, 0.0);
            assert!(data.error.is_none(), "{:?}", data.error);
            assert_eq!(
                data.works[data.work_index].id, old_work,
                "the fixture's work id really collides across roots"
            );
            assert_eq!(
                data.works[data.work_index].tracks[data.track_index].id, old_track,
                "the fixture's track id really collides across roots"
            );
            assert_eq!(
                data.works[data.work_index].tracks[data.track_index].audio_path,
                library::display_path(&std::fs::canonicalize(&second).unwrap().join("solo.wav")),
                "the loaded audio must come from the newly chosen root"
            );
        }
        let before = runtime.inner.engine.position_ms();
        std::thread::sleep(Duration::from_millis(220));
        runtime.tick(&QuietEvents);
        assert!(
            (runtime.inner.engine.position_ms() - before).abs() < 1.0,
            "a paused pick of another root must not start playing"
        );
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn switching_roots_while_playing_starts_the_new_track_at_zero() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (base, first, second) = two_roots_with_the_same_track_name("cross-root-playing");
        let runtime = Runtime::new(Some(base.join("data")));
        runtime.set_volume(0.0);
        runtime.select_folder(&first).expect("first collection");
        runtime.toggle_play().expect("first collection starts");
        wait_for_engine_progress(&runtime, 200.0, "first collection plays");
        runtime
            .seek(20_000.0)
            .expect("first collection jumps to 20 s");
        wait_for_engine_position(&runtime, 20_000.0, "first collection is at 20 s");

        let chosen = runtime
            .select_folder(&second)
            .expect("second collection while playing");
        assert!(chosen.playback.playing, "a playing pick keeps playing");
        assert_eq!(chosen.playback.phase, "playing");
        assert!(
            chosen.playback.position_ms < 2_000,
            "the other collection restarted from {0} ms instead of zero",
            chosen.playback.position_ms
        );
        let before = runtime.inner.engine.position_ms();
        assert!(
            before < 2_000.0,
            "the new decoder started at {before} ms, not zero"
        );
        let after = wait_for_engine_progress(
            &runtime,
            before + 150.0,
            "the new collection plays from its beginning",
        );
        assert!(after > before + 80.0);
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn restarting_the_same_root_still_restores_the_track_and_position() {
        if skip_without_audio_endpoint() {
            return;
        }
        let (base, root, _other) = two_roots_with_the_same_track_name("restart-same-root");
        let data_dir = base.join("data");
        let runtime = Runtime::new(Some(data_dir.clone()));
        runtime.set_volume(0.0);
        runtime.select_folder(&root).expect("collection opens");
        runtime.toggle_play().expect("starts playing");
        wait_for_engine_progress(&runtime, 200.0, "the fixture plays before shutdown");
        runtime.seek(15_000.0).expect("seek to 15 s");
        wait_for_engine_position(&runtime, 15_000.0, "the fixture is at 15 s");
        runtime.toggle_play().expect("pause at 15 s");
        let saved = {
            let data = runtime.lock();
            assert!(!data.playing);
            (
                data.works[data.work_index].id.clone(),
                data.works[data.work_index].tracks[data.track_index]
                    .id
                    .clone(),
                data.position_ms,
            )
        };
        assert!(saved.2 > 14_900.0);
        runtime.shutdown().expect("settings save on shutdown");
        drop(runtime);
        let persisted =
            Persisted::read_checked(&data_dir.join("state.json")).expect("saved settings exist");
        assert!(
            same_listening_root(persisted.root.as_deref(), &root),
            "the saved root is the chosen collection: {:?}",
            persisted.root
        );
        assert_eq!(persisted.work_id.as_deref(), Some(saved.0.as_str()));
        assert_eq!(persisted.track_id.as_deref(), Some(saved.1.as_str()));
        assert!((persisted.position_ms - saved.2).abs() < 1.0);

        let runtime = Runtime::new(Some(data_dir.clone()));
        {
            let data = runtime.lock();
            assert!(data.playing, "startup resumes the saved listening intent");
            assert_eq!(data.works[data.work_index].id, saved.0);
            assert_eq!(
                data.works[data.work_index].tracks[data.track_index].id,
                saved.1
            );
            assert_eq!(
                data.works[data.work_index].tracks[data.track_index].audio_path,
                library::display_path(&std::fs::canonicalize(&root).unwrap().join("solo.wav"))
            );
            assert!(
                (data.position_ms - saved.2).abs() < 1_000.0,
                "startup returned to {} ms instead of the saved {} ms",
                data.position_ms,
                saved.2
            );
            assert!(data.error.is_none(), "{:?}", data.error);
        }
        let before = runtime.inner.engine.position_ms();
        assert!(
            before > 13_000.0,
            "startup did not seek back to the saved position: {before}"
        );
        let after =
            wait_for_engine_progress(&runtime, before + 120.0, "the restored track plays on");
        assert!(after > before + 80.0);
        let _ = runtime.shutdown();
        drop(runtime);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn uncheckable_settings_metadata_uses_defaults_read_only_instead_of_overwriting() {
        let directory = PathBuf::from("muran-high4-\u{0}-metadata");
        let legacy_dir =
            std::env::temp_dir().join(format!("muran-high4-legacy-blocked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&legacy_dir);
        std::fs::create_dir_all(&legacy_dir).unwrap();
        let legacy = legacy_dir.join("legacy.txt");
        std::fs::write(&legacy, "E:\\high4-legacy-root\r\n0\r\n\r\noriginal\r\n").unwrap();
        let loaded = load_state(&directory, Some(&legacy));
        assert!(loaded.storage_blocked);
        assert!(matches!(loaded.source, StateSource::FreshDefault));
        assert_eq!(loaded.prefs.volume, Persisted::default().volume);
        assert!(
            loaded.prefs.root.is_none(),
            "an uncheckable primary must not fall through to the legacy importer"
        );
        let warning = loaded.warning.expect("the unreadable metadata is reported");
        assert!(warning.contains("无法确认主设置文件是否存在"), "{warning}");
        assert!(warning.contains("不会写入"), "{warning}");

        let runtime = Runtime::new(Some(directory));
        {
            let data = runtime.lock();
            assert!(data.storage_blocked);
            assert!(data
                .storage_warning
                .as_deref()
                .is_some_and(|message| message.contains("无法确认主设置文件是否存在")));
        }
        runtime
            .set_glow(false, 0.3)
            .expect("in-memory changes still work");
        {
            let data = runtime.lock();
            assert!(data.storage_blocked);
            assert!(data
                .storage_warning
                .as_deref()
                .is_some_and(|message| message.contains("不会写入")));
        }
        let _ = std::fs::remove_dir_all(legacy_dir);
    }

    #[test]
    fn a_successful_save_clears_the_previous_failed_save_warning() {
        let (dir, _) = marked_state("clear-save-warning");
        let runtime = Runtime::new(Some(dir.clone()));
        let blocker = dir.join("not-a-directory");
        std::fs::write(&blocker, b"blocked").unwrap();
        {
            let mut data = runtime.lock();
            assert!(data.storage_warning.is_none());
            assert!(data.storage_save_warning.is_none());
            let real_directory = data.directory.clone();
            data.directory = blocker;
            runtime.save(&mut data);
            let warning = data
                .storage_save_warning
                .as_deref()
                .expect("the exact failed-save text is retained");
            let current = data
                .storage_warning
                .as_deref()
                .expect("a failed save is visible");
            assert_eq!(current, warning);
            assert!(warning.contains("无法准备设置目录"), "{warning}");
            append_storage_warning(&mut data, "删除后的清理暂时没有完成。");

            data.directory = real_directory;
            runtime.save(&mut data);
            assert!(data.storage_save_warning.is_none());
            assert_eq!(
                data.storage_warning.as_deref(),
                Some("删除后的清理暂时没有完成。"),
                "a successful save removes only its stale failure text"
            );
        }
        assert!(Persisted::read_checked(&dir.join("state.json")).is_ok());
        assert_eq!(
            runtime.snapshot().playback.storage_warning.as_deref(),
            Some("删除后的清理暂时没有完成。")
        );
        let _ = runtime.shutdown();
        drop(runtime);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_successful_save_keeps_a_load_recovery_warning() {
        let (dir, _) = marked_state("keep-load-warning");
        std::fs::write(dir.join("state.json"), b"{ not json").unwrap();
        let runtime = Runtime::new(Some(dir.clone()));
        let before = runtime
            .lock()
            .storage_warning
            .clone()
            .expect("the load recovery warning");
        assert!(before.contains("state.unreadable-"), "{before}");
        runtime.set_glow(true, 0.33).expect("the save succeeds");
        {
            let data = runtime.lock();
            assert!(data.storage_save_warning.is_none());
            assert_eq!(data.storage_warning.as_deref(), Some(before.as_str()));
        }
        let _ = runtime.shutdown();
        drop(runtime);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_successful_save_keeps_a_read_only_storage_block_warning() {
        let (dir, _) = marked_state("keep-blocked-warning");
        let runtime = Runtime::new(Some(dir.clone()));
        {
            let mut data = runtime.lock();
            data.storage_blocked = true;
            data.storage_warning = Some("不会写入设置".into());
            assert!(data.storage_save_warning.is_none());
            runtime.save(&mut data);
            assert!(data.storage_blocked);
            assert_eq!(data.storage_warning.as_deref(), Some("不会写入设置"));
        }
        let _ = runtime.shutdown();
        drop(runtime);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn library_token_tracks_semantic_snapshot_changes() {
        let work = |track: TrackView, selected_art: Option<String>| WorkView {
            id: "work".into(),
            title: "作品".into(),
            directory: "D:/library/work".into(),
            tracks: vec![track],
            artworks: vec!["a.png".into(), "b.png".into()],
            selected_art,
        };
        let base = track(0.0, 1.0, false, 0.0);
        let original = library_hash("D:/library", &[work(base.clone(), Some("a.png".into()))]);
        assert_eq!(
            original,
            library_hash("D:/library", &[work(base.clone(), Some("a.png".into()))])
        );

        let mut changed_line = base.clone();
        changed_line.cues[0].lines[0].push('！');
        assert_ne!(
            original,
            library_hash("D:/library", &[work(changed_line, Some("a.png".into()))])
        );
        let mut changed_time = base.clone();
        changed_time.cues[0].end += 0.25;
        assert_ne!(
            original,
            library_hash("D:/library", &[work(changed_time, Some("a.png".into()))])
        );
        assert_ne!(
            original,
            library_hash("D:/library", &[work(base, Some("b.png".into()))])
        );
    }
}
