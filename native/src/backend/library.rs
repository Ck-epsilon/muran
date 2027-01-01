use crate::model::{LibraryView, TrackView, WorkView};
use crate::prefs::Persisted;
use crate::subtitles;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;
use walkdir::WalkDir;

const AUDIO: &[&str] = subtitles::AUDIO_EXTENSIONS;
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

fn relative_to(root: &Path, folder: &Path) -> String {
    let root = normalized(root);
    let folder = normalized(folder);
    if folder.eq_ignore_ascii_case(&root) {
        ".".to_string()
    } else {
        folder
            .strip_prefix(&(root.clone() + "\\"))
            .map(|v| v.to_string())
            .unwrap_or_else(|| folder.clone())
    }
}

pub fn work_id(root: &Path, folder: &Path) -> String {
    let relative = relative_to(root, folder);
    sha(&format!(
        "illustration-work-v1\n{}",
        relative.to_uppercase()
    ))
}

/// Identity for a work in a set whose legacy folded ids collided. The exact
/// relative path is already unique on disk (a case-insensitive filesystem
/// cannot hold "Straße" and "STRASSE" in one parent), so hashing the original
/// spelling distinguishes every real entry. Uncollided works keep their
/// legacy ids and imported preferences.
fn distinguishable_work_id(root: &Path, folder: &Path) -> String {
    sha(&format!(
        "illustration-work-v2\n{}",
        relative_to(root, folder)
    ))
}

pub(crate) fn track_id(work_key: &str, work_dir: &Path, track: &Path) -> String {
    let full = normalized(track);
    let dir = normalized(work_dir);
    let prefix = dir.trim_end_matches('\\').to_string() + "\\";
    let relative = full.strip_prefix(&prefix).unwrap_or(&full).to_uppercase();
    sha(&format!(
        "illustration-track-v1\n{}\n{}",
        work_key, relative
    ))
}

fn distinguishable_track_id(work_key: &str, work_dir: &Path, track: &Path) -> String {
    let full = normalized(track);
    let dir = normalized(work_dir);
    let prefix = dir.trim_end_matches('\\').to_string() + "\\";
    let relative = full.strip_prefix(&prefix).unwrap_or(&full);
    sha(&format!(
        "illustration-track-v2\n{}\n{}",
        work_key, relative
    ))
}

pub(crate) fn artwork_key(work_key: &str, work_dir: &Path, artwork: &Path) -> String {
    let base = normalized(work_dir);
    let full = normalized(artwork);
    let prefix = base.trim_end_matches('\\').to_string() + "\\";
    let role = full
        .strip_prefix(&prefix)
        .map(|relative| relative.to_uppercase())
        .unwrap_or_else(|| format!("cover-cache\\{}", file_name(artwork).to_uppercase()));
    sha(&format!("illustration-art-v1\n{work_key}\n{role}"))
}

