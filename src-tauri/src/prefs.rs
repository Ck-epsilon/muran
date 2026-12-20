use crate::model::{Annotation, JournalDay};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const MAX_NOTES: usize = 500;
pub const MAX_NOTE_CHARS: usize = 800;
pub const MAX_JOURNAL_TRACKS: usize = 1800;
pub const MAX_JOURNAL_DAYS: usize = 730;

fn default_volume() -> f32 {
    0.82
}
fn default_tone() -> String {
    "tuned".into()
}
fn default_glow_enabled() -> bool {
    true
}
fn default_glow_intensity() -> f32 {
    0.55
}
fn default_relief_enabled() -> bool {
    true
}
fn default_relief_depth() -> f32 {
    65.0
}
fn default_auto_organize() -> bool {
    true
}
fn default_before_ms() -> u32 {
    250
}
fn default_after_ms() -> u32 {
    400
}
fn default_pause_ms() -> u32 {
    800
}
fn default_repeats() -> u32 {
    2
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Persisted {
    pub root: Option<String>,
    pub work_id: Option<String>,
    pub track_id: Option<String>,
    pub position_ms: f64,
    #[serde(default = "default_volume")]
    pub volume: f32,
    pub muted: bool,
    #[serde(default = "default_tone")]
    pub tone: String,
    pub played: HashSet<String>,
    pub artworks: HashMap<String, String>,
    pub offsets: HashMap<String, f64>,
    /// User-chosen subtitle fingerprints (SHA-256) and their original names.
    /// Cached content lives under the app data directory, never in the library.
    pub bindings: HashMap<String, String>,
    pub binding_names: HashMap<String, String>,
    /// Read-only migration inputs from the old plain-text preferences. They
    /// are resolved against files actually present in the library on scan;
    /// no path or cached asset is trusted merely because the old file named it.
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub legacy_artworks: HashMap<String, String>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub legacy_bindings: HashMap<String, String>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    #[serde(default)]
    pub notes: Vec<Annotation>,
    #[serde(default)]
    pub journal: Vec<JournalDay>,
    #[serde(default = "default_glow_enabled")]
    pub glow_enabled: bool,
    #[serde(default = "default_glow_intensity")]
    pub glow_intensity: f32,
    /// Whole-picture screen-space relief is on out of the box. Older state
    /// files gain it on update without touching any of their other choices.
    #[serde(default = "default_relief_enabled")]
    pub relief_enabled: bool,
    #[serde(default = "default_relief_depth")]
    pub relief_depth: f32,
    /// New receipts are filed into role folders unless the listener turns
    /// this off. Existing works and receipts already in progress keep their
    /// own layout: this preference only chooses the plan for a new receipt.
    #[serde(default = "default_auto_organize")]
    pub auto_organize: bool,
    #[serde(default = "default_before_ms")]
    pub sentence_before_ms: u32,
    #[serde(default = "default_after_ms")]
    pub sentence_after_ms: u32,
    #[serde(default = "default_pause_ms")]
    pub sentence_pause_ms: u32,
    #[serde(default = "default_repeats")]
    pub sentence_repeats: u32,
}

impl Default for Persisted {
    fn default() -> Self {
        Self {
            root: None,
            work_id: None,
            track_id: None,
            position_ms: 0.0,
            volume: default_volume(),
            muted: false,
            tone: default_tone(),
            played: HashSet::new(),
            artworks: HashMap::new(),
            offsets: HashMap::new(),
            bindings: HashMap::new(),
            binding_names: HashMap::new(),
            legacy_artworks: HashMap::new(),
            legacy_bindings: HashMap::new(),
            width: None,
            height: None,
            notes: Vec::new(),
            journal: Vec::new(),
            glow_enabled: default_glow_enabled(),
            glow_intensity: default_glow_intensity(),
            relief_enabled: default_relief_enabled(),
            relief_depth: default_relief_depth(),
            auto_organize: default_auto_organize(),
            sentence_before_ms: default_before_ms(),
            sentence_after_ms: default_after_ms(),
            sentence_pause_ms: default_pause_ms(),
            sentence_repeats: default_repeats(),
        }
    }
}

impl Persisted {
    #[cfg(test)]
    pub fn read(path: &Path) -> Option<Self> {
        Self::read_checked(path).ok()
    }

    pub fn read_checked(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::PermissionDenied {
                "没有权限读取原设置文件".to_string()
            } else {
                format!("读取设置失败：{error}")
            }
        })?;
        if bytes.len() > 8 * 1024 * 1024 {
            return Err("原设置文件超过 8 MB，不像是幕间写出的内容".into());
        }
        let mut p: Persisted = serde_json::from_slice(&bytes)
            .map_err(|_| "原设置文件内容不完整或已损坏".to_string())?;
        if !p.volume.is_finite() {
            p.volume = default_volume();
        }
        p.volume = p.volume.clamp(0.0, 1.0);
        // Only two choices are exposed: bypass or tuning. Earlier builds used
        // "asmr" internally for the same tuning chain, so accept that spelling
        // as a migration alias and never surface it in preferences or UI.
        p.tone = if p.tone == "original" {
            "original".into()
        } else {
            "tuned".into()
        };
        if !p.glow_intensity.is_finite() {
            p.glow_intensity = default_glow_intensity();
        }
        p.glow_intensity = p.glow_intensity.clamp(0.0, 1.0);
        if !p.relief_depth.is_finite() {
            p.relief_depth = default_relief_depth();
        }
        p.relief_depth = p.relief_depth.clamp(0.0, 100.0);
        p.sentence_before_ms = p.sentence_before_ms.min(2_000);
        p.sentence_after_ms = p.sentence_after_ms.min(3_000);
        p.sentence_pause_ms = p.sentence_pause_ms.min(5_000);
        p.sentence_repeats = p.sentence_repeats.clamp(1, 20);
        p.notes.retain(|note| !note.id.is_empty());
        if p.notes.len() > MAX_NOTES {
            let remove = p.notes.len() - MAX_NOTES;
            p.notes.drain(..remove);
        }
        for note in &mut p.notes {
            trim_chars(&mut note.work_title, 100);
            trim_chars(&mut note.track_title, 100);
            trim_chars(&mut note.line, 240);
            trim_chars(&mut note.note, MAX_NOTE_CHARS);
            if !note.position_ms.is_finite() || note.position_ms < 0.0 {
                note.position_ms = 0.0;
            }
        }
        for day in &mut p.journal {
            for track in &mut day.tracks {
                trim_chars(&mut track.work_title, 100);
                trim_chars(&mut track.track_title, 100);
                if !track.position_ms.is_finite() || track.position_ms < 0.0 {
                    track.position_ms = 0.0;
                }
            }
        }
        p.journal
            .retain(|day| !day.date.is_empty() && !day.tracks.is_empty());
        if p.journal.len() > MAX_JOURNAL_DAYS {
            let remove = p.journal.len() - MAX_JOURNAL_DAYS;
            p.journal.drain(..remove);
        }
        let mut entries: usize = p.journal.iter().map(|day| day.tracks.len()).sum();
        while entries > MAX_JOURNAL_TRACKS && !p.journal.is_empty() {
            let removed = p.journal.remove(0);
            entries -= removed.tracks.len();
        }
        p.position_ms = if p.position_ms.is_finite() {
            p.position_ms.max(0.0)
        } else {
            0.0
        };
        p.offsets
            .retain(|_, v| v.is_finite() && v.abs() <= 30_000.0);
        Ok(p)
    }

    pub fn write(&self, dir: &Path) -> Result<(), String> {
        use std::io::Write;
        std::fs::create_dir_all(dir).map_err(|e| format!("无法准备设置目录：{e}"))?;
        let path = dir.join("state.json");
        let tmp = dir.join("state.json.tmp");
        let text = serde_json::to_vec_pretty(self).map_err(|e| format!("无法整理设置内容：{e}"))?;
        let mut file = std::fs::File::create(&tmp).map_err(|e| format!("无法写入设置：{e}"))?;
        if let Err(error) = file.write_all(&text).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("无法写入设置：{error}"));
        }
        drop(file);
        // The old main file is never deleted here. A failed replacement leaves
        // it in place and reports the failure to the runtime. The copy is a
        // convenience rollback point, not required for the atomic replacement.
        if path.exists() {
            let _ = std::fs::copy(&path, dir.join("state.json.bak"));
        }
        if let Err(error) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("无法保存设置：{error}"));
        }
        Ok(())
    }
}

