//! Local calendar helpers for timestamping saved notes.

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
}
