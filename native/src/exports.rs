//! Explicit, local-only journal exports. Nothing is written until the person
//! picks a destination in the native save dialog (or calls the tested writer).

use crate::backend::model::{Annotation, JournalDay, Snapshot};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_EXPORT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Markdown,
    Json,
}

pub enum ExportOutcome {
    Saved(PathBuf),
    Cancelled,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportTrack {
    #[serde(flatten)]
    heard: crate::backend::model::JournalTrack,
    artwork_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportDay {
    date: String,
    total_listened_ms: u64,
    tracks: Vec<ExportTrack>,
    notes: Vec<Annotation>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JournalFile {
    format: &'static str,
    version: u32,
    exported_at: String,
    note: &'static str,
    days: Vec<ExportDay>,
}

fn basename(path: Option<&str>) -> &str {
    path.map(|p| p.rsplit(['\\', '/']).next().unwrap_or(p))
        .unwrap_or("")
}

/// `days` is one-based here only internally; the public representation starts
/// at 1970-01-01 and is independent of the machine timezone on purpose.
fn utc_datetime(now: SystemTime) -> (i32, u32, u32, u32, u32, u32, u32) {
    let elapsed = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = elapsed.as_secs();
    let days = (seconds / 86_400) as i64;
    let daytime = seconds % 86_400;
    // Howard Hinnant's civil-from-days, with 1970-01-01 as day zero.
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
    let (hour, minute, second) = (daytime / 3600, (daytime % 3600) / 60, daytime % 60);
    (
        year as i32,
        month as u32,
        day as u32,
        hour as u32,
        minute as u32,
        second as u32,
        elapsed.subsec_millis(),
    )
}

fn exported_at(now: SystemTime) -> String {
    let (y, mo, d, h, mi, s, ms) = utc_datetime(now);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{ms:03}Z")
}

/// Convert a UTC instant with an explicit Windows time zone. Supplying the
/// zone (rather than reading the machine's current one) makes rollover and
/// daylight-saving transitions deterministic in tests. With `None`, Windows
/// supplies the zone currently configured by the person using the app.
#[cfg(windows)]
fn local_datetime_in_zone(
    now: SystemTime,
    zone: Option<&windows_sys::Win32::System::Time::TIME_ZONE_INFORMATION>,
) -> Option<windows_sys::Win32::Foundation::SYSTEMTIME> {
    use windows_sys::Win32::Foundation::SYSTEMTIME;

    let (year, month, day, hour, minute, second, milliseconds) = utc_datetime(now);
    if !(1601..=30827).contains(&year) {
        return None;
    }
    let elapsed = now.duration_since(UNIX_EPOCH).ok()?;
    let days = elapsed.as_secs() / 86_400;
    let utc = SYSTEMTIME {
        wYear: year as u16,
        wMonth: month as u16,
        // SYSTEMTIME uses Sunday = 0. 1970-01-01 was a Thursday.
        wDayOfWeek: ((days + 4) % 7) as u16,
        wDay: day as u16,
        wHour: hour as u16,
        wMinute: minute as u16,
        wSecond: second as u16,
        wMilliseconds: milliseconds as u16,
    };
    let mut local = SYSTEMTIME::default();
    let converted = unsafe {
        windows_sys::Win32::System::Time::SystemTimeToTzSpecificLocalTime(
            zone.map_or(std::ptr::null(), |zone| zone as *const _),
            &utc,
            &mut local,
        )
    };
    (converted != 0).then_some(local)
}

#[cfg(windows)]
fn format_local_datetime(time: &windows_sys::Win32::Foundation::SYSTEMTIME) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
    )
}

#[cfg(windows)]
fn display_time(now: SystemTime) -> String {
    if let Some(local) = local_datetime_in_zone(now, None) {
        return format_local_datetime(&local);
    }
    let (y, mo, d, h, mi, s, _) = utc_datetime(now);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC")
}

// The desktop product is Windows-only. Keep the module compilable elsewhere,
// but never label UTC as local time: the suffix makes the fallback explicit.
#[cfg(not(windows))]
fn display_time(now: SystemTime) -> String {
    let (y, mo, d, h, mi, s, _) = utc_datetime(now);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC")
}

fn export_days(journal: &[JournalDay], notes: &[Annotation]) -> Vec<ExportDay> {
    let mut sorted: Vec<&JournalDay> = journal.iter().collect();
    sorted.sort_by(|a, b| b.date.cmp(&a.date));
    sorted
        .into_iter()
        .map(|day| {
            let total_listened_ms = day
                .tracks
                .iter()
                .fold(0_u64, |sum, t| sum.saturating_add(t.listened_ms));
            let tracks = day
                .tracks
                .iter()
                .map(|heard| {
                    let mut shown = heard.clone();
                    shown.work_title = crate::pages::work_title_for_display(&shown.work_title);
                    let name = basename(heard.artwork.as_deref());
                    let artwork_name = if crate::pages::contains_internal_reference(name) {
                        String::new()
                    } else {
                        name.to_owned()
                    };
                    if shown
                        .artwork
                        .as_deref()
                        .is_some_and(crate::pages::contains_internal_reference)
                    {
                        shown.artwork = None;
                    }
                    ExportTrack {
                        artwork_name,
                        heard: shown,
                    }
                })
                .collect();
            let mut on_this_day: Vec<Annotation> = notes
                .iter()
                .filter(|note| note.day == day.date)
                .cloned()
                .collect();
            for note in &mut on_this_day {
                note.work_title = crate::pages::work_title_for_display(&note.work_title);
                if note
                    .artwork
                    .as_deref()
                    .is_some_and(crate::pages::contains_internal_reference)
                {
                    note.artwork = None;
                }
            }
            on_this_day.sort_by_key(|note| note.created_at_ms);
            ExportDay {
                date: day.date.clone(),
                total_listened_ms,
                tracks,
                notes: on_this_day,
            }
        })
        .collect()
}

pub fn journal_to_json(
    journal: &[JournalDay],
    notes: &[Annotation],
    now: SystemTime,
) -> Result<String, String> {
    let file = JournalFile {
        format: "muran-listening-journal",
        version: 1,
        exported_at: exported_at(now),
        note: "本机导出的聆听手账。artwork 是当时所听作品的本地插画路径。",
        days: export_days(journal, notes),
    };
    serde_json::to_string_pretty(&file).map_err(|error| format!("没法整理手账数据：{error}"))
}

pub fn format_listening(milliseconds: u64) -> String {
    if milliseconds < 1000 {
        return format!("{milliseconds} 毫秒");
    }
    let whole = (milliseconds as f64 / 1000.0).round() as u64;
    let (hours, minutes, seconds) = (whole / 3600, (whole % 3600) / 60, whole % 60);
    if hours > 0 {
        format!("{hours} 小时 {minutes} 分 {seconds} 秒")
    } else if minutes > 0 {
        format!("{minutes} 分 {seconds} 秒")
    } else {
        format!("{seconds} 秒")
    }
}

fn cell(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace("\r\n", " ")
        .replace('\n', " ")
        .trim()
        .to_owned()
}

fn quote(text: &str) -> String {
    text.split('\n')
        .map(|line| format!("> {}", line.strip_suffix('\r').unwrap_or(line)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn position(milliseconds: u64) -> String {
    let total = milliseconds / 1000;
    let (hours, minutes, seconds) = (total / 3600, (total % 3600) / 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn journal_to_markdown_generated_at(
    journal: &[JournalDay],
    notes: &[Annotation],
    generated_at: &str,
) -> String {
    let days = export_days(journal, notes);
    let mut lines = vec![
        "# 幕间 · 聆听手账".to_owned(),
        String::new(),
        format!("本机导出，生成于 {}。", generated_at),
        String::new(),
        "只记录真正播放的时长；停位是导出前最后一次记录的位置。删除或导出手账不会改动已听标记。"
            .to_owned(),
        String::new(),
    ];
    if days.is_empty() {
        lines.push("——还没有聆听记录——".to_owned());
        lines.push(String::new());
    }
    for day in &days {
        lines.push(format!("## {}", day.date));
        lines.push(String::new());
        lines.push(format!(
            "实际聆听 **{}**。",
            format_listening(day.total_listened_ms)
        ));
        lines.push(String::new());
        if !day.tracks.is_empty() {
            lines.push("| 作品 | 曲目 | 实际聆听 | 停位 | 插画 |".to_owned());
            lines.push("| --- | --- | ---: | ---: | --- |".to_owned());
            for track in &day.tracks {
                lines.push(format!(
                    "| {} | {} | {} | {} | {} |",
                    cell(&track.heard.work_title),
                    cell(&track.heard.track_title),
                    cell(&format_listening(track.heard.listened_ms)),
                    position(track.heard.position_ms.max(0.0) as u64),
                    cell(if track.artwork_name.is_empty() {
                        "—"
                    } else {
                        &track.artwork_name
                    }),
                ));
            }
            lines.push(String::new());
            if let Some(art) = day
                .tracks
                .iter()
                .find_map(|track| track.heard.artwork.as_deref())
            {
                lines.push(format!(
                    "当日插画：{}（`{}`）",
                    cell(basename(Some(art))),
                    art.replace('`', "'")
                ));
                lines.push(String::new());
            }
        }
        if day.notes.is_empty() {
            lines.push("这一天没有留下旁注。".to_owned());
            lines.push(String::new());
        } else {
            lines.push("### 这一天的旁注".to_owned());
            lines.push(String::new());
            for note in &day.notes {
                lines.push(format!(
                    "#### {} · {}",
                    position(note.position_ms.max(0.0) as u64),
                    cell(&note.track_title)
                ));
                lines.push(String::new());
                lines.push(format!("*{}*", cell(&note.work_title)));
                lines.push(String::new());
                if !note.line.is_empty() {
                    lines.push(quote(&note.line));
                    lines.push(String::new());
                }
                if !note.note.is_empty() {
                    lines.push(quote(&note.note));
                    lines.push(String::new());
                }
                if let Some(art) = note.artwork.as_deref() {
                    lines.push(format!("插画：{}", cell(basename(Some(art)))));
                    lines.push(String::new());
                }
            }
        }
    }
    format!("{}\n", lines.join("\n").trim_end())
}

pub fn journal_to_markdown(
    journal: &[JournalDay],
    notes: &[Annotation],
    now: SystemTime,
) -> String {
    journal_to_markdown_generated_at(journal, notes, &display_time(now))
}

fn checked(content: &str) -> Result<(), String> {
    if content.len() > MAX_EXPORT_BYTES {
        Err("手账内容超过 8 MB，本次没有导出".into())
    } else {
        Ok(())
    }
}

pub fn write_export(destination: &Path, content: &str) -> Result<(), String> {
    checked(content)?;
    let parent = destination
        .parent()
        .ok_or_else(|| "所选位置不是有效的保存路径。".to_owned())?;
    if !parent.is_dir() {
        return Err("所选位置的文件夹已经不在，本次没有写出文件。".into());
    }
    let temp = parent.join(format!(".muran-export-{}.tmp", std::process::id()));
    if let Err(error) = std::fs::write(&temp, content.as_bytes()) {
        // A quota/disk-full/interrupted write can fail after creating a
        // partial temp file. The chosen destination is untouched; clean up
        // the staging file before reporting the failure.
        let _ = std::fs::remove_file(&temp);
        return Err(format!("没能写入所选位置：{error}"));
    }
    // The native save dialog has already asked about replacing an existing
    // export. std::fs::rename replaces that file atomically on Windows; do not
    // delete the previous export first, or a failed rename would lose both.
    if let Err(error) = std::fs::rename(&temp, destination) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("没能写入所选位置：{error}"));
    }
    Ok(())
}

/// The only function the button calls. `rfd` owns the native Save dialog; a
/// cancelled dialog returns without touching any path.
pub fn export_journal(snapshot: &Snapshot, format: ExportFormat) -> Result<ExportOutcome, String> {
    let now = SystemTime::now();
    let (content, extension, filter, name) = match format {
        ExportFormat::Markdown => (
            journal_to_markdown(&snapshot.journal, &snapshot.notes, now),
            "md",
            "Markdown 文档",
            "幕间聆听手账.md",
        ),
        ExportFormat::Json => (
            journal_to_json(&snapshot.journal, &snapshot.notes, now)?,
            "json",
            "JSON 数据",
            "幕间聆听手账.json",
        ),
    };
    checked(&content)?;
    let chosen = rfd::FileDialog::new()
        .set_title("导出手账（只写入你选择的位置）")
        .add_filter(filter, &[extension])
        .set_file_name(name)
        .save_file();
    let Some(chosen) = chosen else {
        return Ok(ExportOutcome::Cancelled);
    };
    write_export(&chosen, &content)?;
    Ok(ExportOutcome::Saved(chosen))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::model::{Annotation, JournalDay, JournalTrack};
    use std::time::Duration;

    fn sample() -> (Vec<JournalDay>, Vec<Annotation>) {
        let journal = vec![
            JournalDay {
                date: "2026-12-20".into(),
                tracks: vec![JournalTrack {
                    work_id: "w".into(),
                    track_id: "a".into(),
                    work_title: "夜|航".into(),
                    track_title: "第一行\n第二行".into(),
                    artwork: Some(r"C:\art\cover one.png".into()),
                    listened_ms: 172_500,
                    position_ms: 2_000_999.0,
                }],
            },
            JournalDay {
                date: "2026-12-21".into(),
                tracks: vec![JournalTrack {
                    work_id: "w".into(),
                    track_id: "b".into(),
                    work_title: "作品".into(),
                    track_title: "长曲".into(),
                    artwork: None,
                    listened_ms: 59_501,
                    position_ms: 3_723_004.0,
                }],
            },
        ];
        let notes = vec![
            Annotation {
                id: "later".into(),
                work_id: "w".into(),
                track_id: "b".into(),
                position_ms: 3_661_000.0,
                work_title: "作品".into(),
                track_title: "长曲".into(),
                artwork: Some(r"C:\art\poster.png".into()),
                line: "原句".into(),
                note: "第一行\n第二行".into(),
                day: "2026-12-21".into(),
                created_at_ms: 20,
            },
            Annotation {
                id: "earlier".into(),
                work_id: "w".into(),
                track_id: "b".into(),
                position_ms: 61_000.0,
                work_title: "作品".into(),
                track_title: "长曲".into(),
                artwork: None,
                line: String::new(),
                note: "早些写的".into(),
                day: "2026-12-21".into(),
                created_at_ms: 10,
            },
            Annotation {
                id: "other-day".into(),
                work_id: "w".into(),
                track_id: "c".into(),
                day: "2025-01-01".into(),
                note: "不应塞进别的一天".into(),
                ..Default::default()
            },
        ];
        (journal, notes)
    }

    #[test]
    fn json_v1_keeps_both_kinds_of_listening_and_attaches_notes_by_day() {
        let (journal, notes) = sample();
        let now = UNIX_EPOCH + Duration::from_millis(1_735_000_000_123);
        let text = journal_to_json(&journal, &notes, now).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["format"], "muran-listening-journal");
        assert_eq!(value["version"], 1);
        assert_eq!(value["exportedAt"], "2024-12-24T00:26:40.123Z");
        assert_eq!(value["days"][0]["date"], "2026-12-21");
        assert_eq!(value["days"][0]["totalListenedMs"], 59_501);
        assert_eq!(
            value["days"][0]["tracks"][0]["artwork"],
            serde_json::Value::Null
        );
        assert_eq!(value["days"][0]["tracks"][0]["artworkName"], "");
        assert_eq!(
            value["days"][0]["notes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["earlier", "later"]
        );
        assert_eq!(value["days"][1]["date"], "2026-12-20");
        assert_eq!(value["days"][1]["totalListenedMs"], 172_500);
        assert_eq!(
            value["days"][1]["tracks"][0]["artworkName"],
            "cover one.png"
        );
        assert!(value["days"][1]["notes"].as_array().unwrap().is_empty());
        assert!(!text.contains("不应塞进别的一天"));
    }

    #[test]
    fn markdown_matches_legacy_sections_escaping_and_rounding() {
        let (journal, notes) = sample();
        // Rendering is separated from obtaining the local timestamp so every
        // other section stays deterministic on any machine time zone.
        let text = journal_to_markdown_generated_at(&journal, &notes, "2024-12-24 08:26:40");
        assert!(text.starts_with("# 幕间 · 聆听手账\n\n本机导出，生成于 2024-12-24 08:26:40。\n"));
        assert!(text.contains("## 2026-12-21\n\n实际聆听 **1 分 0 秒**。"));
        assert!(text.contains("| 作品 | 长曲 | 1 分 0 秒 | 1:02:03 | — |"));
        assert!(
            text.contains("#### 1:01 · 长曲\n\n*作品*\n\n> 早些写的\n\n#### 1:01:01 · 长曲"),
            "{text}"
        );
        assert!(text.contains("> 第一行\n> 第二行\n\n插画：poster.png"));
        assert!(text.contains("| 夜\\|航 | 第一行 第二行 | 2 分 53 秒 | 33:20 | cover one.png |"));
        assert!(text.contains("当日插画：cover one.png（`C:\\art\\cover one.png`）"));
        assert!(!text.contains("不应塞进别的一天"));
        assert!(text.ends_with("这一天没有留下旁注。\n"));
        assert_eq!(format_listening(999), "999 毫秒");
        assert_eq!(format_listening(59_500), "1 分 0 秒");
        assert_eq!(format_listening(3_661_000), "1 小时 1 分 1 秒");
        let empty = journal_to_markdown_generated_at(&[], &[], "2024-12-24 08:26:40");
        assert!(empty.contains("——还没有聆听记录——"));
    }

    #[test]
    fn selected_file_is_replaced_exactly_and_oversize_is_rejected_without_touching_it() {
        let dir =
            std::env::temp_dir().join(format!("muran-native-export-tests-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("journal-regression.md");
        write_export(&target, "旧的导出\n").unwrap();
        write_export(&target, "新的导出\n第二行\n").unwrap();
        assert_eq!(
            std::fs::read(&target).unwrap(),
            "新的导出\n第二行\n".as_bytes()
        );
        assert!(!dir
            .join(format!(".muran-export-{}.tmp", std::process::id()))
            .exists());
        let oversized = "x".repeat(MAX_EXPORT_BYTES + 1);
        assert!(write_export(&target, &oversized).is_err());
        assert_eq!(
            std::fs::read(&target).unwrap(),
            "新的导出\n第二行\n".as_bytes()
        );
        assert!(write_export(&dir.join("missing-folder").join("no.md"), "x").is_err());
        std::fs::remove_file(&target).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exported_history_does_not_publish_a_received_folder_name_as_a_title() {
        let (mut journal, mut notes) = sample();
        let prefix = format!("{}{}", "R", "J");
        let work_id = format!("{prefix}01717220");
        for day in &mut journal {
            for track in &mut day.tracks {
                track.work_title = work_id.clone();
                track.artwork = Some(format!(
                    r"E:\music\{}\封面\cover.jpg",
                    work_id.to_lowercase()
                ));
            }
        }
        for (index, note) in notes.iter_mut().enumerate() {
            note.work_title = if index == 0 {
                format!("{work_id} (2)")
            } else {
                work_id.clone()
            };
            note.artwork = Some(format!(
                r"E:\music\{}/封面/插图.png",
                work_id.to_lowercase()
            ));
        }
        let markdown = journal_to_markdown_generated_at(&journal, &notes, "2024-12-24 08:26:40");
        let json = journal_to_json(&journal, &notes, UNIX_EPOCH).unwrap();
        for output in [&markdown, &json] {
            assert!(
                !output
                    .to_ascii_lowercase()
                    .contains(&prefix.to_ascii_lowercase()),
                "internal title leaked into an export: {output}"
            );
            assert!(output.contains("未命名作品"));
        }
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        for day in value["days"].as_array().unwrap() {
            for track in day["tracks"].as_array().unwrap() {
                assert_eq!(track["workTitle"], "未命名作品");
                assert!(track["artwork"].is_null() && track["artworkName"] == "cover.jpg");
            }
            for note in day["notes"].as_array().unwrap() {
                assert_eq!(note["workTitle"], "未命名作品");
                assert!(note["artwork"].is_null());
            }
        }
        assert!(
            markdown.contains("| 未命名作品 | 第一行 第二行 | 2 分 53 秒 | 33:20 | cover.jpg |")
        );
        assert!(markdown.contains("*未命名作品*") && markdown.contains("> 第一行\n> 第二行"));
        assert!(
            !markdown.contains(r"E:\music")
                && !markdown.contains("插图.png")
                && !markdown.contains("当日插画")
        );
        assert_eq!(
            journal[0].tracks[0].work_title, work_id,
            "exporting must not rewrite the snapshot"
        );
        assert!(
            journal[0].tracks[0]
                .artwork
                .as_deref()
                .unwrap()
                .contains(&work_id.to_lowercase()),
            "the in-memory source path is left intact"
        );
    }

    #[cfg(windows)]
    fn local_in_zone(
        seconds: u64,
        zone: &windows_sys::Win32::System::Time::TIME_ZONE_INFORMATION,
    ) -> Option<String> {
        local_datetime_in_zone(UNIX_EPOCH + Duration::from_secs(seconds), Some(zone))
            .map(|time| format_local_datetime(&time))
    }

    #[cfg(windows)]
    fn daylight_date(month: u16, occurrence: u16) -> windows_sys::Win32::Foundation::SYSTEMTIME {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        SYSTEMTIME {
            wMonth: month,
            wDay: occurrence,
            wDayOfWeek: 0, // Sunday
            wHour: 2,
            ..Default::default()
        }
    }

    #[cfg(windows)]
    #[test]
    fn markdown_header_uses_an_injected_windows_zone_and_crosses_local_midnight() {
        use windows_sys::Win32::System::Time::TIME_ZONE_INFORMATION;

        // China Standard Time: UTC+8, no daylight saving. The explicit zone
        // makes both the header and the calendar rollover independent of this
        // machine's configured timezone.
        let china = TIME_ZONE_INFORMATION {
            Bias: -480,
            ..Default::default()
        };
        let winter = UNIX_EPOCH + Duration::from_millis(1_735_000_000_123);
        assert_eq!(
            local_datetime_in_zone(winter, Some(&china)).map(|time| format_local_datetime(&time)),
            Some("2024-12-24 08:26:40".to_owned())
        );
        let generated = local_datetime_in_zone(winter, Some(&china))
            .map(|time| format_local_datetime(&time))
            .unwrap();
        let (journal, notes) = sample();
        let markdown = journal_to_markdown_generated_at(&journal, &notes, &generated);
        assert!(
            markdown.starts_with("# 幕间 · 聆听手账\n\n本机导出，生成于 2024-12-24 08:26:40。\n")
        );
        assert!(!markdown.contains("2024-12-24 00:26:40"));
        assert!(!markdown
            .starts_with("# 幕间 · 聆听手账\n\n本机导出，生成于 2024-12-24 08:26:40 UTC。"));
        // 20:30 UTC is already the next calendar day in UTC+8.
        assert_eq!(
            local_in_zone(1_735_072_205, &china).as_deref(),
            Some("2024-12-25 04:30:05")
        );
        // Only the JSON timestamp keeps the UTC wire representation and its
        // milliseconds; its schema, data, and ordering are unchanged.
        let json: serde_json::Value =
            serde_json::from_str(&journal_to_json(&journal, &notes, winter).unwrap()).unwrap();
        assert_eq!(json["exportedAt"], "2024-12-24T00:26:40.123Z");
    }

    #[cfg(windows)]
    #[test]
    fn local_display_handles_negative_offset_and_daylight_saving_boundaries() {
        use windows_sys::Win32::System::Time::TIME_ZONE_INFORMATION;

        // US Pacific: UTC-8 standard, UTC-7 daylight. The second Sunday in
        // March and first Sunday in November change at 02:00 local time.
        let pacific = TIME_ZONE_INFORMATION {
            Bias: 480,
            StandardBias: 0,
            DaylightBias: -60,
            StandardDate: daylight_date(11, 1),
            DaylightDate: daylight_date(3, 2),
            ..Default::default()
        };
        assert_eq!(
            local_in_zone(1_735_000_000, &pacific).as_deref(),
            Some("2024-12-23 16:26:40"),
            "a negative offset can also cross into the previous local date"
        );
        assert_eq!(
            local_in_zone(1_719_835_200, &pacific).as_deref(),
            Some("2024-07-01 05:00:00")
        );
        assert_eq!(
            local_in_zone(1_710_064_799, &pacific).as_deref(),
            Some("2024-03-10 01:59:59")
        );
        assert_eq!(
            local_in_zone(1_710_064_800, &pacific).as_deref(),
            Some("2024-03-10 03:00:00")
        );
        assert_eq!(
            local_in_zone(1_730_624_399, &pacific).as_deref(),
            Some("2024-11-03 01:59:59")
        );
        assert_eq!(
            local_in_zone(1_730_624_400, &pacific).as_deref(),
            Some("2024-11-03 01:00:00")
        );
    }
}