pub fn trim_chars(value: &mut String, maximum: usize) {
    if value.chars().count() > maximum {
        *value = value.chars().take(maximum).collect();
    }
}

/// Move a state file we could not understand out of the way without destroying
/// it. Returns the new path so the caller can tell the person where it went.
pub fn quarantine_unreadable(path: &Path) -> Result<PathBuf, String> {
    let dir = path
        .parent()
        .ok_or_else(|| "设置文件没有所在目录".to_string())?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut destination = dir.join(format!("state.unreadable-{stamp}.json"));
    let mut suffix = 1;
    while destination.exists() {
        destination = dir.join(format!("state.unreadable-{stamp}-{suffix}.json"));
        suffix += 1;
    }
    std::fs::rename(path, &destination).map_err(|e| format!("无法另存原设置文件：{e}"))?;
    Ok(destination)
}

pub fn data_directory(app_data: Option<PathBuf>) -> PathBuf {
    if let Ok(explicit) = std::env::var("MURAN_DATA_DIR") {
        if !explicit.trim().is_empty() {
            return PathBuf::from(explicit);
        }
    }
    app_data.unwrap_or_else(|| PathBuf::from(".muran-data"))
}

/// First release stored a short line-oriented UTF-8 file beside the executable.
/// Reading it is intentionally read-only: the new app never rewrites the old file.
pub fn import_legacy(path: &Path) -> Option<(Persisted, Option<String>)> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > 4 * 1024 * 1024 {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    let text = text.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = text.lines().collect();
    let mut p = Persisted::default();
    if let Some(root) = lines.first().map(|v| v.trim()).filter(|v| !v.is_empty()) {
        p.root = Some(root.to_string());
    }
    if let Some(tone) = lines.get(3).map(|v| v.trim()) {
        p.tone = if tone.eq_ignore_ascii_case("original") || tone.eq_ignore_ascii_case("flat") {
            "original".into()
        } else {
            "tuned".into()
        };
    }
    let legacy_work = lines
        .get(2)
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| is_key(v));
    p.work_id = legacy_work.clone();
    for line in lines.iter().skip(4) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() == 2 && fields[0] == "#played" && is_key(fields[1]) {
            p.played.insert(fields[1].to_ascii_lowercase());
        } else if fields.len() == 3 && fields[0] == "#offset" && is_key(fields[1]) {
            if let Ok(value) = fields[2].parse::<f64>() {
                if value.is_finite() && value.abs() <= 30_000.0 {
                    p.offsets.insert(fields[1].to_ascii_lowercase(), value);
                }
            }
        } else if fields.len() == 3 && fields[0] == "#art" && is_key(fields[1]) && is_key(fields[2])
        {
            p.legacy_artworks.insert(
                fields[1].to_ascii_lowercase(),
                fields[2].to_ascii_lowercase(),
            );
        } else if fields.len() == 3
            && fields[0] == "#bind"
            && is_key(fields[1])
            && is_key(fields[2])
        {
            p.legacy_bindings.insert(
                fields[1].to_ascii_lowercase(),
                fields[2].to_ascii_lowercase(),
            );
        }
    }
    Some((p, legacy_work))
}

