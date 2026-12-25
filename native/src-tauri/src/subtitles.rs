use crate::model::Cue;
use encoding_rs::GB18030;
use std::fs;
use std::path::Path;

pub const EXTENSIONS: &[&str] = &[".vtt", ".srt", ".ass", ".ssa", ".sbv", ".lrc"];
pub const AUDIO_EXTENSIONS: &[&str] = &["mp3", "flac", "wav", "ogg", "oga", "m4a", "aac"];

pub fn is_audio_extension(extension: &str) -> bool {
    AUDIO_EXTENSIONS
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(extension))
}

/// Accept only a bounded, language-shaped qualifier (for example `zh`,
/// `zh-CN`, `zh-Hans-CN`, or `es-419`). Arbitrary words such as `commentary`,
/// `final`, or `part1` must remain ordinary filename text, not a language tag.
pub fn is_language_tag(tag: &str) -> bool {
    let mut parts = tag.split(['-', '_']);
    let Some(language) = parts.next() else {
        return false;
    };
    if !(2..=3).contains(&language.len())
        || !language.bytes().all(|byte| byte.is_ascii_alphabetic())
    {
        return false;
    }
    let mut count = 1;
    for part in parts {
        count += 1;
        if count > 3
            || !(2..=8).contains(&part.len())
            || !part.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            return false;
        }
    }
    true
}

fn is_subtitle_extension(extension: &str) -> bool {
    EXTENSIONS.iter().any(|candidate| {
        candidate
            .strip_prefix('.')
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(extension))
    })
}

/// Whether `subtitle` is the full audio filename followed by a subtitle
/// extension, optionally separated by one bounded language tag. The caller
/// keeps the older plain-name matches ahead of these tagged candidates.
pub fn appended_subtitle_matches(audio_file: &str, subtitle_file: &str) -> bool {
    let audio = audio_file.to_lowercase();
    let subtitle = subtitle_file.to_lowercase();
    let Some(suffix) = subtitle.strip_prefix(&audio) else {
        return false;
    };
    let Some(suffix) = suffix.strip_prefix('.') else {
        return false;
    };
    if is_subtitle_extension(suffix) {
        return true;
    }
    suffix
        .rsplit_once('.')
        .is_some_and(|(tag, extension)| is_language_tag(tag) && is_subtitle_extension(extension))
}

pub fn is_subtitle(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    EXTENSIONS.iter().any(|ext| name.ends_with(ext))
}

fn decode(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => {
            let (text, _, _) = GB18030.decode(bytes);
            text.into_owned()
        }
    }
}

fn clock_ms(text: &str, ass: bool) -> Option<f64> {
    let text = text.trim().replace(',', ".");
    let parts: Vec<&str> = if ass {
        text.split(':').collect()
    } else {
        text.split(':').collect()
    };
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let (hours, minutes, seconds) = if parts.len() == 3 {
        (
            parts[0].parse::<f64>().ok()?,
            parts[1].parse::<f64>().ok()?,
            parts[2].replace(',', ".").parse::<f64>().ok()?,
        )
    } else {
        (
            0.0,
            parts[0].parse::<f64>().ok()?,
            parts[1].replace(',', ".").parse::<f64>().ok()?,
        )
    };
    if !hours.is_finite()
        || !minutes.is_finite()
        || !seconds.is_finite()
        || hours < 0.0
        || minutes < 0.0
        || seconds < 0.0
    {
        return None;
    }
    Some((hours * 3600.0 + minutes * 60.0 + seconds) * 1000.0)
}

