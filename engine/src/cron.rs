//! "0 9 * * 1-5": the five fields that everybody knows, and what they say in plain words.

use crate::time::{DAY, HOUR, MINUTE, WEEKDAYS, Wall};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u64,
    days: u64,
    months: u64,
    weekdays: u64,
    /// With both kinds of days given, one of them is enough. That is how cron has always done it.
    either: bool,
}

const NAMES: [(&str, u32); 19] = [
    ("jan", 1),
    ("feb", 2),
    ("mar", 3),
    ("apr", 4),
    ("may", 5),
    ("jun", 6),
    ("jul", 7),
    ("aug", 8),
    ("sep", 9),
    ("oct", 10),
    ("nov", 11),
    ("dec", 12),
    ("sun", 0),
    ("mon", 1),
    ("tue", 2),
    ("wed", 3),
    ("thu", 4),
    ("fri", 5),
    ("sat", 6),
];

fn field(text: &str, name: &str, from: u32, to: u32) -> Result<u64, String> {
    let bad = || format!("“{text}” is no {name}. It goes from {from} to {to}.");
    let one = |t: &str| -> Result<u32, String> {
        let low = t.to_ascii_lowercase();
        let names = if name == "month" { &NAMES[..12] } else { &NAMES[12..] };
        let named = matches!(name, "month" | "weekday").then(|| names.iter().find(|n| n.0 == low)).flatten();
        let n = named.map_or_else(|| t.parse().map_err(|_| bad()), |n| Ok(n.1))?;
        if n < from || n > to { Err(bad()) } else { Ok(n) }
    };
    let mut set = 0;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().ok().filter(|s| *s > 0).ok_or_else(bad)?),
            None => (part, 1),
        };
        let (a, b) = match range.split_once('-') {
            _ if range == "*" => (from, to),
            Some((a, b)) => (one(a)?, one(b)?),
            None if step > 1 => (one(range)?, to),
            None => (one(range)?, one(range)?),
        };
        if a > b {
            return Err(bad());
        }
        for n in (a..=b).step_by(step as usize) {
            set |= 1 << n;
        }
    }
    Ok(set)
}

impl Cron {
    pub fn read(text: &str) -> Result<Self, String> {
        let parts: Vec<&str> = text.split_whitespace().collect();
        let [minutes, hours, days, months, weekdays] = parts[..] else {
            return Err("Five parts are needed: minute, hour, day, month and weekday.".into());
        };
        let mut week = field(weekdays, "weekday", 0, 7)?;
        // Sunday is 0 and 7.
        week = (week | (week >> 7)) & 0x7f;
        let made = Self {
            minutes: field(minutes, "minute", 0, 59)?,
            hours: field(hours, "hour", 0, 23)?,
            days: field(days, "day", 1, 31)?,
            months: field(months, "month", 1, 12)?,
            weekdays: week,
            either: !days.starts_with('*') && !weekdays.starts_with('*'),
        };
        if made.next(0, 0).is_none() {
            return Err("That day never comes.".into());
        }
        Ok(made)
    }

    fn on(&self, w: &Wall) -> bool {
        let (day, week) = (self.days >> w.day & 1 == 1, self.weekdays >> w.weekday() & 1 == 1);
        self.months >> w.month & 1 == 1 && if self.either { day || week } else { day && week }
    }

    /// The first time after this one.
    #[must_use]
    pub fn next(&self, after: i64, east: i32) -> Option<i64> {
        let mut t = after - after.rem_euclid(MINUTE) + MINUTE;
        // The rarest is a 29th of February on one weekday.
        let end = after + 30 * 366 * DAY;
        while t < end {
            let w = Wall::at(t, east);
            let midnight = Wall { hour: 0, minute: 0, second: 0, ..w }.ms(east);
            if !self.on(&w) {
                t = midnight + DAY;
            } else if self.hours >> w.hour & 1 == 0 {
                t = midnight + (i64::from(w.hour) + 1) * HOUR;
            } else if self.minutes >> w.minute & 1 == 0 {
                t += MINUTE;
            } else {
                return Some(t);
            }
        }
        None
    }

