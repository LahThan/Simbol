//! The days a repeating event falls on: RRULE of RFC 5545, for events that
//! repeat daily or less often.

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, Weekday};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Every {
    Day,
    Week,
    Month,
    Year,
}

/// The last time it may be, told in UTC or as the event's own clock shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Until {
    Utc(NaiveDateTime),
    Clock(NaiveDateTime),
}

#[derive(Debug)]
pub struct Rule {
    every: Every,
    interval: i64,
    count: Option<u32>,
    pub until: Option<Until>,
    week_start: Weekday,
    /// Weekdays; with a number, the first, second or last of them.
    days: Vec<(i32, Weekday)>,
    month_days: Vec<i32>,
    year_days: Vec<i32>,
    months: Vec<u32>,
    places: Vec<i32>,
}

fn weekday(s: &str) -> Option<Weekday> {
    Some(match s {
        "MO" => Weekday::Mon,
        "TU" => Weekday::Tue,
        "WE" => Weekday::Wed,
        "TH" => Weekday::Thu,
        "FR" => Weekday::Fri,
        "SA" => Weekday::Sat,
        "SU" => Weekday::Sun,
        _ => return None,
    })
}

/// Whole numbers from 1 (or -1) to `most`, by commas.
fn numbers(v: &str, most: i32) -> Option<Vec<i32>> {
    v.split(',').map(|n| n.trim().parse().ok().filter(|n: &i32| *n != 0 && n.abs() <= most)).collect()
}

fn until(v: &str) -> Option<Until> {
    let (v, utc) = v.strip_suffix('Z').map_or((v, false), |v| (v, true));
    if let Ok(day) = NaiveDate::parse_from_str(v, "%Y%m%d") {
        return Some(Until::Clock(day.and_hms_opt(23, 59, 59)?));
    }
    let at = NaiveDateTime::parse_from_str(v, "%Y%m%dT%H%M%S").ok()?;
    Some(if utc { Until::Utc(at) } else { Until::Clock(at) })
}

impl Rule {
    /// `None` for a rule that is wrong, or that this can't follow: more often
    /// than daily, or by the week's number or the hour.
    pub fn of(text: &str) -> Option<Rule> {
        let text = text.trim().to_ascii_uppercase();
        let parts = text.split(';').filter(|p| !p.is_empty()).map(|p| p.split_once('=')).collect::<Option<Vec<_>>>()?;
        let every = match parts.iter().find(|(k, _)| *k == "FREQ")?.1 {
            "DAILY" => Every::Day,
            "WEEKLY" => Every::Week,
            "MONTHLY" => Every::Month,
            "YEARLY" => Every::Year,
            _ => return None,
        };
        let mut r =
            Rule { every, interval: 1, count: None, until: None, week_start: Weekday::Mon, days: vec![], month_days: vec![], year_days: vec![], months: vec![], places: vec![] };
        for (k, v) in parts {
            match k {
                "FREQ" => {}
                "INTERVAL" => r.interval = v.parse::<u16>().ok().filter(|n| *n > 0)?.into(),
                "COUNT" => r.count = Some(v.parse().ok()?),
                "UNTIL" => r.until = Some(until(v)?),
                "WKST" => r.week_start = weekday(v)?,
                "BYDAY" => {
                    r.days = v
                        .split(',')
                        .map(|d| {
                            let d = d.trim();
                            let (n, name) = d.split_at_checked(d.len().checked_sub(2)?)?;
                            Some((if n.is_empty() { 0 } else { n.parse().ok().filter(|n: &i32| *n != 0 && n.abs() <= 53)? }, weekday(name)?))
                        })
                        .collect::<Option<_>>()?;
                }
                "BYMONTHDAY" => r.month_days = numbers(v, 31)?,
                "BYYEARDAY" => r.year_days = numbers(v, 366)?,
                "BYMONTH" => r.months = numbers(v, 12)?.into_iter().map(|m| u32::try_from(m).ok()).collect::<Option<_>>()?,
                "BYSETPOS" => r.places = numbers(v, 366)?,
                k if k.starts_with("BY") => return None,
                _ => {}
            }
        }
        Some(r)
    }

    /// What isn't said goes by the first time.
    fn filled(mut self, first: NaiveDate) -> Rule {
        if self.days.is_empty() && self.month_days.is_empty() && self.year_days.is_empty() {
            match self.every {
                Every::Year => {
                    if self.months.is_empty() {
                        self.months = vec![first.month()];
                    }
                    self.month_days = vec![first.day() as i32];
                }
                Every::Month => self.month_days = vec![first.day() as i32],
                Every::Week => self.days = vec![(0, first.weekday())],
                Every::Day => {}
            }
        }
        self
    }