fn clean_lines(raw: &[&str], ass: bool) -> Vec<String> {
    raw.iter()
        .map(|line| {
            let mut text = line.trim().replace('\u{200b}', "");
            if ass {
                let mut out = String::new();
                let mut rest = text.as_str();
                while let Some(open) = rest.find("{\\") {
                    out.push_str(&rest[..open]);
                    let after = &rest[open + 2..];
                    if let Some(close) = after.find('}') {
                        rest = &after[close + 1..];
                    } else {
                        // Only a complete {\...} override is markup. Keep a
                        // literal unmatched brace and the text around it.
                        out.push_str(&rest[open..]);
                        rest = "";
                        break;
                    }
                }
                out.push_str(rest);
                text = out.replace("\\N", "\n").replace("\\n", "\n");
            } else {
                let mut out = String::new();
                let mut rest = text.as_str();
                while let Some(open) = rest.find('<') {
                    out.push_str(&rest[..open]);
                    let after = &rest[open + 1..];
                    if let Some(close) = after.find('>') {
                        let inside = &after[..close];
                        let mut tag = inside.chars();
                        // HTML/subtitle formatting starts with a tag name or
                        // a closing slash immediately after '<'. This keeps
                        // prose such as "1 < 2 and 3 > 2" intact.
                        let named = matches!(tag.next(), Some(ch) if ch.is_ascii_alphabetic())
                            || inside.strip_prefix('/').is_some_and(|rest| {
                                rest.chars()
                                    .next()
                                    .is_some_and(|ch| ch.is_ascii_alphabetic())
                            });
                        if close > 0 && named {
                            rest = &after[close + 1..];
                            continue;
                        }
                    }
                    // A bare less-than sign (for example "1 < 2") is prose,
                    // not the start of a formatting tag. Only remove a pair.
                    out.push('<');
                    rest = after;
                }
                out.push_str(rest);
                text = out
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&nbsp;", " ")
                    .replace("&amp;", "&");
            }
            text.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|line| !line.is_empty())
        .flat_map(|line| line.split('\n').map(str::to_string).collect::<Vec<_>>())
        .collect()
}

fn timed(text: &str, ass: bool) -> Vec<Cue> {
    let mut cues = Vec::new();
    let markers: Vec<&str> = if ass { vec!["[Events]"] } else { vec![] };
    let lines: Vec<&str> = text.lines().collect();
    let mut in_events = ass && markers.is_empty();
    for (index, raw) in lines.iter().enumerate() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if ass {
            if line.eq_ignore_ascii_case("[Events]") {
                in_events = true;
                continue;
            }
            if line.starts_with('[') {
                in_events = false;
                continue;
            }
            if !in_events || !line.to_ascii_lowercase().starts_with("dialogue:") {
                continue;
            }
            let Some(rest) = line.split_once(':').map(|(_, v)| v) else {
                continue;
            };
            let fields: Vec<&str> = rest.splitn(10, ',').collect();
            if fields.len() < 10 {
                continue;
            }
            let (Some(start), Some(mut end)) =
                (clock_ms(fields[1], true), clock_ms(fields[2], true))
            else {
                continue;
            };
            if end <= start {
                end = start + 1.0;
            }
            let content = clean_lines(&[fields[9]], true);
            if !content.is_empty() {
                cues.push(Cue {
                    start,
                    end,
                    lines: content,
                    open_ended: false,
                });
            }
            continue;
        }
        if let Some((before, after)) = line.split_once("-->") {
            let Some(start) = clock_ms(before.trim(), false) else {
                continue;
            };
            let end_text = after.trim().split_whitespace().next().unwrap_or("");
            let Some(end) = clock_ms(end_text, false) else {
                continue;
            };
            let mut body: Vec<&str> = Vec::new();
            for next in lines.iter().skip(index + 1) {
                if next.trim().is_empty() || next.contains("-->") {
                    break;
                }
                if next.trim_start().starts_with(|c: char| c.is_ascii_digit())
                    && next.trim().chars().all(|c| c.is_ascii_digit())
                {
                    // A numeric subtitle index starts the following cue.
                    let after_index = lines
                        .iter()
                        .skip(
                            lines
                                .iter()
                                .position(|v| std::ptr::eq(v, next))
                                .unwrap_or(index + 1)
                                + 1,
                        )
                        .find(|v| !v.trim().is_empty());
                    if after_index.map(|v| v.contains("-->")).unwrap_or(false) {
                        break;
                    }
                }
                body.push(next);
            }
            let content = clean_lines(&body, false);
            if !content.is_empty() {
                cues.push(Cue {
                    start,
                    end: end.max(start + 1.0),
                    lines: content,
                    open_ended: false,
                });
            }
        }
    }
    cues.sort_by(|a, b| {
        a.start
            .partial_cmp(&b.start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    cues
}

fn lrc(text: &str) -> Vec<Cue> {
    fn stamp(inner: &str) -> Option<f64> {
        let (minutes, seconds) = inner.split_once(':')?;
        if minutes.is_empty()
            || minutes.len() > 3
            || !minutes.bytes().all(|b| b.is_ascii_digit())
            || seconds.is_empty()
        {
            return None;
        }
        let (whole, fraction) = match seconds.find(['.', ':']) {
            Some(at) => (&seconds[..at], Some(&seconds[at + 1..])),
            None => (seconds, None),
        };
        if whole.is_empty() || whole.len() > 2 || !whole.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let fraction_ms = match fraction {
            None => 0,
            Some(digits)
                if !digits.is_empty()
                    && digits.len() <= 3
                    && digits.bytes().all(|b| b.is_ascii_digit()) =>
            {
                let value = digits.parse::<u32>().ok()?;
                value * 10u32.pow(3 - digits.len() as u32)
            }
            Some(_) => return None,
        };
        let minutes = minutes.parse::<u32>().ok()?;
        let seconds = whole.parse::<u32>().ok()?;
        Some(((minutes * 60 + seconds) * 1000 + fraction_ms) as f64)
    }

    let mut raw: Vec<(f64, String)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let mut stamps = Vec::new();
        let mut words = String::new();
        let mut rest = line;
        while let Some(open) = rest.find('[') {
            words.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            if let Some(close) = after.find(']') {
                if let Some(start) = stamp(&after[..close]) {
                    stamps.push(start);
                    rest = &after[close + 1..];
                    continue;
                }
            }
            words.push('[');
            rest = after;
        }
        words.push_str(rest);
        // Enhanced LRC adds inline stamps such as <00:12.34> inside a line.
        let mut plain = String::new();
        let mut rest = words.as_str();
        while let Some(open) = rest.find('<') {
            plain.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            if let Some(close) = after.find('>') {
                if stamp(&after[..close]).is_some() {
                    rest = &after[close + 1..];
                    continue;
                }
            }
            plain.push('<');
            rest = after;
        }
        plain.push_str(rest);
        let words = plain.trim();
        if stamps.is_empty() || words.is_empty() {
            continue;
        }
        for stamp in stamps {
            raw.push((stamp, words.to_string()));
        }
    }
    raw.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut cues = Vec::new();
    let mut index = 0;
    while index < raw.len() {
        let start = raw[index].0;
        let mut lines = Vec::new();
        while index < raw.len() && raw[index].0 == start {
            if !lines.contains(&raw[index].1) {
                lines.push(raw[index].1.clone());
            }
            index += 1;
        }
        cues.push(Cue {
            start,
            end: 24.0 * 3600.0 * 1000.0,
            lines,
            open_ended: true,
        });
    }
    // A line stays visible until the next lyric, including the final line.
    // Several texts sharing a timestamp (for example original and translation)
    // are one cue, not zero-length cues that can never be active.
    for index in 0..cues.len().saturating_sub(1) {
        cues[index].end = cues[index + 1].start;
        cues[index].open_ended = false;
    }
    cues
}

fn sbv(text: &str) -> Vec<Cue> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut cues = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if let Some((start_s, end_s)) = lines[i].split_once(',') {
            if let (Some(start), Some(end)) = (clock_ms(start_s, false), clock_ms(end_s, false)) {
                let mut body = Vec::new();
                i += 1;
                while i < lines.len() && !lines[i].is_empty() {
                    body.push(lines[i]);
                    i += 1;
                }
                let content = clean_lines(&body, false);
                if !content.is_empty() {
                    cues.push(Cue {
                        start,
                        end: end.max(start + 1.0),
                        lines: content,
                        open_ended: false,
                    });
                }
            }
        }
        i += 1;
    }
    cues
}