fn distinguishable_artwork_key(work_key: &str, work_dir: &Path, artwork: &Path) -> String {
    let base = normalized(work_dir);
    let full = normalized(artwork);
    let prefix = base.trim_end_matches('\\').to_string() + "\\";
    let fallback = format!("cover-cache\\{}", file_name(artwork));
    let role = full.strip_prefix(&prefix).unwrap_or(&fallback);
    sha(&format!("illustration-art-v2\n{work_key}\n{role}"))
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

pub(crate) fn normalized(path: &Path) -> String {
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

/// Hidden, app-owned title metadata written when a received work is published.
/// The folder itself keeps its stable `RJ…` identity; this file only restores
/// the human title after the inbox card no longer exists.
pub(crate) const WORK_TITLE_FILE: &str = ".muran-work.json";
const WORK_TITLE_FORMAT: &str = "muran-work-title-v1";
const WORK_TITLE_MAX_BYTES: u64 = 64 * 1024;
const WORK_TITLE_MAX_CHARS: usize = 300;

#[derive(serde::Serialize, serde::Deserialize)]
struct WorkTitleFile {
    format: String,
    title: String,
}

/// Keep a single line of printable text. Titles arrive from a remote work
/// page and are treated as untrusted: control characters and runs of
/// whitespace are folded, and the length is bounded.
pub(crate) fn clean_work_title(title: &str) -> String {
    let mut cleaned = String::new();
    let mut pending_space = false;
    for ch in title.chars() {
        if ch.is_control() || ch.is_whitespace() {
            pending_space = !cleaned.is_empty();
            continue;
        }
        if pending_space {
            cleaned.push(' ');
            pending_space = false;
        }
        if cleaned.chars().count() >= WORK_TITLE_MAX_CHARS {
            break;
        }
        cleaned.push(ch);
    }
    cleaned
}

/// Exact on-disk size of the title record for `title`, excluding the file
/// system's own metadata. Zero means no record is written for an empty title.
pub(crate) fn title_metadata_bytes(title: &str) -> u64 {
    let title = clean_work_title(title);
    if title.is_empty() {
        return 0;
    }
    serde_json::to_vec(&WorkTitleFile {
        format: WORK_TITLE_FORMAT.into(),
        title,
    })
    .map(|body| body.len() as u64 + 1)
    .unwrap_or(0)
}

pub(crate) fn write_work_title(folder: &Path, title: &str) -> Result<(), String> {
    let title = clean_work_title(title);
    if title.is_empty() {
        return Ok(());
    }
    let body = serde_json::to_vec(&WorkTitleFile {
        format: WORK_TITLE_FORMAT.into(),
        title,
    })
    .map_err(|error| format!("没能写入作品标题（{error}）"))?;
    let path = folder.join(WORK_TITLE_FILE);
    let mut file =
        std::fs::File::create(&path).map_err(|error| format!("没能写入作品标题（{error}）"))?;
    file.write_all(&body)
        .and_then(|()| file.write_all(b"\n"))
        .and_then(|()| file.sync_all())
        .map_err(|error| format!("没能写入作品标题（{error}）"))
}

/// Read the persisted title for one work folder. Anything missing, oversized,
/// malformed, or of another format yields `None`, so older collections and
/// hand-written folders fall back to their folder name exactly as before.
pub fn stored_work_title(folder: &Path) -> Option<String> {
    let path = folder.join(WORK_TITLE_FILE);
    if std::fs::metadata(&path).ok()?.len() > WORK_TITLE_MAX_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let parsed: WorkTitleFile = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    if parsed.format != WORK_TITLE_FORMAT {
        return None;
    }
    let title = clean_work_title(&parsed.title);
    (!title.is_empty()).then_some(title)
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
    let path = Path::new(filename);
    let stem = title_of(path);
    let stem = if subtitles::is_subtitle(path) {
        strip_embedded_audio_extension(&stem)
    } else {
        &stem
    };
    let normalized: String = stem.nfkc().collect::<String>().to_lowercase();
    normalized
        .chars()
        .filter(|character| character.is_alphanumeric())
        .collect()
}

fn strip_embedded_audio_extension(stem: &str) -> &str {
    let Some((before, extension)) = stem.rsplit_once('.') else {
        return stem;
    };
    if subtitles::is_audio_extension(extension) {
        return before;
    }
    if subtitles::is_language_tag(extension) {
        if let Some((before_audio, audio_extension)) = before.rsplit_once('.') {
            if subtitles::is_audio_extension(audio_extension) {
                return before_audio;
            }
        }
    }
    stem
}

/// The audio format explicitly named by a subtitle such as
/// `01 alpha.mp3.zh.vtt`. Plain organized names such as `01-alpha.srt` have no
/// such owner and stay eligible for a uniquely named track.
fn embedded_audio_extension(filename: &str) -> Option<&'static str> {
    let path = Path::new(filename);
    if !subtitles::is_subtitle(path) {
        return None;
    }
    let stem = title_of(path);
    let (_, last) = stem.rsplit_once('.')?;
    if let Some(format) = canonical_audio_format(last) {
        return Some(format);
    }
    if !subtitles::is_language_tag(last) {
        return None;
    }
    let (before_language, _) = stem.rsplit_once('.')?;
    let (_, audio) = before_language.rsplit_once('.')?;
    canonical_audio_format(audio)
}

/// Ogg Vorbis/Opus files use both extensions for the same container. Other
/// audio extensions keep their distinct identities.
fn canonical_audio_format(extension: &str) -> Option<&'static str> {
    if extension.eq_ignore_ascii_case("oga") {
        return Some("ogg");
    }
    subtitles::AUDIO_EXTENSIONS
        .iter()
        .copied()
        .find(|known| !known.eq_ignore_ascii_case("oga") && known.eq_ignore_ascii_case(extension))
}

