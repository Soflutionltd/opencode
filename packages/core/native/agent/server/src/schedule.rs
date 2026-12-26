//! When an automation runs. Times are read as `packages/core/src/automation.ts` and Effect's `Cron`
//! read them.
use jiff::{Timestamp, ToSpan, civil, tz::TimeZone};
use std::collections::BTreeSet;

const DAYS: usize = 40 * 366;

/// Milliseconds in a text such as "5 minutes", which must be more than none.
pub fn duration(text: &str) -> Option<i64> {
    let (count, unit) = text.trim().split_once(char::is_whitespace)?;
    let plain = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let (whole, part) = count.split_once('.').unwrap_or((count, "0"));
    if !plain(whole) || !plain(part) {
        return None;
    }
    let unit = match unit.trim_start() {
        "milli" | "millis" => 1.0,
        "second" | "seconds" => 1000.0,
        "minute" | "minutes" => 60_000.0,
        "hour" | "hours" => 3_600_000.0,
        "day" | "days" => 86_400_000.0,
        "week" | "weeks" => 604_800_000.0,
        _ => return None,
    };
    let length = count.parse::<f64>().ok()? * unit;
    (1.0..1e15).contains(&length).then_some(length as i64)
}

/// The rest of a text such as "in 10 minutes".
pub fn relative(text: &str) -> Option<&str> {
    let text = text.trim();
    let start = text.get(..2)?;
    let rest = &text[2..];
    (start.eq_ignore_ascii_case("in") && rest.starts_with(char::is_whitespace))
        .then(|| rest.trim_start())
}

/// A time from now, an instant with its offset, or a time as clocks show it in `zone`.
pub fn time(text: &str, zone: &TimeZone, now: i64) -> Option<i64> {
    if let Some(length) = relative(text) {
        return now.checked_add(duration(length)?);
    }
    let text = text.trim();
    if let Ok(instant) = text.parse::<Timestamp>() {
        return Some(instant.as_millisecond());
    }
    let shown = text.parse::<civil::DateTime>().ok()?;
    let zoned = zone.to_zoned_datetime(shown).ok()?;
    Some(zoned.timestamp().as_millisecond())
}

pub fn iso(at: i64) -> String {
    let instant = Timestamp::from_millisecond(at).unwrap_or_default();
    format!("{instant:.3}")
}

/// The instant as clocks show it there, with the offset.
pub fn shown(at: i64, zone: &str) -> String {
    let instant = Timestamp::from_millisecond(at).unwrap_or_default();
    match TimeZone::get(zone) {
        Ok(zone) => instant
            .to_zoned_datetime(zone)
            .strftime("%Y-%m-%dT%H:%M:%S%:z")
            .to_string(),
        Err(_) => iso(at),
    }
}

/// The named zone, or the one of this computer.
pub fn zone(name: Option<&str>) -> Result<(String, TimeZone), String> {
    let Some(name) = name else {
        let zone = TimeZone::system();
        let name = zone.iana_name().unwrap_or("UTC").to_owned();
        return Ok((name, zone));
    };
    let zone = TimeZone::get(name).map_err(|_| format!("Unknown time zone: {name}"))?;
    Ok((zone.iana_name().unwrap_or(name).to_owned(), zone))
}

struct Field {
    least: i8,
    most: i8,
    names: &'static [&'static str],
}

