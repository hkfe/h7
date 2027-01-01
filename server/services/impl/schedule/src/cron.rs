//! Five-field cron lines, in UTC: minute, hour, day of month, month, day
//! of week. A field is `*`, a number, a range `a-b`, any of those with a
//! step `/n`, or a list of them joined by commas. Day of week is 0 to 7,
//! both 0 and 7 being Sunday. When both day fields are restricted, a day
//! that matches either runs, as in every cron.

use h7_services_api::errors::ScheduleError;

const MINUTE_MS: u64 = 60_000;
const DAY_MINUTES: i64 = 1440;
/// How far ahead `next_after` looks: a line such as `0 0 29 2 *` runs once
/// in four years, so five always find one if there is one.
const HORIZON_DAYS: i64 = 5 * 366;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u32,
    days: u32,
    months: u16,
    weekdays: u8,
    /// Whether the day of month and the day of week start with `*`.
    any_day: bool,
    any_weekday: bool,
}

impl Cron {
    /// Reads a cron line. The error says what is wrong with it.
    pub fn parse(line: &str) -> Result<Cron, ScheduleError> {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let &[minute, hour, day, month, weekday] = &fields[..] else {
            return Err(ScheduleError::ScheduleBadSpec {
                why: format!("a cron line has 5 fields, this one has {}", fields.len()),
            });
        };
        let mut weekdays = field(weekday, 0, 7, "day of week")?;
        if weekdays & (1 << 7) != 0 {
            weekdays |= 1;
        }
        let cron = Cron {
            minutes: field(minute, 0, 59, "minute")?,
            hours: u32::try_from(field(hour, 0, 23, "hour")?).unwrap_or(0),
            days: u32::try_from(field(day, 1, 31, "day of month")?).unwrap_or(0),
            months: u16::try_from(field(month, 1, 12, "month")?).unwrap_or(0),
            weekdays: u8::try_from(weekdays & 0x7f).unwrap_or(0),
            any_day: day.starts_with('*'),
            any_weekday: weekday.starts_with('*'),
        };
        Ok(cron)
    }

    /// The first time it runs after `t_ms` (at a whole minute, strictly
    /// later), or `None` when it never runs in the next five years.
    pub fn next_after(&self, t_ms: u64) -> Option<u64> {
        let start = i64::try_from(t_ms / MINUTE_MS).ok()? + 1;
        let end = start + HORIZON_DAYS * DAY_MINUTES;
        let mut m = start;
        while m < end {
            let day = m.div_euclid(DAY_MINUTES);
            let (y, month, d) = civil(day);
            if self.months & (1 << month) == 0 {
                let (y, month) = if month == 12 {
                    (y + 1, 1)
                } else {
                    (y, month + 1)
                };
                m = days_from_civil(y, month, 1) * DAY_MINUTES;
                continue;
            }
            if !self.day_runs(d, weekday(day)) {
                m = (day + 1) * DAY_MINUTES;
                continue;
            }
            let hour = m.rem_euclid(DAY_MINUTES) / 60;
            if self.hours & (1 << hour) == 0 {
                m = (m.div_euclid(60) + 1) * 60;
                continue;
            }
            if self.minutes & (1 << m.rem_euclid(60)) == 0 {
                m += 1;
                continue;
            }
            return u64::try_from(m).ok().map(|m| m * MINUTE_MS);
        }
        None
    }

    fn day_runs(&self, day: u32, weekday: u32) -> bool {
        let by_day = self.days & (1 << day) != 0;
        let by_weekday = self.weekdays & (1 << weekday) != 0;
        match (self.any_day, self.any_weekday) {
            (true, true) => true,
            (false, true) => by_day,
            (true, false) => by_weekday,
            (false, false) => by_day || by_weekday,
        }
    }
}

/// One field as a bit per value it holds.
fn field(text: &str, min: u32, max: u32, what: &str) -> Result<u64, ScheduleError> {
    let bad = || ScheduleError::ScheduleBadSpec {
        why: format!("{text:?} is not a valid {what} (it takes {min} to {max})"),
    };
    let mut bits = 0u64;
    for item in text.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((range, step)) => (range, step.parse::<u32>().map_err(|_| bad())?),
            None => (item, 1),
        };
        if step == 0 || step > max {
            return Err(bad());
        }
        let (lo, hi) = if range == "*" {
            (min, max)
        } else if let Some((lo, hi)) = range.split_once('-') {
            (
                lo.parse::<u32>().map_err(|_| bad())?,
                hi.parse::<u32>().map_err(|_| bad())?,
            )
        } else {
            let at = range.parse::<u32>().map_err(|_| bad())?;
            // `5/15` runs from 5 to the end, every 15.
            (at, if item.contains('/') { max } else { at })
        };
        if lo < min || hi > max || lo > hi {
            return Err(bad());
        }
        let mut v = lo;
        while v <= hi {
            bits |= 1 << v;
            let Some(n) = v.checked_add(step) else { break };
            v = n;
        }
    }
    Ok(bits)
}

/// 0 for Sunday. Day 0 (1 January 1970) was a Thursday.
fn weekday(day: i64) -> u32 {
    u32::try_from((day + 4).rem_euclid(7)).unwrap_or(0)
}

/// The date of a day since the epoch (Howard Hinnant's `civil_from_days`).
fn civil(day: i64) -> (i64, u32, u32) {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        y,
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

/// The day since the epoch of a date (Howard Hinnant's `days_from_civil`).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip() {
        for day in [-1, 0, 59, 60, 365, 10_957, 19_723, 20_000, 50_000] {
            let (y, m, d) = civil(day);
            assert_eq!(days_from_civil(y, m, d), day, "{y}-{m}-{d}");
        }
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(11_016), (2000, 2, 29));
    }
}
