//! Time and id sources. All code reads time through [`Clock`] and makes
//! ULIDs through [`IdSource`]. See `design/testing#shared-rules`.

use std::fmt;
use std::str::FromStr;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use ulid::Ulid;

pub use jiff::SignedDuration;

/// A point in time, in UTC. The text form and the wire form are RFC 3339,
/// for example `2026-12-07T08:30:00Z`. The fraction of a second has 0, 3,
/// 6 or 9 digits, the fewest that hold it: `08:30:00.500Z`. Stored values,
/// events and exports keep this one form.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(jiff::Timestamp);

impl Timestamp {
    /// The earliest time that the type holds, in the year -9999.
    pub const MIN: Self = Self(jiff::Timestamp::MIN);
    /// The latest time that the type holds, in the year 9999.
    pub const MAX: Self = Self(jiff::Timestamp::MAX);

    /// The time now, from the system clock. Code of the server reads the
    /// time through a [`Clock`].
    pub fn now() -> Self {
        Self(jiff::Timestamp::now())
    }

    /// The time `seconds` after the Unix epoch.
    pub fn from_second(seconds: i64) -> Option<Self> {
        jiff::Timestamp::from_second(seconds).ok().map(Self)
    }

    /// The whole seconds since the Unix epoch.
    pub fn as_second(self) -> i64 {
        self.0.as_second()
    }

    /// The part of the second, in nanoseconds.
    pub fn subsec_nanosecond(self) -> i32 {
        self.0.subsec_nanosecond()
    }

    /// The time `duration` later, or `None` beyond the range of the type.
    pub fn checked_add(self, duration: SignedDuration) -> Option<Self> {
        self.0.checked_add(duration).ok().map(Self)
    }

    /// The point in time as `jiff`, for calendar work and time zones.
    pub fn to_jiff(self) -> jiff::Timestamp {
        self.0
    }

    /// Writes the time with a `strftime` format, in UTC.
    pub fn format(self, format: &str) -> String {
        self.0.strftime(format).to_string()
    }
}

impl From<jiff::Timestamp> for Timestamp {
    fn from(time: jiff::Timestamp) -> Self {
        Self(time)
    }
}

impl From<Timestamp> for jiff::Timestamp {
    fn from(time: Timestamp) -> Self {
        time.0
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let nanos = self.0.subsec_nanosecond();
        let digits = if nanos == 0 {
            0
        } else if nanos % 1_000_000 == 0 {
            3
        } else if nanos % 1_000 == 0 {
            6
        } else {
            9
        };
        write!(f, "{:.digits$}", self.0)
    }
}

impl FromStr for Timestamp {
    type Err = jiff::Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}

/// `+` and `-` stop at [`Timestamp::MIN`] and [`Timestamp::MAX`]. A word
/// can declare a long duration, for example a `max_age` of `P9999999D`; a
/// time beyond the range is then "never" or "always".
impl std::ops::Add<SignedDuration> for Timestamp {
    type Output = Self;

    fn add(self, duration: SignedDuration) -> Self {
        match self.0.checked_add(duration) {
            Ok(time) => Self(time),
            Err(_) if duration.is_negative() => Self::MIN,
            Err(_) => Self::MAX,
        }
    }
}

impl std::ops::AddAssign<SignedDuration> for Timestamp {
    fn add_assign(&mut self, duration: SignedDuration) {
        *self = *self + duration;
    }
}

impl std::ops::Sub<SignedDuration> for Timestamp {
    type Output = Self;

    fn sub(self, duration: SignedDuration) -> Self {
        match self.0.checked_sub(duration) {
            Ok(time) => Self(time),
            Err(_) if duration.is_negative() => Self::MAX,
            Err(_) => Self::MIN,
        }
    }
}

impl std::ops::Sub<Timestamp> for Timestamp {
    type Output = SignedDuration;

    fn sub(self, other: Self) -> SignedDuration {
        self.0 - other.0
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        jiff::Timestamp::deserialize(d).map(Self)
    }
}

impl JsonSchema for Timestamp {
    /// The schema of a time goes into each place that holds one, as the
    /// schema of a string does.
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Timestamp".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "string", "format": "date-time"})
    }
}

