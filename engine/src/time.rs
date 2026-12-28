//! Days, hours and spans. Times are milliseconds since 1970, and a place is a fixed number of minutes east of Greenwich.

pub const SECOND: i64 = 1000;
pub const MINUTE: i64 = 60 * SECOND;
pub const HOUR: i64 = 60 * MINUTE;
pub const DAY: i64 = 24 * HOUR;

/// A time as people read it on a wall.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Wall {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

/// Days since 1970 (Howard Hinnant's algorithm).
#[must_use]
pub const fn days(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as i64 - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

impl Wall {
    #[must_use]
    pub const fn at(ms: i64, east: i32) -> Self {
        let local = ms + east as i64 * MINUTE;
        let (d, rest) = (local.div_euclid(DAY), local.rem_euclid(DAY));
        let z = d + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        Self {
            year: yoe + era * 400 + if month <= 2 { 1 } else { 0 },
            month: month as u32,
            day: (doy - (153 * mp + 2) / 5 + 1) as u32,
            hour: (rest / HOUR) as u32,
            minute: (rest / MINUTE % 60) as u32,
            second: (rest / SECOND % 60) as u32,
        }
    }

    #[must_use]
    pub const fn ms(&self, east: i32) -> i64 {
        days(self.year, self.month, self.day) * DAY
            + self.hour as i64 * HOUR
            + self.minute as i64 * MINUTE
            + self.second as i64 * SECOND
            - east as i64 * MINUTE
    }

    /// 0 is Sunday.
    #[must_use]
    pub const fn weekday(&self) -> u32 {
        (days(self.year, self.month, self.day) + 4).rem_euclid(7) as u32
    }
}

pub const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
pub const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

#[must_use]
pub const fn long_month(year: i64, month: u32) -> u32 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// 2026-12-28T13:05:00+04:00
#[must_use]
pub fn iso(ms: i64, east: i32) -> String {
    let w = Wall::at(ms, east);
    let (sign, off) = if east < 0 { ('-', -east) } else { ('+', east) };
    let (y, mo, d, h, mi, s) = (w.year, w.month, w.day, w.hour, w.minute, w.second);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}{sign}{:02}:{:02}", off / 60, off % 60)
}

/// Reads a date, or a date with a time. Without a zone it is the time of this place.
#[must_use]
pub fn read(text: &str, east: i32) -> Option<i64> {
    let t = text.trim();
    let n = |from: usize, to: usize| -> Option<u32> {
        let part = t.get(from..to)?;
        part.bytes().all(|b| b.is_ascii_digit()).then(|| part.parse().ok())?
    };
    let byte = |i: usize| t.as_bytes().get(i).copied();
    if byte(4) != Some(b'-') || byte(7) != Some(b'-') {
        return None;
    }
    let mut w = Wall { year: i64::from(n(0, 4)?), month: n(5, 7)?, day: n(8, 10)?, hour: 0, minute: 0, second: 0 };
    if !(1..=12).contains(&w.month) || w.day == 0 || w.day > long_month(w.year, w.month) {
        return None;
    }
    if t.len() == 10 {
        return Some(w.ms(east));
    }
    if !matches!(byte(10), Some(b'T' | b't' | b' ')) || byte(13) != Some(b':') {
        return None;
    }
    (w.hour, w.minute) = (n(11, 13)?, n(14, 16)?);
    let mut rest = t.get(16..)?;
    if let Some(s) = rest.strip_prefix(':') {
        w.second = s.get(..2)?.parse().ok()?;
        rest = &s[2..];
        if let Some(f) = rest.strip_prefix('.') {
            rest = f.trim_start_matches(|c: char| c.is_ascii_digit());
        }
    }
    if w.hour > 23 || w.minute > 59 || w.second > 60 {
        return None;
    }
    let zone = match rest {
        "" => east,
        "Z" | "z" => 0,
        z => {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let z = z.strip_prefix(['+', '-'])?.replace(':', "");
            if z.len() != 4 || !z.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            sign * (z[..2].parse::<i32>().ok()? * 60 + z[2..].parse::<i32>().ok()?)
        }
    };
    Some(w.ms(zone))
}

