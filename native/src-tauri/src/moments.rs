//! Local-only keepsakes: listening-time accounting and calendar helpers.
//! This module never reads media, changes `played`, or opens a network
//! connection. Callers hold the runtime lock for the duration of a record.

use crate::model::{JournalDay, JournalTrack, TrackView, WorkView};
use crate::prefs::{self, Persisted};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

/// Convert Unix days to a proleptic Gregorian date. Kept independent of the
/// Windows clock so rollover and pre-epoch fallback are unit-testable.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(month <= 2), month as u32, day as u32)
}

fn utc_day_from_unix_ms(milliseconds: i64) -> String {
    let days = milliseconds.div_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(windows)]
fn local_day() -> String {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut time = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    // GetLocalTime writes a caller-owned SYSTEMTIME and has no failure path.
    unsafe { GetLocalTime(&mut time) };
    if time.wYear >= 1970 {
        format!("{:04}-{:02}-{:02}", time.wYear, time.wMonth, time.wDay)
    } else {
        utc_day_from_unix_ms(unix_ms() as i64)
    }
}

#[cfg(not(windows))]
fn local_day() -> String {
    utc_day_from_unix_ms(unix_ms() as i64)
}

pub fn current_local_day() -> String {
    local_day()
}

/// Credit only time reported by the playback loop. A gallery item is keyed by
/// its stable ids, so renaming it later updates its display name without
/// splitting the listening history. Once a day's copy is written it stays in
/// the local journal until the person explicitly deletes or clears it.
pub fn record_listening(
    prefs: &mut Persisted,
    work: &WorkView,
    track: &TrackView,
    day_key: &str,
    elapsed_ms: u64,
    position_ms: f64,
) {
    if elapsed_ms == 0 {
        return;
    }
    let day = match prefs.journal.iter_mut().find(|day| day.date == day_key) {
        Some(day) => day,
        None => {
            prefs.journal.push(JournalDay {
                date: day_key.to_string(),
                tracks: Vec::new(),
            });
            prefs.journal.last_mut().expect("just inserted")
        }
    };
    let entry = match day
        .tracks
        .iter_mut()
        .find(|entry| entry.work_id == work.id && entry.track_id == track.id)
    {
        Some(entry) => entry,
        None => {
            day.tracks.push(JournalTrack {
                work_id: work.id.clone(),
                track_id: track.id.clone(),
                ..JournalTrack::default()
            });
            day.tracks.last_mut().expect("just inserted")
        }
    };
    entry.listened_ms = entry.listened_ms.saturating_add(elapsed_ms);
    entry.position_ms = position_ms.max(0.0);
    entry.artwork = work.selected_art.clone();
    simplify_title(&mut entry.work_title, &work.title);
    simplify_title(&mut entry.track_title, &track.title);
    prune(prefs);
}

fn simplify_title(destination: &mut String, source: &str) {
    destination.clear();
    destination.extend(source.chars().take(100));
}