#[cfg(feature = "sqlx")]
mod db {
    use jiff_sqlx::{Timestamp as SqlxTimestamp, ToSqlx};
    use sqlx::encode::IsNull;
    use sqlx::error::BoxDynError;
    use sqlx::postgres::{PgArgumentBuffer, PgHasArrayType, PgTypeInfo, PgValueRef, Postgres};
    use sqlx::{Decode, Encode, Type};

    use super::Timestamp;

    impl Type<Postgres> for Timestamp {
        fn type_info() -> PgTypeInfo {
            <SqlxTimestamp as Type<Postgres>>::type_info()
        }

        fn compatible(ty: &PgTypeInfo) -> bool {
            <SqlxTimestamp as Type<Postgres>>::compatible(ty)
        }
    }

    impl PgHasArrayType for Timestamp {
        fn array_type_info() -> PgTypeInfo {
            <SqlxTimestamp as PgHasArrayType>::array_type_info()
        }
    }

    impl Encode<'_, Postgres> for Timestamp {
        fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
            self.0.to_sqlx().encode_by_ref(buf)
        }
    }

    impl<'r> Decode<'r, Postgres> for Timestamp {
        fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
            let time = <SqlxTimestamp as Decode<Postgres>>::decode(value)?;
            Ok(Self(time.to_jiff()))
        }
    }
}

/// A duration of whole days. A day is 24 hours; the windows of
/// `bembel_rules` do the calendar work of a time zone.
pub const fn days(count: i64) -> SignedDuration {
    SignedDuration::from_hours(count * 24)
}

/// A duration of whole weeks.
pub const fn weeks(count: i64) -> SignedDuration {
    days(count * 7)
}

/// Parses a plain duration, for example `15s`, `50ms`, `30d`, `1h 30m`
/// or `0`. The configuration file and the command line use this form.
///
/// A duration is a sum of parts. Each part is a number, with an optional
/// fraction, and a unit; white space can stand between the parts and
/// before a unit. The parts come in any order. The units are `ns`, `us`,
/// `ms`, `s`, `m`, `h`, `d`, `w`, `M` and `y`, and long names such as
/// `hours`. A day is 24 hours, a month 30.44 days and a year 365.25 days.
pub fn parse_duration(text: &str) -> Result<Duration, String> {
    let bad = || format!("{text:?} is not a duration like 30s or 1h 30m");
    if text == "0" {
        return Ok(Duration::ZERO);
    }
    let mut rest = text.trim_start();
    if rest.is_empty() {
        return Err(bad());
    }
    let digits = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let mut nanos: u128 = 0;
    while !rest.is_empty() {
        let (whole, after) = rest.split_at(digits(rest));
        if whole.is_empty() {
            return Err(bad());
        }
        let (fraction, after) = match after.strip_prefix('.') {
            Some(after) => after.split_at(digits(after)),
            None => ("", after),
        };
        let after = after.trim_start();
        let (unit, after) = after.split_at(
            after
                .find(|c: char| !c.is_alphabetic())
                .unwrap_or(after.len()),
        );
        let per_unit = UNITS
            .iter()
            .find(|(names, _)| names.contains(&unit))
            .map(|(_, nanos)| *nanos)
            .ok_or_else(bad)?;
        // The number as an integer of `scale` parts of the unit.
        let scale = 10u128
            .checked_pow(u32::try_from(fraction.len()).map_err(|_| bad())?)
            .ok_or_else(bad)?;
        let number: u128 = format!("{whole}{fraction}").parse().map_err(|_| bad())?;
        let part = number.checked_mul(per_unit).ok_or_else(bad)?;
        if part % scale != 0 {
            return Err(format!("{text:?} has a part below a nanosecond"));
        }
        nanos = nanos.checked_add(part / scale).ok_or_else(bad)?;
        rest = after.trim_start();
    }
    let seconds = u64::try_from(nanos / NANOS_PER_SECOND).map_err(|_| bad())?;
    let rest = u32::try_from(nanos % NANOS_PER_SECOND).map_err(|_| bad())?;
    Ok(Duration::new(seconds, rest))
}

