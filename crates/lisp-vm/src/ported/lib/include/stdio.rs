// femacs: mirror of the frozen target's <stdio.h> (system header, P-26/P-50).
//
// lisp.h includes <stdio.h> (lisp.h 38) and, because the frozen darwin-arm64
// configuration leaves HAVE_ANDROID undefined, lisp.h 5316-5318 takes
// `# define emacs_fclose fclose` instead of declaring a wrapper.  The port needs
// `FILE` and `fclose` where C gets them, so this mirror carries them and every unit
// includes it in lisp.h's own include order (config.rs -> stdio.rs -> lisp.rs).

// [U1-MODULE-MIRROR]
use super::*;
/* <stdio.h>'s `FILE`.  It is Darwin's `struct __sFILE`, whose fields three gnulib units read
   through lib/stdio-impl.h's `fp_` (lib/fpending.c, lib/fseterr.c, lib/close-stream.c), so
   the mirror carries the measured layout in lib/include/stdio-impl.rs and names it `FILE`
   here - every unit keeps writing `*mut FILE` as C does.  */
// [U1] stdio-impl.rs imported via super

unsafe extern "C" {
  /* int fclose (FILE *stream);  */
  pub fn fclose (stream: *mut FILE) -> c_int;
}

/// The four stdio entries lib/md5-stream.c names (the eof/error predicates, the read and the
/// write), in a whole-import module: a unit that declares one of them itself (lib/mini-gmp.c
/// declares `fwrite`) then shadows the glob instead of clashing with it (PORTING.md 0.1-10).
pub mod stdio_decls {
  use super::*;

  unsafe extern "C" {
    pub fn feof (stream: *mut FILE) -> c_int;
    pub fn ferror (stream: *mut FILE) -> c_int;
    pub fn fread (ptr: *mut core::ffi::c_void, size: usize, n: usize, stream: *mut FILE)
      -> usize;
    pub fn fwrite (ptr: *const core::ffi::c_void, size: usize, n: usize, stream: *mut FILE)
      -> usize;
    /* The two writes lib/stdio-consolesafe.c uses instead of fwrite (msvcrt's fwrite is the
       bug that file works around).  */
    pub fn fputs (s: *const c_char, stream: *mut FILE) -> c_int;
    pub fn fputc (c: c_int, stream: *mut FILE) -> c_int;
    /* int sprintf (char *s, const char *format, ...); - src/character.c is the first unit
       that formats into a caller-supplied buffer (`string_escape_byte8`'s "\\%03o"); the
       declaration is C-variadic, like lisp.rs's `error` (PORTING.md P-04).  */
    #[cfg_attr(windows, link_name = "femacs_ucrt_sprintf")]
    pub fn sprintf (s: *mut c_char, format: *const c_char, ...) -> c_int;
    /* int snprintf (char *s, size_t n, const char *format, ...); - the same <stdio.h> as
       `sprintf`, and the entry the GLYPH_DEBUG arms call (src/dispnew.rs 169, src/font.rs);
       lib/stdio.in.h 1646 redirects the name to `rpl_snprintf` only where the system lacks it,
       which this target does not (the frozen `HAVE_SNPRINTF` is 1).  */
    #[cfg_attr(windows, link_name = "femacs_ucrt_snprintf")]
    pub fn snprintf (s: *mut c_char, n: usize, format: *const c_char, ...) -> c_int;

    /* The entries the debug/dump paths print with.  Thirteen units declared `fprintf`
       themselves before this landed (status 3.79); the module + glob import is what lets any
       of them keep a copy without an `E0428` (0.1-10), and their copies are gone now.  */
    /// C: <stdio.h>: `int getchar (void);`
    pub fn getchar () -> c_int;
    /// C: <stdio.h>: `int putchar (int c);`
    pub fn putchar (c: c_int) -> c_int;
    /// C: <stdio.h>: `int puts (const char *s);`
    pub fn puts (s: *const c_char) -> c_int;
    /// C: <stdio.h>: `int printf (const char *format, ...);`  (`src/emacs.c` declared
    /// this itself until the mirror was completed; lib-src/make-fingerprint.c is the second
    /// unit that prints without a stream).
    #[cfg_attr(windows, link_name = "femacs_ucrt_printf")]
    pub fn printf (format: *const c_char, ...) -> c_int;
    /// C: <stdio.h>: `FILE *fopen (const char *restrict, const char *restrict);`
    pub fn fopen (path: *const c_char, mode: *const c_char) -> *mut FILE;
    /// C: <stdio.h>: `void perror (const char *);`
    pub fn perror (s: *const c_char);
    /// C: <stdio.h>: `int fprintf (FILE *stream, const char *format, ...);`
    #[cfg_attr(windows, link_name = "femacs_ucrt_fprintf")]
    pub fn fprintf (stream: *mut FILE, format: *const c_char, ...) -> c_int;
    /// C: <stdio.h>: `int putc (int c, FILE *stream);`
    pub fn putc (c: c_int, stream: *mut FILE) -> c_int;
    /// C: <stdio.h>: `int fflush (FILE *stream);`
    pub fn fflush (stream: *mut FILE) -> c_int;
    /// C: <stdio.h>: `int fileno (FILE *stream);`
    #[cfg_attr(windows, link_name = "_fileno")]
    pub fn fileno (stream: *mut FILE) -> c_int;
    /// C: <stdio.h>: `void clearerr (FILE *stream);`  (the port of `src/lread.c` spelled it
    /// `-> c_int` until this landed - C returns void, and nothing used the value.)
    pub fn clearerr (stream: *mut FILE);
    /// C: <stdio.h>: `int getc (FILE *stream);`
    pub fn getc (stream: *mut FILE) -> c_int;
  }
}
pub use self::stdio_decls::*;