    /// The `k`th day, week, month or year from the one `first` is in: its
    /// first day, and the day after it.
    fn period(&self, first: NaiveDate, k: i64) -> Option<(NaiveDate, NaiveDate)> {
        let k = k.checked_mul(self.interval)?;
        let month = |n: i64| NaiveDate::from_ymd_opt(i32::try_from(n.div_euclid(12)).ok()?, n.rem_euclid(12) as u32 + 1, 1);
        match self.every {
            Every::Day => {
                let day = first.checked_add_signed(Duration::try_days(k)?)?;
                Some((day, day.succ_opt()?))
            }
            Every::Week => {
                let start = first.week(self.week_start).checked_first_day()?.checked_add_signed(Duration::try_days(k.checked_mul(7)?)?)?;
                Some((start, start.checked_add_signed(Duration::days(7))?))
            }
            Every::Month => {
                let n = i64::from(first.year()) * 12 + i64::from(first.month0()) + k;
                Some((month(n)?, month(n + 1)?))
            }
            Every::Year => {
                let y = i32::try_from(i64::from(first.year()) + k).ok()?;
                Some((NaiveDate::from_ymd_opt(y, 1, 1)?, NaiveDate::from_ymd_opt(y.checked_add(1)?, 1, 1)?))
            }
        }
    }

    /// Whether the rule's `BY…` parts take `day`.
    fn takes(&self, day: NaiveDate) -> bool {
        let of_month = month_length(day);
        let of_year = if day.leap_year() { 366 } else { 365 };
        let is = |list: &[i32], n: i32, length: i32| list.is_empty() || list.contains(&n) || list.contains(&(n - length - 1));
        (self.months.is_empty() || self.months.contains(&day.month()))
            && is(&self.month_days, day.day() as i32, of_month)
            && is(&self.year_days, day.ordinal() as i32, of_year)
            && (self.days.is_empty() || self.days.iter().any(|(n, w)| *w == day.weekday() && self.is_nth(*n, day, of_month, of_year)))
    }

    /// Whether `day` is the `n`th of its weekday in the month, or in the year
    /// for a yearly rule that names no month.
    fn is_nth(&self, n: i32, day: NaiveDate, of_month: i32, of_year: i32) -> bool {
        if n == 0 || matches!(self.every, Every::Day | Every::Week) {
            return true;
        }
        let (at, length) = if self.every == Every::Year && self.months.is_empty() { (day.ordinal0() as i32, of_year) } else { (day.day0() as i32, of_month) };
        if n > 0 { at / 7 + 1 == n } else { (length - 1 - at) / 7 + 1 == -n }
    }

    /// The times from `from` to `to` the rule gives to an event first on
    /// `first`, at most `most`. `utc` tells one of them in UTC.
    pub fn times(self, first: NaiveDateTime, from: NaiveDateTime, to: NaiveDateTime, most: usize, utc: &dyn Fn(NaiveDateTime) -> Option<NaiveDateTime>) -> Vec<NaiveDateTime> {
        let r = self.filled(first.date());
        let mut left = r.count;
        let mut out = Vec::new();
        // Counted ones must be counted from the first; others can start near.
        let length = match r.every {
            Every::Day => 1,
            Every::Week => 7,
            Every::Month => 31,
            Every::Year => 366,
        };
        let skipped = if left.is_some() { 0 } else { ((from - first).num_days() / (length * r.interval) - 1).max(0) };
        for k in skipped.. {
            let Some((start, end)) = r.period(first.date(), k) else { break };
            if start > to.date() {
                break;
            }
            // The first week begins with the event: BYSETPOS counts from there.
            let start = if r.every == Every::Week { start.max(first.date()) } else { start };
            let days: Vec<NaiveDate> = start.iter_days().take_while(|d| *d < end).filter(|d| r.takes(*d)).collect();
            let n = days.len() as i32;
            let placed = |i: i32| r.places.is_empty() || r.places.contains(&(i + 1)) || r.places.contains(&(i - n));
            for (_, day) in days.iter().enumerate().filter(|(i, _)| placed(*i as i32)) {
                let at = day.and_time(first.time());
                if at < first {
                    continue;
                }
                let over = match r.until {
                    Some(Until::Clock(last)) => at > last,
                    Some(Until::Utc(last)) => utc(at).is_none_or(|u| u > last),
                    None => false,
                };
                if over || at > to || left == Some(0) || out.len() >= most {
                    return out;
                }
                left = left.map(|n| n - 1);
                if at >= from {
                    out.push(at);
                }
            }
        }
        out
    }
}

