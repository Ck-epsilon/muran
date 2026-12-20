use crate::model::{LibraryView, TrackView, WorkView};
use crate::prefs::Persisted;
use crate::subtitles;
use rodio::Source;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;
use walkdir::WalkDir;

const AUDIO: &[&str] = &["mp3", "flac", "wav", "ogg", "oga", "m4a", "aac"];
const IMAGE: &[&str] = &["png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "webp"];

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_audio(path: &Path) -> bool {
    AUDIO.contains(&extension(path).as_str())
}

fn is_image(path: &Path) -> bool {
    IMAGE.contains(&extension(path).as_str())
}

fn sha(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    format!("{:x}", h.finalize())
}

pub fn work_id(root: &Path, folder: &Path) -> String {
    let root = normalized(root);
    let folder = normalized(folder);
    let relative = if folder.eq_ignore_ascii_case(&root) {
        ".".to_string()
    } else {
        folder
            .strip_prefix(&(root.clone() + "\\"))
            .map(|v| v.to_string())
            .unwrap_or_else(|| folder.clone())
    };
    sha(&format!(
        "illustration-work-v1\n{}",
        relative.to_uppercase()
    ))
}

fn track_id(work_key: &str, work_dir: &Path, track: &Path) -> String {
    let full = normalized(track);
    let dir = normalized(work_dir);
    let prefix = dir.trim_end_matches('\\').to_string() + "\\";
    let relative = full.strip_prefix(&prefix).unwrap_or(&full).to_uppercase();
    sha(&format!(
        "illustration-track-v1\n{}\n{}",
        work_key, relative
    ))
}

fn artwork_key(work_key: &str, work_dir: &Path, artwork: &Path) -> String {
    let base = normalized(work_dir);
    let full = normalized(artwork);
    let prefix = base.trim_end_matches('\\').to_string() + "\\";
    let role = full
        .strip_prefix(&prefix)
        .map(|relative| relative.to_uppercase())
        .unwrap_or_else(|| format!("cover-cache\\{}", file_name(artwork).to_uppercase()));
    sha(&format!("illustration-art-v1\n{work_key}\n{role}"))
}

fn file_sha(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65_536];
    loop {
        let count = file.read(&mut buffer).ok()?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Some(format!("{:x}", hash.finalize()))
}

fn normalized(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    display_path(&resolved)
}

/// Turn a Win32 extended-length path back into one the shell and audio
/// backends understand. UNC keeps its two leading slashes:
/// `\\?\UNC\server\share` becomes `\\server\share`, not `UNC\server\share`.
pub fn display_path(path: &Path) -> String {
    let value = path.to_string_lossy();
    if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        value.strip_prefix(r"\\?\").unwrap_or(&value).to_string()
    }
}

#[derive(Clone, Debug)]
enum Token {
    Text(String),
    Number { value: String, digits: usize },
}

fn natural_tokens(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let digits = i - start;
            let value: String = chars[start..i]
                .iter()
                .collect::<String>()
                .trim_start_matches('0')
                .to_string();
            out.push(Token::Number { value, digits });
        } else {
            let start = i;
            while i < chars.len() && !chars[i].is_ascii_digit() {
                i += 1;
            }
            out.push(Token::Text(
                chars[start..i].iter().collect::<String>().to_uppercase(),
            ));
        }
    }
    out
}