pub fn load(path: &Path) -> Result<Vec<Cue>, String> {
    let describe = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound => "找不到这份字幕文件。".to_string(),
        std::io::ErrorKind::PermissionDenied => {
            "没有权限读取这份字幕，请检查文件权限。".to_string()
        }
        _ => format!("无法读取这份字幕：{error}"),
    };
    let metadata = fs::metadata(path).map_err(&describe)?;
    if metadata.len() > 8 * 1024 * 1024 {
        return Err("这份字幕超过 8 MB，没有读取。".into());
    }
    let bytes = fs::read(path).map_err(describe)?;
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let parse = |text: &str| {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut cues = match ext.as_str() {
            "ass" | "ssa" => timed(&text, true),
            "lrc" => lrc(&text),
            "sbv" => sbv(&text),
            _ => timed(&text, false),
        };
        cues.retain(|cue| cue.start.is_finite() && cue.end.is_finite());
        cues
    };
    let text = decode(&bytes);
    let cues = parse(&text);
    if !cues.is_empty() || has_unicode_bom(&bytes) {
        return Ok(cues);
    }
    // A BOM is not required by UTF-16. Bytes with the characteristic NUL
    // parity can otherwise look like UTF-8 with embedded NULs and parse to
    // an empty list. Only accept such a probe if the same format parser
    // produces real cues; ordinary empty or malformed files stay empty.
    for probe in bomless_utf16_probes(&bytes).into_iter().flatten() {
        let probed = parse(&probe);
        if !probed.is_empty() {
            return Ok(probed);
        }
    }
    Ok(cues)
}