/// The units of [`parse_duration`] with their length in nanoseconds.
const UNITS: &[(&[&str], u128)] = &[
    (&["nanos", "nsec", "ns"], 1),
    (&["usec", "us", "µs"], 1_000),
    (&["millis", "msec", "ms"], 1_000_000),
    (&["seconds", "second", "secs", "sec", "s"], NANOS_PER_SECOND),
    (
        &["minutes", "minute", "min", "mins", "m"],
        60 * NANOS_PER_SECOND,
    ),
    (
        &["hours", "hour", "hr", "hrs", "h"],
        3_600 * NANOS_PER_SECOND,
    ),
    (&["days", "day", "d"], 86_400 * NANOS_PER_SECOND),
    (
        &["weeks", "week", "wk", "wks", "w"],
        604_800 * NANOS_PER_SECOND,
    ),
    (&["months", "month", "M"], 2_630_016 * NANOS_PER_SECOND),
    (
        &["years", "year", "yr", "yrs", "y"],
        31_557_600 * NANOS_PER_SECOND,
    ),
];

const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// Writes a duration in the form of [`parse_duration`], for example
/// `30d` or `1m 30s`.
pub fn format_duration(duration: Duration) -> String {
    let mut rest = duration.as_millis();
    let mut parts = Vec::new();
    for (unit, length) in [
        ("d", 86_400_000),
        ("h", 3_600_000),
        ("m", 60_000),
        ("s", 1_000),
    ] {
        let count = rest / length;
        if count > 0 {
            parts.push(format!("{count}{unit}"));
            rest %= length;
        }
    }
    if rest > 0 || parts.is_empty() {
        parts.push(format!("{rest}ms"));
    }
    parts.join(" ")
}

/// Parses a time of day in the form `HH:MM`, as the start of a window.
/// The hour and the minute have one or two digits, each after optional
/// white space: `2:30` and ` 02:30` are `02:30`. Stored windows use
/// these forms too.
pub fn parse_clock_time(text: &str) -> Option<jiff::civil::Time> {
    let (hours, minutes) = text.split_once(':')?;
    let number = |part: &str| -> Option<i8> {
        let digits = part.trim_start();
        let valid = (1..=2).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
        valid.then(|| digits.parse().ok()).flatten()
    };
    jiff::civil::Time::new(number(hours)?, number(minutes)?, 0, 0).ok()
}

/// The source of the current time.
pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Timestamp;
}

/// The clock of the operating system.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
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
pub fn parse_iso_duration(text: &str) -> Option<SignedDuration> {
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
    Some(SignedDuration::from_secs(seconds))
}