fn is_key(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_only_well_formed_old_bindings_and_keeps_the_old_file_untouched() {
        let dir = std::env::temp_dir().join(format!("muran-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("legacy.txt");
        let id = "b1e0d4b48f2b347cfba7783fa9818a1e540ca9aa21aee287ab95776abe2eeafb";
        let art = "a".repeat(64);
        let bound = "b".repeat(64);
        let original = format!("\u{feff}E:\\音乐\r\n0\r\n{}\r\ntuned\r\n#played {}\r\n#offset {} -0.25\r\n#art {} {}\r\n#bind {} {}\r\n#art bad {}\r\n", id.to_uppercase(), id.to_uppercase(), id, id, art.to_uppercase(), id, "b".repeat(64), art);
        std::fs::write(&path, original.as_bytes()).unwrap();
        let (prefs, selected) = import_legacy(&path).unwrap();
        assert_eq!(prefs.root.as_deref(), Some(r"E:\音乐"));
        assert_eq!(prefs.work_id.as_deref(), Some(id));
        assert_eq!(selected.as_deref(), Some(id));
        assert!(prefs.played.contains(id));
        assert_eq!(prefs.offsets.get(id), Some(&-0.25));
        assert_eq!(prefs.legacy_artworks.get(id), Some(&art));
        assert_eq!(prefs.legacy_bindings.get(id), Some(&bound));
        assert_eq!(std::fs::read(&path).unwrap(), original.as_bytes());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn saves_replace_the_main_file_keep_a_backup_and_report_bad_state() {
        let dir = std::env::temp_dir().join(format!("muran-prefs-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("state.json");
        let mut prefs = Persisted::default();
        prefs.volume = 0.4;
        prefs.write(&dir).unwrap();
        let mut changed = prefs.clone();
        changed.volume = 0.7;
        changed.write(&dir).unwrap();
        assert_eq!(Persisted::read(&path).unwrap().volume, 0.7);
        assert_eq!(
            Persisted::read(&dir.join("state.json.bak")).unwrap().volume,
            0.4
        );
        assert!(!dir.join("state.json.tmp").exists());
        std::fs::write(&path, b"{ incomplete").unwrap();
        assert!(Persisted::read_checked(&path).is_err());
        let kept = quarantine_unreadable(&path).unwrap();
        assert_eq!(std::fs::read(&kept).unwrap(), b"{ incomplete");
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn old_states_default_new_fields_and_migrate_tone_aliases_to_two_choices() {
        let dir = std::env::temp_dir().join(format!("muran-prefs-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");

        // A pre-1.1 state has none of the new fields. Its historical "asmr"
        // value is an alias for the audible tuning choice, never a third item.
        std::fs::write(&path, br#"{"volume":0.4,"tone":"asmr"}"#).unwrap();
        let old = Persisted::read_checked(&path).unwrap();
        assert_eq!(old.tone, "tuned");
        assert_eq!(old.volume, 0.4);
        assert!(old.glow_enabled);
        assert_eq!(old.glow_intensity, 0.55);
        assert!(old.relief_enabled);
        assert_eq!(old.relief_depth, 65.0);
        assert!(old.auto_organize);
        assert_eq!(old.sentence_before_ms, 250);
        assert_eq!(old.sentence_after_ms, 400);
        assert_eq!(old.sentence_pause_ms, 800);
        assert_eq!(old.sentence_repeats, 2);

        let defaults = Persisted::default();
        assert_eq!(defaults.tone, "tuned");
        assert!(defaults.glow_enabled);
        assert_eq!(defaults.glow_intensity, 0.55);
        assert!(defaults.relief_enabled);
        assert_eq!(defaults.relief_depth, 65.0);
        assert!(defaults.auto_organize);
        assert_eq!(defaults.sentence_before_ms, 250);
        assert_eq!(defaults.sentence_after_ms, 400);
        assert_eq!(defaults.sentence_pause_ms, 800);
        assert_eq!(defaults.sentence_repeats, 2);

        for (stored, expected) in [
            ("original", "original"),
            ("tuned", "tuned"),
            ("asmr", "tuned"),
            ("ASMR", "tuned"),
            ("", "tuned"),
        ] {
            std::fs::write(&path, format!(r#"{{"tone":{stored:?}}}"#)).unwrap();
            assert_eq!(
                Persisted::read_checked(&path).unwrap().tone,
                expected,
                "stored spelling {stored:?}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn new_preference_fields_clamp_round_trip_and_keep_valid_values() {
        let dir = std::env::temp_dir().join(format!("muran-prefs-moments-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");

        let mut prefs = Persisted::default();
        prefs.glow_enabled = false;
        prefs.glow_intensity = 0.8;
        prefs.relief_enabled = false;
        prefs.relief_depth = 42.0;
        prefs.auto_organize = false;
        prefs.sentence_before_ms = 400;
        prefs.sentence_after_ms = 600;
        prefs.sentence_pause_ms = 900;
        prefs.sentence_repeats = 3;
        prefs.write(&dir).unwrap();
        let restored = Persisted::read(&path).unwrap();
        assert!(!restored.glow_enabled);
        assert_eq!(restored.glow_intensity, 0.8);
        assert!(!restored.relief_enabled);
        assert_eq!(restored.relief_depth, 42.0);
        assert!(!restored.auto_organize);
        assert_eq!(restored.sentence_before_ms, 400);
        assert_eq!(restored.sentence_after_ms, 600);
        assert_eq!(restored.sentence_pause_ms, 900);
        assert_eq!(restored.sentence_repeats, 3);

        // Files written by another build or edited by hand still produce only
        // safe settings; the frontend receives values within its control range.
        std::fs::write(
            &path,
            br#"{"volume":2.5,"tone":"unknown","glowIntensity":9.0,"reliefDepth":999,"sentenceBeforeMs":9999,"sentenceAfterMs":9999,"sentencePauseMs":9999,"sentenceRepeats":0}"#,
        )
        .unwrap();
        let high = Persisted::read_checked(&path).unwrap();
        assert_eq!(high.volume, 1.0);
        assert_eq!(high.tone, "tuned");
        assert_eq!(high.glow_intensity, 1.0);
        assert_eq!(high.relief_depth, 100.0);
        assert_eq!(high.sentence_before_ms, 2_000);
        assert_eq!(high.sentence_after_ms, 3_000);
        assert_eq!(high.sentence_pause_ms, 5_000);
        assert_eq!(high.sentence_repeats, 1);

        std::fs::write(
            &path,
            br#"{"volume":-1.0,"glowIntensity":-0.2,"reliefDisabled":true,"reliefDepth":-4,"sentenceRepeats":99}"#,
        )
        .unwrap();
        let low = Persisted::read_checked(&path).unwrap();
        assert_eq!(low.volume, 0.0);
        assert_eq!(low.glow_intensity, 0.0);
        assert_eq!(low.relief_depth, 0.0);
        assert_eq!(low.sentence_repeats, 20);
        let _ = std::fs::remove_dir_all(dir);
    }
}
