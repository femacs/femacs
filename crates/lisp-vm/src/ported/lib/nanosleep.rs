// femacs: port of lib/nanosleep.c @ fd7afced403.
//
// Three arms define one function.  The frozen configuration *does* set
// `HAVE_BUG_BIG_NANOSLEEP` (the reference build's config.h records it), so C 39-80's arm is
// the live text: the replacement splits a long sleep into 24-day chunks.  C 82-177's
// `#elif defined _WIN32 && ! defined __CYGWIN__` arm (the PerformanceCounter busy-loop) and
// C 180-191's `#else` arm (the `pselect` fallback) are the non-frozen sides and are kept as
// text under features that name them (P-51).
//
// Deviations (docs/ports/nanosleep.md): `static_assert`/`TYPE_MAXIMUM` are the port's
// `static_assert!` and a unit-local `TYPE_MAXIMUM!` (PORTING.md 2.5), the `# undef
// nanosleep` before the definition has no counterpart (Rust's own name is the entry point),
// and `pselect` is declared locally with `void *` for the three `fd_set *` parameters, which
// only the dead arm passes `NULL` (the P-55 shape).
#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code, unused_imports, unused_macros, unused_variables, unused_mut, unused_unsafe)]
// [U1-MODULE-UNIT]
use crate::sys_common::*;

use std::ffi::{c_char, c_double, c_int, c_long, c_uint, c_ulong, c_void};

// [U1] config.rs provided by common
// [U1] include/gnulib_config.rs imported via common
// [U1] include/limits.in.rs imported via common
// [U1] include/sys_types.in.rs imported via common
// [U1] include/time.in.rs imported via common
// [U1] include/sys_time.rs imported via common
// [U1] include/stdint.in.rs imported via common
// [U1] include/stdio.rs imported via common
// [U1] include/errno.rs imported via common

/// PORTING.md 2.5: C's `static_assert` is `const _: () = core::assert! (cond);`.
macro_rules! static_assert {
    ($cond:expr) => { const _: () = core::assert! ($cond); };
}
/// intprops.h's `TYPE_MAXIMUM (t)`: the largest value of the type `t`.
macro_rules! TYPE_MAXIMUM {
    ($t:ty) => { <$t>::MAX };
}

pub const BILLION: c_int = 1000 * 1000 * 1000;

/* the `#else` arm's one call; the three `fd_set *` parameters are only ever NULL there,
   which is why the port spells them `*mut c_void` (PORTING.md P-55).  */
unsafe extern "C" {
  /* int pselect (int nfds, fd_set *readfds, fd_set *writefds, fd_set *exceptfds,
                 const struct timespec *timeout, const sigset_t *sigmask);  */
  #[cfg_attr (all (target_os = "macos", target_arch = "x86_64"), link_name = "pselect$1050")]
  pub fn pselect (nfds: c_int, readfds: *mut c_void, writefds: *mut c_void,
                  exceptfds: *mut c_void, timeout: *const timespec,
                  sigmask: *const c_void) -> c_int;
}

/* C 39's live arm (HAVE_BUG_BIG_NANOSLEEP is 1).  */
/* int nanosleep (const struct timespec *requested_delay,
                  struct timespec *remaining_delay)  */
/* The generated <time.h> gives `#define nanosleep rpl_nanosleep` when the replacement exists,
   and C 41's `# undef nanosleep` (between the declarator and the body) undoes it: the
   *definition* is `rpl_nanosleep`, while the body's `nanosleep (...)` calls are the system
   entry.  The port emits the renamed symbol and keeps C's source name on the item (PORTING.md
   10.13①, the pthread_sigmask.rs shape); the system calls below go through `time_decls`.  */
