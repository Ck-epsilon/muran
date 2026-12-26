//! One-way recovery for preferences saved by the old folded-path identity.
//!
//! Before the collision fix, `Straße` and `STRASSE` shared a work id (and often
//! a track id too). Their ordinary preferences were then deliberately applied
//! to both entries. The fixed build gives each entry a new id, so the old maps
//! no longer reach either entry. This module copies those values to the new
//! ids, using the old sharing scope as the evidence of which entries had the
//! value. A singular resume position cannot be shared: when no old track id or
//! record title identifies one entry, it stays in the archive and is reported
//! instead of picking an arbitrary work.

use crate::library;
use crate::model::{Annotation, JournalDay, WorkView};
use crate::prefs::Persisted;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct CollisionMigrationState {
    /// Legacy work ids whose collision group has already been examined. A
    /// later rescan must not apply the same old map over newer v2 selections.
    pub handled_work_ids: HashSet<String>,
    /// Human-readable, persistent account of what was copied and what remains
    /// ambiguous. The settings page shows the newest notice; all are retained
    /// in the state file.
    pub notices: Vec<String>,
    /// Original records before their ids were rewritten for the new work. Map
    /// entries remain untouched at their legacy keys, so only moved records and
    /// the singular resume pointer need a separate copy.
    pub archived_notes: Vec<Annotation>,
    pub archived_journal: Vec<JournalDay>,
    pub archived_resume: Option<ArchivedResume>,
    /// A shared resume could not be assigned. Stay paused on every launch
    /// until the listener explicitly chooses or plays something; selecting
    /// the default first entry for display is not consent to autoplay it.
    pub resume_choice_pending: bool,
}

