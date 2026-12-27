// SPDX-License-Identifier: MPL-2.0
//! Local time: the user's time zone, with its summer time as it was on that day.
//!
//! Times are seconds since 1970 (UTC), as in files' dates and the history.

/// A moment as the clock on the wall had it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Local {
    /// The year (2026).
    pub year: i32,
    /// 1 January to 12 December.
    pub month: u32,
    /// 1 to 31.
    pub day: u32,
    /// 0 to 23.
    pub hour: u32,
    /// 0 to 59.
    pub minute: u32,
    /// 0 to 59 (60 in a leap second, where the system has them).
    pub second: u32,
    /// 0 Sunday to 6 Saturday.
    pub weekday: u32,
    /// The day of the year, 0 for 1 January.
    pub year_day: u32,
    /// Seconds ahead of UTC at that moment (Bucharest in winter: 7200).
    pub ahead: i32,
}

/// A moment in local time; None when the system can't say (a year past its range), or its half isn't written yet.
pub fn local(seconds: i64) -> Option<Local> {
    crate::sys::clock::local(seconds)
}

/// The moment a local day begins (its midnight, or the first moment after it where summer time skips that). None for a
/// date that is none (31 April).
pub fn day_start(year: i32, month: u32, day: u32) -> Option<i64> {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + leap as u32,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    if !(1..=days).contains(&day) {
        return None;
    }
    crate::sys::clock::day_start(year, month, day)
}

/// The beginning of the month and of the year this moment is in.
pub fn month_and_year_start(seconds: i64) -> Option<(i64, i64)> {
    let now = local(seconds)?;
    Some((day_start(now.year, now.month, 1)?, day_start(now.year, 1, 1)?))
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;

    #[test]
    fn a_day_begins_where_it_says() {
        // days through two years, whatever time zone this runs in
        for k in 0..730 {
            let t = 1_735_700_000 + k * 86_400;
            let l = local(t).unwrap();
            let start = day_start(l.year, l.month, l.day).unwrap();
            assert!((0..=90_000).contains(&(t - start)), "{l:?} {start}");
            let (s, before) = (local(start).unwrap(), local(start - 1).unwrap());
            assert_eq!((s.year, s.month, s.day, s.second), (l.year, l.month, l.day, 0));
            assert_ne!(before.day, l.day);
            assert_eq!((before.weekday + 1) % 7, l.weekday);
            assert!(l.ahead.abs() <= 14 * 3600);
        }
        let (m, y) = month_and_year_start(1_797_892_507).unwrap();
        assert_eq!((local(m).unwrap().day, local(y).unwrap().year_day), (1, 0));
    }

    #[test]
    fn dates_that_are_none() {
        for (y, m, d) in [(2026, 0, 1), (2026, 13, 1), (2026, 1, 0), (2026, 4, 31), (2026, 2, 29), (2100, 2, 29)] {
            assert!(day_start(y, m, d).is_none(), "{y}-{m}-{d}");
        }
        assert!(day_start(2028, 2, 29).is_some() && day_start(2000, 2, 29).is_some());
        assert!(local(i64::MAX).is_none() && local(i64::MIN).is_none());
    }
}
