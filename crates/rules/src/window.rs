//! Time windows: `{rrule, start, duration, tz}`. See `design/primitives`.
//!
//! The rule starts on Monday 2000-01-03 at `start`, in the time zone `tz`
//! (default UTC). Thus a weekly rule without `BYDAY` falls on Mondays. The
//! code moves the start forward by whole periods of the rule, so that one
//! call reads only a few occurrences.

use std::collections::BTreeMap;

use bembel_core::time::{Timestamp, parse_iso_duration};
use chrono::{Datelike, Months, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone, Utc};
use rrule::{RRule, RRuleSet, Unvalidated};

/// The most occurrences that one call reads.
const MAX_STEPS: usize = 10_000;
/// The longest duration of a window.
const MAX_DAYS: i64 = bembel_core::limits::WINDOW_DAYS;
/// The most start times of a window rule in one day: the count of
/// `BYHOUR` values times the count of `BYMINUTE` values. The rule crate
/// builds all occurrences of one period at once; this bounds them.
const MAX_TIMES_A_DAY: usize = 96;

/// A parsed window.
#[derive(Debug, Clone)]
pub(crate) struct Window {
    rule: String,
    freq: Freq,
    interval: u32,
    start: NaiveTime,
    duration: TimeDelta,
    tz: chrono_tz::Tz,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Freq {
    Yearly,
    Monthly,
    Weekly,
    Daily,
    Hourly,
    Minutely,
    Secondly,
}

fn epoch() -> NaiveDate {
    NaiveDate::from_ymd_opt(2000, 1, 3).unwrap_or_default()
}

impl Window {
    /// Parses the members of a window value.
    pub(crate) fn parse(members: &BTreeMap<String, String>) -> Result<Self, String> {
        let get = |name: &str| {
            members
                .get(name)
                .ok_or_else(|| format!("a window has no member {name}"))
        };
        let rule = get("rrule")?.trim().trim_start_matches("RRULE:").to_owned();
        let start = NaiveTime::parse_from_str(get("start")?, "%H:%M")
            .map_err(|_| "the start of a window is a time HH:MM".to_owned())?;
        let duration = parse_iso_duration(get("duration")?)
            .filter(|d| *d > TimeDelta::zero())
            .ok_or("the duration of a window is a positive ISO 8601 duration")?;
        if duration > TimeDelta::days(MAX_DAYS) {
            return Err(format!("a window is at most {MAX_DAYS} days long"));
        }
        let tz = match members.get("tz") {
            Some(name) => name
                .parse::<chrono_tz::Tz>()
                .map_err(|_| format!("unknown time zone {name:?}"))?,
            None => chrono_tz::UTC,
        };
        let (mut freq, mut interval) = (None, 1u32);
        let (mut hours, mut minutes) = (1usize, 1usize);
        for part in rule.split(';') {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            match key.to_ascii_uppercase().as_str() {
                "FREQ" => {
                    freq = Some(match value.to_ascii_uppercase().as_str() {
                        "YEARLY" => Freq::Yearly,
                        "MONTHLY" => Freq::Monthly,
                        "WEEKLY" => Freq::Weekly,
                        "DAILY" => Freq::Daily,
                        "HOURLY" => Freq::Hourly,
                        "MINUTELY" => Freq::Minutely,
                        "SECONDLY" => Freq::Secondly,
                        other => return Err(format!("unknown frequency {other:?}")),
                    });
                }
                "INTERVAL" => {
                    interval = value
                        .parse()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or("INTERVAL is a positive integer")?;
                }
                "COUNT" | "DTSTART" | "BYSECOND" => {
                    return Err(format!("a window rrule has no {key}"));
                }
                "BYHOUR" => hours = value.split(',').count(),
                "BYMINUTE" => minutes = value.split(',').count(),
                _ => {}
            }
        }
        let freq = freq.ok_or("a window rrule has a FREQ")?;
        if hours.saturating_mul(minutes) > MAX_TIMES_A_DAY {
            return Err(format!(
                "a window rrule has at most {MAX_TIMES_A_DAY} start times in a day"
            ));
        }
        Ok(Self {
            rule,
            freq,
            interval,
            start,
            duration,
            tz,
        })
    }