impl CollisionMigrationState {
    pub fn is_empty(&self) -> bool {
        self.handled_work_ids.is_empty()
            && self.notices.is_empty()
            && self.archived_notes.is_empty()
            && self.archived_journal.is_empty()
            && self.archived_resume.is_none()
            && !self.resume_choice_pending
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ArchivedResume {
    pub work_id: Option<String>,
    pub track_id: Option<String>,
    pub position_ms: f64,
}

impl Default for ArchivedResume {
    fn default() -> Self {
        Self {
            work_id: None,
            track_id: None,
            position_ms: 0.0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MigrationOutcome {
    pub changed: bool,
    pub resume: ResumeOutcome,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum ResumeOutcome {
    #[default]
    Untouched,
    /// `track_id` is absent when the old work can be identified but the old
    /// track cannot. In that case the old position is not applied.
    Remapped {
        work_id: Option<String>,
        track_id: Option<String>,
        position_ms: f64,
    },
    /// Both the old work and track ids were shared. The caller must not auto-play
    /// an arbitrary first track for this launch.
    Ambiguous,
}

#[derive(Clone)]
struct TrackMap {
    id: String,
    legacy_id: String,
    title: String,
}

#[derive(Clone)]
struct Candidate {
    id: String,
    title: String,
    directory: String,
    artworks: Vec<String>,
    tracks: Vec<TrackMap>,
}

struct GroupOutcome {
    found: bool,
    resume: ResumeOutcome,
    notice: Option<String>,
}

struct GroupCounts {
    preserved: Vec<String>,
    pending: Vec<String>,
    skipped_existing: usize,
}

fn candidates(root: &Path, works: &[WorkView]) -> BTreeMap<String, Vec<Candidate>> {
    let mut groups: BTreeMap<String, Vec<Candidate>> = BTreeMap::new();
    for work in works {
        let directory = Path::new(&work.directory);
        let legacy_work_id = library::work_id(root, directory);
        let tracks: Vec<TrackMap> = work
            .tracks
            .iter()
            .map(|track| TrackMap {
                id: track.id.clone(),
                legacy_id: library::track_id(
                    &legacy_work_id,
                    directory,
                    Path::new(&track.audio_path),
                ),
                title: track.title.clone(),
            })
            .collect();
        let rekeyed =
            work.id != legacy_work_id || tracks.iter().any(|track| track.id != track.legacy_id);
        if rekeyed {
            groups.entry(legacy_work_id).or_default().push(Candidate {
                id: work.id.clone(),
                title: work.title.clone(),
                directory: work.directory.clone(),
                artworks: work.artworks.clone(),
                tracks,
            });
        }
    }
    groups
}

/// Copy all uniquely attributable legacy preferences, archive any record ids
/// that had to change, and report the singular items that cannot be shared.
/// Calling this again after committing the prefs is a no-op for that group.
pub fn migrate_legacy_collisions(
    root: &Path,
    prefs: &mut Persisted,
    works: &[WorkView],
) -> MigrationOutcome {
    let mut outcome = MigrationOutcome::default();
    let groups = candidates(root, works);
    let mut state = std::mem::take(&mut prefs.collision_migration);
    for (legacy_work_id, candidates) in groups {
        if state.handled_work_ids.contains(&legacy_work_id) {
            continue;
        }
        let result = apply_group(&legacy_work_id, &candidates, prefs, &mut state);
        if !result.found {
            continue;
        }
        state.handled_work_ids.insert(legacy_work_id);
        if let Some(notice) = result.notice {
            state.notices.push(notice);
        }
        if !matches!(&result.resume, ResumeOutcome::Untouched) {
            outcome.resume = result.resume;
        }
        outcome.changed = true;
    }
    prefs.collision_migration = state;
    outcome
}

fn artwork_matches(candidate: &Candidate, wanted: &str) -> bool {
    let path = Path::new(wanted);
    let candidate_path = if path.is_absolute() {
        PathBuf::from(path)
    } else {
        Path::new(&candidate.directory).join(path)
    };
    let normalized = library::normalized(&candidate_path);
    candidate
        .artworks
        .iter()
        .any(|art| art.eq_ignore_ascii_case(&normalized))
}

fn legacy_artwork_matches(legacy_work_id: &str, candidate: &Candidate, wanted: &str) -> bool {
    let directory = Path::new(&candidate.directory);
    candidate
        .artworks
        .iter()
        .any(|art| library::artwork_key(legacy_work_id, directory, Path::new(art)) == wanted)
}

fn artwork_in_work(candidate: &Candidate, artwork: &str) -> bool {
    let normalized = library::normalized(Path::new(artwork));
    candidate
        .artworks
        .iter()
        .any(|art| art.eq_ignore_ascii_case(&normalized))
}

fn resolve_record<'a>(
    candidates: &'a [Candidate],
    track_id: &str,
    work_title: &str,
    track_title: &str,
    artwork: Option<&str>,
) -> Option<(&'a Candidate, &'a TrackMap)> {
    let mut hits: Vec<(&Candidate, &TrackMap)> = candidates
        .iter()
        .flat_map(|candidate| {
            candidate
                .tracks
                .iter()
                .filter(|track| track.legacy_id == track_id)
                .map(move |track| (candidate, track))
        })
        .collect();
    if hits.len() > 1 && !work_title.is_empty() {
        let narrowed: Vec<_> = hits
            .iter()
            .copied()
            .filter(|(candidate, _)| candidate.title == work_title)
            .collect();
        if !narrowed.is_empty() {
            hits = narrowed;
        }
    }
    if hits.len() > 1 && !track_title.is_empty() {
        let narrowed: Vec<_> = hits
            .iter()
            .copied()
            .filter(|(_, track)| track.title == track_title)
            .collect();
        if !narrowed.is_empty() {
            hits = narrowed;
        }
    }
    if hits.len() > 1 {
        if let Some(artwork) = artwork {
            let narrowed: Vec<_> = hits
                .iter()
                .copied()
                .filter(|(candidate, _)| artwork_in_work(candidate, artwork))
                .collect();
            if !narrowed.is_empty() {
                hits = narrowed;
            }
        }
    }
    if hits.len() == 1 {
        Some(hits[0])
    } else {
        None
    }
}

fn resume_outcome(
    legacy_work_id: &str,
    candidates: &[Candidate],
    prefs: &mut Persisted,
    state: &mut CollisionMigrationState,
) -> (ResumeOutcome, bool, Option<String>) {
    if prefs.work_id.as_deref() != Some(legacy_work_id) {
        return (ResumeOutcome::Untouched, false, None);
    }
    let old_track_id = prefs.track_id.clone();
    let old_position = prefs.position_ms;
    state.archived_resume = Some(ArchivedResume {
        work_id: prefs.work_id.clone(),
        track_id: old_track_id.clone(),
        position_ms: old_position,
    });
    let hits: Vec<(&Candidate, &TrackMap)> = candidates
        .iter()
        .flat_map(|candidate| {
            candidate
                .tracks
                .iter()
                .filter(|track| Some(track.legacy_id.as_str()) == old_track_id.as_deref())
                .map(move |track| (candidate, track))
        })
        .collect();
    if hits.len() == 1 {
        let (candidate, track) = hits[0];
        prefs.work_id = Some(candidate.id.clone());
        prefs.track_id = Some(track.id.clone());
        return (
            ResumeOutcome::Remapped {
                work_id: Some(candidate.id.clone()),
                track_id: Some(track.id.clone()),
                position_ms: old_position,
            },
            true,
            None,
        );
    }
    if hits.len() > 1 {
        state.resume_choice_pending = true;
        prefs.work_id = None;
        prefs.track_id = None;
        prefs.position_ms = 0.0;
        return (
            ResumeOutcome::Ambiguous,
            true,
            Some(
                "上次播放位置（旧版共用的作品/曲目标识无法唯一确定；原件已存档，本次没有替你选择）"
                    .into(),
            ),
        );
    }
    // No old track matches. A single work still identifies where the resume
    // belonged; without a track, the long-lived start-at-zero rule applies.
    if candidates.len() == 1 {
        let candidate = &candidates[0];
        prefs.work_id = Some(candidate.id.clone());
        prefs.track_id = None;
        prefs.position_ms = 0.0;
        let pending = old_track_id.as_ref().map(|_| {
            "上次播放的曲目（旧曲目标识在迁移后的作品中找不到，位置未套用到第一首）".to_string()
        });
        return (
            ResumeOutcome::Remapped {
                work_id: Some(candidate.id.clone()),
                track_id: None,
                position_ms: 0.0,
            },
            true,
            pending,
        );
    }
    state.resume_choice_pending = true;
    prefs.work_id = None;
    prefs.track_id = None;
    prefs.position_ms = 0.0;
    (
        ResumeOutcome::Ambiguous,
        true,
        Some("上次播放位置（旧版共用的作品标识无法唯一确定；原件已存档，本次没有替你选择）".into()),
    )
}

fn apply_group(
    legacy_work_id: &str,
    candidates: &[Candidate],
    prefs: &mut Persisted,
    state: &mut CollisionMigrationState,
) -> GroupOutcome {
    let mut counts = GroupCounts {
        preserved: Vec::new(),
        pending: Vec::new(),
        skipped_existing: 0,
    };
    let mut found = false;

    // Cover choice: the old relative path or absolute path only identifies the
    // entries in the group where that image really is one of the artworks.
    if let Some(wanted) = prefs.artworks.get(legacy_work_id).cloned() {
        found = true;
        let mut copied = 0usize;
        let mut matched = false;
        for candidate in candidates {
            if !artwork_matches(candidate, &wanted) {
                continue;
            }
            matched = true;
            if prefs.artworks.contains_key(&candidate.id) {
                counts.skipped_existing += 1;
            } else {
                prefs.artworks.insert(candidate.id.clone(), wanted.clone());
                copied += 1;
            }
        }
        if copied > 0 {
            counts.preserved.push(format!("封面选择 {copied} 项"));
        } else if !matched {
            counts
                .pending
                .push("旧封面选择（所选图片在两部撞名作品里都匹配不到）".into());
        }
    }
    if let Some(wanted) = prefs.legacy_artworks.get(legacy_work_id).cloned() {
        found = true;
        let mut copied = 0usize;
        let mut matched = false;
        for candidate in candidates {
            if !legacy_artwork_matches(legacy_work_id, candidate, &wanted) {
                continue;
            }
            matched = true;
            if prefs.artworks.contains_key(&candidate.id) {
                counts.skipped_existing += 1;
                continue;
            }
            if let Some(art) = candidate.artworks.iter().find(|art| {
                library::artwork_key(
                    legacy_work_id,
                    Path::new(&candidate.directory),
                    Path::new(art),
                ) == wanted
            }) {
                let relative = Path::new(art)
                    .strip_prefix(Path::new(&candidate.directory))
                    .ok()
                    .map(|path| path.to_string_lossy().to_string())
                    .unwrap_or_else(|| art.clone());
                prefs.artworks.insert(candidate.id.clone(), relative);
                copied += 1;
            }
        }
        if copied > 0 {
            counts.preserved.push(format!("旧版封面指纹 {copied} 项"));
        } else if !matched {
            counts
                .pending
                .push("旧版封面指纹（没有匹配到撞名作品的图片）".into());
        }
    }

    let mut copied_bindings = 0usize;
    let mut copied_offsets = 0usize;
    let mut copied_played = 0usize;
    for candidate in candidates {
        for track in &candidate.tracks {
            if track.id == track.legacy_id {
                continue;
            }
            let old = &track.legacy_id;
            if let Some(value) = prefs
                .bindings
                .get(old)
                .cloned()
                .or_else(|| prefs.legacy_bindings.get(old).cloned())
            {
                found = true;
                if prefs.bindings.contains_key(&track.id) {
                    counts.skipped_existing += 1;
                } else {
                    prefs.bindings.insert(track.id.clone(), value);
                    if let Some(name) = prefs.binding_names.get(old).cloned() {
                        if !prefs.binding_names.contains_key(&track.id) {
                            prefs.binding_names.insert(track.id.clone(), name);
                        }
                    }
                    copied_bindings += 1;
                }
            }
            if let Some(value) = prefs.offsets.get(old).copied() {
                found = true;
                if prefs.offsets.contains_key(&track.id) {
                    counts.skipped_existing += 1;
                } else {
                    prefs.offsets.insert(track.id.clone(), value);
                    copied_offsets += 1;
                }
            }
            if prefs.played.contains(old) {
                found = true;
                if prefs.played.contains(&track.id) {
                    counts.skipped_existing += 1;
                } else {
                    prefs.played.insert(track.id.clone());
                    copied_played += 1;
                }
            }
        }
    }
    if copied_bindings > 0 {
        counts
            .preserved
            .push(format!("手动字幕绑定 {copied_bindings} 条"));
    }
    if copied_offsets > 0 {
        counts
            .preserved
            .push(format!("字幕偏移 {copied_offsets} 条"));
    }
    if copied_played > 0 {
        counts
            .preserved
            .push(format!("已听标记 {copied_played} 条"));
    }

    let mut note_changes: Vec<(usize, String, String)> = Vec::new();
    let mut pending_notes = 0usize;
    for (index, note) in prefs.notes.iter().enumerate() {
        if note.work_id != legacy_work_id {
            continue;
        }
        found = true;
        match resolve_record(
            candidates,
            &note.track_id,
            &note.work_title,
            &note.track_title,
            note.artwork.as_deref(),
        ) {
            Some((candidate, track)) => {
                note_changes.push((index, candidate.id.clone(), track.id.clone()))
            }
            None => pending_notes += 1,
        }
    }
    for (index, work_id, track_id) in note_changes.iter() {
        let original = prefs.notes[*index].clone();
        prefs.notes[*index].work_id = work_id.clone();
        prefs.notes[*index].track_id = track_id.clone();
        state.archived_notes.push(original);
    }
    if !note_changes.is_empty() {
        counts
            .preserved
            .push(format!("旁注 {0} 条", note_changes.len()));
    }
    if pending_notes > 0 {
        counts.pending.push(format!(
            "旁注 {pending_notes} 条（标题/封面也不足以判断属于哪一部作品）"
        ));
    }

    let mut journal_changes: Vec<(usize, usize, String, String)> = Vec::new();
    let mut pending_journal = 0usize;
    for (day_index, day) in prefs.journal.iter().enumerate() {
        for (track_index, entry) in day.tracks.iter().enumerate() {
            if entry.work_id != legacy_work_id {
                continue;
            }
            found = true;
            match resolve_record(
                candidates,
                &entry.track_id,
                &entry.work_title,
                &entry.track_title,
                entry.artwork.as_deref(),
            ) {
                Some((candidate, track)) => journal_changes.push((
                    day_index,
                    track_index,
                    candidate.id.clone(),
                    track.id.clone(),
                )),
                None => pending_journal += 1,
            }
        }
    }
    for (day_index, track_index, work_id, track_id) in journal_changes.iter() {
        let original = prefs.journal[*day_index].tracks[*track_index].clone();
        prefs.journal[*day_index].tracks[*track_index].work_id = work_id.clone();
        prefs.journal[*day_index].tracks[*track_index].track_id = track_id.clone();
        let date = prefs.journal[*day_index].date.clone();
        if let Some(day) = state
            .archived_journal
            .iter_mut()
            .find(|day| day.date == date)
        {
            day.tracks.push(original);
        } else {
            state.archived_journal.push(JournalDay {
                date,
                tracks: vec![original],
            });
        }
    }
    if !journal_changes.is_empty() {
        counts
            .preserved
            .push(format!("手账记录 {0} 条", journal_changes.len()));
    }
    if pending_journal > 0 {
        counts.pending.push(format!(
            "手账记录 {pending_journal} 条（标题/封面也不足以判断属于哪一首曲目）"
        ));
    }

    let (resume, _changed, pending) = resume_outcome(legacy_work_id, candidates, prefs, state);
    if !matches!(&resume, ResumeOutcome::Untouched) {
        found = true;
        match &resume {
            ResumeOutcome::Remapped {
                track_id: Some(_), ..
            } => counts.preserved.push("上次播放位置 1 项".into()),
            ResumeOutcome::Remapped { .. } => counts.preserved.push("上次播放的作品 1 项".into()),
            ResumeOutcome::Untouched | ResumeOutcome::Ambiguous => {}
        }
    }
    if let Some(pending) = pending {
        counts.pending.push(pending);
    }

    if !found {
        return GroupOutcome {
            found: false,
            resume: ResumeOutcome::Untouched,
            notice: None,
        };
    }
    if counts.skipped_existing > 0 {
        counts.preserved.push(format!(
            "已存在的新版选择 {} 项保持不动",
            counts.skipped_existing
        ));
    }
    let titles: BTreeSet<String> = candidates.iter().map(|item| item.title.clone()).collect();
    let mut notice = format!(
        "旧版 Unicode 撞名设置：{}。",
        titles.into_iter().collect::<Vec<_>>().join(" / ")
    );
    if !counts.preserved.is_empty() {
        notice.push_str(&format!(
            "已按旧版原本的共享范围保留到新条目：{}。",
            counts.preserved.join("、")
        ));
    }
    if !counts.pending.is_empty() {
        notice.push_str(&format!(
            "无法自动归属、原值没有删除的待处理项：{}。请到设置中的对应作品重新选择。",
            counts.pending.join("；")
        ));
    } else {
        notice.push_str("没有无法归属的旧项目。");
    }
    GroupOutcome {
        found: true,
        resume,
        notice: Some(notice),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Annotation, JournalDay, JournalTrack, LibraryView};

    fn setup(label: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("muran-r21-identity-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("library");
        let cache = base.join("data").join("字幕绑定");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        (base, root, cache)
    }

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::write(path, bytes).unwrap();
    }

    fn prefs_for(root: &Path) -> Persisted {
        let mut prefs = Persisted::default();
        prefs.root = Some(library::normalized(root));
        prefs
    }

    fn work<'a>(library: &'a LibraryView, title: &str) -> &'a WorkView {
        library
            .works
            .iter()
            .find(|work| work.title == title)
            .unwrap_or_else(|| panic!("missing work {title}"))
    }

    fn note(
        id: &str,
        work_id: &str,
        track_id: &str,
        work_title: &str,
        track_title: &str,
    ) -> Annotation {
        Annotation {
            id: id.into(),
            work_id: work_id.into(),
            track_id: track_id.into(),
            position_ms: 12_000.0,
            work_title: work_title.into(),
            track_title: track_title.into(),
            artwork: None,
            line: "旧版旁注".into(),
            note: "这条记录必须继续指向原来的作品".into(),
            day: "2026-12-24".into(),
            created_at_ms: 1_766_543_210_000,
        }
    }

    fn journal_entry(
        work_id: &str,
        track_id: &str,
        work_title: &str,
        track_title: &str,
    ) -> JournalTrack {
        JournalTrack {
            work_id: work_id.into(),
            track_id: track_id.into(),
            work_title: work_title.into(),
            track_title: track_title.into(),
            artwork: None,
            listened_ms: 60_000,
            position_ms: 42_000.0,
        }
    }

    #[test]
    fn shared_ids_copy_shared_preferences_and_leave_an_ambiguous_resume_explicit() {
        let (base, root, cache) = setup("shared");
        let first = root.join("Straße");
        let second = root.join("STRASSE");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        for folder in [&first, &second] {
            write(&folder.join("01.wav"), b"audio fixture");
            write(&folder.join("共享封面.png"), b"image fixture");
            write(&folder.join("另一张.png"), b"image fixture");
        }
        let mut prefs = prefs_for(&root);
        let before = library::scan(&root, &prefs, &cache).unwrap();
        let first_view = work(&before, "Straße");
        let second_view = work(&before, "STRASSE");
        assert_ne!(first_view.id, second_view.id);
        assert_ne!(first_view.tracks[0].id, second_view.tracks[0].id);
        let old_work = library::work_id(&root, &first);
        let old_track = library::track_id(&old_work, &first, &first.join("01.wav"));
        assert_eq!(
            old_track,
            library::track_id(&old_work, &second, &second.join("01.wav"))
        );
        let old_first = first_view.id.clone();
        let old_second = second_view.id.clone();
        let old_first_track = first_view.tracks[0].id.clone();
        let old_second_track = second_view.tracks[0].id.clone();

        prefs
            .artworks
            .insert(old_work.clone(), "共享封面.png".into());
        prefs.bindings.insert(old_track.clone(), "a".repeat(64));
        prefs
            .binding_names
            .insert(old_track.clone(), "手选字幕.srt".into());
        write(
            &cache.join(format!("{}.srt", "a".repeat(64))),
            b"1\n00:00:00,000 --> 00:00:01,000\nold subtitle\n",
        );
        prefs.offsets.insert(old_track.clone(), 420.0);
        prefs.played.insert(old_track.clone());
        prefs.notes = vec![
            note("note-first", &old_work, &old_track, "Straße", "01"),
            note("note-second", &old_work, &old_track, "STRASSE", "01"),
            note(
                "note-ambiguous",
                &old_work,
                &old_track,
                "已改名的作品",
                "01",
            ),
        ];
        prefs.journal = vec![JournalDay {
            date: "2026-12-24".into(),
            tracks: vec![
                journal_entry(&old_work, &old_track, "Straße", "01"),
                journal_entry(&old_work, &old_track, "STRASSE", "01"),
            ],
        }];
        prefs.work_id = Some(old_work.clone());
        prefs.track_id = Some(old_track.clone());
        prefs.position_ms = 90_000.0;

        let outcome = migrate_legacy_collisions(&root, &mut prefs, &before.works);
        assert!(outcome.changed);
        assert_eq!(outcome.resume, ResumeOutcome::Ambiguous);
        assert_eq!(
            prefs.artworks.get(&old_first).map(String::as_str),
            Some("共享封面.png")
        );
        assert_eq!(
            prefs.artworks.get(&old_second).map(String::as_str),
            Some("共享封面.png")
        );
        for track in [&old_first_track, &old_second_track] {
            assert_eq!(prefs.bindings.get(track), Some(&"a".repeat(64)));
            assert_eq!(
                prefs.binding_names.get(track).map(String::as_str),
                Some("手选字幕.srt")
            );
            assert_eq!(prefs.offsets.get(track), Some(&420.0));
            assert!(prefs.played.contains(track));
        }
        assert_eq!(prefs.notes[0].work_id, old_first);
        assert_eq!(prefs.notes[0].track_id, old_first_track);
        assert_eq!(prefs.notes[1].work_id, old_second);
        assert_eq!(prefs.notes[1].track_id, old_second_track);
        assert_eq!(
            prefs.notes[2].work_id, old_work,
            "ambiguous notes stay visible and old"
        );
        assert_eq!(prefs.journal[0].tracks[0].work_id, old_first);
        assert_eq!(prefs.journal[0].tracks[1].track_id, old_second_track);
        assert_eq!(prefs.collision_migration.archived_notes.len(), 2);
        assert_eq!(
            prefs.collision_migration.archived_notes[0].work_id,
            old_work
        );
        assert_eq!(prefs.collision_migration.archived_journal.len(), 1);
        assert_eq!(
            prefs.collision_migration.archived_journal[0].tracks.len(),
            2
        );
        assert_eq!(prefs.work_id, None);
        assert_eq!(prefs.track_id, None);
        assert_eq!(prefs.position_ms, 0.0);
        assert_eq!(
            prefs.collision_migration.archived_resume,
            Some(ArchivedResume {
                work_id: Some(old_work.clone()),
                track_id: Some(old_track.clone()),
                position_ms: 90_000.0,
            })
        );
        assert_eq!(prefs.collision_migration.notices.len(), 1);
        let notice = &prefs.collision_migration.notices[0];
        assert!(notice.contains("Straße") && notice.contains("STRASSE"));
        assert!(notice.contains("待处理项"));
        assert!(notice.contains("旁注 1 条"));
        assert!(notice.contains("手账记录 2 条"));

        // The actual scanner now produces the same user-visible state the old
        // shared ids intended: selected art, manual subtitle, offset, played.
        let after = library::scan(&root, &prefs, &cache).unwrap();
        for view in [work(&after, "Straße"), work(&after, "STRASSE")] {
            assert!(
                view.selected_art
                    .as_deref()
                    .is_some_and(|art| art.ends_with("共享封面.png")),
                "{:?}",
                view.selected_art
            );
            assert_eq!(view.tracks[0].offset_ms, 420.0);
            assert!(view.tracks[0].played);
            assert_eq!(
                view.tracks[0].subtitle_name.as_deref(),
                Some("手选字幕.srt")
            );
            assert_eq!(view.tracks[0].subtitle_status, "loaded");
        }
        assert_eq!(prefs.collision_migration.handled_work_ids.len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_recovered_group_keeps_its_distinguishable_ids_after_the_other_work_is_removed() {
        let (base, root, cache) = setup("collapse");
        let first = root.join("Straße");
        let second = root.join("STRASSE");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        write(&first.join("01.wav"), b"audio fixture");
        write(&second.join("01.wav"), b"audio fixture");
        let old_work = library::work_id(&root, &first);
        let old_track = library::track_id(&old_work, &first, &first.join("01.wav"));
        let mut prefs = prefs_for(&root);
        prefs.offsets.insert(old_track.clone(), 420.0);
        prefs.played.insert(old_track);

        let before = library::scan(&root, &prefs, &cache).unwrap();
        let first_view = work(&before, "Straße");
        let (first_id, first_track_id) = (first_view.id.clone(), first_view.tracks[0].id.clone());
        let outcome = migrate_legacy_collisions(&root, &mut prefs, &before.works);
        assert!(outcome.changed);

        // These are the listener's newer choices under the migrated v2 ids.
        prefs.offsets.insert(first_track_id.clone(), 777.0);
        prefs.played.remove(&first_track_id);
        std::fs::remove_dir_all(&second).unwrap();
        let after = library::scan(&root, &prefs, &cache).unwrap();
        assert_eq!(after.works.len(), 1);
        assert_eq!(after.works[0].id, first_id);
        assert_eq!(after.works[0].tracks[0].id, first_track_id);
        assert_eq!(after.works[0].tracks[0].offset_ms, 777.0);
        assert!(!after.works[0].tracks[0].played);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unique_track_evidence_is_remapped_and_a_saved_restart_does_not_overwrite_new_choices() {
        let (base, root, cache) = setup("unique");
        let first = root.join("Straße");
        let second = root.join("STRASSE");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        write(&first.join("01.wav"), b"audio fixture");
        write(&second.join("02.wav"), b"audio fixture");
        write(&first.join("cover.png"), b"image fixture");
        write(&second.join("book.png"), b"image fixture");
        let mut prefs = prefs_for(&root);
        let before = library::scan(&root, &prefs, &cache).unwrap();
        let first_view = work(&before, "Straße");
        let second_view = work(&before, "STRASSE");
        let old_work = library::work_id(&root, &first);
        let old_first_track = library::track_id(&old_work, &first, &first.join("01.wav"));
        let old_second_track = library::track_id(&old_work, &second, &second.join("02.wav"));
        assert_ne!(old_first_track, old_second_track);
        let old_first = first_view.id.clone();
        let old_second = second_view.id.clone();
        let old_first_track_view = first_view.tracks[0].id.clone();
        let old_second_track_view = second_view.tracks[0].id.clone();

        prefs.work_id = Some(old_work.clone());
        prefs.track_id = Some(old_first_track.clone());
        prefs.position_ms = 12_345.0;
        prefs.artworks.insert(old_work.clone(), "cover.png".into());
        prefs.offsets.insert(old_first_track.clone(), 333.0);
        prefs.played.insert(old_second_track.clone());
        prefs.notes = vec![note(
            "note-first",
            &old_work,
            &old_first_track,
            "Straße",
            "01",
        )];
        prefs.journal = vec![JournalDay {
            date: "2026-12-24".into(),
            tracks: vec![journal_entry(&old_work, &old_first_track, "Straße", "01")],
        }];
        let outcome = migrate_legacy_collisions(&root, &mut prefs, &before.works);
        assert!(outcome.changed);
        assert_eq!(
            outcome.resume,
            ResumeOutcome::Remapped {
                work_id: Some(old_first.clone()),
                track_id: Some(old_first_track_view.clone()),
                position_ms: 12_345.0,
            }
        );
        assert_eq!(prefs.work_id.as_deref(), Some(old_first.as_str()));
        assert_eq!(
            prefs.track_id.as_deref(),
            Some(old_first_track_view.as_str())
        );
        assert_eq!(prefs.position_ms, 12_345.0);
        assert_eq!(
            prefs.artworks.get(&old_first).map(String::as_str),
            Some("cover.png")
        );
        assert!(!prefs.artworks.contains_key(&old_second));
        assert_eq!(prefs.offsets.get(&old_first_track_view), Some(&333.0));
        assert!(!prefs.offsets.contains_key(&old_second_track_view));
        assert!(prefs.played.contains(&old_second_track_view));
        assert!(!prefs.played.contains(&old_first_track_view));
        assert_eq!(prefs.notes[0].work_id, old_first);
        assert_eq!(prefs.journal[0].tracks[0].work_id, old_first);
        assert!(prefs.collision_migration.notices[0].contains("没有无法归属的旧项目"));

        // Save the migrated state, then load it exactly as a restart does.
        let data = base.join("data");
        prefs.write(&data).unwrap();
        let mut loaded = Persisted::read_checked(&data.join("state.json")).unwrap();
        assert_eq!(loaded.collision_migration.handled_work_ids.len(), 1);
        assert_eq!(loaded.notes[0].work_id, old_first);
        // The listener changes a choice after the upgrade.
        loaded.artworks.insert(old_first.clone(), "book.png".into());
        loaded.offsets.insert(old_first_track_view.clone(), 777.0);
        loaded.played.remove(&old_second_track_view);
        let restarted = library::scan(&root, &loaded, &cache).unwrap();
        let new_first = work(&restarted, "Straße");
        assert_eq!(new_first.id, old_first);
        assert_eq!(new_first.tracks[0].id, old_first_track_view);
        // Even with the old collision group still present on disk, migration
        // must not re-import the legacy maps over the new selections.
        let second_outcome = migrate_legacy_collisions(&root, &mut loaded, &restarted.works);
        assert!(!second_outcome.changed);
        assert_eq!(
            loaded.artworks.get(&old_first).map(String::as_str),
            Some("book.png")
        );
        assert_eq!(loaded.offsets.get(&old_first_track_view), Some(&777.0));
        assert!(!loaded.played.contains(&old_second_track_view));
        assert_eq!(loaded.collision_migration.notices.len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn imported_plain_text_keys_use_the_same_one_time_migration() {
        let (base, root, cache) = setup("plain");
        let first = root.join("Straße");
        let second = root.join("STRASSE");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        for folder in [&first, &second] {
            write(&folder.join("01.wav"), b"audio fixture");
            write(&folder.join("cover.png"), b"image fixture");
        }
        let old_work = library::work_id(&root, &first);
        let old_track = library::track_id(&old_work, &first, &first.join("01.wav"));
        let art_key = library::artwork_key(&old_work, &first, &first.join("cover.png"));
        let bound = "b".repeat(64);
        let legacy = base.join("legacy.txt");
        let content = format!(
            "{}\nold\n{}\ntuned\n#played {}\n#offset {} 275\n#art {} {}\n#bind {} {}\n",
            library::normalized(&root),
            old_work,
            old_track,
            old_track,
            old_work,
            art_key,
            old_track,
            bound
        );
        write(&legacy, content.as_bytes());
        let (mut prefs, selected) = crate::prefs::import_legacy(&legacy).unwrap();
        assert_eq!(selected.as_deref(), Some(old_work.as_str()));
        assert_eq!(prefs.work_id.as_deref(), Some(old_work.as_str()));
        assert!(prefs.legacy_artworks.contains_key(&old_work));
        assert!(prefs.legacy_bindings.contains_key(&old_track));
        let before = library::scan(&root, &prefs, &cache).unwrap();
        let outcome = migrate_legacy_collisions(&root, &mut prefs, &before.works);
        assert!(outcome.changed);
        assert_eq!(outcome.resume, ResumeOutcome::Ambiguous);
        let first_view = work(&before, "Straße");
        let second_view = work(&before, "STRASSE");
        for view in [first_view, second_view] {
            assert_eq!(view.tracks[0].id.len(), 64);
            assert!(prefs.played.contains(&view.tracks[0].id));
            assert_eq!(prefs.offsets.get(&view.tracks[0].id), Some(&275.0));
            assert_eq!(prefs.bindings.get(&view.tracks[0].id), Some(&bound));
            assert_eq!(
                prefs.artworks.get(&view.id).map(String::as_str),
                Some("cover.png")
            );
        }
        let after = library::scan(&root, &prefs, &cache).unwrap();
        for view in &after.works {
            assert!(view
                .selected_art
                .as_deref()
                .is_some_and(|art| art.ends_with("cover.png")));
            assert_eq!(view.tracks[0].offset_ms, 275.0);
            assert!(view.tracks[0].played);
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_imported_artwork_fingerprint_can_win_over_the_automatic_first_image() {
        let (base, root, cache) = setup("legacy-art");
        let folder = root.join("Beispiel");
        std::fs::create_dir_all(&folder).unwrap();
        write(&folder.join("01.wav"), b"audio fixture");
        // Neither name is a primary-cover keyword, so natural name order picks
        // 01-hinten.png automatically. The imported fingerprint is for 02-alt.
        write(&folder.join("01-hinten.png"), b"image fixture");
        write(&folder.join("02-alt.png"), b"image fixture");
        let work_id = library::work_id(&root, &folder);
        let wanted = library::artwork_key(&work_id, &folder, &folder.join("02-alt.png"));
        let legacy = base.join("legacy.txt");
        let content = format!(
            "{}\nold\n{}\ntuned\n#art {} {}\n",
            library::normalized(&root),
            work_id,
            work_id,
            wanted
        );
        write(&legacy, content.as_bytes());
        let (prefs, _) = crate::prefs::import_legacy(&legacy).unwrap();
        assert!(prefs.legacy_artworks.contains_key(&work_id));
        let scanned = library::scan(&root, &prefs, &cache).unwrap();
        assert_eq!(scanned.works.len(), 1);
        assert!(scanned.works[0]
            .selected_art
            .as_deref()
            .is_some_and(|art| art.ends_with("02-alt.png")));
        let _ = std::fs::remove_dir_all(&base);
    }
}
