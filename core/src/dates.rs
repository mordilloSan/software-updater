//! Dates and times as the app shows them: "Today", "Yesterday", "Tuesday 3 March".
//!
//! A `Moment` is a time on this computer's clock (no time zone): its seconds count the
//! clock's own time, so two moments are apart by what the clock showed.

use glib::DateTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Moment {
    /// Seconds from 1970-01-01 00:00 on the clock's face.
    pub secs: i64,
    pub micros: u32,
}

/// Days from 1970-01-01 to a date of the calendar (Howard Hinnant's method).
fn days_from(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn numbers<const N: usize>(text: &str, apart: &[char]) -> Option<[i64; N]> {
    let mut found = [0; N];
    let mut parts = text.split(apart);
    for slot in &mut found {
        *slot = parts.next()?.trim().parse().ok()?;
    }
    parts.next().is_none().then_some(found)
}

impl Moment {
    pub fn of(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64) -> Moment {
        Moment { secs: days_from(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second, micros: 0 }
    }

    /// "2026-12-14 14:53:34" (apt's log, with one or two spaces) or "2026-12-14T14:53:34[.123456]".
    pub fn parse(text: &str) -> Option<Moment> {
        let text = text.trim();
        let (day, time) = text.split_once(['T', ' '])?;
        let (time, fraction) = time.trim().split_once('.').unwrap_or((time.trim(), ""));
        let [year, month, date] = numbers::<3>(day, &['-'])?;
        let [hour, minute, second] = numbers::<3>(time, &[':'])?;
        if !(1..=12).contains(&month) || !(1..=31).contains(&date) || hour > 23 || minute > 59 || second > 60 {
            return None;
        }
        let micros = if fraction.is_empty() { 0 } else { format!("{fraction:0<6}").get(..6)?.parse().ok()? };
        Some(Moment { micros, ..Moment::of(year, month, date, hour, minute, second) })
    }

    /// A real instant (microseconds since 1970, UTC), as this computer's clock showed it.
    pub fn from_instant(micros: i64) -> Option<Moment> {
        let local = DateTime::from_unix_local(micros.div_euclid(1_000_000)).ok()?;
        let face = Moment::of(local.year().into(), local.month().into(), local.day_of_month().into(), local.hour().into(), local.minute().into(), local.second().into());
        Some(Moment { micros: micros.rem_euclid(1_000_000) as u32, ..face })
    }

    pub fn now() -> Moment {
        Moment::from_instant(glib::real_time()).unwrap_or(Moment { secs: 0, micros: 0 })
    }

    /// The day it falls on, counted from 1970-01-01.
    pub fn day(self) -> i64 {
        self.secs.div_euclid(86_400)
    }

    /// Seconds from `earlier` to this one.
    pub fn since(self, earlier: Moment) -> f64 {
        (self.secs - earlier.secs) as f64 + (f64::from(self.micros) - f64::from(earlier.micros)) / 1e6
    }

    /// In the words of strftime: "%H:%M", "%-d %B %Y".
    pub fn show(self, form: &str) -> String {
        DateTime::from_unix_utc(self.secs).and_then(|at| at.format(form)).map(|text| text.to_string()).unwrap_or_default()
    }

    /// "14:53"
    pub fn clock(self) -> String {
        self.show("%H:%M")
    }

    /// "2026-12-14T14:53:34", with ".123456" when it has a fraction (as Python's isoformat).
    pub fn iso(self) -> String {
        let whole = self.show("%Y-%m-%dT%H:%M:%S");
        if self.micros == 0 { whole } else { format!("{whole}.{:06}", self.micros) }
    }
}

fn at_noon(day: i64) -> Moment {
    Moment { secs: day * 86_400 + 43_200, micros: 0 }
}

/// A day (counted from 1970) in words: "Today", "Yesterday", "Tuesday", "Tuesday 3 March".
pub fn nice_date(day: i64, future: bool) -> String {
    nice_date_from(day, Moment::now().day(), future)
}

fn nice_date_from(day: i64, today: i64, future: bool) -> String {
    match day - today {
        0 => return "Today".to_string(),
        -1 => return "Yesterday".to_string(),
        1 => return "Tomorrow".to_string(),
        _ => {}
    }
    let this_week = if future { (1..7).contains(&(day - today)) } else { today - day < 7 };
    if this_week {
        return at_noon(day).show("%A");
    }
    let same_year = at_noon(day).show("%Y") == at_noon(today).show("%Y");
    at_noon(day).show(if same_year { "%A %-d %B" } else { "%A %-d %B %Y" })
}

/// "2027-07-15" -> "15 July 2027" (anything else is shown as it is).
pub fn nice_day(iso: &str) -> String {
    match numbers::<3>(iso, &['-']) {
        Some([year, month, day]) if (1..=12).contains(&month) && (1..=31).contains(&day) => Moment::of(year, month, day, 12, 0, 0).show("%-d %B %Y"),
        _ => iso.to_string(),
    }
}

/// A real instant (seconds since 1970) as a day: "15 July 2027".
pub fn nice_day_of(seconds: f64) -> String {
    Moment::from_instant((seconds * 1e6) as i64).map(|at| at.show("%-d %B %Y")).unwrap_or_default()
}

/// systemd's "Sun 2026-12-13 06:01:48 WET" -> "Tomorrow around 06:01".
pub fn nice_when(systemd_time: &str) -> String {
    let mut parts = systemd_time.split_whitespace();
    let when = match (parts.next(), parts.next(), parts.next()) {
        (Some(_), Some(day), Some(time)) => Moment::parse(&format!("{day} {time}")),
        _ => None,
    };
    match when {
        Some(when) => format!("{} around {}", nice_date(when.day(), true), when.clock()),
        None => "Not scheduled".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_times() {
        let at = Moment::parse("2026-12-14  14:53:34").unwrap();
        assert_eq!((at.iso().as_str(), at.clock().as_str()), ("2026-12-14T14:53:34", "14:53"));
        assert_eq!(Moment::parse("2026-12-14T14:53:34.5").unwrap().iso(), "2026-12-14T14:53:34.500000");
        assert_eq!(Moment::parse(&at.iso()), Some(at));
        assert_eq!(Moment::of(1970, 1, 2, 0, 0, 1).secs, 86_401);
        assert_eq!(Moment::of(2024, 2, 29, 0, 0, 0).day() + 1, Moment::of(2024, 3, 1, 0, 0, 0).day());
        assert!(Moment::parse("yesterday").is_none() && Moment::parse("2026-13-01 00:00:00").is_none());
        let later = Moment::parse("2026-12-14 15:03:35").unwrap();
        assert_eq!(later.since(at), 601.0);
        assert!(later > at);
    }

    #[test]
    fn days_in_words() {
        let today = Moment::of(2026, 12, 14, 9, 0, 0).day(); // a Monday
        assert_eq!(nice_date_from(today, today, false), "Today");
        assert_eq!(nice_date_from(today - 1, today, false), "Yesterday");
        assert_eq!(nice_date_from(today + 1, today, true), "Tomorrow");
        assert_eq!(nice_date_from(today - 3, today, false), "Friday");
        assert_eq!(nice_date_from(today + 3, today, true), "Thursday");
        assert_eq!(nice_date_from(today - 10, today, false), "Friday 4 December");
        assert_eq!(nice_date_from(today + 10, today, true), "Thursday 24 December");
        assert_eq!(nice_date_from(today - 400, today, false), "Sunday 9 November 2025");
        assert_eq!(nice_day("2027-07-15"), "15 July 2027");
        assert_eq!(nice_day("soon"), "soon");
        assert_eq!(nice_when("nonsense"), "Not scheduled");
    }
}