fn natural_cmp(a: &str, b: &str) -> Ordering {
    let aa = natural_tokens(a);
    let bb = natural_tokens(b);
    for (x, y) in aa.iter().zip(bb.iter()) {
        let order = match (x, y) {
            (Token::Text(x), Token::Text(y)) => x.cmp(y),
            (
                Token::Number {
                    value: x,
                    digits: dx,
                },
                Token::Number {
                    value: y,
                    digits: dy,
                },
            ) => x
                .len()
                .cmp(&y.len())
                .then_with(|| x.cmp(y))
                .then_with(|| dx.cmp(dy)),
            (Token::Number { .. }, Token::Text(_)) => Ordering::Less,
            (Token::Text(_), Token::Number { .. }) => Ordering::Greater,
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    aa.len().cmp(&bb.len())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_string()
}

fn title_of(path: &Path) -> String {
    path.file_stem()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_string()
}

fn files_under(directory: &Path, max_depth: usize) -> Vec<PathBuf> {
    if !directory.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    for entry in WalkDir::new(directory)
        .max_depth(max_depth)
        .follow_links(false)
        .into_iter()
        // The receive shelf writes directly under a library. Its raw files
        // already use the intended track name, so recursive fallback scans
        // must never mistake an uncommitted download for a playable work.
        .filter_entry(|e| {
            !e.file_type().is_symlink()
                && e.file_name() != std::ffi::OsStr::new(crate::download::INCOMING_DIR)
                && e.file_name() != std::ffi::OsStr::new(crate::classical::STAGING_DIR)
        })
        .filter_map(Result::ok)
    {
        if !entry.file_type().is_file() {
            continue;
        }
        files.push(entry.into_path());
    }
    files
}

fn has_layout_marker(folder: &Path) -> bool {
    std::fs::read_to_string(folder.join(".illustration-player-layout"))
        .map(|text| text.trim_start_matches('\u{feff}').trim() == "illustration-player-layout=1")
        .unwrap_or(false)
}

fn collect(directory: &Path, organized: bool) -> (Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>) {
    let (mut audio, mut images, mut subs) = (Vec::new(), Vec::new(), Vec::new());
    if organized {
        // The old app's organized layout has a precise meaning: top-level
        // loose files plus the 音频 / 封面 / 字幕 roles. Other folders are
        // separate works, not extra material belonging to this root work.
        for path in files_under(directory, 1) {
            if is_audio(&path) {
                audio.push(path);
            } else if is_image(&path) {
                images.push(path);
            } else if subtitles::is_subtitle(&path) {
                subs.push(path);
            }
        }
        audio.extend(
            files_under(&directory.join("音频"), 24)
                .into_iter()
                .filter(|path| is_audio(path)),
        );
        images.extend(
            files_under(&directory.join("封面"), 24)
                .into_iter()
                .filter(|path| is_image(path)),
        );
        subs.extend(
            files_under(&directory.join("字幕"), 24)
                .into_iter()
                .filter(|path| subtitles::is_subtitle(path)),
        );
    } else {
        for path in files_under(directory, 24) {
            if is_audio(&path) {
                audio.push(path);
            } else if is_image(&path) {
                images.push(path);
            } else if subtitles::is_subtitle(&path) {
                subs.push(path);
            }
        }
    }
    audio.sort_by(|a, b| {
        natural_cmp(&file_name(a), &file_name(b)).then_with(|| normalized(a).cmp(&normalized(b)))
    });
    (audio, images, subs)
}

fn is_primary_art(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let words = [
        "cover",
        "jacket",
        "front",
        "main",
        "key visual",
        "key-visual",
        "key_visual",
        "封面",
        "主图",
        "主视觉",
        "表紙",
        "书影",
        "書影",
        "ジャケット",
    ];
    words.iter().any(|w| lower.contains(w))
}

fn art_rank(path: &Path, first_audio_dir: &Path) -> (u8, usize, std::cmp::Reverse<u64>, String) {
    let name = title_of(path);
    let lower = name.to_ascii_lowercase();
    let secondary = [
        "thumb",
        "small",
        "preview",
        "sample",
        "banner",
        "logo",
        "icon",
        "screenshot",
        "back",
        "wallpaper",
        "缩略图",
        "预览",
        "插图",
        "角色",
        "差分",
        "背景",
    ];
    let primary = if is_primary_art(&name) && !secondary.iter().any(|w| lower.contains(w)) {
        0
    } else if secondary.iter().any(|w| lower.contains(w)) {
        2
    } else {
        1
    };
    let parent = path.parent().unwrap_or(first_audio_dir);
    let distance = if parent == first_audio_dir { 0 } else { 1 };
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    (
        primary,
        distance,
        std::cmp::Reverse(size),
        name.to_lowercase(),
    )
}

fn normalize_stem(filename: &str) -> String {
    let mut stem = title_of(Path::new(filename));
    if stem.to_ascii_lowercase().ends_with(".mp3") {
        stem.truncate(stem.len() - 4);
    }
    let normalized: String = stem.nfkc().collect::<String>().to_lowercase();
    normalized
        .chars()
        .filter(|character| character.is_alphanumeric())
        .collect()
}

fn normalize_relative(relative: &Path) -> String {
    let directory = relative
        .parent()
        .map(|path| path.to_string_lossy().replace('/', "\\"))
        .unwrap_or_default();
    let directory = directory.trim_matches('\\');
    let directory: String = directory
        .nfkc()
        .collect::<String>()
        .to_lowercase()
        .replace(' ', "");
    format!("{}\\{}", directory, normalize_stem(&file_name(relative)))
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

fn audio_duration_ms(path: &Path) -> Option<f64> {
    let decoder = rodio::Decoder::try_from(std::fs::File::open(path).ok()?).ok()?;
    decoder
        .total_duration()
        .map(|duration| duration.as_secs_f64() * 1000.0)
}

/// Match subtitles in the same order as the old player: appended extension,
/// replaced extension, organized-layout canonical names, normalized relative
/// path, and finally an unambiguous positional order when timing fits.
fn assign_subtitles(
    folder: &Path,
    audio: &[PathBuf],
    candidates: &[PathBuf],
    organized: bool,
) -> Vec<Option<PathBuf>> {
    let mut candidates = candidates.to_vec();
    candidates.sort_by(|a, b| {
        natural_cmp(
            &path_key(a.strip_prefix(folder).unwrap_or(a)),
            &path_key(b.strip_prefix(folder).unwrap_or(b)),
        )
    });
    let by_path: HashMap<String, PathBuf> = candidates
        .iter()
        .map(|path| (path_key(path), path.clone()))
        .collect();
    let mut chosen: Vec<Option<PathBuf>> = vec![None; audio.len()];
    let mut used: HashSet<String> = HashSet::new();

    for (index, track) in audio.iter().enumerate() {
        let mut found = None;
        for extension in subtitles::EXTENSIONS {
            let appended = PathBuf::from(format!("{}{}", track.to_string_lossy(), extension));
            let key = path_key(&appended);
            if !used.contains(&key) {
                if let Some(candidate) = by_path.get(&key) {
                    found = Some((key, candidate.clone()));
                    break;
                }
            }
        }
        if found.is_none() {
            for extension in subtitles::EXTENSIONS {
                let replaced = track.with_extension(extension.trim_start_matches('.'));
                let key = path_key(&replaced);
                if !used.contains(&key) {
                    if let Some(candidate) = by_path.get(&key) {
                        found = Some((key, candidate.clone()));
                        break;
                    }
                }
            }
        }
        if let Some((key, candidate)) = found {
            used.insert(key);
            chosen[index] = Some(candidate);
        }
    }

    if organized {
        let mut groups: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for candidate in candidates
            .iter()
            .filter(|candidate| !used.contains(&path_key(candidate)))
        {
            groups
                .entry(normalize_stem(&file_name(candidate)))
                .or_default()
                .push(candidate.clone());
        }
        for (index, track) in audio.iter().enumerate() {
            if chosen[index].is_some() {
                continue;
            }
            if let Some(list) = groups.get(&normalize_stem(&file_name(track))) {
                if list.len() == 1 {
                    chosen[index] = Some(list[0].clone());
                    used.insert(path_key(&list[0]));
                }
            }
        }
    }

    let mut groups: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for candidate in candidates
        .iter()
        .filter(|candidate| !used.contains(&path_key(candidate)))
    {
        let relative = candidate.strip_prefix(folder).unwrap_or(candidate);
        groups
            .entry(normalize_relative(relative))
            .or_default()
            .push(candidate.clone());
    }
    for (index, track) in audio.iter().enumerate() {
        if chosen[index].is_some() {
            continue;
        }
        let relative = track.strip_prefix(folder).unwrap_or(track);
        if let Some(list) = groups.get(&normalize_relative(relative)) {
            if list.len() == 1 && !used.contains(&path_key(&list[0])) {
                chosen[index] = Some(list[0].clone());
                used.insert(path_key(&list[0]));
            }
        }
    }

    let open: Vec<usize> = (0..audio.len())
        .filter(|index| chosen[*index].is_none())
        .collect();
    let remains: Vec<&PathBuf> = candidates
        .iter()
        .filter(|candidate| !used.contains(&path_key(candidate)))
        .collect();
    if !open.is_empty() && open.len() == remains.len() {
        let fits = open.iter().zip(remains.iter()).all(|(index, subtitle)| {
            let Ok(cues) = subtitles::load(subtitle) else {
                return false;
            };
            if cues.is_empty() {
                return false;
            }
            let Some(total) = audio_duration_ms(&audio[*index]) else {
                return false;
            };
            cues.iter()
                .all(|cue| cue.open_ended || cue.end <= total + 1500.0)
        });
        if fits {
            for (index, subtitle) in open.iter().zip(remains) {
                chosen[*index] = Some(subtitle.clone());
            }
        }
    }
    chosen
}

fn cached_binding(cache: &Path, wanted: &str) -> Option<PathBuf> {
    let wanted = wanted.to_ascii_lowercase();
    std::fs::read_dir(cache)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            if !path.is_file() {
                return false;
            }
            let name = file_name(path).to_ascii_lowercase();
            let Some((stem, extension)) = name.rsplit_once('.') else {
                return false;
            };
            // The extension is part of the parser choice (LRC is not SRT), and
            // an interrupted `<hash>.<pid>.tmp` copy must never be mistaken for
            // the completed content-addressed subtitle.
            stem == wanted
                && subtitles::EXTENSIONS
                    .iter()
                    .any(|allowed| extension == allowed.trim_start_matches('.'))
        })
}

fn build_work(
    root: &Path,
    folder: &Path,
    prefs: &Persisted,
    binding_cache: &Path,
    root_itself: bool,
    organized: bool,
) -> Option<WorkView> {
    let (audio, mut images, found_subtitles) = collect(folder, organized);
    if audio.is_empty() {
        return None;
    }
    let id = work_id(root, folder);
    let first_audio_dir = audio[0].parent().unwrap_or(folder);
    images.sort_by(|a, b| {
        art_rank(a, first_audio_dir)
            .cmp(&art_rank(b, first_audio_dir))
            .then_with(|| natural_cmp(&file_name(a), &file_name(b)))
    });
    let directory = normalized(folder);
    let artworks: Vec<String> = images.iter().map(|v| normalized(v)).collect();
    let selected_art = prefs
        .artworks
        .get(&id)
        .and_then(|relative| {
            let candidate = if Path::new(relative).is_absolute() {
                PathBuf::from(relative)
            } else {
                folder.join(relative)
            };
            let candidate = normalized(&candidate);
            artworks
                .iter()
                .find(|p| normalized(Path::new(p)).eq_ignore_ascii_case(&candidate))
                .cloned()
        })
        .or_else(|| artworks.first().cloned());
    let selected_art = selected_art.or_else(|| {
        let wanted = prefs.legacy_artworks.get(&id)?;
        images
            .iter()
            .find(|candidate| &artwork_key(&id, folder, candidate) == wanted)
            .map(|path| normalized(path))
    });
    let mut tracks = Vec::new();
    let mut legacy_subtitle_hashes: Option<HashMap<String, PathBuf>> = None;
    let automatic = assign_subtitles(folder, &audio, &found_subtitles, organized);
    for (index, path) in audio.iter().enumerate() {
        let tid = track_id(&id, folder, path);
        let bound = prefs
            .bindings
            .get(&tid)
            .or_else(|| prefs.legacy_bindings.get(&tid))
            .and_then(|wanted| {
                cached_binding(binding_cache, wanted).or_else(|| {
                    let hashes = legacy_subtitle_hashes.get_or_insert_with(|| {
                        found_subtitles
                            .iter()
                            .filter_map(|candidate| {
                                file_sha(candidate).map(|hash| (hash, candidate.clone()))
                            })
                            .collect()
                    });
                    hashes.get(wanted).cloned()
                })
            });
        let picked = bound.or_else(|| automatic[index].clone());
        let preferred_name = prefs
            .bindings
            .get(&tid)
            .and_then(|_| prefs.binding_names.get(&tid).cloned());
        let (subtitle_name, subtitle_status, subtitle_error, cues) = match picked {
            Some(sub) => {
                let name = preferred_name.unwrap_or_else(|| file_name(&sub));
                match subtitles::load(&sub) {
                    Ok(cues) if cues.is_empty() => (Some(name), "empty".to_string(), None, cues),
                    Ok(cues) => (Some(name), "loaded".to_string(), None, cues),
                    Err(reason) => (Some(name), "error".to_string(), Some(reason), Vec::new()),
                }
            }
            None => (None, "none".to_string(), None, Vec::new()),
        };
        tracks.push(TrackView {
            id: tid.clone(),
            title: title_of(path),
            audio_path: normalized(path),
            subtitle_name,
            subtitle_status,
            subtitle_error,
            cues,
            offset_ms: *prefs.offsets.get(&tid).unwrap_or(&0.0),
            played: prefs.played.contains(&tid),
        });
    }
    let title = if root_itself {
        title_of(folder)
    } else {
        file_name(folder)
    };
    Some(WorkView {
        id,
        title,
        directory,
        tracks,
        artworks,
        selected_art,
    })
}

pub const NO_AUDIO_MESSAGE: &str = "这里还没有可播放的音频";

pub fn scan(root: &Path, prefs: &Persisted, binding_cache: &Path) -> Result<LibraryView, String> {
    if !root.is_dir() {
        return Err("这个文件夹现在不可用".into());
    }
    let root = std::fs::canonicalize(root).map_err(|e| e.to_string())?;
    let root_text = normalized(&root);
    let mut works = Vec::new();
    let marked = has_layout_marker(&root);
    let direct_audio = std::fs::read_dir(&root)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .any(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false) && is_audio(&e.path()));
    if marked || direct_audio {
        if let Some(work) = build_work(&root, &root, prefs, binding_cache, true, marked) {
            works.push(work);
        }
    }
    // Root tracks and child albums can coexist, exactly as in the old
    // Catalog.Discover. In an organized root the three reserved role folders
    // belong to the root work and are not offered as separate works.
    let mut children: Vec<PathBuf> = std::fs::read_dir(&root)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_type()
                .map(|t| t.is_dir() && !t.is_symlink())
                .unwrap_or(false)
                && std::fs::symlink_metadata(e.path())
                    .map(|metadata| crate::classical::is_plain_dir(&metadata))
                    .unwrap_or(false)
                && e.file_name().to_string_lossy() != crate::download::INCOMING_DIR
                && e.file_name().to_string_lossy() != crate::classical::STAGING_DIR
        })
        .map(|e| e.path())
        .filter(|child| {
            let name = file_name(child);
            !(marked && matches!(name.as_str(), "音频" | "封面" | "字幕"))
        })
        .collect();
    children.sort_by(|a, b| natural_cmp(&file_name(a), &file_name(b)));
    for child in children {
        let organized = has_layout_marker(&child);
        if let Some(work) = build_work(&root, &child, prefs, binding_cache, false, organized) {
            works.push(work);
        }
    }
    if works.is_empty() && !direct_audio {
        if let Some(work) = build_work(&root, &root, prefs, binding_cache, true, false) {
            works.push(work);
        }
    }
    works.sort_by(|a, b| natural_cmp(&a.title, &b.title));
    if works.len() == 1 && !direct_audio {
        // The old app labels a single-child collection with the chosen
        // folder's name. This only changes the display title, never its ID.
        works[0].title = file_name(&root);
    }
    // A downloaded Open Scores album carries its own human title. Paths and
    // stable work IDs remain attached to the folder, just like any other work.
    for work in &mut works {
        if let Some(title) = crate::classical::installed_display_title(Path::new(&work.directory)) {
            work.title = title;
        }
    }
    if works.is_empty() {
        return Err(NO_AUDIO_MESSAGE.into());
    }
    Ok(LibraryView {
        root: root_text,
        works,
    })
}

