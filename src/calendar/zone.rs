//! Time zones by name, from the ICU that comes with Windows, so the app
//! carries no table of its own.

use std::cell::RefCell;

use chrono::{DateTime, Duration, NaiveDateTime, TimeZone, Utc};
use windows::Win32::Globalization::{
    U_ZERO_ERROR, UCAL_DST_OFFSET, UCAL_GREGORIAN, UCAL_ZONE_OFFSET, ucal_close, ucal_get, ucal_getCanonicalTimeZoneID, ucal_getTimeZoneIDForWindowsID, ucal_open, ucal_setMillis,
};
use windows::core::PCSTR;

/// The longest name of a zone.
const NAME_MOST: usize = 64;
/// The most zones kept open; a calendar uses a few.
const ZONES_MOST: usize = 600;

/// A zone Windows knows: its place among this thread's open ones.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Named(usize);

/// An ICU calendar, closed again with the thread.
struct Open {
    name: String,
    calendar: *mut *mut core::ffi::c_void,
}

impl Drop for Open {
    fn drop(&mut self) {
        unsafe { ucal_close(self.calendar) }
    }
}

thread_local! {
    static OPEN: RefCell<Vec<Open>> = const { RefCell::new(Vec::new()) };
}

impl Named {
    /// The zone with this IANA name ("Europe/Berlin").
    pub fn iana(name: &str) -> Option<Named> {
        let wide: Vec<u16> = name.encode_utf16().collect();
        if wide.is_empty() || wide.len() > NAME_MOST {
            return None;
        }
        OPEN.with_borrow_mut(|open| {
            if let Some(i) = open.iter().position(|o| o.name == name) {
                return Some(Named(i));
            }
            if open.len() >= ZONES_MOST {
                return None;
            }
            let (mut out, mut known, mut status) = ([0u16; NAME_MOST], 0i8, U_ZERO_ERROR);
            unsafe { ucal_getCanonicalTimeZoneID(wide.as_ptr(), wide.len() as i32, out.as_mut_ptr(), out.len() as i32, &mut known, &mut status) };
            if status.0 > 0 || known == 0 {
                return None;
            }
            let calendar = unsafe { ucal_open(wide.as_ptr(), wide.len() as i32, PCSTR(c"en".as_ptr().cast()), UCAL_GREGORIAN, &mut status) };
            if status.0 > 0 || calendar.is_null() {
                return None;
            }
            open.push(Open { name: name.to_string(), calendar });
            Some(Named(open.len() - 1))
        })
    }

    /// The zone with this Windows name ("India Standard Time").
    pub fn windows(name: &str) -> Option<Named> {
        let wide: Vec<u16> = name.encode_utf16().collect();
        let (mut out, mut status) = ([0u16; NAME_MOST], U_ZERO_ERROR);
        let n = unsafe { ucal_getTimeZoneIDForWindowsID(wide.as_ptr(), wide.len() as i32, PCSTR::null(), out.as_mut_ptr(), out.len() as i32, &mut status) };
        (status.0 <= 0 && n > 0).then(|| String::from_utf16_lossy(&out[..(n as usize).min(out.len())])).and_then(|iana| Named::iana(&iana))
    }

    /// How far its clocks are ahead of UTC at `at` (UTC).
    fn ahead(self, at: NaiveDateTime) -> Option<Duration> {
        OPEN.with_borrow(|open| {
            let calendar = open.get(self.0)?.calendar;
            let mut status = U_ZERO_ERROR;
            let ms = unsafe {
                ucal_setMillis(calendar, at.and_utc().timestamp_millis() as f64, &mut status);
                ucal_get(calendar.cast_const().cast(), UCAL_ZONE_OFFSET, &mut status) + ucal_get(calendar.cast_const().cast(), UCAL_DST_OFFSET, &mut status)
            };
            (status.0 <= 0).then(|| Duration::milliseconds(ms.into()))
        })
    }

    /// What its clocks show at `at` (UTC).
    pub fn clock(self, at: NaiveDateTime) -> Option<NaiveDateTime> {
        Some(at + self.ahead(at)?)
    }

    /// When its clocks show `at`: the first time of two, and an hour later
    /// for a time they skip.
    pub fn utc(self, at: NaiveDateTime) -> Option<DateTime<Utc>> {
        let day = Duration::days(1);
        let when = |at: NaiveDateTime| {
            let around = [self.ahead(at - day)?, self.ahead(at + day)?];
            around.into_iter().map(|ahead| at - ahead).filter(|u| self.clock(*u) == Some(at)).min()
        };
        when(at).or_else(|| when(at + Duration::hours(1))).map(|u| Utc.from_utc_datetime(&u))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    #[test]
    fn unknown_zones_are_no_zones() {
        for name in ["", "Nowhere", "York", "Standard Time", "Europe/Nowhere"] {
            assert_eq!(Named::iana(name), None, "{name}");
        }
        assert_eq!(Named::windows("Nowhere Standard Time"), None);
        assert_eq!(Named::iana("Asia/Kolkata"), Named::iana("Asia/Kolkata"));
    }

    /// The hours clocks change at, every night of a year, against the table of another library.
    #[test]
    fn windows_zones_agree_with_the_iana_table() {
        let names = ["America/New_York", "Europe/Berlin", "Asia/Kolkata", "Australia/Sydney", "America/Sao_Paulo", "Asia/Tokyo", "Europe/London", "Pacific/Auckland", "America/Los_Angeles", "Asia/Kathmandu"];
        let first = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap().and_hms_opt(0, 30, 0).unwrap();
        for name in names {
            let (ours, theirs) = (Named::iana(name).unwrap(), name.parse::<chrono_tz::Tz>().unwrap());
            for (night, h) in (0..365).flat_map(|n| (0..5).map(move |h| (n, h))) {
                let at = first + Duration::days(night) + Duration::hours(h);
                assert_eq!(ours.clock(at).unwrap(), Utc.from_utc_datetime(&at).with_timezone(&theirs).naive_local(), "{name} {at}");
                let want = theirs.from_local_datetime(&at).earliest().or_else(|| theirs.from_local_datetime(&(at + Duration::hours(1))).earliest()).unwrap();
                assert_eq!(ours.utc(at).unwrap(), want, "{name} {at}");
            }
        }
    }
}