/// Normalized names drop separators, extensions and language tags. That must
/// not erase the stronger ownership fact written into `alpha.mp3.zh.vtt`: it
/// explicitly belongs to the MP3 track, never to a WAV track that happens to
/// normalize to the same bare stem.
fn subtitle_format_fits_track(candidate: &Path, track: &Path) -> bool {
    let filename = file_name(candidate);
    let Some(owner) = embedded_audio_extension(&filename) else {
        return true;
    };
    track
        .extension()
        .and_then(|extension| extension.to_str())
        .and_then(canonical_audio_format)
        == Some(owner)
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

/// Match subtitles in the same order as the old player: appended extension,
/// replaced extension, organized-layout canonical names, then normalized
/// relative path. An equal number of unnamed tracks and subtitles is not
/// pairing evidence: those ambiguous tracks stay unbound for manual choice.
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
                    if !subtitle_format_fits_track(candidate, track) {
                        continue;
                    }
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
                        if !subtitle_format_fits_track(candidate, track) {
                            continue;
                        }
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
        for (index, track) in audio.iter().enumerate() {
            if chosen[index].is_some() {
                continue;
            }
            let key = normalize_stem(&file_name(track));
            if key.is_empty() {
                continue;
            }
            let available: Vec<&PathBuf> = candidates
                .iter()
                .filter(|candidate| {
                    !used.contains(&path_key(candidate))
                        && normalize_stem(&file_name(candidate)) == key
                        && subtitle_format_fits_track(candidate, track)
                })
                .collect();
            if let [candidate] = available.as_slice() {
                let competing_tracks = audio
                    .iter()
                    .enumerate()
                    .filter(|(other, other_track)| {
                        chosen[*other].is_none()
                            && normalize_stem(&file_name(other_track)) == key
                            && subtitle_format_fits_track(candidate, other_track)
                    })
                    .count();
                if competing_tracks != 1 {
                    continue;
                }
                chosen[index] = Some((*candidate).clone());
                used.insert(path_key(candidate));
            }
        }
    }

    for (index, track) in audio.iter().enumerate() {
        if chosen[index].is_some() {
            continue;
        }
        let key = normalize_relative(track.strip_prefix(folder).unwrap_or(track));
        if key.is_empty() {
            continue;
        }
        let available: Vec<&PathBuf> = candidates
            .iter()
            .filter(|candidate| {
                !used.contains(&path_key(candidate))
                    && normalize_relative(candidate.strip_prefix(folder).unwrap_or(candidate))
                        == key
                    && subtitle_format_fits_track(candidate, track)
            })
            .collect();
        if let [candidate] = available.as_slice() {
            let competing_tracks = audio
                .iter()
                .enumerate()
                .filter(|(other, other_track)| {
                    chosen[*other].is_none()
                        && normalize_relative(
                            other_track.strip_prefix(folder).unwrap_or(other_track),
                        ) == key
                        && subtitle_format_fits_track(candidate, other_track)
                })
                .count();
            if competing_tracks != 1 {
                continue;
            }
            chosen[index] = Some((*candidate).clone());
            used.insert(path_key(candidate));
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkIdentity {
    Legacy,
    Distinguishable,
}

fn build_work(
    root: &Path,
    folder: &Path,
    prefs: &Persisted,
    binding_cache: &Path,
    root_itself: bool,
    organized: bool,
    identity: WorkIdentity,
) -> Option<WorkView> {
    let (audio, mut images, found_subtitles) = collect(folder, organized);
    if audio.is_empty() {
        return None;
    }
    let id = match identity {
        WorkIdentity::Legacy => work_id(root, folder),
        WorkIdentity::Distinguishable => distinguishable_work_id(root, folder),
    };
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
        // Only an actually present legacy artwork can satisfy the old #art
        // fingerprint. Checking it before the automatic first-image choice is
        // what makes that import effective when the work has any images.
        .or_else(|| {
            let wanted = prefs.legacy_artworks.get(&id)?;
            images
                .iter()
                .find(|candidate| {
                    let key = match identity {
                        WorkIdentity::Legacy => artwork_key(&id, folder, candidate),
                        WorkIdentity::Distinguishable => {
                            distinguishable_artwork_key(&id, folder, candidate)
                        }
                    };
                    &key == wanted
                })
                .map(|path| normalized(path))
        })
        .or_else(|| artworks.first().cloned());
    let mut tracks = Vec::new();
    let mut legacy_subtitle_hashes: Option<HashMap<String, PathBuf>> = None;
    let automatic = assign_subtitles(folder, &audio, &found_subtitles, organized);
    for (index, path) in audio.iter().enumerate() {
        let tid = match identity {
            WorkIdentity::Legacy => track_id(&id, folder, path),
            WorkIdentity::Distinguishable => distinguishable_track_id(&id, folder, path),
        };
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
    let mut origins = Vec::new();
    let marked = has_layout_marker(&root);
    let direct_audio = std::fs::read_dir(&root)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .any(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false) && is_audio(&e.path()));
    if marked || direct_audio {
        if let Some(work) = build_work(
            &root,
            &root,
            prefs,
            binding_cache,
            true,
            marked,
            WorkIdentity::Legacy,
        ) {
            works.push(work);
            origins.push((true, marked));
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
        if let Some(work) = build_work(
            &root,
            &child,
            prefs,
            binding_cache,
            false,
            organized,
            WorkIdentity::Legacy,
        ) {
            works.push(work);
            origins.push((false, organized));
        }
    }
    if works.is_empty() && !direct_audio {
        if let Some(work) = build_work(
            &root,
            &root,
            prefs,
            binding_cache,
            true,
            false,
            WorkIdentity::Legacy,
        ) {
            works.push(work);
            origins.push((true, false));
        }
    }
    // The old identity folds case. Two real works such as "Straße" and
    // "STRASSE" then shared an id, and every selection or restore lookup used
    // the first match. Rebuild only a work whose id (or one of its track ids)
    // actually collides with the exact-spelling identity; every other work
    // keeps the legacy id that imported preferences already use. The
    // ambiguous legacy keys are left untouched in prefs, never assigned to
    // the first of the colliding works.
    let mut work_counts: HashMap<&str, usize> = HashMap::new();
    let mut track_counts: HashMap<&str, usize> = HashMap::new();
    for work in &works {
        *work_counts.entry(work.id.as_str()).or_default() += 1;
        for track in &work.tracks {
            *track_counts.entry(track.id.as_str()).or_default() += 1;
        }
    }
    let rekey: HashSet<usize> = works
        .iter()
        .enumerate()
        .filter(|(_, work)| {
            work_counts.get(work.id.as_str()).copied().unwrap_or(0) > 1
                || work
                    .tracks
                    .iter()
                    .any(|track| track_counts.get(track.id.as_str()).copied().unwrap_or(0) > 1)
                // Once a folded-id collision has been recovered, keep the
                // distinguishable id even if the other work/track is later
                // removed. Falling back to the legacy id would reactivate its
                // untouched historical maps over the newer v2 choices.
                || prefs
                    .collision_migration
                    .handled_work_ids
                    .contains(work.id.as_str())
        })
        .map(|(index, _)| index)
        .collect();
    for index in rekey {
        let (root_itself, organized) = origins[index];
        let folder = PathBuf::from(&works[index].directory);
        if let Some(rebuilt) = build_work(
            &root,
            &folder,
            prefs,
            binding_cache,
            root_itself,
            organized,
            WorkIdentity::Distinguishable,
        ) {
            works[index] = rebuilt;
        }
    }
    works.sort_by(|a, b| natural_cmp(&a.title, &b.title));
    if works.len() == 1 && !direct_audio {
        // The old app labels a single-child collection with the chosen
        // folder's name. This only changes the display title, never its ID.
        works[0].title = file_name(&root);
    }
    // Received works publish their human title beside the stable RJ folder.
    // Older works have no such file and keep the names above.
    for work in &mut works {
        if let Some(title) = stored_work_title(Path::new(&work.directory)) {
            work.title = title;
        }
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
    fn received_work_titles_are_restored_and_old_folders_keep_their_names() {
        let base = std::env::temp_dir().join(format!(
            "muran-work-title-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let cache = base.join("cache");
        let root = base.join("library");
        for (folder, title) in [
            ("RJ01717220", Some(" 雾中来信\t第一夜 ")),
            ("RJ01717221", Some("另一份作品")),
            ("RJ01717222", None),
        ] {
            let directory = root.join(folder);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join("01.mp3"), b"fixture").unwrap();
            if let Some(title) = title {
                write_work_title(&directory, title).unwrap();
            }
        }
        let found = scan(&root, &Persisted::default(), &cache).unwrap();
        let titles: Vec<&str> = found.works.iter().map(|work| work.title.as_str()).collect();
        assert!(titles.contains(&"雾中来信 第一夜"), "{titles:?}");
        assert!(titles.contains(&"另一份作品"), "{titles:?}");
        // A work published before the metadata existed still uses its folder.
        assert!(
            found
                .works
                .iter()
                .any(|work| work.title == "RJ01717222" && work.tracks.len() == 1),
            "{titles:?}"
        );

        // Even a single downloaded work used to lose its title to the chosen
        // listening folder's name; the stored title wins over that fallback.
        let single = base.join("single");
        let only = single.join("RJ01717223");
        std::fs::create_dir_all(&only).unwrap();
        std::fs::write(only.join("01.mp3"), b"fixture").unwrap();
        write_work_title(&only, "只有这一部作品").unwrap();
        let found = scan(&single, &Persisted::default(), &cache).unwrap();
        assert_eq!(found.works.len(), 1);
        assert_eq!(found.works[0].title, "只有这一部作品");

        // Malformed or foreign metadata is ignored instead of hiding a work.
        let broken = base.join("broken");
        let bad = broken.join("手写专辑");
        let sibling = broken.join("另一部作品");
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::write(sibling.join("01.mp3"), b"fixture").unwrap();
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("01.mp3"), b"fixture").unwrap();
        std::fs::write(
            bad.join(WORK_TITLE_FILE),
            "{\"format\":\"another-format\",\"title\":\"不该显示\"}",
        )
        .unwrap();
        let found = scan(&broken, &Persisted::default(), &cache).unwrap();
        assert_eq!(found.works.len(), 2);
        assert!(found.works.iter().any(|work| work.title == "手写专辑"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn work_title_metadata_is_bounded_and_strips_control_characters() {
        let base = std::env::temp_dir().join(format!(
            "muran-work-title-bounds-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        assert!(write_work_title(&base, " \n\t ").is_ok());
        assert_eq!(stored_work_title(&base), None);
        let long = format!("\u{7}甲\n乙{}", "长".repeat(400));
        write_work_title(&base, &long).unwrap();
        let stored = stored_work_title(&base).unwrap();
        assert!(stored.starts_with("甲 乙"));
        assert_eq!(stored.chars().count(), 300);
        // Oversized metadata is rejected rather than read wholly into memory.
        std::fs::write(
            base.join(WORK_TITLE_FILE),
            "x".repeat(WORK_TITLE_MAX_BYTES as usize + 1),
        )
        .unwrap();
        assert_eq!(stored_work_title(&base), None);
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
    fn case_folded_legacy_ids_are_rekeyed_for_both_real_directories() {
        let base = std::env::temp_dir().join(format!(
            "muran-unicode-ids-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let lower = base.join("root").join("Straße");
        let upper = base.join("root").join("STRASSE");
        std::fs::create_dir_all(&lower).unwrap();
        std::fs::create_dir_all(&upper).unwrap();
        std::fs::write(lower.join("01.mp3"), b"lower fixture").unwrap();
        std::fs::write(upper.join("01.mp3"), b"upper fixture").unwrap();
        let root = base.join("root");
        let cache = base.join("cache");

        // Confirm the fixture really triggers the old folded identity.
        let shared_work = work_id(&root, &lower);
        assert_eq!(shared_work, work_id(&root, &upper));
        assert_eq!(
            track_id(&shared_work, &lower, &lower.join("01.mp3")),
            track_id(&shared_work, &upper, &upper.join("01.mp3"))
        );

        let found = scan(&root, &Persisted::default(), &cache).unwrap();
        assert_eq!(found.works.len(), 2);
        assert_ne!(found.works[0].id, found.works[1].id);
        assert_ne!(found.works[0].tracks[0].id, found.works[1].tracks[0].id);
        for work in &found.works {
            assert_ne!(
                work.id, shared_work,
                "the ambiguous legacy id is not reused"
            );
            assert_eq!(
                work.id,
                distinguishable_work_id(&root, Path::new(&work.directory))
            );
        }
        let _ = std::fs::remove_dir_all(base);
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

    #[test]
    fn equal_unnamed_track_and_subtitle_counts_are_not_paired_by_timing() {
        fn short_wav(path: &Path) {
            let sample_rate = 8_000u32;
            let samples = sample_rate;
            let data_bytes = samples * 2;
            let mut wav = Vec::with_capacity(44 + data_bytes as usize);
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
            wav.extend_from_slice(b"WAVEfmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());
            wav.extend_from_slice(&sample_rate.to_le_bytes());
            wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
            wav.extend_from_slice(&2u16.to_le_bytes());
            wav.extend_from_slice(&16u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&data_bytes.to_le_bytes());
            wav.resize(44 + data_bytes as usize, 0);
            std::fs::write(path, wav).unwrap();
        }

        let base = std::env::temp_dir().join(format!(
            "muran-pair-order-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let audio = vec![base.join("01 first.wav"), base.join("02 second.wav")];
        for path in &audio {
            short_wav(path);
        }
        let candidates = vec![base.join("aaa.vtt"), base.join("bbb.vtt")];
        for path in &candidates {
            std::fs::write(path, "1\n00:00:00,000 --> 00:00:00,100\nunnamed sentence\n").unwrap();
        }
        let chosen = assign_subtitles(&base, &audio, &candidates, false);
        assert!(
            chosen.iter().all(Option::is_none),
            "equal counts that happen to fit must stay unbound: {chosen:?}"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn wav_and_language_tagged_captions_bind_only_when_the_normalized_owner_is_unique() {
        let folder = PathBuf::from(r"C:\muran-fixture\captions");
        let wav = folder.join("音频").join("01 alpha.wav");
        let tagged = folder.join("字幕").join("01 alpha.wav.zh-CN.srt");
        assert_eq!(normalize_stem("01 alpha.wav.srt"), "01alpha");
        assert_eq!(normalize_stem("01 alpha.wav"), "01alpha");
        assert_eq!(normalize_stem("01 alpha.wav.zh-CN.srt"), "01alpha");
        assert_eq!(normalize_stem("01 alpha.mp3.zh-Hans.vtt"), "01alpha");
        assert_eq!(normalize_stem("01 alpha.mp3.part1.vtt"), "01alphamp3part1");
        assert_eq!(
            normalize_stem("01 alpha.mp3.commentary.vtt"),
            "01alphamp3commentary"
        );
        assert_eq!(
            assign_subtitles(&folder, &[wav], &[tagged.clone()], true),
            vec![Some(tagged)]
        );

        let ambiguous_folder = PathBuf::from(r"C:\muran-fixture\ambiguous");
        let tracks = vec![
            ambiguous_folder.join("音频").join("01 alpha.flac"),
            ambiguous_folder.join("音频").join("01_alpha.wav"),
        ];
        let one_caption = ambiguous_folder.join("字幕").join("01-alpha.srt");
        let chosen = assign_subtitles(&ambiguous_folder, &tracks, &[one_caption], true);
        assert!(
            chosen.iter().all(Option::is_none),
            "one subtitle for two normalized owners must not be given to either: {chosen:?}"
        );

        let relative_tracks = vec![
            ambiguous_folder.join("sub").join("01 alpha.mp3"),
            ambiguous_folder.join("sub").join("01_alpha.wav"),
        ];
        let relative_caption = ambiguous_folder.join("sub").join("01-alpha.vtt");
        let chosen = assign_subtitles(
            &ambiguous_folder,
            &relative_tracks,
            &[relative_caption],
            false,
        );
        assert!(
            chosen.iter().all(Option::is_none),
            "relative normalized ambiguity must be guarded too: {chosen:?}"
        );
    }

    #[test]
    fn explicit_subtitle_audio_format_never_binds_to_a_different_track_format() {
        let folder = PathBuf::from(r"C:\muran-fixture\format-owner");
        let mp3 = folder.join("01 alpha.mp3");
        let wav = folder.join("01 alpha.wav");
        let mp3_plain = folder.join("01 alpha.mp3.srt");
        let mp3_chinese = folder.join("01 alpha.mp3.zh.vtt");
        let chosen = assign_subtitles(
            &folder,
            &[mp3.clone(), wav.clone()],
            &[mp3_plain.clone(), mp3_chinese.clone()],
            false,
        );
        assert_eq!(
            chosen,
            vec![Some(mp3_plain), None],
            "the already-used MP3 default may not leave its Chinese-only caption for the WAV track"
        );

        let mistaken_single = folder.join("01 alpha.flac.srt");
        assert_eq!(
            assign_subtitles(&folder, &[mp3.clone()], &[mistaken_single], false),
            vec![None],
            "a caption explicitly naming FLAC is not a normalized-name match for an MP3 track"
        );

        let organized = folder.join("organized");
        let organized_mp3 = organized.join("音频").join("01 alpha.mp3");
        let organized_wav = organized.join("音频").join("02 beta.wav");
        let mp3_caption = organized.join("字幕").join("01-alpha.mp3.zh.vtt");
        let wav_caption = organized.join("字幕").join("02 beta.wav.zh-CN.srt");
        assert_eq!(
            assign_subtitles(
                &organized,
                &[organized_mp3.clone(), organized_wav.clone()],
                &[mp3_caption.clone(), wav_caption.clone()],
                true,
            ),
            vec![Some(mp3_caption), Some(wav_caption)],
            "organized matching still accepts captions whose explicit format agrees"
        );
        let wrong_organized = organized.join("字幕").join("01-alpha.flac.srt");
        assert_eq!(
            assign_subtitles(&organized, &[organized_mp3], &[wrong_organized], true),
            vec![None]
        );

        let generic_caption = organized.join("字幕").join("02-beta.srt");
        assert_eq!(
            assign_subtitles(
                &organized,
                &[organized_wav],
                &[generic_caption.clone()],
                true,
            ),
            vec![Some(generic_caption)],
            "a generic organized subtitle with no explicit audio extension stays eligible"
        );
    }

    #[test]
    fn organized_audio_owner_disambiguates_same_stem_tracks_before_counting_competition() {
        let folder = PathBuf::from(r"C:\muran-fixture\organized-owner-disambiguation");
        let mp3 = folder.join("音频").join("01 alpha.mp3");
        let wav = folder.join("音频").join("01 alpha.wav");
        let mp3_chinese = folder.join("字幕").join("01-alpha.mp3.zh.vtt");
        let wav_chinese = folder.join("字幕").join("01 alpha.wav.zh.vtt");
        assert_eq!(
            normalize_stem(&file_name(&mp3)),
            normalize_stem(&file_name(&wav))
        );
        assert_eq!(
            normalize_stem(&file_name(&mp3_chinese)),
            normalize_stem(&file_name(&mp3))
        );

        assert_eq!(
            assign_subtitles(
                &folder,
                &[mp3.clone(), wav.clone()],
                &[mp3_chinese.clone()],
                true,
            ),
            vec![Some(mp3_chinese.clone()), None],
            "the MP3 owner is unique even though an unowned same-stem WAV track exists"
        );
        assert_eq!(
            assign_subtitles(
                &folder,
                &[wav.clone(), mp3.clone()],
                &[mp3_chinese.clone()],
                true
            ),
            vec![None, Some(mp3_chinese.clone())],
            "the result may not depend on which format happens to be visited first"
        );
        assert_eq!(
            assign_subtitles(
                &folder,
                &[mp3.clone(), wav.clone()],
                &[mp3_chinese.clone(), wav_chinese.clone()],
                true,
            ),
            vec![Some(mp3_chinese), Some(wav_chinese)],
            "each explicit owner selects its own track when both are present"
        );
    }

    #[test]
    fn direct_and_replaced_binding_respect_the_explicit_audio_owner() {
        let folder = PathBuf::from(r"C:\muran-fixture\direct-format-owner");
        let wav_named_like_mp3 = folder.join("01 alpha.mp3.wav");
        let mp3 = folder.join("01 alpha.mp3");
        let mp3_caption = folder.join("01 alpha.mp3.srt");

        assert_eq!(
            assign_subtitles(
                &folder,
                &[wav_named_like_mp3.clone()],
                &[mp3_caption.clone()],
                false,
            ),
            vec![None],
            "replacing the final extension may not bind an MP3-owned caption to a WAV track"
        );
        assert_eq!(
            assign_subtitles(
                &folder,
                &[wav_named_like_mp3, mp3],
                &[mp3_caption.clone()],
                false,
            ),
            vec![None, Some(mp3_caption)],
            "the mismatched WAV track must not steal the caption before the MP3 track sees it"
        );
    }

    #[test]
    fn organized_ogg_and_oga_extensions_share_one_audio_identity() {
        let folder = PathBuf::from(r"C:\muran-fixture\ogg-container");
        let oga = folder.join("音频").join("01 alpha.oga");
        let mp3 = folder.join("音频").join("01 alpha.mp3");
        let ogg_caption = folder.join("字幕").join("01-alpha.ogg.zh.vtt");
        let oga_caption = folder.join("字幕").join("01 alpha.oga.zh.vtt");

        assert_eq!(
            assign_subtitles(
                &folder,
                &[oga.clone(), mp3.clone()],
                &[ogg_caption.clone()],
                true
            ),
            vec![Some(ogg_caption), None],
            "an .ogg caption belongs to the unique .oga track of the same container"
        );
        assert_eq!(
            assign_subtitles(&folder, &[oga.clone(), mp3], &[oga_caption.clone()], true),
            vec![Some(oga_caption), None],
            "an .oga caption also identifies the .oga track"
        );
        let wrong = folder.join("字幕").join("01-alpha.flac.zh.vtt");
        assert_eq!(
            assign_subtitles(&folder, &[oga], &[wrong], true),
            vec![None],
            "the Ogg alias must not make unrelated audio formats compatible"
        );
    }
}