pub fn artwork_relative(work: &WorkView, art: &Path) -> Option<String> {
    let root = Path::new(&work.directory);
    art.strip_prefix(root)
        .ok()
        .map(|p| p.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_unc_paths_keep_both_leading_slashes() {
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\server\share\music\a.mp3")),
            r"\\server\share\music\a.mp3"
        );
        assert_eq!(
            display_path(Path::new(r"\\?\E:\music\a.mp3")),
            r"E:\music\a.mp3"
        );
    }

    #[test]
    fn loose_root_tracks_and_child_albums_both_survive_and_marked_layout_is_respected() {
        let base = std::env::temp_dir().join(format!("muran-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let cache = base.join("cache");
        let loose = base.join("loose");
        std::fs::create_dir_all(loose.join("Album")).unwrap();
        std::fs::write(loose.join("Loose.mp3"), b"fixture").unwrap();
        std::fs::write(loose.join("Album").join("Track.mp3"), b"fixture").unwrap();
        let found = scan(&loose, &Persisted::default(), &cache).unwrap();
        assert_eq!(found.works.len(), 2);
        // As in the old Catalog.Discover, an unorganized root scans its
        // subtree as one work and also offers the child album separately.
        assert!(found
            .works
            .iter()
            .any(|w| w.tracks.len() == 2 && w.title == "loose"));
        assert!(found
            .works
            .iter()
            .any(|w| w.tracks.len() == 1 && w.title == "Album"));

        let organized = base.join("organized");
        std::fs::create_dir_all(organized.join("音频")).unwrap();
        std::fs::create_dir_all(organized.join("封面")).unwrap();
        std::fs::create_dir_all(organized.join("Album")).unwrap();
        std::fs::write(
            organized.join(".illustration-player-layout"),
            "illustration-player-layout=1\n",
        )
        .unwrap();
        std::fs::write(organized.join("Root.mp3"), b"fixture").unwrap();
        std::fs::write(organized.join("音频").join("Role.mp3"), b"fixture").unwrap();
        std::fs::write(organized.join("封面").join("cover.png"), b"fixture").unwrap();
        std::fs::write(organized.join("Album").join("Child.mp3"), b"fixture").unwrap();
        let found = scan(&organized, &Persisted::default(), &cache).unwrap();
        assert_eq!(found.works.len(), 2);
        let root = found.works.iter().find(|w| w.title == "organized").unwrap();
        assert_eq!(root.tracks.len(), 2);
        assert_eq!(root.artworks.len(), 1);
        assert!(found
            .works
            .iter()
            .any(|w| w.title == "Album" && w.tracks.len() == 1));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn legacy_work_and_track_keys_match_the_old_application() {
        // Independently calculated with the old Media.cs Digest algorithm and
        // the fixture folder names. These keys protect imported played/offset state.
        let root = Path::new(r"E:\muran-fixture");
        let folder = root.join("01 雾中来信");
        let work = work_id(root, &folder);
        assert_eq!(
            work,
            "3bbc2be2e22fd14a6dea99e6bdc1258693b2b216e1f26a4b89c02fa17323ec06"
        );
        let track = track_id(&work, &folder, &folder.join("Moonlit Wires.mp3"));
        assert_eq!(
            work_id(root, root),
            "87aa4151d34d86e0a84a09c22a71112e27c10ca9025d87aebb369ac38d2a36c3"
        );
        assert_eq!(
            track,
            "b1e0d4b48f2b347cfba7783fa9818a1e540ca9aa21aee287ab95776abe2eeafb"
        );
        // Artwork identities keep the relative role (including its folder),
        // uppercased, under the lowercase work key.
        assert_eq!(
            artwork_key(&work, &folder, &folder.join("封面.JPG")),
            "136ca04a1d51ab682052fff2f43ff6026e38f2cb621382ce0e5e476e548c9d17"
        );
        assert_eq!(
            artwork_key(&work, &folder, &folder.join("Art").join("Cover.PNG")),
            "9957c439b985262f71b13c6cdf61e82a02126deee45c9ae408e9cb3ad390edfa"
        );
    }

    #[test]
    fn fallback_subtitle_names_keep_the_old_unicode_normalization() {
        assert_eq!(normalize_stem("０１　Song.MP3.vtt"), "01song");
        assert_eq!(normalize_stem("Moonlit-Wires.mp3.srt"), "moonlitwires");
        assert_eq!(
            normalize_relative(Path::new("Audio\\０１ Song.mp3")),
            "audio\\01song"
        );
        assert_eq!(
            normalize_relative(Path::new("Subtitle\\０１　song.srt")),
            "subtitle\\01song"
        );
    }

    #[test]
    fn cached_subtitle_ignores_interrupted_copies_and_keeps_the_format() {
        let cache = std::env::temp_dir().join(format!(
            "muran-cache-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&cache).unwrap();
        let hash = "abcdef0123456789";
        std::fs::write(cache.join(format!("{hash}.42.tmp")), "partial").unwrap();
        assert!(cached_binding(&cache, hash).is_none());
        std::fs::write(cache.join(format!("{hash}.lrc")), "lyrics").unwrap();
        assert_eq!(
            cached_binding(&cache, &hash.to_ascii_uppercase()).unwrap(),
            cache.join(format!("{hash}.lrc"))
        );
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn uncommitted_receive_files_are_never_discovered_as_playable_works() {
        let base = std::env::temp_dir().join(format!(
            "muran-incoming-scan-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let cache = base.join("cache");
        let root = base.join("library");
        let staged = root
            .join(crate::download::INCOMING_DIR)
            .join("receive-task")
            .join("work/音频/标准音质");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(staged.join("01 暂存.wav"), b"uncommitted").unwrap();
        // Empty/ordinary fallback roots recurse below the library itself.
        assert!(
            scan(&root, &Persisted::default(), &cache).is_err(),
            "a raw file in receive staging is not a playable work"
        );
        // A root with directly playable audio also takes the recursive path.
        std::fs::write(root.join("01 正式.mp3"), b"fixture").unwrap();
        let found = scan(&root, &Persisted::default(), &cache).unwrap();
        let tracks: Vec<_> = found.works.iter().flat_map(|work| &work.tracks).collect();
        assert_eq!(tracks.len(), 1);
        assert!(
            tracks
                .iter()
                .all(|track| !track.audio_path.contains(crate::download::INCOMING_DIR)),
            "neither work/ nor ready/ staging may leak into the library"
        );
        let _ = std::fs::remove_dir_all(base);
    }
}