const MONTHS: &[&str] = &[
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const WEEKDAYS: &[&str] = &["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// The values a field allows, and whether it starts with `*`. No value means all of them.
struct Allowed(BTreeSet<i8>, bool);

impl Allowed {
    fn takes(&self, value: i8) -> bool {
        self.0.is_empty() || self.0.contains(&value)
    }
}

impl Field {
    fn number(&self, text: &str) -> Result<i8, String> {
        let known = self.names.iter();
        let known = known.zip(self.least..).find(|(name, _)| **name == text);
        let number = match known {
            Some((_, number)) => number,
            None if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) => {
                return Err("Expected a positive integer".into());
            }
            None => text.parse().unwrap_or(i8::MAX),
        };
        if number < self.least || number > self.most {
            return Err(format!(
                "Expected a value between {} and {}",
                self.least, self.most
            ));
        }
        Ok(number)
    }

    fn read(&self, text: &str) -> Result<Allowed, String> {
        let text = text.to_ascii_lowercase();
        let mut allowed = BTreeSet::new();
        let first = text.split(',').next().unwrap_or_default();
        let wild = first.split('/').next() == Some("*");
        let every = matches!(first, "*" | "*/1");
        for part in text.split(',') {
            let (range, step) = match part.split_once('/') {
                None => (part, None),
                Some((range, step)) => {
                    let digits = !step.is_empty() && step.bytes().all(|byte| byte.is_ascii_digit());
                    if !digits {
                        return Err("Expected step value to be a positive integer".into());
                    }
                    let step = step.parse::<i8>().unwrap_or(i8::MAX);
                    if step < 1 {
                        return Err("Expected step value to be greater than 0".into());
                    }
                    if step > self.most {
                        return Err(format!(
                            "Expected step value to be less than or equal to {}",
                            self.most
                        ));
                    }
                    (range, Some(step))
                }
            };
            let (from, to) = match (range, range.split_once('-')) {
                ("*", _) => (self.least, self.most),
                (_, Some((from, to))) => (self.number(from)?, self.number(to)?),
                (_, None) => {
                    let from = self.number(range)?;
                    (from, if step.is_some() { self.most } else { from })
                }
            };
            if from > to {
                return Err("Invalid value range".into());
            }
            let step = usize::from(step.unwrap_or(1).unsigned_abs());
            allowed.extend((from..=to).step_by(step));
        }
        // All of them, whatever else is listed.
        if every {
            allowed.clear();
        }
        if self.most == 7 && allowed.remove(&7) {
            allowed.insert(0);
        }
        Ok(Allowed(allowed, wild))
    }
}

pub struct Cron {
    second: i8,
    minutes: Allowed,
    hours: Allowed,
    days: Allowed,
    months: Allowed,
    weekdays: Allowed,
}

impl Cron {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut fields = text.split_whitespace().collect::<Vec<_>>();
        if !matches!(fields.len(), 5 | 6) {
            return Err("Invalid number of segments in cron expression".into());
        }
        let field = |least, most, names| Field { least, most, names };
        let mut second = 0;
        if fields.len() == 6 {
            let seconds = field(0, 59, &[]).read(fields.remove(0))?;
            if seconds.0.len() != 1 {
                return Err("cron must run at most once a minute".into());
            }
            second = seconds.0.first().copied().unwrap_or_default();
        }
        Ok(Self {
            second,
            minutes: field(0, 59, &[]).read(fields[0])?,
            hours: field(0, 23, &[]).read(fields[1])?,
            days: field(1, 31, &[]).read(fields[2])?,
            months: field(1, 12, MONTHS).read(fields[3])?,
            weekdays: field(0, 7, WEEKDAYS).read(fields[4])?,
        })
    }

    fn on(&self, date: civil::Date) -> bool {
        let (day, weekday) = (&self.days, &self.weekdays);
        let by_day = day.takes(date.day());
        let by_weekday = weekday.takes(date.weekday().to_sunday_zero_offset());
        // Two restrictions widen each other, unless one is written as part of "every".
        let both = day.0.is_empty() || weekday.0.is_empty() || day.1 || weekday.1;
        self.months.takes(date.month())
            && if both {
                by_day && by_weekday
            } else {
                by_day || by_weekday
            }
    }

    /// The first time after `now`. A time that clocks show twice counts once. `None` when no date
    /// ever matches.
    pub fn next(&self, zone: &TimeZone, now: i64) -> Option<i64> {
        let start = Timestamp::from_millisecond(now).ok()?;
        // Clocks that go forward can bring in what the day before would have shown.
        let mut date = start.to_zoned_datetime(zone.clone()).date();
        for _ in 0..DAYS {
            if self.on(date) {
                let hours = (0..24).filter(|hour| self.hours.takes(*hour));
                let times = hours.flat_map(|hour| {
                    let minutes = (0..60).filter(|minute| self.minutes.takes(*minute));
                    minutes.map(move |minute| date.at(hour, minute, self.second, 0))
                });
                let times = times.filter_map(|time| zone.to_zoned_datetime(time).ok());
                let next = times
                    .map(|time| time.timestamp())
                    .filter(|time| *time > start)
                    .min();
                if let Some(next) = next {
                    return Some(next.as_millisecond());
                }
            }
            date = date.checked_add(1.day()).ok()?;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_times_are_read() {
        assert_eq!(duration("90 seconds"), Some(90_000));
        assert_eq!(duration("1.5 hours"), Some(5_400_000));
        for wrong in ["0 hours", "-1 hour", "5", "5m", "1e3 hours", "5 months"] {
            assert_eq!(duration(wrong), None, "{wrong}");
        }
        let zone = TimeZone::get("Europe/Paris").unwrap();
        let read = |text: &str| time(text, &zone, 1000).map(iso);
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(read("In 2 minutes"), some("1970-01-01T00:02:01.000Z"));
        assert_eq!(read("2026-10-27T09:00"), some("2026-10-27T08:00:00.000Z"));
        assert_eq!(read("2026-07-01"), some("2026-06-30T22:00:00.000Z"));
        assert_eq!(read("2026-10-27T09:00Z"), some("2026-10-27T09:00:00.000Z"));
        assert_eq!(
            read("2026-10-27T09:00:05-0500"),
            some("2026-10-27T14:00:05.000Z")
        );
        assert_eq!(read("tomorrow"), None);
        assert_eq!(
            shown(0, "Asia/Kolkata"),
            "1970-01-01T05:30:00+05:30".to_owned()
        );
    }

    #[test]
    fn cron_expressions_find_their_next_time() {
        let next = |cron: &str, zone: &str, from: &str| {
            let zone = TimeZone::get(zone).unwrap();
            let from = from.parse::<Timestamp>().unwrap().as_millisecond();
            Cron::parse(cron).unwrap().next(&zone, from).map(iso)
        };
        let some = |text: &str| Some(format!("{text}:00.000Z"));
        let friday = "2026-01-02T12:00Z";
        assert_eq!(
            next("0 9 * * MON-fri", "UTC", friday),
            some("2026-01-05T09:00")
        );
        assert_eq!(
            next("*/20 * * * *", "UTC", friday),
            some("2026-01-02T12:20")
        );
        assert_eq!(next("0 0 13 * 5", "UTC", friday), some("2026-01-09T00:00"));
        assert_eq!(next("0 0 13 * *", "UTC", friday), some("2026-01-13T00:00"));
        assert_eq!(next("0 0 * * 7", "UTC", friday), some("2026-01-04T00:00"));
        assert_eq!(next("0 0 29 2 *", "UTC", friday), some("2028-02-29T00:00"));
        assert_eq!(next("0 0 30 2 *", "UTC", friday), None);
        // Clocks go back from 03:00 to 02:00 at 01:00 UTC. The second 02:00 is not another one.
        let paris = "Europe/Paris";
        assert_eq!(
            next("0 2 * * *", paris, "2026-10-25T00:00Z"),
            some("2026-10-26T01:00")
        );
        assert_eq!(
            next("0 * * * *", paris, "2026-10-25T00:30Z"),
            some("2026-10-25T02:00")
        );
        for wrong in [
            "* * * *",
            "60 * * * *",
            "a * * * *",
            "5-1 * * * *",
            "*/0 * * * *",
            "* * * * * *",
        ] {
            assert!(Cron::parse(wrong).is_err(), "{wrong}");
        }
    }
}
