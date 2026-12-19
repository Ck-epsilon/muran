use crate::model::Cue;
use encoding_rs::GB18030;
use std::fs;
use std::path::Path;

pub const EXTENSIONS: &[&str] = &[".vtt", ".srt", ".ass", ".ssa", ".sbv", ".lrc"];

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
    let text = decode(&bytes).replace("\r\n", "\n").replace('\r', "\n");
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut cues = match ext.as_str() {
        "ass" | "ssa" => timed(&text, true),
        "lrc" => lrc(&text),
        "sbv" => sbv(&text),
        _ => timed(&text, false),
    };
    cues.retain(|cue| cue.start.is_finite() && cue.end.is_finite());
    Ok(cues)
}

pub fn active_cue(cues: &[Cue], position_ms: f64, offset_ms: f64) -> Option<Cue> {
    let at = position_ms - offset_ms;
    cues.iter()
        .find(|cue| at >= cue.start && (at < cue.end || cue.open_ended))
        .cloned()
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
}