fn has_unicode_bom(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xEF, 0xBB, 0xBF])
        || bytes.starts_with(&[0xFF, 0xFE])
        || bytes.starts_with(&[0xFE, 0xFF])
}

fn bomless_utf16_probes(bytes: &[u8]) -> [Option<String>; 2] {
    if bytes.len() < 4 || bytes.len() % 2 != 0 || has_unicode_bom(bytes) {
        return [None, None];
    }
    // NUL parity cannot distinguish ASCII UTF-16 from CJK UTF-16: U+4E00 is
    // encoded as 00 4E by little-endian, so many code units having a zero
    // low byte is normal, not binary rubbish. Probe both byte orders and
    // let the real subtitle parser decide. A wrong order places NULs inside
    // the ASCII timecode and cannot produce a cue. `from_utf16` also rejects
    // unpaired surrogates instead of accepting a lossy replacement string.
    let little: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let big: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .collect();
    [
        String::from_utf16(&little).ok(),
        String::from_utf16(&big).ok(),
    ]
}

pub fn active_cues(cues: &[Cue], position_ms: f64, offset_ms: f64) -> Vec<Cue> {
    let at = position_ms - offset_ms;
    cues.iter()
        .filter(|cue| at >= cue.start && (at < cue.end || cue.open_ended))
        .cloned()
        .collect()
}

