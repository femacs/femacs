// femacs: port of src/dynlib.c @ fd7afced403.
// [U1-MODULE-UNIT]
use crate::common::*;
/* emacs/src/dynlib.c (@ 340 lines) is on the verified list: WINDOWSNT is undefined and
   HAVE_UNISTD_H is 1, so C 33-266's native-Windows arm (the `LoadLibrary`/`GetProcAddress`
   family, `os_subtype`, `w32common.h` and `w32.h`) is dead by measurement and the live text is
   C 268-345, the POSIX arm.  Inside it, HAVE_NATIVE_COMP is undefined (so `dynlib_open_for_eln`
   and `dynlib_close` are dead) and HAVE_DLADDR is undefined (so `dynlib_addr`'s body is just
   the two NULL stores, and the `Dl_info`/`dladdr` text is dead).  C 333-335's
   `#if !HAVE_DLFUNC / # define dlfunc dynlib_sym` is live (HAVE_DLFUNC is undefined), so the
   port keeps the macro and `dynlib_func` calls through it.  C 29's "dynlib.h" is the new dynlib
   mirror; C 274's <dlfcn.h> is not mirrored (the four entries the live arm names are declared
   in-unit, the getgroups.c shape).  */
use std::ffi::{c_char, c_int, c_long, c_short, c_uint, c_ulong, c_void};
// [U1] config.rs provided by common
// [U1] ../lib/include/gnulib_config.rs imported via common
// [U1] include/dynlib.rs imported via common

/* C 274's <dlfcn.h>: the four entries the POSIX arm names.  */
#[cfg(not(windows))]
unsafe extern "C" {
  pub fn dlopen (file: *const c_char, mode: c_int) -> *mut c_void;
  pub fn dlsym (handle: *mut c_void, name: *const c_char) -> *mut c_void;
  pub fn dlclose (handle: *mut c_void) -> c_int;
  pub fn dlerror () -> *mut c_char;
}

#[cfg(all(not(windows), feature = "have_dladdr"))]
#[repr(C)]
struct Dl_info {
  dli_fname: *const c_char,
  dli_fbase: *mut c_void,
  dli_sname: *const c_char,
  dli_saddr: *mut c_void,
}
#[cfg(all(not(windows), feature = "have_dladdr"))]
unsafe extern "C" {
  fn dladdr (address: *const c_void, info: *mut Dl_info) -> c_int;
}
#[cfg(all(not(windows), feature = "have_dladdr", target_pointer_width = "64"))]
const _: () = assert!(core::mem::size_of::<Dl_info>() == 32);