    /// The local start of the rule: the epoch moved forward by whole periods
    /// to at most `before`.
    fn anchor(&self, before: Timestamp) -> NaiveDateTime {
        let epoch = epoch().and_time(self.start);
        let target = before.with_timezone(&self.tz).naive_local();
        if target <= epoch {
            return epoch;
        }
        let n = i64::from(self.interval);
        let step = |unit: TimeDelta| -> NaiveDateTime {
            let periods = (target - epoch).num_seconds() / unit.num_seconds() / n;
            epoch + unit * i32::try_from(periods * n).unwrap_or(0)
        };
        let months = |unit: u32| -> NaiveDateTime {
            let between = (target.year() - 2000) * 12 + target.month0() as i32;
            let periods = i64::from(between) / (i64::from(unit) * n);
            let add = u32::try_from(periods * n * i64::from(unit)).unwrap_or(0);
            epoch.checked_add_months(Months::new(add)).unwrap_or(epoch)
        };
        match self.freq {
            Freq::Yearly => months(12),
            Freq::Monthly => months(1),
            Freq::Weekly => step(TimeDelta::weeks(1)),
            Freq::Daily => step(TimeDelta::days(1)),
            Freq::Hourly => step(TimeDelta::hours(1)),
            Freq::Minutely => step(TimeDelta::minutes(1)),
            Freq::Secondly => step(TimeDelta::seconds(1)),
        }
    }

    /// The longest period of the rule, to move the anchor back by. `None`:
    /// the period is longer than a time can be.
    fn period(&self) -> Option<TimeDelta> {
        let unit = match self.freq {
            Freq::Yearly => TimeDelta::days(366),
            Freq::Monthly => TimeDelta::days(31),
            Freq::Weekly => TimeDelta::weeks(1),
            Freq::Daily => TimeDelta::days(1),
            Freq::Hourly => TimeDelta::hours(1),
            Freq::Minutely => TimeDelta::minutes(1),
            Freq::Secondly => TimeDelta::seconds(1),
        };
        unit.checked_mul(i32::try_from(self.interval).ok()?)
    }

    /// The occurrences from the anchor before `from` on.
    fn occurrences(&self, from: Timestamp) -> Result<impl Iterator<Item = Timestamp>, String> {
        let too_long = || "the window is too long".to_owned();
        let back = self
            .period()
            .and_then(|period| period.checked_mul(2))
            .and_then(|twice| self.duration.checked_add(&twice))
            .ok_or_else(too_long)?;
        let anchor = self.anchor(from.checked_sub_signed(back).ok_or_else(too_long)?);
        let local = self
            .tz
            .from_local_datetime(&anchor)
            .earliest()
            .or_else(|| {
                let later = anchor.checked_add_signed(TimeDelta::hours(1))?;
                self.tz.from_local_datetime(&later).earliest()
            })
            .ok_or("the start of the window does not exist in its time zone")?;
        let rule: RRule<Unvalidated> = self
            .rule
            .parse()
            .map_err(|e| format!("bad window rrule: {e}"))?;
        // `limit` bounds the iterations of the rule crate between two
        // occurrences, also for a rule that never matches.
        let set: RRuleSet = rule
            .build(local.with_timezone(&rrule::Tz::Tz(self.tz)))
            .map_err(|e| format!("bad window rrule: {e}"))?
            .limit();
        let occurrences = (&set).into_iter();
        Ok(occurrences.take(MAX_STEPS).map(|t| t.with_timezone(&Utc)))
    }

