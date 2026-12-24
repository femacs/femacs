//! Calendar conversion into the VM's extended tm, including UTC offsets and zone names.

use crate::sys_common::{EFAULT, EINVAL, EOVERFLOW, time_t, tm};
use jiff::{Timestamp, tz::TimeZone};
use std::cell::RefCell;
use std::ffi::CString;

thread_local! {
    // time_rz copies this name to the caller's zone before the next conversion.
    static ABBREVIATION: RefCell<CString> = RefCell::new(CString::default());
}

fn local_zone() -> Result<TimeZone, i32> {
    match std::env::var("TZ") {
        Ok(rule) if rule.is_empty() => Ok(TimeZone::UTC),
        Ok(rule) => {
            let rule = rule.strip_prefix(':').unwrap_or(&rule);
            TimeZone::get(rule)
                .or_else(|_| TimeZone::posix(rule))
                .map_err(|_| EINVAL)
        }
        Err(std::env::VarError::NotPresent) => TimeZone::try_system().map_err(|_| EINVAL),
        Err(_) => Err(EINVAL),
    }
}

fn calendar(seconds: i64, zone: &TimeZone) -> Result<tm, i32> {
    let instant = Timestamp::from_second(seconds).map_err(|_| EOVERFLOW)?;
    let offset = zone.to_offset_info(instant);
    let local = offset.offset().to_datetime(instant);
    let abbreviation = CString::new(offset.abbreviation()).map_err(|_| EINVAL)?;
    let name = ABBREVIATION.with(|slot| {
        let mut slot = slot.borrow_mut();
        if *slot != abbreviation {
            *slot = abbreviation;
        }
        slot.as_ptr()
    });
    Ok(tm {
        tm_sec: local.second().into(),
        tm_min: local.minute().into(),
        tm_hour: local.hour().into(),
        tm_mday: local.day().into(),
        tm_mon: i32::from(local.month()) - 1,
        tm_year: i32::from(local.year()) - 1900,
        tm_wday: local.weekday().to_sunday_zero_offset().into(),
        tm_yday: i32::from(local.day_of_year()) - 1,
        tm_isdst: i32::from(offset.dst().is_dst()),
        tm_gmtoff: offset.offset().seconds(),
        tm_zone: name,
    })
}

unsafe fn convert(input: *const time_t, output: *mut tm, zone: Result<TimeZone, i32>) -> *mut tm {
    if input.is_null() || output.is_null() {
        return super::windows_paths::fail(EFAULT, core::ptr::null_mut());
    }
    // SAFETY: the caller supplies a live time record and a writable output.
    let seconds = unsafe { input.read() };
    match zone.and_then(|zone| calendar(seconds, &zone)) {
        Ok(value) => {
            // SAFETY: the output points to a full extended VM tm.
            unsafe {
                output.write(value);
            }
            output
        }
        Err(code) => super::windows_paths::fail(code, core::ptr::null_mut()),
    }
}

#[unsafe(export_name = "femacs_windows_gmtime_r")]
unsafe extern "C" fn gmtime_r(input: *const time_t, output: *mut tm) -> *mut tm {
    // SAFETY: the caller supplies a time_t and a writable VM tm record.
    unsafe { convert(input, output, Ok(TimeZone::UTC)) }
}

#[unsafe(export_name = "femacs_windows_localtime_r")]
unsafe extern "C" fn localtime_r(input: *const time_t, output: *mut tm) -> *mut tm {
    // SAFETY: the caller supplies a time_t and a writable VM tm record.
    unsafe { convert(input, output, local_zone()) }
}