/// <stdio.h>'s three standard streams.  Darwin exports them as `__stdoutp`/`__stdinp`/
/// `__stderrp` (the same `link_name` spelling the units used at their use sites), and they
/// live in a whole-import module so a unit that declares one itself shadows the glob instead
/// of clashing with it (PORTING.md 0.1-10).  Twenty-four units carried a copy (status 3.79).
pub mod stdio_objs {
  use super::*;

  #[cfg(not(windows))]
  unsafe extern "C" {
    #[cfg_attr(target_os = "macos", link_name = "__stdoutp")]
    pub static stdout: VmGlobal<*mut FILE>;
    #[cfg_attr(target_os = "macos", link_name = "__stdinp")]
    pub static stdin: VmGlobal<*mut FILE>;
    #[cfg_attr(target_os = "macos", link_name = "__stderrp")]
    pub static stderr: VmGlobal<*mut FILE>;
  }

  #[cfg(windows)]
  mod ucrt {
    use super::FILE;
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

    pub static stdin: StandardStream = StandardStream { index: 0, slot: &INPUT };
    pub static stdout: StandardStream = StandardStream { index: 1, slot: &OUTPUT };
    pub static stderr: StandardStream = StandardStream { index: 2, slot: &ERROR };
  }

  #[cfg(windows)]
  pub use ucrt::{stderr, stdin, stdout};
}
pub use self::stdio_objs::*;

#[cfg(windows)]
mod ucrt_format {
  use super::{FILE, c_char, c_int, c_void, stdout};
  use core::ffi::VaList;

  const STANDARD_SNPRINTF_BEHAVIOR: u64 = 2;
  const VSPRINTF_NULL_TERMINATION: u64 = 1;

  unsafe extern "C" {
    fn __stdio_common_vfprintf(options: u64, stream: *mut FILE,
      format: *const c_char, locale: *const c_void, args: VaList<'_>) -> c_int;
    fn __stdio_common_vsprintf(options: u64, buffer: *mut c_char, count: usize,
      format: *const c_char, locale: *const c_void, args: VaList<'_>) -> c_int;
    fn __stdio_common_vsscanf(options: u64, input: *const c_char, count: usize,
      format: *const c_char, locale: *const c_void, args: VaList<'_>) -> c_int;
  }

  #[unsafe(export_name = "femacs_ucrt_vfprintf")]
  unsafe extern "C" fn vfprintf(stream: *mut FILE, format: *const c_char, args: VaList<'_>) -> c_int {
    // SAFETY: the caller supplies a live stream and the argument list for format.
    unsafe { __stdio_common_vfprintf(0, stream, format, core::ptr::null(), args) }
  }

  #[unsafe(export_name = "femacs_ucrt_fprintf")]
  unsafe extern "C" fn fprintf(stream: *mut FILE, format: *const c_char, args: ...) -> c_int {
    // SAFETY: same argument and stream requirements as vfprintf.
    unsafe { vfprintf(stream, format, args) }
  }

  #[unsafe(export_name = "femacs_ucrt_printf")]
  unsafe extern "C" fn printf(format: *const c_char, args: ...) -> c_int {
    // SAFETY: stdout is a UCRT stream and the caller supplies the argument list for format.
    unsafe { vfprintf(*stdout.as_mut_ptr(), format, args) }
  }

  #[unsafe(export_name = "femacs_ucrt_vsnprintf")]
  unsafe extern "C" fn vsnprintf(buffer: *mut c_char, count: usize, format: *const c_char,
                                args: VaList<'_>) -> c_int {
    // SAFETY: caller supplies count writable bytes and the argument list for format.
    unsafe { __stdio_common_vsprintf(STANDARD_SNPRINTF_BEHAVIOR, buffer, count, format, core::ptr::null(), args) }
  }

  #[unsafe(export_name = "femacs_ucrt_snprintf")]
  unsafe extern "C" fn snprintf(buffer: *mut c_char, count: usize, format: *const c_char,
                               args: ...) -> c_int {
    // SAFETY: same buffer and argument requirements as vsnprintf.
    unsafe { vsnprintf(buffer, count, format, args) }
  }

  #[unsafe(export_name = "femacs_ucrt_sprintf")]
  unsafe extern "C" fn sprintf(buffer: *mut c_char, format: *const c_char, args: ...) -> c_int {
    // SAFETY: callers of sprintf must provide room for all formatted bytes and the NUL.
    unsafe { __stdio_common_vsprintf(VSPRINTF_NULL_TERMINATION, buffer, usize::MAX, format, core::ptr::null(), args) }
  }

  #[unsafe(export_name = "femacs_ucrt_sscanf")]
  unsafe extern "C" fn sscanf(input: *const c_char, format: *const c_char, args: ...) -> c_int {
    // SAFETY: the caller supplies a NUL-terminated input and valid output destinations.
    unsafe { __stdio_common_vsscanf(0, input, usize::MAX, format, core::ptr::null(), args) }
  }
}

/// <stdio.h>: `#define EOF (-1)` (the same value lib/getdelim.c declares in-unit).
pub const EOF: c_int = -1;

/// <stdio.h>'s `#define FILENAME_MAX 1024` - **measured with clang on this target**
/// (`printf ("%d", FILENAME_MAX)` -> 1024), not recalled; `src/msdos.c`'s DJGPP arm is the
/// reference's only reader (status 3.479).
#[cfg (not (any (feature = "have_android", target_os = "linux")))]
pub const FILENAME_MAX: c_int = 1024;
/* Measured on the delivery target (bionic & glibc Linux), status 4.781: the frozen arm above is
   the Darwin value and the two platforms number this one differently. */
#[cfg (any (feature = "have_android", target_os = "linux"))]
pub const FILENAME_MAX: c_int = 4096;