    /// True when `t` is inside an occurrence of the window.
    pub(crate) fn contains(&self, t: Timestamp) -> Result<bool, String> {
        for start in self.occurrences(t)? {
            if start > t {
                return Ok(false);
            }
            if start
                .checked_add_signed(self.duration)
                .is_none_or(|end| t < end)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The start of the first occurrence after `t`, or `None`.
    pub(crate) fn next(&self, t: Timestamp) -> Result<Option<Timestamp>, String> {
        Ok(self.occurrences(t)?.find(|start| *start > t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::DateTime;

    fn utc(text: &str) -> Timestamp {
        DateTime::parse_from_rfc3339(text)
            .map(|t| t.with_timezone(&Utc))
            .unwrap()
    }

    fn window(rule: &str, start: &str, duration: &str, tz: Option<&str>) -> Window {
        let mut members = BTreeMap::from([
            ("rrule".to_owned(), rule.to_owned()),
            ("start".to_owned(), start.to_owned()),
            ("duration".to_owned(), duration.to_owned()),
        ]);
        if let Some(tz) = tz {
            members.insert("tz".into(), tz.into());
        }
        Window::parse(&members).unwrap()
    }

    #[test]
    fn a_weekly_window_on_saturday() {
        let w = window("FREQ=WEEKLY;BYDAY=SA", "02:00", "PT4H", None);
        // 2026-12-05 is a Saturday.
        assert!(w.contains(utc("2026-12-05T03:00:00Z")).unwrap());
        assert!(!w.contains(utc("2026-12-05T06:00:00Z")).unwrap());
        assert!(!w.contains(utc("2026-12-04T03:00:00Z")).unwrap());
        assert_eq!(
            w.next(utc("2026-12-05T03:00:00Z")).unwrap(),
            Some(utc("2026-12-12T02:00:00Z"))
        );
        assert_eq!(
            w.next(utc("2026-12-01T00:00:00Z")).unwrap(),
            Some(utc("2026-12-05T02:00:00Z"))
        );
    }

    #[test]
    fn a_window_in_a_time_zone_and_across_midnight() {
        let w = window("FREQ=DAILY", "23:00", "PT2H", Some("Europe/Berlin"));
        // 23:00 in Berlin in winter is 22:00 UTC.
        assert!(w.contains(utc("2026-12-07T22:30:00Z")).unwrap());
        assert!(w.contains(utc("2026-12-07T23:59:00Z")).unwrap());
        assert!(!w.contains(utc("2026-12-08T00:00:00Z")).unwrap());
    }

    #[test]
    fn an_interval_keeps_its_phase() {
        let w = window("FREQ=WEEKLY;INTERVAL=2", "00:00", "P1D", None);
        // The epoch is Monday 2000-01-03; 2026-12-07 is a Monday, 1405 weeks on.
        assert!(!w.contains(utc("2026-12-07T12:00:00Z")).unwrap());
        assert!(w.contains(utc("2026-12-14T12:00:00Z")).unwrap());
        let monthly = window("FREQ=MONTHLY;BYMONTHDAY=1", "00:00", "PT1H", None);
        assert_eq!(
            monthly.next(utc("2026-12-07T00:00:00Z")).unwrap(),
            Some(utc("2027-01-01T00:00:00Z"))
        );
    }

    #[test]
    fn bad_windows_are_refused() {
        let parse = |rule: &str, start: &str, duration: &str| {
            Window::parse(&BTreeMap::from([
                ("rrule".to_owned(), rule.to_owned()),
                ("start".to_owned(), start.to_owned()),
                ("duration".to_owned(), duration.to_owned()),
            ]))
        };
        assert!(parse("BYDAY=SA", "02:00", "PT1H").is_err());
        assert!(parse("FREQ=DAILY;COUNT=3", "02:00", "PT1H").is_err());
        assert!(parse("FREQ=DAILY", "25:00", "PT1H").is_err());
        assert!(parse("FREQ=DAILY", "02:00", "soon").is_err());
    }
}