/// "2 days", "1 hour 30 minutes", "90s".
#[must_use]
pub fn span(text: &str) -> Option<i64> {
    let mut total: i64 = 0;
    let mut rest = text.trim();
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let many: f64 = rest[..end].parse().ok()?;
        rest = rest[end..].trim_start();
        let end = rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len());
        let one = match rest[..end].to_ascii_lowercase().as_str() {
            "s" | "sec" | "secs" | "second" | "seconds" => SECOND,
            "m" | "min" | "mins" | "minute" | "minutes" => MINUTE,
            "h" | "hour" | "hours" => HOUR,
            "d" | "day" | "days" => DAY,
            "w" | "week" | "weeks" => 7 * DAY,
            _ => return None,
        };
        let ms = many * one as f64;
        // A hundred years are enough for everybody.
        if !(0.0..=100.0 * 366.0 * DAY as f64).contains(&ms) {
            return None;
        }
        total = total.checked_add(ms as i64)?;
        rest = rest[end..].trim_start_matches([' ', ',']).trim_start();
        rest = rest.strip_prefix("and ").unwrap_or(rest);
    }
    Some(total)
}

/// The other way round, with the two biggest parts.
#[must_use]
pub fn say(ms: i64) -> String {
    let mut left = ms.max(0);
    let mut parts = vec![];
    for (one, name) in [(DAY, "day"), (HOUR, "hour"), (MINUTE, "minute"), (SECOND, "second")] {
        let many = left / one;
        if many > 0 && parts.len() < 2 {
            parts.push(format!("{many} {name}{}", if many == 1 { "" } else { "s" }));
        }
        left %= one;
    }
    if parts.is_empty() { format!("{ms} ms") } else { parts.join(" ") }
}

/// D, DD, MMM, MMMM, YYYY, HH, h, mm, a, ddd and dddd. Everything else stays as it is.
#[must_use]
pub fn write(ms: i64, east: i32, pattern: &str) -> String {
    let w = Wall::at(ms, east);
    let month = MONTHS[w.month as usize - 1];
    let weekday = WEEKDAYS[w.weekday() as usize];
    let half = (w.hour + 11) % 12 + 1;
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        let same = rest.chars().take_while(|x| *x == c).count();
        let long = same * c.len_utf8();
        match (c, same) {
            ('D', 1) => out += &w.day.to_string(),
            ('D', 2) => out += &format!("{:02}", w.day),
            ('M', 1) => out += &w.month.to_string(),
            ('M', 2) => out += &format!("{:02}", w.month),
            ('M', 3) => out += &month[..3],
            ('M', 4) => out += month,
            ('Y', 4) => out += &w.year.to_string(),
            ('H', 2) => out += &format!("{:02}", w.hour),
            ('h', 1) => out += &half.to_string(),
            ('m', 2) => out += &format!("{:02}", w.minute),
            ('s', 2) => out += &format!("{:02}", w.second),
            ('a', 1) => out += if w.hour < 12 { "am" } else { "pm" },
            ('d', 3) => out += &weekday[..3],
            ('d', 4) => out += weekday,
            _ => out += &rest[..long],
        }
        rest = &rest[long..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        for ms in (-9_000_000_000_000i64..9_000_000_000_000).step_by(123_456_789_000) {
            let ms = ms / 1000 * 1000;
            for east in [0, 240, 330, -300] {
                assert_eq!(Wall::at(ms, east).ms(east), ms);
                assert_eq!(read(&iso(ms, east), 0), Some(ms), "{}", iso(ms, east));
            }
        }
        assert_eq!(iso(0, 240), "1970-01-01T04:00:00+04:00");
        assert_eq!(Wall::at(0, 0).weekday(), 4);
    }

    #[test]
    fn dates_that_are_none() {
        for t in ["2026-02-29", "2026-13-01", "soon", "2026-1-1", "2026-01-01T25:00", "2026-01-01T10:00+4"] {
            assert_eq!(read(t, 0), None, "{t}");
        }
        assert!(read("2028-02-29", 0).is_some());
        assert_eq!(read("2026-12-28", 240), read("2026-12-27T20:00:00Z", 0));
        assert_eq!(read("2026-12-28T10:00:00.123Z", 0), read("2026-12-28 10:00", 0));
    }

    #[test]
    fn spans() {
        assert_eq!(span("2 days"), Some(2 * DAY));
        assert_eq!(span("1 hour 30 minutes"), Some(90 * MINUTE));
        assert_eq!(span("1 hour and 30m"), Some(90 * MINUTE));
        assert_eq!(span("1.5h"), Some(90 * MINUTE));
        for t in ["", "2", "days", "2 fortnights", "9999999999 weeks", "-1 day"] {
            assert_eq!(span(t), None, "{t}");
        }
        assert_eq!(say(26 * HOUR + 5 * MINUTE), "1 day 2 hours");
        assert_eq!(write(read("2026-12-28T15:07", 0).unwrap(), 0, "dddd, D MMM, h:mm a"), "Monday, 28 Dec, 3:07 pm");
    }
}
