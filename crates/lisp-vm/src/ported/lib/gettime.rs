// femacs: port of lib/gettime.c @ fd7afced403.
// [U1-MODULE-UNIT]
use crate::sys_common::*;
/* Written by Paul Eggert.  */

/* emacs/lib/gettime.c (@ 51 lines) is on the verified list: `CLOCK_REALTIME` is defined by this
   target's <time.h> and HAVE_CLOCK_GETTIME is 1, so C 30-32's `clock_gettime` arm is the live
   text and the `timespec_get`/`gettimeofday` arms are dead by measurement.  The port therefore
   declares only the two system entries that arm needs, in-unit: `CLOCK_REALTIME` (0, measured
   with clang) and `clock_gettime`.  C 23's "timespec.h" is the timespec mirror, which is also
   where the prototypes of both functions below live (`pub fn gettime (…)` and
   `pub fn current_timespec ()`).  */
use std::ffi::{c_char, c_double, c_int, c_long, c_short, c_uint, c_ulong, c_void};
// [U1] config.rs provided by common
// [U1] include/gnulib_config.rs imported via common
// [U1] include/timespec.rs imported via common

/* <time.h>: `CLOCK_REALTIME` is 0 on the frozen target and `clockid_t` is a 32-bit int
   (measured: `printf ("%d %zu", (int) CLOCK_REALTIME, sizeof (clockid_t))` -> `0 4`).  */
pub const CLOCK_REALTIME: c_int = 0;

#[cfg(not(windows))]
unsafe extern "C" {
  pub fn clock_gettime (clock_id: c_int, tp: *mut timespec) -> c_int;
}

#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn clock_gettime(clock_id: c_int, tp: *mut timespec) -> c_int {
  use std::sync::LazyLock;
  use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

  static MONOTONIC_ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);
  if tp.is_null() {
    // SAFETY: errno points to the calling thread's C runtime errno.
    unsafe { *errno() = EFAULT; }
    return -1;
  }

  let (elapsed, before_epoch) = match clock_id {
    CLOCK_REALTIME => match SystemTime::now().duration_since(UNIX_EPOCH) {
      Ok(elapsed) => (elapsed, false),
      Err(error) => (error.duration(), true),
    },
    // The Windows build uses the port's existing clock identifiers.
    4 | 6 => (MONOTONIC_ORIGIN.elapsed(), false),
    7 => {
      // SAFETY: GetTickCount64 takes no arguments and measures time since boot.
      let milliseconds = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
      (Duration::from_millis(milliseconds), false)
    }
    _ => {
      // SAFETY: errno points to the calling thread's C runtime errno.
      unsafe { *errno() = EINVAL; }
      return -1;
    }
  };

  let seconds = elapsed.as_secs() as time_t;
  let nanos = elapsed.subsec_nanos() as c_long;
  let (tv_sec, tv_nsec) = if before_epoch && nanos != 0 {
    (-seconds - 1, 1_000_000_000 - nanos)
  } else {
    (if before_epoch { -seconds } else { seconds }, nanos)
  };
  // SAFETY: caller provides writable storage for one timespec.
  unsafe { tp.write(timespec { tv_sec, tv_nsec }); }
  0
}

/* Get the system time into *TS.  */

/* C 28-36's `void gettime (struct timespec *ts)`.  */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gettime (ts: *mut timespec)
{
  // SAFETY: POSIX/gnulib C-ABI boundary wrapper; caller upholds pointer/descriptor preconditions and checks `errno`/return status on failure.
  unsafe {
  /* C 30-32's `#if defined CLOCK_REALTIME && HAVE_CLOCK_GETTIME` arm, the live one.  */
  clock_gettime (CLOCK_REALTIME, ts);

  }
}

/* Return the current system time as a struct timespec.  */

/* C 45-50's `struct timespec current_timespec (void)`.  */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn current_timespec () -> timespec
{
  // SAFETY: POSIX/gnulib C-ABI boundary wrapper; caller upholds pointer/descriptor preconditions and checks `errno`/return status on failure.
  unsafe {
  let mut ts: timespec = std::mem::zeroed ();
  gettime (&mut ts);
  return ts;

  }
}