pub fn active_cue(cues: &[Cue], position_ms: f64, offset_ms: f64) -> Option<Cue> {
    active_cues(cues, position_ms, offset_ms).into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_keeps_translations_together_and_last_line_until_the_end() {
        let parsed = lrc(
            "[ti:Test]\n[00:01.50][00:10.500]Chorus\n[00:01.500]First line\n[00:01.50]Translation\n[00:10.50]<00:10.50>Second <00:11.00>line\n[00:10.500]Second translation\n",
        );
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].start, 1500.0);
        assert_eq!(parsed[0].end, 10_500.0);
        assert_eq!(parsed[0].lines, vec!["Chorus", "First line", "Translation"]);
        assert!(!parsed[0].open_ended);
        assert_eq!(
            parsed[1].lines,
            vec!["Chorus", "Second line", "Second translation"]
        );
        assert!(parsed[1].open_ended);
        assert_eq!(
            active_cue(&parsed, 2_000.0, 0.0).unwrap().lines[1],
            "First line"
        );
        assert_eq!(active_cue(&parsed, 30_000.0, 0.0).unwrap().lines.len(), 3);
        assert!(active_cue(&parsed, 500.0, 0.0).is_none());
    }

    #[test]
    fn lrc_fraction_width_is_decimal_not_fixed_milliseconds() {
        let parsed = lrc("[00:01.5]half\n[00:02.05]five hundredths\n[00:03.005]five ms\n");
        assert_eq!(parsed[0].start, 1500.0);
        assert_eq!(parsed[1].start, 2050.0);
        assert_eq!(parsed[2].start, 3005.0);
    }

    #[test]
    fn prose_angle_brackets_and_braces_survive_markup_cleanup() {
        assert_eq!(
            clean_lines(&["1 < 2 and 3 > 2"], false),
            vec!["1 < 2 and 3 > 2"]
        );
        assert_eq!(
            clean_lines(&["<i>soft</i> &amp; <b>warm</b>"], false),
            vec!["soft & warm"]
        );
        assert_eq!(clean_lines(&["<unfinished"], false), vec!["<unfinished"]);
        assert_eq!(
            clean_lines(&["{\\an8}sit {quietly}"], true),
            vec!["sit {quietly}"]
        );
        assert_eq!(
            clean_lines(&["{\\an8}first\\Nsecond"], true),
            vec!["first", "second"]
        );
    }

    #[test]
    fn language_qualifiers_are_bounded_and_plain_appended_names_still_match() {
        for tag in [
            "zh",
            "en",
            "zh-CN",
            "zh-Hans",
            "zh-Hans-CN",
            "pt-BR",
            "es-419",
        ] {
            assert!(is_language_tag(tag), "valid language tag rejected: {tag}");
        }
        for tag in [
            "commentary",
            "final",
            "part1",
            "extra",
            "zh-",
            "-CN",
            "zh--CN",
            "zh-Hans-CN-extra",
        ] {
            assert!(
                !is_language_tag(tag),
                "ordinary text treated as language: {tag}"
            );
        }
        for subtitle in [
            "01 a.mp3.vtt",
            "01 a.mp3.zh.vtt",
            "01 a.mp3.zh-Hans-CN.vtt",
            "01 a.mp3.es-419.srt",
        ] {
            assert!(appended_subtitle_matches("01 a.mp3", subtitle));
        }
        for subtitle in [
            "01 a.mp3.commentary.vtt",
            "01 a.mp3.final.vtt",
            "01 a.mp3.part1.vtt",
            "01 b.mp3.zh.vtt",
            "01 a.mp3.zh.txt",
            "01 a.mp3",
        ] {
            assert!(!appended_subtitle_matches("01 a.mp3", subtitle));
        }
    }

    #[test]
    fn active_cues_keeps_every_overlapping_sentence_in_declaration_order() {
        let cues = vec![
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
        let active = active_cues(&cues, 1_500.0, 0.0);
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].lines, vec!["first"]);
        assert_eq!(active[1].lines, vec!["second", "translation"]);
        assert_eq!(
            active_cue(&cues, 1_500.0, 0.0).unwrap().lines,
            vec!["first"]
        );
        assert_eq!(active_cues(&cues, 2_000.0, 0.0).len(), 1);
        assert!(active_cues(&cues, 500.0, 1_000.0).is_empty());
    }

    #[test]
    fn bomless_utf16_subtitles_load_only_when_the_format_parser_finds_cues() {
        let base = std::env::temp_dir().join(format!(
            "muran-bomless-utf16-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let source = "1\n00:00:00,000 --> 00:00:01,000\nfirst line\n\n2\n00:00:01,500 --> 00:00:02,500\nsecond line\n";
        let path = base.join("bomless.srt");
        let mut little = Vec::new();
        for unit in source.encode_utf16() {
            little.extend_from_slice(&unit.to_le_bytes());
        }
        assert!(!little.starts_with(&[0xFF, 0xFE]));
        std::fs::write(&path, little).unwrap();
        let cues = load(&path).unwrap();
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].lines, vec!["first line"]);
        assert_eq!(cues[1].start, 1_500.0);

        let mut big = Vec::new();
        for unit in source.encode_utf16() {
            big.extend_from_slice(&unit.to_be_bytes());
        }
        let big_path = base.join("bomless-big.srt");
        std::fs::write(&big_path, big).unwrap();
        assert_eq!(load(&big_path).unwrap()[1].lines, vec!["second line"]);

        // U+4E00 and several other common Chinese characters have a zero low
        // byte in little-endian UTF-16. They are ordinary caption text, not a
        // reason for a NUL-ratio heuristic to reject the file.
        let chinese = "1\r\n00:00:00,000 --> 00:00:01,000\r\n一步一步，一次一次，一天一天，一心一意，一生一世。\r\n\r\n";
        for (name, little_endian) in [("bomless-cn-le.srt", true), ("bomless-cn-be.srt", false)] {
            let encoded: Vec<u8> = if little_endian {
                chinese.encode_utf16().flat_map(u16::to_le_bytes).collect()
            } else {
                chinese.encode_utf16().flat_map(u16::to_be_bytes).collect()
            };
            let chinese_path = base.join(name);
            std::fs::write(&chinese_path, encoded).unwrap();
            let cues = load(&chinese_path).unwrap();
            assert_eq!(cues.len(), 1, "{name}");
            assert_eq!(
                cues[0].lines,
                vec!["一步一步，一次一次，一天一天，一心一意，一生一世。"],
                "{name}"
            );
        }

        // Invalid UTF-16 code units are not silently replaced by U+FFFD.
        let invalid_path = base.join("bomless-unpaired.srt");
        std::fs::write(
            &invalid_path,
            [0x00, 0xD8, b'A', 0, b'\n', 0, b'B', 0, b'\n', 0],
        )
        .unwrap();
        assert_eq!(load(&invalid_path).unwrap().len(), 0);

        let empty_path = base.join("empty.srt");
        std::fs::write(&empty_path, "1\n00:00:00,000 --> 00:00:01,000\n\n").unwrap();
        assert_eq!(load(&empty_path).unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(base);
    }
}
