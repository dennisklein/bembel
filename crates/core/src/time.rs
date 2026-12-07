//! Time and id sources. All code reads time through [`Clock`] and makes
//! ULIDs through [`IdSource`]. See `design/testing#shared-rules`.

use std::sync::Mutex;
use std::time::SystemTime;

use chrono::{DateTime, TimeDelta, Utc};
use ulid::Ulid;

/// A point in time, in UTC.
pub type Timestamp = DateTime<Utc>;

/// The source of the current time.
pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Timestamp;
}

/// The clock of the operating system.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Utc::now()
    }
}

/// The source of new ULIDs. The server makes each id.
pub trait IdSource: Send + Sync + 'static {
    fn ulid(&self) -> Ulid;
}

/// ULIDs from the system time and the system random source. They grow
/// inside one process.
#[derive(Default)]
pub struct SystemIdSource {
    generator: Mutex<ulid::Generator>,
}

impl IdSource for SystemIdSource {
    fn ulid(&self) -> Ulid {
        let mut generator = self.generator.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            // An overflow of the random part within one millisecond is rare.
            if let Ok(ulid) = generator.generate_from_datetime(SystemTime::now()) {
                return ulid;
            }
            std::thread::yield_now();
        }
    }
}

/// Parses an ISO 8601 duration with weeks, days, hours, minutes and seconds,
/// for example `P14D` or `PT2H30M`. Years and months have no fixed length
/// and are refused.
pub fn parse_iso_duration(text: &str) -> Option<TimeDelta> {
    let rest = text.strip_prefix('P')?;
    if rest.is_empty() {
        return None;
    }
    let (date, time) = match rest.split_once('T') {
        Some((_, "")) => return None,
        Some((date, time)) => (date, time),
        None => (rest, ""),
    };
    let mut seconds: i64 = 0;
    for (part, units) in [
        (date, &[('W', 604_800), ('D', 86_400)][..]),
        (time, &[('H', 3_600), ('M', 60), ('S', 1)][..]),
    ] {
        let mut digits = String::new();
        let mut next_unit = 0;
        for c in part.chars() {
            if c.is_ascii_digit() {
                digits.push(c);
                continue;
            }
            let index = units[next_unit..].iter().position(|(u, _)| *u == c)? + next_unit;
            let n: i64 = digits.parse().ok()?;
            seconds = seconds.checked_add(n.checked_mul(units[index].1)?)?;
            digits.clear();
            next_unit = index + 1;
        }
        if !digits.is_empty() {
            return None;
        }
    }
    TimeDelta::try_seconds(seconds)
}

/// Writes a duration in ISO 8601 form with days, hours, minutes and seconds.
pub fn format_iso_duration(duration: TimeDelta) -> String {
    let mut seconds = duration.num_seconds().max(0);
    let days = seconds / 86_400;
    seconds %= 86_400;
    let (hours, minutes, secs) = (seconds / 3_600, seconds % 3_600 / 60, seconds % 60);
    let mut out = String::from("P");
    if days > 0 {
        out.push_str(&format!("{days}D"));
    }
    if hours + minutes + secs > 0 || days == 0 {
        out.push('T');
        if hours > 0 {
            out.push_str(&format!("{hours}H"));
        }
        if minutes > 0 {
            out.push_str(&format!("{minutes}M"));
        }
        if secs > 0 || hours + minutes == 0 {
            out.push_str(&format!("{secs}S"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_ids_grow() {
        let ids = SystemIdSource::default();
        let a = ids.ulid();
        let b = ids.ulid();
        assert!(b > a);
    }

    #[test]
    fn iso_durations() {
        assert_eq!(parse_iso_duration("P14D"), TimeDelta::try_days(14));
        assert_eq!(parse_iso_duration("PT10M"), TimeDelta::try_minutes(10));
        assert_eq!(parse_iso_duration("P1DT2H"), TimeDelta::try_hours(26));
        assert_eq!(parse_iso_duration("P1W"), TimeDelta::try_days(7));
        for bad in ["", "P", "PT", "14D", "P1M", "P1Y", "PT1H1H", "PT5", "P-1D"] {
            assert_eq!(parse_iso_duration(bad), None, "{bad}");
        }
        assert_eq!(format_iso_duration(TimeDelta::days(14)), "P14D");
        assert_eq!(format_iso_duration(TimeDelta::seconds(9000)), "PT2H30M");
        assert_eq!(format_iso_duration(TimeDelta::zero()), "PT0S");
    }
}