    /// What it means, if there are short words for it.
    #[must_use]
    pub fn say(&self) -> String {
        let all = |set: u64, from: u32, to: u32| (from..=to).all(|n| set >> n & 1 == 1);
        let list = |set: u64| (0..64).filter(|n| set >> n & 1 == 1).collect::<Vec<u32>>();
        let (m, h) = (list(self.minutes), list(self.hours));
        let gap = |v: &[u32], round: u32| {
            let step = if v.len() > 1 { v[1] - v[0] } else { round };
            (v[0] == 0 && v.len() as u32 * step == round && v.windows(2).all(|p| p[1] - p[0] == step)).then_some(step)
        };
        let time = if let ([m], true) = (&m[..], h.len() <= 3) {
            let all: Vec<String> = h.iter().map(|h| format!("{h:02}:{m:02}")).collect();
            format!("at {}", join(&all))
        } else if all(self.hours, 0, 23) {
            match (&m[..], gap(&m, 60)) {
                (_, Some(1)) => "every minute".into(),
                (_, Some(60)) => "every hour".into(),
                (_, Some(n)) => format!("every {n} minutes"),
                ([m], _) => format!("every hour at :{m:02}"),
                _ => format!("{} times an hour", m.len()),
            }
        } else if let (true, Some(n)) = (h.windows(2).all(|p| p[1] - p[0] == 1), gap(&m, 60)) {
            let every = if n == 60 { "every hour".into() } else { format!("every {n} minutes") };
            let last = h[h.len() - 1];
            format!("{every} from {:02}:00 to {:02}:{:02}", h[0], last, m[m.len() - 1])
        } else {
            format!("{} times a day", h.len() * m.len())
        };
        let day = if self.either {
            "on some days".into()
        } else if !all(self.days, 1, 31) {
            let d: Vec<String> = list(self.days).iter().map(ToString::to_string).collect();
            format!("on day {} of the month", join(&d))
        } else if self.weekdays == 0b011_1110 {
            "Monday to Friday".into()
        } else if self.weekdays != 0x7f {
            let d: Vec<String> = list(self.weekdays).iter().map(|d| WEEKDAYS[*d as usize].to_owned()).collect();
            join(&d)
        } else {
            String::new()
        };
        let mut text = match (day.is_empty(), time.starts_with("at ")) {
            (true, true) => format!("every day {time}"),
            (true, false) => time,
            (false, _) => format!("{day}, {time}"),
        };
        if !all(self.months, 1, 12) {
            text += ", in some months";
        }
        text[..1].to_uppercase() + &text[1..]
    }
}

fn join(all: &[String]) -> String {
    match all {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::{iso, read};

    fn after(cron: &str, from: &str) -> String {
        iso(Cron::read(cron).unwrap().next(read(from, 240).unwrap(), 240).unwrap(), 240)[..16].to_owned()
    }

    #[test]
    fn the_next_time() {
        // 28 December 2026 is a Monday.
        assert_eq!(after("0 9 * * 1-5", "2026-12-28T08:59"), "2026-12-28T09:00");
        assert_eq!(after("0 9 * * 1-5", "2026-12-28T09:00"), "2026-12-29T09:00");
        assert_eq!(after("0 9 * * mon-fri", "2027-01-01T10:00"), "2027-01-04T09:00");
        assert_eq!(after("*/15 * * * *", "2026-12-31T23:50"), "2027-01-01T00:00");
        assert_eq!(after("30 6 1 * *", "2026-12-28T00:00"), "2027-01-01T06:30");
        assert_eq!(after("0 0 29 2 *", "2026-12-28T00:00"), "2028-02-29T00:00");
        assert_eq!(after("0 12 13 * 5", "2026-12-28T00:00"), "2027-01-01T12:00");
        assert_eq!(after("0 8 * * 7", "2026-12-28T00:00"), "2027-01-03T08:00");
    }

    #[test]
    fn what_makes_no_sense() {
        for t in ["", "* * * *", "61 * * * *", "0 9 * * fry", "0 0 30 2 *", "5-1 * * * *", "*/0 * * * *"] {
            assert!(Cron::read(t).is_err(), "{t}");
        }
    }

    #[test]
    fn in_words() {
        for (cron, words) in [
            ("0 9 * * 1-5", "Monday to Friday, at 09:00"),
            ("0 9,17 * * *", "Every day at 09:00 and 17:00"),
            ("*/10 * * * *", "Every 10 minutes"),
            ("0 * * * *", "Every hour"),
            ("* * * * *", "Every minute"),
            ("0 6 1 * *", "On day 1 of the month, at 06:00"),
            ("*/30 8-17 * * 0", "Sunday, every 30 minutes from 08:00 to 17:30"),
        ] {
            assert_eq!(Cron::read(cron).unwrap().say(), words);
        }
    }
}