#[cfg(windows)]
mod windows_loader {
  use super::{c_char, c_void};
  use std::cell::{Cell, RefCell};
  use std::ffi::{CStr, CString, OsString};
  use std::os::windows::ffi::OsStringExt;
  use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, FreeLibrary, GetLastError,
    HMODULE, INVALID_HANDLE_VALUE,
  };
  use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GetModuleFileNameW, GetModuleHandleExW,
    GetModuleHandleW, GetProcAddress, LoadLibraryW,
  };

  thread_local! {
    static LAST_ERROR: Cell<u32> = const { Cell::new(0) };
    static ERROR_TEXT: RefCell<Option<CString>> = const { RefCell::new(None) };
    static MODULE_PATH: RefCell<Option<CString>> = const { RefCell::new(None) };
  }

  pub(super) fn open(path: &CStr) -> HMODULE {
    let path = match path.to_str() {
      Ok(path) => path,
      Err(_) => {
        LAST_ERROR.set(windows_sys::Win32::Foundation::ERROR_NO_UNICODE_TRANSLATION);
        return core::ptr::null_mut();
      }
    };
    let path: Vec<u16> = path.replace('/', "\\").encode_utf16().chain([0]).collect();
    // SAFETY: path is a live, NUL-terminated UTF-16 buffer.
    let module = unsafe { LoadLibraryW(path.as_ptr()) };
    if module.is_null() {
      // SAFETY: read the last error immediately after the failed loader call.
      LAST_ERROR.set(unsafe { GetLastError() });
    }
    module
  }

  pub(super) unsafe fn symbol(handle: HMODULE, name: *const c_char) -> *mut c_void {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE || name.is_null() {
      LAST_ERROR.set(ERROR_INVALID_PARAMETER);
      return core::ptr::null_mut();
    }
    // SAFETY: caller supplies a live loader handle and a NUL-terminated symbol name.
    match unsafe { GetProcAddress(handle, name.cast()) } {
      Some(symbol) => symbol as *const () as *mut c_void,
      None => {
        // SAFETY: read the last error immediately after the failed lookup.
        LAST_ERROR.set(unsafe { GetLastError() });
        core::ptr::null_mut()
      }
    }
  }

  pub(super) fn error() -> *const c_char {
    let code = LAST_ERROR.replace(0);
    if code == 0 {
      return core::ptr::null();
    }
    ERROR_TEXT.with_borrow_mut(|text| {
      let message = std::io::Error::from_raw_os_error(code as i32).to_string();
      *text = CString::new(message).ok();
      text.as_ref().map_or(core::ptr::null(), |message| message.as_ptr())
    })
  }

  pub(super) fn address(function: unsafe extern "C" fn ()) -> *const c_char {
    let mut module: HMODULE = core::ptr::null_mut();
    // SAFETY: FROM_ADDRESS interprets the argument as an address, and module
    // points to writable storage for the reference-counted loader handle.
    if unsafe {
      GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                         (function as *const ()).cast(), &mut module)
    } == 0 {
      // SAFETY: read the last error immediately after the failed module lookup.
      LAST_ERROR.set(unsafe { GetLastError() });
      return core::ptr::null();
    }

    let mut buffer = vec![0u16; 260];
    let path = loop {
      // SAFETY: module remains loaded through the reference acquired above;
      // the vector supplies exactly the declared number of writable UTF-16 units.
      let len = unsafe { GetModuleFileNameW(module, buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
      if len == 0 {
        // SAFETY: read the last error immediately after the failed filename lookup.
        LAST_ERROR.set(unsafe { GetLastError() });
        break None;
      }
      if len < buffer.len() {
        let filename = OsString::from_wide(&buffer[..len]);
        break CString::new(filename.to_string_lossy().replace('\\', "/")).ok();
      }
      if buffer.len() == 32_768 {
        LAST_ERROR.set(ERROR_INSUFFICIENT_BUFFER);
        break None;
      }
      buffer.resize((buffer.len() * 2).min(32_768), 0);
    };
    // SAFETY: balance exactly the reference acquired by GetModuleHandleExW.
    if unsafe { FreeLibrary(module) } == 0 {
      // SAFETY: read the last error immediately after the failed reference release.
      LAST_ERROR.set(unsafe { GetLastError() });
    }
    MODULE_PATH.with_borrow_mut(|slot| {
      *slot = path;
      slot.as_ref().map_or(core::ptr::null(), |path| path.as_ptr())
    })
  }

  #[cfg(feature = "have_native_comp")]
  pub(super) unsafe fn close(handle: HMODULE) -> bool {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
      LAST_ERROR.set(ERROR_INVALID_PARAMETER);
      return false;
    }
    // SAFETY: a null name selects the current executable without taking a reference.
    if handle == unsafe { GetModuleHandleW(core::ptr::null()) } {
      return true;
    }
    // SAFETY: caller transfers one live loader reference to close.
    let closed = unsafe { FreeLibrary(handle) } != 0;
    if !closed {
      // SAFETY: read the last error immediately after the failed loader call.
      LAST_ERROR.set(unsafe { GetLastError() });
    }
    closed
  }
}

/* <dlfcn.h>'s RTLD_* values (measured on the frozen target: RTLD_LAZY = 1, RTLD_NOW = 2,
   RTLD_GLOBAL = 8, RTLD_LOCAL = 4).  */
pub const RTLD_LAZY: c_int = 1;
pub const RTLD_NOW: c_int = 2;
pub const RTLD_LOCAL: c_int = 4;
pub const RTLD_GLOBAL: c_int = 8;

#[cfg(feature = "femacs_gc_generational")]
unsafe extern "C" { fn femacs_gc_unknown_producer_loaded(); }

/* POSIX systems.  */

/* C 277-280's `dynlib_handle_ptr dynlib_open (const char *path)`.  */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dynlib_open (path: *const c_char) -> dynlib_handle_ptr
{
  // SAFETY: native `.eln` JIT/`libgccjit`/dynamic-linker boundary; upholds ABI_VERSION "14" status-helper and relocation table invariants without unwinding across C JIT frames.
  unsafe {
  // Module constructors may run inside dlopen, before module_init. They are
  // not compiled with the candidate's cons write barrier. Latch before entry,
  // including a failed load; returning cannot prove all aliases were released.
  #[cfg(feature = "femacs_gc_generational")]
  femacs_gc_unknown_producer_loaded();
  #[cfg(not(windows))]
  { dlopen(path, RTLD_LAZY | RTLD_GLOBAL) }
  #[cfg(windows)]
  {
    if path.is_null() {
      *errno() = ENOTSUP;
      core::ptr::null_mut()
    } else {
      windows_loader::open(std::ffi::CStr::from_ptr(path))
    }
  }
  }
}

