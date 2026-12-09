//! Đổi giữa giây Unix và ngày giờ UTC, đủ dùng cho danh sách tệp FTP và chứng chỉ TLS.

/// Một thời điểm UTC tách thành ngày giờ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UtcTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// Ngày trong lịch Gregory từ số ngày tính từ 1970-01-01 (thuật toán của Howard Hinnant).
fn civil_from_days(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year as i32, month, day)
}

fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let year = i64::from(year) - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let month = i64::from(month);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn utc_from_unix(seconds: i64) -> UtcTime {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    UtcTime {
        year,
        month,
        day,
        hour: (rest / 3_600) as u8,
        minute: (rest % 3_600 / 60) as u8,
        second: (rest % 60) as u8,
    }
}

/// Giây Unix của một ngày giờ UTC; `None` nếu ngày giờ không tồn tại.
pub fn unix_from_utc(time: UtcTime) -> Option<i64> {
    let valid = (1..=12).contains(&time.month)
        && (1..=31).contains(&time.day)
        && time.hour < 24
        && time.minute < 60
        && time.second < 61;
    if !valid {
        return None;
    }
    let days = days_from_civil(time.year, time.month, time.day);
    // Ngày không có trong tháng (ví dụ 31/2) bị phát hiện khi đổi ngược lại.
    if civil_from_days(days) != (time.year, time.month, time.day) {
        return None;
    }
    Some(
        days * 86_400
            + i64::from(time.hour) * 3_600
            + i64::from(time.minute) * 60
            + i64::from(time.second.min(59)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_seconds_round_trip_through_utc() {
        let epoch = utc_from_unix(0);
        assert_eq!((epoch.year, epoch.month, epoch.day), (1970, 1, 1));
        let time = utc_from_unix(1_700_000_000);
        assert_eq!(
            (
                time.year,
                time.month,
                time.day,
                time.hour,
                time.minute,
                time.second
            ),
            (2023, 11, 14, 22, 13, 20)
        );
        assert_eq!(unix_from_utc(time), Some(1_700_000_000));
        // Năm nhuận và trước 1970.
        let leap = utc_from_unix(951_782_400);
        assert_eq!((leap.year, leap.month, leap.day), (2000, 2, 29));
        let old = utc_from_unix(-86_400);
        assert_eq!((old.year, old.month, old.day), (1969, 12, 31));
        for seconds in [-1_000_000_000i64, 0, 86_399, 1_796_706_812, 4_102_444_800] {
            assert_eq!(unix_from_utc(utc_from_unix(seconds)), Some(seconds));
        }
    }

    #[test]
    fn impossible_dates_are_rejected() {
        let base = utc_from_unix(0);
        assert_eq!(unix_from_utc(UtcTime { month: 13, ..base }), None);
        assert_eq!(
            unix_from_utc(UtcTime {
                month: 2,
                day: 31,
                ..base
            }),
            None
        );
        assert_eq!(unix_from_utc(UtcTime { hour: 24, ..base }), None);
        assert_eq!(
            unix_from_utc(UtcTime {
                year: 2023,
                month: 2,
                day: 29,
                ..base
            }),
            None
        );
    }
}
