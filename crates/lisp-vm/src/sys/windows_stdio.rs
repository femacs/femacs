//! Windows standard streams and formatting through UCRT.

use core::ffi::{VaList, c_char, c_int, c_void};

type FILE = c_void;

use std::cell::Cell;
use std::thread::LocalKey;

unsafe extern "C" {
    fn __acrt_iob_func(index: u32) -> *mut FILE;
}

thread_local! {
  static INPUT: Cell<*mut FILE> = const { Cell::new(core::ptr::null_mut()) };
  static OUTPUT: Cell<*mut FILE> = const { Cell::new(core::ptr::null_mut()) };
  static ERROR: Cell<*mut FILE> = const { Cell::new(core::ptr::null_mut()) };
}

pub struct StandardStream {
    index: u32,
    slot: &'static LocalKey<Cell<*mut FILE>>,
}

impl StandardStream {
    pub fn as_mut_ptr(&self) -> *mut *mut FILE {
        self.slot.with(|slot| {
            if slot.get().is_null() {
                // SAFETY: the indices below select the three streams owned by UCRT.
                slot.set(unsafe { __acrt_iob_func(self.index) });
            }
            slot.as_ptr()
        })
    }
}

pub static stdin: StandardStream = StandardStream {
    index: 0,
    slot: &INPUT,
};
pub static stdout: StandardStream = StandardStream {
    index: 1,
    slot: &OUTPUT,
};
pub static stderr: StandardStream = StandardStream {
    index: 2,
    slot: &ERROR,
};

const STANDARD_SNPRINTF_BEHAVIOR: u64 = 2;
const VSPRINTF_NULL_TERMINATION: u64 = 1;

unsafe extern "C" {
    fn __stdio_common_vfprintf(
        options: u64,
        stream: *mut FILE,
        format: *const c_char,
        locale: *const c_void,
        args: VaList<'_>,
    ) -> c_int;
    fn __stdio_common_vsprintf(
        options: u64,
        buffer: *mut c_char,
        count: usize,
        format: *const c_char,
        locale: *const c_void,
        args: VaList<'_>,
    ) -> c_int;
    fn __stdio_common_vsscanf(
        options: u64,
        input: *const c_char,
        count: usize,
        format: *const c_char,
        locale: *const c_void,
        args: VaList<'_>,
    ) -> c_int;
}

pub unsafe extern "C" fn vfprintf(
    stream: *mut FILE,
    format: *const c_char,
    args: VaList<'_>,
) -> c_int {
    // SAFETY: the caller supplies a live stream and the argument list for format.
    unsafe { __stdio_common_vfprintf(0, stream, format, core::ptr::null(), args) }
}

pub unsafe extern "C" fn fprintf(stream: *mut FILE, format: *const c_char, args: ...) -> c_int {
    // SAFETY: same argument and stream requirements as vfprintf.
    unsafe { vfprintf(stream, format, args) }
}

pub unsafe extern "C" fn printf(format: *const c_char, args: ...) -> c_int {
    // SAFETY: stdout is a UCRT stream and the caller supplies the argument list for format.
    unsafe { vfprintf(*stdout.as_mut_ptr(), format, args) }
}

pub unsafe extern "C" fn vsnprintf(
    buffer: *mut c_char,
    count: usize,
    format: *const c_char,
    args: VaList<'_>,
) -> c_int {
    // SAFETY: caller supplies count writable bytes and the argument list for format.
    unsafe {
        __stdio_common_vsprintf(
            STANDARD_SNPRINTF_BEHAVIOR,
            buffer,
            count,
            format,
            core::ptr::null(),
            args,
        )
    }
}

pub unsafe extern "C" fn snprintf(
    buffer: *mut c_char,
    count: usize,
    format: *const c_char,
    args: ...
) -> c_int {
    // SAFETY: same buffer and argument requirements as vsnprintf.
    unsafe { vsnprintf(buffer, count, format, args) }
}

pub unsafe extern "C" fn sprintf(buffer: *mut c_char, format: *const c_char, args: ...) -> c_int {
    // SAFETY: callers of sprintf must provide room for all formatted bytes and the NUL.
    unsafe {
        __stdio_common_vsprintf(
            VSPRINTF_NULL_TERMINATION,
            buffer,
            usize::MAX,
            format,
            core::ptr::null(),
            args,
        )
    }
}

pub unsafe extern "C" fn sscanf(input: *const c_char, format: *const c_char, args: ...) -> c_int {
    // SAFETY: the caller supplies a NUL-terminated input and valid output destinations.
    unsafe { __stdio_common_vsscanf(0, input, usize::MAX, format, core::ptr::null(), args) }
}
