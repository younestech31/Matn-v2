//! UTC timestamps — port of `db.utcnow()`: ISO-8601, seconds precision,
//! `+00:00` suffix (Python `datetime.isoformat()`).

use std::time::{SystemTime, UNIX_EPOCH};

fn civil_from_days(z_in: i64) -> (i64, u32, u32) {
    // Howard Hinnant's civil_from_days.
    let z = z_in + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn format_utc_rfc3339_seconds(epoch_secs: i64) -> String {
    let days = epoch_secs.div_euclid(86_400);
    let sod = epoch_secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let (hh, mm, ss) = (sod / 3600, (sod % 3600) / 60, sod % 60);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}+00:00")
}

/// `datetime.now(timezone.utc)` truncated to seconds, ISO format.
pub fn utcnow() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_utc_rfc3339_seconds(secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_instants() {
        assert_eq!(format_utc_rfc3339_seconds(0), "1970-01-01T00:00:00+00:00");
        assert_eq!(
            format_utc_rfc3339_seconds(951_782_400),
            "2000-02-29T00:00:00+00:00"
        ); // leap day
        assert_eq!(
            format_utc_rfc3339_seconds(1_700_000_000),
            "2023-11-14T22:13:20+00:00"
        );
        assert_eq!(format_utc_rfc3339_seconds(-1), "1969-12-31T23:59:59+00:00");
    }

    #[test]
    fn shape_of_now() {
        let now = utcnow();
        assert_eq!(now.len(), 25);
        assert!(now.ends_with("+00:00"));
        assert_eq!(&now[10..11], "T");
    }
}
