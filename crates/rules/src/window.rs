//! Time windows: `{rrule, start, duration, tz}`. See `design/primitives`.
//!
//! The rule starts on Monday 2000-01-03 at `start`, in the time zone `tz`
//! (default UTC). Thus a weekly rule without `BYDAY` falls on Mondays. The
//! code moves the start forward by whole periods of the rule, so that one
//! call reads only a few occurrences.

use std::collections::BTreeMap;

use bembel_core::time::{
    SignedDuration, Timestamp, days, parse_clock_time, parse_iso_duration, weeks,
};
use jiff::civil::{Date, DateTime, Time, date};
use jiff::tz::TimeZone;
use rrule::RRuleSet;

/// The most occurrences that one call reads.
const MAX_STEPS: usize = 10_000;
/// The longest duration of a window.
const MAX_DAYS: i64 = bembel_core::limits::WINDOW_DAYS;
/// The most periods that the anchor moves back to leave a local time that
/// a time zone skips or names twice. Such a gap or fold is an hour, as a
/// rule; a rule of seconds needs the most steps to pass it.
const MAX_BACK_STEPS: usize = 3_601;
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
    start: Time,
    duration: SignedDuration,
    tz: TimeZone,
    tz_name: String,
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

fn epoch() -> Date {
    date(2000, 1, 3)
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
        if rule.contains(|c: char| c.is_control() || c == ':') {
            return Err("a window rrule holds one RRULE line".to_owned());
        }
        let start = parse_clock_time(get("start")?)
            .ok_or("the start of a window is a time HH:MM".to_owned())?;
        let duration = parse_iso_duration(get("duration")?)
            .filter(|d| *d > SignedDuration::ZERO)
            .ok_or("the duration of a window is a positive ISO 8601 duration")?;
        if duration > days(MAX_DAYS) {
            return Err(format!("a window is at most {MAX_DAYS} days long"));
        }
        let tz_name = members.get("tz").map_or("UTC", String::as_str).to_owned();
        let tz = TimeZone::get(&tz_name).map_err(|_| format!("unknown time zone {tz_name:?}"))?;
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
            tz_name,
        })
    }

    /// The local start of the rule: the epoch moved forward by whole periods
    /// to at most `before`.
    fn anchor(&self, before: Timestamp) -> DateTime {
        let epoch = epoch().to_datetime(self.start);
        let target = self.tz.to_datetime(before.to_jiff());
        if target <= epoch {
            return epoch;
        }
        let n = i64::from(self.interval);
        let step = |unit: SignedDuration| -> DateTime {
            let utc = TimeZone::UTC;
            let from = utc.to_timestamp(epoch);
            let to = utc.to_timestamp(target);
            let (Ok(from), Ok(to)) = (from, to) else {
                return epoch;
            };
            let periods = (to - from).as_secs() / unit.as_secs() / n;
            let add = i32::try_from(periods * n).unwrap_or(0);
            unit.checked_mul(add)
                .and_then(|by| epoch.checked_add(by).ok())
                .unwrap_or(epoch)
        };
        let months = |unit: i64| -> DateTime {
            let between = i64::from(target.year() - 2000) * 12 + i64::from(target.month() - 1);
            let periods = between / (unit * n);
            let add = i32::try_from(periods * n * unit).unwrap_or(0);
            epoch
                .checked_add(jiff::Span::new().months(add))
                .unwrap_or(epoch)
        };
        match self.freq {
            Freq::Yearly => months(12),
            Freq::Monthly => months(1),
            Freq::Weekly => step(weeks(1)),
            Freq::Daily => step(SignedDuration::from_hours(24)),
            Freq::Hourly => step(SignedDuration::from_hours(1)),
            Freq::Minutely => step(SignedDuration::from_mins(1)),
            Freq::Secondly => step(SignedDuration::from_secs(1)),
        }
    }

    /// The longest period of the rule, to move the anchor back by. `None`:
    /// the period is longer than a duration can be.
    fn period(&self) -> Option<SignedDuration> {
        let unit = match self.freq {
            Freq::Yearly => SignedDuration::from_hours(366 * 24),
            Freq::Monthly => SignedDuration::from_hours(31 * 24),
            Freq::Weekly => weeks(1),
            Freq::Daily => SignedDuration::from_hours(24),
            Freq::Hourly => SignedDuration::from_hours(1),
            Freq::Minutely => SignedDuration::from_mins(1),
            Freq::Secondly => SignedDuration::from_secs(1),
        };
        unit.checked_mul(i32::try_from(self.interval).ok()?)
    }

    /// The anchor, or an earlier one by whole periods, whose local time
    /// names one instant. The rule takes the time of day of its first
    /// occurrence from the anchor. So a time that a time zone skips (the
    /// start of summer time) or names twice (its end) moves the anchor
    /// back a period, never its time of day.
    fn unambiguous(&self, anchor: DateTime) -> Result<DateTime, String> {
        let interval = i64::from(self.interval);
        let period = match self.freq {
            Freq::Yearly => jiff::Span::new().try_years(interval),
            Freq::Monthly => jiff::Span::new().try_months(interval),
            Freq::Weekly => jiff::Span::new().try_weeks(interval),
            Freq::Daily => jiff::Span::new().try_days(interval),
            Freq::Hourly => jiff::Span::new().try_hours(interval),
            Freq::Minutely => jiff::Span::new().try_minutes(interval),
            Freq::Secondly => jiff::Span::new().try_seconds(interval),
        };
        let missing = || "the start of the window does not exist in its time zone".to_owned();
        let period = period.map_err(|_| missing())?;
        let mut local = anchor;
        for _ in 0..=MAX_BACK_STEPS {
            if self.tz.to_ambiguous_timestamp(local).unambiguous().is_ok() {
                return Ok(local);
            }
            local = local.checked_sub(period).map_err(|_| missing())?;
        }
        Err(missing())
    }

    /// The occurrences from the anchor before `from` on.
    fn occurrences(&self, from: Timestamp) -> Result<impl Iterator<Item = Timestamp>, String> {
        let too_long = || "the window is too long".to_owned();
        let back = self
            .period()
            .and_then(|period| period.checked_mul(2))
            .and_then(|twice| self.duration.checked_add(twice))
            .ok_or_else(too_long)?;
        let local = self.unambiguous(self.anchor(from.checked_add(-back).ok_or_else(too_long)?))?;
        let text = format!(
            "DTSTART;TZID={}:{}\nRRULE:{}",
            self.tz_name,
            local.strftime("%Y%m%dT%H%M%S"),
            self.rule,
        );
        // `limit` bounds the iterations of the rule crate between two
        // occurrences, also for a rule that never matches.
        let set: RRuleSet = text
            .parse::<RRuleSet>()
            .map_err(|e| format!("bad window rrule: {e}"))?
            .limit();
        let occurrences = (&set).into_iter();
        // The times of `rrule` give their instant without naming its crate.
        Ok(occurrences.take(MAX_STEPS).filter_map(|t| {
            let nanos = SignedDuration::from_nanos(i64::from(t.timestamp_subsec_nanos()));
            Timestamp::from_second(t.timestamp()).map(|time| time + nanos)
        }))
    }

    /// True when `t` is inside an occurrence of the window.
    pub(crate) fn contains(&self, t: Timestamp) -> Result<bool, String> {
        for start in self.occurrences(t)? {
            if start > t {
                return Ok(false);
            }
            if start.checked_add(self.duration).is_none_or(|end| t < end) {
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

    fn utc(text: &str) -> Timestamp {
        text.parse().unwrap()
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
        // A stored start can have one digit for the hour.
        let w = window("FREQ=WEEKLY;BYDAY=SA", "2:00", "PT4H", None);
        assert!(w.contains(utc("2026-12-05T03:00:00Z")).unwrap());
    }

    #[test]
    fn a_window_in_a_time_zone_and_across_midnight() {
        let w = window("FREQ=DAILY", "23:00", "PT2H", Some("Europe/Berlin"));
        // 23:00 in Berlin in winter is 22:00 UTC.
        assert!(w.contains(utc("2026-12-07T22:30:00Z")).unwrap());
        assert!(w.contains(utc("2026-12-07T23:59:00Z")).unwrap());
        assert!(!w.contains(utc("2026-12-08T00:00:00Z")).unwrap());
        // The local time holds across the end of summer time.
        let w = window("FREQ=DAILY", "02:30", "PT1H", Some("Europe/Berlin"));
        assert!(w.contains(utc("2027-07-01T00:30:00Z")).unwrap());
        assert!(w.contains(utc("2027-01-01T01:30:00Z")).unwrap());
    }

    #[test]
    fn the_start_holds_after_a_change_of_summer_time() {
        let w = window("FREQ=DAILY", "02:30", "PT1H", Some("Europe/Berlin"));
        // Summer time ends on 2026-10-25: 02:30 is there twice. The two
        // days after it still start at 02:30 in UTC+1.
        for day in ["2026-10-26", "2026-10-27"] {
            let at = |time: &str| utc(&format!("{day}T{time}Z"));
            assert!(w.contains(at("01:45:00")).unwrap(), "{day}");
            assert!(!w.contains(at("02:45:00")).unwrap(), "{day}");
            assert_eq!(w.next(at("00:00:00")).unwrap(), Some(at("01:30:00")));
        }
        // Summer time starts on 2027-03-28: 02:30 does not exist. The days
        // after it start at 02:30 in UTC+2.
        for day in ["2027-03-29", "2027-03-30", "2027-03-31"] {
            let at = |time: &str| utc(&format!("{day}T{time}Z"));
            assert!(w.contains(at("00:45:00")).unwrap(), "{day}");
            assert!(!w.contains(at("01:45:00")).unwrap(), "{day}");
            assert_eq!(w.next(at("00:00:00")).unwrap(), Some(at("00:30:00")));
        }
        // A weekly window on the Sunday of the change keeps its time too.
        let w = window(
            "FREQ=WEEKLY;BYDAY=SU",
            "02:30",
            "PT1H",
            Some("Europe/Berlin"),
        );
        assert_eq!(
            w.next(utc("2026-10-30T00:00:00Z")).unwrap(),
            Some(utc("2026-11-01T01:30:00Z"))
        );
        assert_eq!(
            w.next(utc("2027-04-02T00:00:00Z")).unwrap(),
            Some(utc("2027-04-04T00:30:00Z"))
        );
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
        assert!(parse("FREQ=DAILY\nEXDATE:20260101T000000Z", "02:00", "PT1H").is_err());
    }
}
