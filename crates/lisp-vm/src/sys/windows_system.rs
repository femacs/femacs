//! Windows machine and locale information and stack diagnostics.

use super::windows_paths::{error_code, fail};
use crate::common::{CODESET, DAY_1, DAY_7, EFAULT, EINVAL, ENAMETOOLONG, MON_1, MON_12};
use core::ffi::{c_char, c_int, c_void};
use std::cell::RefCell;
use std::ffi::CString;
use std::io;
use windows_sys::Win32::Globalization::{GetLocaleInfoEx, LOCALE_SDAYNAME1, LOCALE_SMONTHNAME1};
use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows_sys::Win32::System::SystemInformation::{ComputerNameDnsHostname, GetComputerNameExW};

thread_local! {
    static LOCALE_VALUE: RefCell<CString> = RefCell::new(CString::default());
    static RESOLVER_ERROR: RefCell<CString> = RefCell::new(CString::default());
}

#[unsafe(export_name = "femacs_windows_langinfo")]
extern "C" fn langinfo(item: c_int) -> *mut c_char {
    // File and locale strings crossing this boundary are encoded as UTF-8.
    if item == CODESET {
        return c"UTF-8".as_ptr().cast_mut();
    }
    let field = match item {
        // The VM numbers Sunday first, whereas Win32 numbers Monday first.
        DAY_1..=DAY_7 => LOCALE_SDAYNAME1 + ((item - DAY_1 + 6) % 7) as u32,
        MON_1..=MON_12 => LOCALE_SMONTHNAME1 + (item - MON_1) as u32,
        _ => return fail(EINVAL, c"".as_ptr().cast_mut()),
    };
    let mut buffer = [0_u16; 256];
    // SAFETY: a null locale name selects the user default and buffer is writable.
    let length = unsafe {
        GetLocaleInfoEx(
            core::ptr::null(),
            field,
            buffer.as_mut_ptr(),
            buffer.len() as i32,
        )
    };
    if length <= 0 {
        return fail(
            error_code(io::Error::last_os_error()),
            c"".as_ptr().cast_mut(),
        );
    }
    let value = String::from_utf16_lossy(&buffer[..length as usize - 1]);
    LOCALE_VALUE.with(|slot| {
        let mut slot = slot.borrow_mut();
        *slot = CString::new(value).unwrap_or_default();
        slot.as_ptr().cast_mut()
    })
}

#[unsafe(export_name = "femacs_windows_gai_strerror")]
extern "C" fn gai_strerror(code: c_int) -> *const c_char {
    let message = io::Error::from_raw_os_error(code).to_string();
    RESOLVER_ERROR.with(|slot| {
        let mut slot = slot.borrow_mut();
        *slot = CString::new(message).unwrap_or_default();
        slot.as_ptr()
    })
}

#[unsafe(export_name = "femacs_windows_gethostname")]
unsafe extern "C" fn gethostname(name: *mut c_char, capacity: usize) -> c_int {
    if name.is_null() || capacity == 0 {
        return fail(EFAULT, -1);
    }
    let mut buffer = [0u16; 256];
    let mut count = buffer.len() as u32;
    // SAFETY: count specifies the number of writable UTF-16 units in buffer.
    if unsafe { GetComputerNameExW(ComputerNameDnsHostname, buffer.as_mut_ptr(), &mut count) } == 0
    {
        return fail(error_code(io::Error::last_os_error()), -1);
    }
    let value = String::from_utf16_lossy(&buffer[..count as usize]);
    let length = value.len().min(capacity - 1);
    // SAFETY: name provides capacity bytes, including space for the terminator.
    unsafe {
        core::ptr::copy_nonoverlapping(value.as_ptr(), name.cast(), length);
        name.add(length).write(0);
    }
    if length < value.len() {
        return fail(ENAMETOOLONG, -1);
    }
    0
}

#[unsafe(export_name = "femacs_windows_backtrace")]
unsafe extern "C" fn backtrace(buffer: *mut *mut c_void, count: c_int) -> c_int {
    if count <= 0 || buffer.is_null() {
        return 0;
    }
    // SAFETY: the caller supplies count pointer slots. Skip this capture frame.
    unsafe { RtlCaptureStackBackTrace(1, count as u32, buffer, core::ptr::null_mut()) as c_int }
}

#[unsafe(export_name = "femacs_windows_backtrace_symbols_fd")]
unsafe extern "C" fn backtrace_symbols_fd(buffer: *const *mut c_void, count: c_int, fd: c_int) {
    if count <= 0 || buffer.is_null() {
        return;
    }
    // SAFETY: the caller supplies count addresses from the capture routine.
    for &address in unsafe { core::slice::from_raw_parts(buffer, count as usize) } {
        let mut module = core::ptr::null_mut();
        let flags =
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        // SAFETY: FROM_ADDRESS performs a lookup by PC without dereferencing it as a string.
        let found = unsafe { GetModuleHandleExW(flags, address.cast(), &mut module) };
        let mut name = [0u16; 512];
        let line = if found != 0 {
            // SAFETY: the system checks the module handle. name supplies the full requested capacity.
            let n = unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) };
            let path = String::from_utf16_lossy(&name[..n as usize]);
            let base = path.rsplit('\\').next().unwrap_or(&path);
            format!(
                "{base}+0x{:x} [{address:p}]\n",
                (address as usize).wrapping_sub(module as usize)
            )
        } else {
            format!("[{address:p}]\n")
        };
        let mut bytes = line.as_bytes();
        while !bytes.is_empty() {
            // SAFETY: bytes spans a live string and the caller supplied the destination fd.
            let written =
                unsafe { crate::sys_common::write(fd, bytes.as_ptr().cast(), bytes.len()) };
            if written <= 0 {
                return;
            }
            bytes = &bytes[written as usize..];
        }
    }
}
