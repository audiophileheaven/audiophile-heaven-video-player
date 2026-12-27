// SPDX-License-Identifier: MPL-2.0
use crate::clock::Local;

pub fn local(seconds: i64) -> Option<Local> {
    // SAFETY: a plain C call filling a zeroed struct.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let t = seconds as libc::time_t;
        if libc::localtime_r(&t, &mut tm).is_null() {
            return None;
        }
        tm
    };
    Some(Local {
        year: tm.tm_year.checked_add(1900)?,
        month: tm.tm_mon as u32 + 1,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        second: tm.tm_sec as u32,
        weekday: tm.tm_wday as u32,
        year_day: tm.tm_yday as u32,
        ahead: tm.tm_gmtoff as i32,
    })
}

pub fn day_start(year: i32, month: u32, day: u32) -> Option<i64> {
    // SAFETY: a plain C call on a struct of plain numbers.
    let t = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        tm.tm_year = year.checked_sub(1900)?;
        tm.tm_mon = month as i32 - 1;
        tm.tm_mday = day as i32;
        // (the system finds out whether it was summer time)
        tm.tm_isdst = -1;
        libc::mktime(&mut tm) as i64
    };
    // -1 is also a moment (a second before 1970): the start of a day only where that is midnight
    if t != -1 {
        return Some(t);
    }
    local(-1).filter(|l| (l.year, l.month, l.day) == (year, month, day)).map(|_| -1)
}

#[cfg(test)]
mod tests {
    use crate::clock::*;
    use crate::testing::alone;

    /// Bucharest's rule written out, so no time zone files are needed.
    const EET: (&str, &str) = ("TZ", "EET-2EEST,M3.5.0/3,M10.5.0/4");

    #[test]
    fn summer_and_winter() {
        if alone("unix::clock::tests::summer_and_winter", &[EET]) {
            // Tuesday 22 December 2026, 00:35:07 there
            let w = local(1_797_892_507).unwrap();
            assert_eq!((w.year, w.month, w.day, w.hour, w.minute, w.second, w.weekday, w.year_day, w.ahead), (2026, 12, 22, 0, 35, 7, 2, 355, 7200));
            let s = local(1_782_907_200).unwrap();
            assert_eq!((s.month, s.day, s.hour, s.ahead), (7, 1, 15, 10_800));
            // the month begins in summer time, the year in winter time
            let (m, y) = month_and_year_start(1_782_907_200).unwrap();
            assert_eq!((m, y), (1_782_853_200, 1_767_218_400));
            let (lm, ly) = (local(m).unwrap(), local(y).unwrap());
            assert_eq!((lm.month, lm.day, lm.hour), (7, 1, 0));
            assert_eq!((ly.year, ly.month, ly.day, ly.hour), (2026, 1, 1, 0));
        }
    }

    #[test]
    fn far_east_and_west_of_utc() {
        for (tz, ahead) in [("JST-9", 32_400), ("NST3:30", -12_600), ("UTC0", 0)] {
            if alone("unix::clock::tests::far_east_and_west_of_utc", &[("TZ", tz)]) && std::env::var("TZ").unwrap() == tz {
                let l = local(1_797_892_507).unwrap();
                assert_eq!(l.ahead, ahead);
                assert_eq!(day_start(l.year, l.month, l.day).unwrap(), 1_797_892_507 - (l.hour * 3600 + l.minute * 60 + l.second) as i64);
            }
        }
    }
}