/* P-346: carry the original native-only POSIX arm when actually selected. */
#[cfg(feature = "have_native_comp")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dynlib_open_for_eln (path: *const c_char) -> dynlib_handle_ptr
{
  // SAFETY: native `.eln` JIT/`libgccjit`/dynamic-linker boundary; upholds ABI_VERSION "14" status-helper and relocation table invariants without unwinding across C JIT frames.
  unsafe {
  #[cfg(not(windows))]
  { dlopen(path, RTLD_LAZY) }
  #[cfg(windows)]
  { dynlib_open(path) }

  }
}

/* C 290-294's `void *dynlib_sym (dynlib_handle_ptr h, const char *sym)`.  */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dynlib_sym (h: dynlib_handle_ptr, sym: *const c_char) -> *mut c_void
{
  // SAFETY: native `.eln` JIT/`libgccjit`/dynamic-linker boundary; upholds ABI_VERSION "14" status-helper and relocation table invariants without unwinding across C JIT frames.
  unsafe {
  #[cfg(not(windows))]
  { dlsym(h, sym) }
  #[cfg(windows)]
  { windows_loader::symbol(h, sym) }

  }
}

/* C 296-311's `void dynlib_addr (void (*funcptr) (void), const char **path,
   const char **sym)`.  */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dynlib_addr (funcptr: Option<unsafe extern "C" fn ()>,
                                      path: *mut *const c_char, sym: *mut *const c_char)
{
  // SAFETY: native `.eln` JIT/`libgccjit`/dynamic-linker boundary; upholds ABI_VERSION "14" status-helper and relocation table invariants without unwinding across C JIT frames.
  unsafe {
  *path = std::ptr::null ();
  *sym = std::ptr::null ();
  #[cfg(windows)]
  if let Some(function) = funcptr {
    *path = windows_loader::address(function);
  }
  #[cfg(all(not(windows), feature = "have_dladdr"))]
  {
    let address = match funcptr {
      Some(function) => function as *const () as *const c_void,
      None => core::ptr::null(),
    };
    let mut info: Dl_info = core::mem::zeroed();
    if dladdr(address, &raw mut info) != 0 && !info.dli_fname.is_null() && !info.dli_sname.is_null() {
      *path = info.dli_fname;
      *sym = info.dli_sname;
    }
  }
  #[cfg(not(feature = "have_dladdr"))]
  let _ = funcptr;

  }
}

/* C 313-317's `const char *dynlib_error (void)`.  */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dynlib_error () -> *const c_char
{
  // SAFETY: native `.eln` JIT/`libgccjit`/dynamic-linker boundary; upholds ABI_VERSION "14" status-helper and relocation table invariants without unwinding across C JIT frames.
  unsafe {
  #[cfg(not(windows))]
  { dlerror() }
  #[cfg(windows)]
  { windows_loader::error() }

  }
}

#[cfg(feature = "have_native_comp")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dynlib_close (handle: dynlib_handle_ptr) -> c_int
{
  // SAFETY: native `.eln` JIT/`libgccjit`/dynamic-linker boundary; upholds ABI_VERSION "14" status-helper and relocation table invariants without unwinding across C JIT frames.
  unsafe {
  // Original wrapper returns boolean success, unlike raw dlclose.
  #[cfg(not(windows))]
  { (dlclose(handle) == 0) as c_int }
  #[cfg(windows)]
  { windows_loader::close(handle) as c_int }

  }
}

/* C 333-335's `#if !HAVE_DLFUNC / # define dlfunc dynlib_sym / #endif`, the live arm.  */
macro_rules! dlfunc { ($h:expr, $sym:expr) => { dynlib_sym ($h, $sym) }; }

/* C 337-340's `dynlib_function_ptr dynlib_func (dynlib_handle_ptr h, const char *sym)`.  */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dynlib_func (h: dynlib_handle_ptr, sym: *const c_char)
  -> dynlib_function_ptr
{
  // SAFETY: native `.eln` JIT/`libgccjit`/dynamic-linker boundary; upholds ABI_VERSION "14" status-helper and relocation table invariants without unwinding across C JIT frames.
  unsafe {
  /* C's `(dynlib_function_ptr) dlfunc (h, sym)` is the pointer cast the port spells with the
     same type name.  */
  let f: dynlib_function_ptr = std::mem::transmute (dlfunc! (h, sym));
  return f;

  }
}
