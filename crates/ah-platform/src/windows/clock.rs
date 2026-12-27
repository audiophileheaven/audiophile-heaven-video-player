// SPDX-License-Identifier: MPL-2.0
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{
    FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime, SystemTimeToTzSpecificLocalTimeEx, TIME_ZONE_INFORMATION, TzSpecificLocalTimeToSystemTime,
    TzSpecificLocalTimeToSystemTimeEx,
};

use crate::clock::Local;

/// A zone given by a test; the user's own, with its rules as they were in each year, otherwise.
type Zone = TIME_ZONE_INFORMATION;

/// From 1601, where Windows' count begins, to 1970.
const TO_1970: i64 = 11_644_473_600;

pub fn local(seconds: i64) -> Option<Local> {
    local_in(None, seconds)
}

pub fn day_start(year: i32, month: u32, day: u32) -> Option<i64> {
    day_start_in(None, year, month, day)
}

/// Days from 1970 to a date of today's calendar.
fn days(year: i64, month: i64, day: i64) -> i64 {
    // years that begin in March: the leap day is their last
    let y = if month > 2 { year } else { year - 1 };
    let (era, of_era) = (y.div_euclid(400), y.rem_euclid(400));
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// The seconds from 1970 to this reading of a clock, whatever zone it hangs in.
fn count(t: &SYSTEMTIME) -> i64 {
    days(t.wYear.into(), t.wMonth.into(), t.wDay.into()) * 86_400 + t.wHour as i64 * 3600 + t.wMinute as i64 * 60 + t.wSecond as i64
}

fn local_in(zone: Option<&Zone>, seconds: i64) -> Option<Local> {
    let ticks = u64::try_from(seconds.checked_add(TO_1970)?.checked_mul(10_000_000)?).ok()?;
    let (mut utc, mut t) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: times in and out, by reference.
    unsafe {
        FileTimeToSystemTime(&FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 }, &mut utc).ok()?;
        match zone {
            Some(z) => SystemTimeToTzSpecificLocalTime(Some(z), &utc, &mut t),
            None => SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut t),
        }
        .ok()?;
    }
    Some(Local {
        year: t.wYear.into(),
        month: t.wMonth.into(),
        day: t.wDay.into(),
        hour: t.wHour.into(),
        minute: t.wMinute.into(),
        second: t.wSecond.into(),
        weekday: t.wDayOfWeek.into(),
        year_day: (days(t.wYear.into(), t.wMonth.into(), t.wDay.into()) - days(t.wYear.into(), 1, 1)) as u32,
        ahead: (count(&t) - seconds) as i32,
    })
}

fn day_start_in(zone: Option<&Zone>, year: i32, month: u32, day: u32) -> Option<i64> {
    let midnight = SYSTEMTIME { wYear: year.try_into().ok()?, wMonth: month as u16, wDay: day as u16, ..Default::default() };
    let mut utc = SYSTEMTIME::default();
    // SAFETY: as above.
    unsafe {
        match zone {
            Some(z) => TzSpecificLocalTimeToSystemTime(Some(z), &midnight, &mut utc),
            None => TzSpecificLocalTimeToSystemTimeEx(None, &midnight, &mut utc),
        }
    }
    .ok()?;
    let near = count(&utc);
    // where summer time begins or ends at midnight, that is an hour off: the first half hour that is on this day
    (-4..=4).map(|k| near + k * 1800).find(|&t| local_in(zone, t).is_some_and(|l| (l.year, l.month, l.day) == (year, month, day)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Sunday: the month, the week's number in it (5 for the last), the hour.
    type Sunday = (u16, u16, u16);

    /// A zone written out: hours from UTC, and when summer time begins and ends.
    fn zone(hours: i32, summer: Option<(Sunday, Sunday)>) -> Zone {
        let at = |(month, week, hour): Sunday| SYSTEMTIME { wMonth: month, wDay: week, wHour: hour, ..Default::default() };
        let mut z = Zone { Bias: -hours * 60, ..Default::default() };
        if let Some((begins, ends)) = summer {
            (z.DaylightDate, z.StandardDate, z.DaylightBias) = (at(begins), at(ends), -60);
        }
        z
    }

    #[test]
    fn summer_and_winter() {
        // Bucharest: from the last Sunday of March, 3:00, to the last of October, 4:00
        let z = zone(2, Some(((3, 5, 3), (10, 5, 4))));
        let w = local_in(Some(&z), 1_797_892_507).unwrap();
        assert_eq!((w.year, w.month, w.day, w.hour, w.minute, w.second, w.weekday, w.year_day, w.ahead), (2026, 12, 22, 0, 35, 7, 2, 355, 7200));
        let s = local_in(Some(&z), 1_782_907_200).unwrap();
        assert_eq!((s.month, s.day, s.hour, s.ahead), (7, 1, 15, 10_800));
        assert_eq!(day_start_in(Some(&z), 2026, 7, 1), Some(1_782_853_200));
        assert_eq!(day_start_in(Some(&z), 2026, 1, 1), Some(1_767_218_400));
        let tokyo = zone(9, None);
        assert_eq!(local_in(Some(&tokyo), 0).map(|l| (l.year, l.hour, l.weekday)), Some((1970, 9, 4)));
    }

    #[test]
    fn a_day_without_a_midnight() {
        // summer time that begins at midnight of the second Sunday in March: that day begins at one o'clock
        let z = zone(-5, Some(((3, 2, 0), (11, 1, 1))));
        let t = day_start_in(Some(&z), 2026, 3, 8).unwrap();
        let (l, before) = (local_in(Some(&z), t).unwrap(), local_in(Some(&z), t - 1).unwrap());
        assert_eq!((l.day, l.hour, l.minute, before.day), (8, 1, 0, 7));
        // and one with two: the first
        let t = day_start_in(Some(&z), 2026, 11, 1).unwrap();
        assert_eq!((local_in(Some(&z), t).unwrap().hour, local_in(Some(&z), t - 1).unwrap().day), (0, 31));
    }

    #[test]
    fn counting_days() {
        assert_eq!((days(1970, 1, 1), days(2000, 3, 1), days(1601, 1, 1), days(2026, 12, 22)), (0, 11_017, -134_774, 20_809));
    }
}