/// Writes a duration in ISO 8601 form with days, hours, minutes and seconds.
pub fn format_iso_duration(duration: SignedDuration) -> String {
    let mut seconds = duration.as_secs().max(0);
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
    fn the_text_form_has_3_6_or_9_fraction_digits() {
        for (input, text) in [
            ("2026-12-07T08:30:00Z", "2026-12-07T08:30:00Z"),
            ("2026-12-07T08:30:00.000Z", "2026-12-07T08:30:00Z"),
            ("2026-12-07T08:30:00.5Z", "2026-12-07T08:30:00.500Z"),
            ("2026-12-07T08:30:00.12Z", "2026-12-07T08:30:00.120Z"),
            ("2026-12-07T08:30:00.0005Z", "2026-12-07T08:30:00.000500Z"),
            (
                "2026-12-07T08:30:00.123456789Z",
                "2026-12-07T08:30:00.123456789Z",
            ),
            (
                "2026-12-07T08:30:00.10000001Z",
                "2026-12-07T08:30:00.100000010Z",
            ),
            ("2026-12-07T09:30:00.25+01:00", "2026-12-07T08:30:00.250Z"),
            ("1969-12-31T23:59:59.5Z", "1969-12-31T23:59:59.500Z"),
        ] {
            let time: Timestamp = input.parse().unwrap();
            assert_eq!(time.to_string(), text, "{input}");
            assert_eq!(serde_json::to_value(time).unwrap(), text, "{input}");
            let back: Timestamp = serde_json::from_value(text.into()).unwrap();
            assert_eq!(back, time);
        }
    }

    #[test]
    fn time_arithmetic_stops_at_the_ends_of_the_range() {
        let now: Timestamp = "2026-12-07T08:30:00Z".parse().unwrap();
        let long = days(9_999_999);
        assert_eq!(now - long, Timestamp::MIN);
        assert_eq!(now + long, Timestamp::MAX);
        assert_eq!(now + -long, Timestamp::MIN);
        assert_eq!(now - -long, Timestamp::MAX);
        let mut later = now;
        later += long;
        assert_eq!(later, Timestamp::MAX);
        assert_eq!(now + days(1) - days(1), now);
        assert_eq!(
            Timestamp::MAX - Timestamp::MIN,
            Timestamp::MAX
                .to_jiff()
                .duration_since(Timestamp::MIN.to_jiff())
        );
    }

    #[test]
    fn plain_durations() {
        for (text, secs) in [
            ("15s", 15.0),
            ("30d", 2_592_000.0),
            ("1h 30m", 5_400.0),
            ("1h30m", 5_400.0),
            ("30m 1h", 5_400.0),
            ("1m 1m", 120.0),
            ("0.5s", 0.5),
            ("1.5h", 5_400.0),
            ("0", 0.0),
            ("0s", 0.0),
            (" 2 hours", 7_200.0),
            ("1 day 2 hrs", 93_600.0),
            ("1y", 31_557_600.0),
            ("2w", 1_209_600.0),
            ("250us", 0.00025),
        ] {
            assert_eq!(parse_duration(text).unwrap().as_secs_f64(), secs, "{text}");
        }
        assert_eq!(parse_duration("1ns").unwrap(), Duration::from_nanos(1));
        for bad in [
            "",
            " ",
            "soon",
            "-5s",
            "15",
            "s",
            "1h,30m",
            "1.5ns",
            "PT1H",
            "1h x",
            "00 ",
            "1e3s",
            "99999999999999999999999999999999999999y",
        ] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
        assert_eq!(format_duration(Duration::from_secs(2_592_000)), "30d");
        assert_eq!(format_duration(Duration::from_millis(50)), "50ms");
        assert_eq!(format_duration(Duration::from_secs(90)), "1m 30s");
        assert_eq!(format_duration(Duration::ZERO), "0ms");
        let text = format_duration(Duration::from_millis(90_061_500));
        assert_eq!(
            parse_duration(&text).unwrap(),
            Duration::from_millis(90_061_500)
        );
    }

    #[test]
    fn iso_durations() {
        assert_eq!(parse_iso_duration("P14D"), Some(days(14)));
        assert_eq!(
            parse_iso_duration("PT10M"),
            Some(SignedDuration::from_mins(10))
        );
        assert_eq!(
            parse_iso_duration("P1DT2H"),
            Some(SignedDuration::from_hours(26))
        );
        assert_eq!(parse_iso_duration("P1W"), Some(weeks(1)));
        for bad in ["", "P", "PT", "14D", "P1M", "P1Y", "PT1H1H", "PT5", "P-1D"] {
            assert_eq!(parse_iso_duration(bad), None, "{bad}");
        }
        for good in ["02:30", "2:30", " 02:30", "2: 30", "\t2:30"] {
            assert_eq!(
                parse_clock_time(good).map(|t| t.to_string()),
                Some("02:30:00".to_owned()),
                "{good:?}"
            );
        }
        assert_eq!(
            parse_clock_time("23:5").map(|t| t.to_string()),
            Some("23:05:00".to_owned())
        );
        for bad in [
            "25:00", "02:60", "0230", "02:30:00", "123:00", "02 :30", "02:30 ", "+2:30", ":30",
            "2:",
        ] {
            assert!(parse_clock_time(bad).is_none(), "{bad:?}");
        }
        assert_eq!(format_iso_duration(days(14)), "P14D");
        assert_eq!(
            format_iso_duration(SignedDuration::from_secs(9000)),
            "PT2H30M"
        );
        assert_eq!(format_iso_duration(SignedDuration::ZERO), "PT0S");
    }
}