#[unsafe(export_name = "rpl_nanosleep")]
#[cfg(not(windows))]
pub unsafe extern "C" fn nanosleep (requested_delay: *const timespec,
                                   remaining_delay: *mut timespec) -> c_int
{
  // SAFETY: POSIX/gnulib C-ABI boundary wrapper; caller upholds pointer/descriptor preconditions and checks `errno`/return status on failure.
  unsafe {
  /* C 82-177's `#elif defined _WIN32 && ! defined __CYGWIN__` arm (the Windows
     implementation, whose `WIN32_LEAN_AND_MEAN` is recorded in
     docs/ports/excluded-macros.txt) is dead text on this target: the tokens it names are
     recorded in docs/ports/macro-body-notes.tsv, as the gettimeofday.c Windows arm's are,
     because the arm needs <windows.h>'s types.  The two statics it declares are what the
     port keeps in text.  */
  #[cfg (feature = "windows_native")]
  {
    /* C 92-95's `static bool initialized;` and `static double
       ticks_per_nanosecond;` (Number of performance counter increments per nanosecond, or
       zero if it could not be determined).  */
    static initialized: VmGlobal<bool> = VmGlobal::<bool>::new (false);
    static ticks_per_nanosecond: VmGlobal<c_double> = VmGlobal::<c_double>::new (0.0);
    let _ = ((*initialized.as_mut_ptr ()), (*ticks_per_nanosecond.as_mut_ptr ()));
  }

  /* C 180-191's `#else` arm, kept as text (P-51; dead: HAVE_BUG_BIG_NANOSLEEP is 1).  */

  /* Other platforms lacking nanosleep.
     It's not clear whether these are still practical porting targets.
     For now, just fall back on pselect.  */

  /* Suspend execution for at least *REQUESTED_DELAY seconds.  The
     *REMAINING_DELAY part isn't implemented yet.  */
  #[cfg (feature = "no_bug_big_nanosleep")]
  {
    return pselect (0, std::ptr::null_mut (), std::ptr::null_mut (),
                    std::ptr::null_mut (), requested_delay, std::ptr::null ());
  }

  if ((*requested_delay).tv_nsec < 0 || BILLION as c_long <= (*requested_delay).tv_nsec)
    {
      *errno () = EINVAL;
      return -1;
    }

  {
    /* Verify that time_t is large enough.  */
    static_assert! ((TYPE_MAXIMUM! (time_t) / 24 / 24 / 60 / 60) != 0);
    let limit: time_t = 24 * 24 * 60 * 60;
    let mut seconds: time_t = (*requested_delay).tv_sec;
    let mut intermediate: timespec = *requested_delay;

    while (limit < seconds)
      {
        intermediate.tv_sec = limit;
        let result: c_int = time_decls::nanosleep (&intermediate as *const timespec, remaining_delay);
        seconds -= limit;
        if (result != 0)
          {
            if !remaining_delay.is_null ()
              { (*remaining_delay).tv_sec += seconds; }
            return result;
          }
        intermediate.tv_nsec = 0;
      }
    intermediate.tv_sec = seconds;
    return time_decls::nanosleep (&intermediate as *const timespec, remaining_delay);
  }

  }
}

#[cfg(windows)]
#[unsafe(export_name = "rpl_nanosleep")]
pub unsafe extern "C" fn nanosleep(requested_delay: *const timespec,
                                    _remaining_delay: *mut timespec) -> c_int {
  if requested_delay.is_null() {
    // SAFETY: errno points to the calling thread's C runtime errno.
    unsafe { *errno() = EFAULT; }
    return -1;
  }
  // SAFETY: the caller supplies a readable requested delay.
  let delay = unsafe { *requested_delay };
  if delay.tv_sec < 0 || !(0..BILLION as c_long).contains(&delay.tv_nsec) {
    // SAFETY: errno points to the calling thread's C runtime errno.
    unsafe { *errno() = EINVAL; }
    return -1;
  }
  std::thread::sleep(std::time::Duration::new(delay.tv_sec as u64, delay.tv_nsec as u32));
  0
}