fn month_length(day: NaiveDate) -> i32 {
    i32::from(day.num_days_in_month())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(9, 30, 0).unwrap()
    }

    /// What the `rrule` crate makes of it (for the tests only).
    fn theirs(rule: &str, first: NaiveDateTime, from: NaiveDateTime, to: NaiveDateTime) -> Option<Vec<NaiveDateTime>> {
        let utc = |t: NaiveDateTime| t.and_utc().with_timezone(&rrule::Tz::UTC);
        let r: rrule::RRule<rrule::Unvalidated> = rule.parse().ok()?;
        let set = rrule::RRuleSet::new(utc(first)).rrule(r.validate(utc(first)).ok()?).after(utc(from)).before(utc(to));
        Some(set.all(1000).dates.into_iter().map(|d| d.naive_utc()).collect())
    }

    fn ours(rule: &str, first: NaiveDateTime, from: NaiveDateTime, to: NaiveDateTime) -> Vec<NaiveDateTime> {
        Rule::of(rule).unwrap_or_else(|| panic!("{rule}")).times(first, from, to, 1000, &Some)
    }

    #[test]
    fn the_rules_calendars_write_give_the_right_days() {
        let (from, to) = (at(2026, 1, 1), at(2026, 12, 31));
        let days = |rule: &str, first| ours(rule, first, from, to).into_iter().map(|t| (t.month(), t.day())).collect::<Vec<_>>();
        assert_eq!(days("FREQ=WEEKLY;BYDAY=MO,WE;COUNT=4", at(2026, 12, 7)), [(12, 7), (12, 9), (12, 14), (12, 16)]);
        assert_eq!(days("FREQ=WEEKLY;INTERVAL=2;BYDAY=TU", at(2026, 12, 1)), [(12, 1), (12, 15), (12, 29)]);
        assert_eq!(days("FREQ=MONTHLY;BYDAY=-1FR;UNTIL=20260430", at(2026, 1, 30)), [(1, 30), (2, 27), (3, 27), (4, 24)]);
        // No 31st in half of the months.
        assert_eq!(days("FREQ=MONTHLY", at(2026, 1, 31)).len(), 7);
        assert_eq!(days("FREQ=MONTHLY;BYMONTHDAY=-1;COUNT=2", at(2026, 2, 1)), [(2, 28), (3, 31)]);
        // The last working day of the month.
        assert_eq!(days("FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1;COUNT=2", at(2026, 1, 1)), [(1, 30), (2, 27)]);
        assert_eq!(days("FREQ=YEARLY;BYMONTH=11;BYDAY=4TH", at(2020, 11, 26)), [(11, 26)]);
    }

    #[test]
    fn wrong_rules_and_those_it_cannot_follow_are_none() {
        for rule in ["", "FREQ=SOMETIMES", "FREQ=HOURLY", "INTERVAL=2", "FREQ=DAILY;INTERVAL=0", "FREQ=WEEKLY;BYDAY=XX", "FREQ=WEEKLY;BYDAY=é", "FREQ=YEARLY;BYWEEKNO=3", "FREQ=DAILY;BYHOUR=3", "FREQ=MONTHLY;BYMONTHDAY=0", "FREQ=DAILY;COUNT=x", "FREQ"] {
            assert!(Rule::of(rule).is_none(), "{rule}");
        }
    }

    /// Thousands of made-up rules: the same days as the `rrule` crate.
    #[test]
    fn every_rule_gives_what_the_rrule_crate_gives() {
        let mut seed = 0x2545_F491u32;
        let mut pick = |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % n
        };
        const DAYS: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
        let mut compared = 0;
        for _ in 0..6000 {
            let first = at(2018 + pick(10) as i32, 1 + pick(12), 1 + pick(28)) + Duration::days(pick(4).into());
            let freq = ["DAILY", "WEEKLY", "MONTHLY", "YEARLY"][pick(4) as usize];
            let mut rule = format!("FREQ={freq};INTERVAL={}", 1 + pick(4));
            match pick(4) {
                0 => rule += &format!(";COUNT={}", 1 + pick(40)),
                1 => rule += &format!(";UNTIL={}Z", at(2026 + pick(3) as i32, 1 + pick(12), 1 + pick(28)).format("%Y%m%dT%H%M%S")),
                _ => {}
            }
            if pick(3) == 0 {
                rule += &format!(";BYMONTH={},{}", 1 + pick(6), 7 + pick(6));
            }
            let mut by = false;
            match pick(5) {
                0 | 1 => {
                    let nth = matches!(freq, "MONTHLY" | "YEARLY") && pick(2) == 0;
                    let n = if nth { ["1", "2", "-1", "-2", "4"][pick(5) as usize] } else { "" };
                    let d = pick(6) as usize;
                    rule += &format!(";BYDAY={n}{},{n}{}", DAYS[d], DAYS[d + 1]);
                    by = true;
                }
                2 if freq != "WEEKLY" => {
                    rule += &format!(";BYMONTHDAY={},{}", 1 + pick(31), -1 - pick(5) as i32);
                    by = true;
                }
                3 if freq == "YEARLY" => {
                    rule += &format!(";BYYEARDAY={},-1", 1 + pick(365));
                    by = true;
                }
                _ => {}
            }
            if by && freq != "DAILY" && pick(3) == 0 {
                rule += &format!(";BYSETPOS={}", ["1", "-1", "2"][pick(3) as usize]);
            }
            if pick(3) == 0 {
                rule += ";WKST=SU";
            }
            let (from, to) = (at(2026, 1 + pick(12), 1), at(2028, 1 + pick(12), 28));
            let Some(want) = theirs(&rule, first, from, to) else { continue };
            assert_eq!(ours(&rule, first, from, to), want, "{rule} from {first}");
            compared += 1;
        }
        assert!(compared > 5000, "{compared}");
    }
}