/// Bound the pretty-printed state long before the read guard is reached.
/// Oldest days are dropped first; notes and played marks are never touched.
pub fn prune(prefs: &mut Persisted) {
    // The reader uses this same helper, so loading a historical state cannot
    // drop a whole old day while live recording keeps that day's newer tracks.
    prefs::trim_journal(&mut prefs.journal);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_include_leap_years_and_epoch_edges() {
        assert_eq!(utc_day_from_unix_ms(0), "1970-01-01");
        assert_eq!(utc_day_from_unix_ms(-1), "1969-12-31");
        assert_eq!(utc_day_from_unix_ms(951_782_400_000), "2000-02-29");
        assert_eq!(utc_day_from_unix_ms(1_709_164_800_000), "2024-02-29");
        assert_eq!(utc_day_from_unix_ms(1_709_251_199_000), "2024-02-29");
        assert_eq!(utc_day_from_unix_ms(1_709_251_200_000), "2024-03-01");
        assert_eq!(utc_day_from_unix_ms(4_107_542_400_000), "2100-03-01");
    }

    #[test]
    fn listening_is_aggregated_by_real_play_time_without_touching_played_marks() {
        let mut prefs = Persisted::default();
        let work = WorkView {
            id: "synthetic-work".into(),
            title: "虚构作品".into(),
            directory: String::new(),
            tracks: Vec::new(),
            artworks: Vec::new(),
            selected_art: None,
        };
        let track = TrackView {
            id: "synthetic-track".into(),
            title: "合成音频".into(),
            audio_path: String::new(),
            subtitle_name: None,
            subtitle_status: String::new(),
            subtitle_error: None,
            cues: Vec::new(),
            offset_ms: 0.0,
            played: false,
        };
        record_listening(&mut prefs, &work, &track, "2026-01-02", 1_250, 500.0);
        record_listening(&mut prefs, &work, &track, "2026-01-02", 750, 1_250.0);
        record_listening(&mut prefs, &work, &track, "2026-01-01", 3_000, 3_000.0);
        assert_eq!(prefs.journal.len(), 2);
        let day = prefs
            .journal
            .iter()
            .find(|d| d.date == "2026-01-02")
            .unwrap();
        assert_eq!(day.tracks.len(), 1);
        assert_eq!(day.tracks[0].listened_ms, 2_000);
        assert_eq!(day.tracks[0].position_ms, 1_250.0);
        assert!(
            prefs.played.is_empty(),
            "the journal is independent of played marks"
        );
        // A paused or passive load is not listening time and creates no entry.
        record_listening(&mut prefs, &work, &track, "2026-01-03", 0, 2_000.0);
        assert!(prefs.journal.iter().all(|day| day.date != "2026-01-03"));
    }

    #[test]
    fn the_1801st_entry_drops_one_old_track_and_keeps_the_day_and_current_track() {
        let mut prefs = Persisted::default();
        for index in 0..1_800 {
            let work = WorkView {
                id: format!("work-{index}"),
                title: format!("作品 {index}"),
                directory: String::new(),
                tracks: Vec::new(),
                artworks: Vec::new(),
                selected_art: None,
            };
            let track = TrackView {
                id: format!("track-{index}"),
                title: format!("音频 {index}"),
                audio_path: String::new(),
                subtitle_name: None,
                subtitle_status: String::new(),
                subtitle_error: None,
                cues: Vec::new(),
                offset_ms: 0.0,
                played: false,
            };
            let day = if index < 1_000 {
                "2026-01-01"
            } else {
                "2026-01-02"
            };
            record_listening(&mut prefs, &work, &track, day, 1_000, 0.0);
        }
        assert_eq!(
            prefs
                .journal
                .iter()
                .map(|day| day.tracks.len())
                .sum::<usize>(),
            1_800
        );

        let current = WorkView {
            id: "current-work".into(),
            title: "当前作品".into(),
            directory: String::new(),
            tracks: Vec::new(),
            artworks: Vec::new(),
            selected_art: None,
        };
        let current_track = TrackView {
            id: "current-track".into(),
            title: "正在听".into(),
            audio_path: String::new(),
            subtitle_name: None,
            subtitle_status: String::new(),
            subtitle_error: None,
            cues: Vec::new(),
            offset_ms: 0.0,
            played: false,
        };
        record_listening(
            &mut prefs,
            &current,
            &current_track,
            "2026-01-02",
            1_000,
            0.0,
        );

        let entries: usize = prefs.journal.iter().map(|day| day.tracks.len()).sum();
        assert_eq!(entries, prefs::MAX_JOURNAL_TRACKS);
        let first = prefs.journal.first().expect("older day still exists");
        assert_eq!(first.date, "2026-01-01");
        assert_eq!(first.tracks.len(), 999, "only one old entry is evicted");
        assert_eq!(first.tracks.first().unwrap().track_id, "track-1");
        let latest = prefs.journal.last().expect("current day still exists");
        assert_eq!(latest.date, "2026-01-02");
        assert_eq!(latest.tracks.len(), 801);
        assert!(latest
            .tracks
            .iter()
            .any(|entry| entry.track_id == "current-track"));
    }
}
