use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

fn default_volume() -> f32 {
    0.82
}
fn default_tone() -> String {
    "tuned".into()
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
        if bytes.len() > 2 * 1024 * 1024 {
            return Err("原设置文件超过 2 MB，不像是幕间写出的内容".into());
        }
        let mut p: Persisted = serde_json::from_slice(&bytes)
            .map_err(|_| "原设置文件内容不完整或已损坏".to_string())?;
        if !p.volume.is_finite() {
            p.volume = default_volume();
        }
        p.volume = p.volume.clamp(0.0, 1.0);
        if p.tone != "original" {
            p.tone = "tuned".into();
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
}
