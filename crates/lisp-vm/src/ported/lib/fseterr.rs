#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code, unused_imports, unused_macros, unused_variables, unused_mut, unused_unsafe)]
// [U1-MODULE-UNIT]
use crate::sys_common::*;
use std::ffi::{c_char, c_double, c_int, c_long, c_short, c_uint, c_ulong, c_void};
// femacs: port of lib/fseterr.c @ fd7afced403.  Blind file: the same
// `__sferror` arm as lib/fpending.c is the live one here, i.e. C 22-24's
// `fp_->_flags |= __SERR;` with `fp_` = `fp` and `__SERR` = 64 (stdio-impl.h 198,
// 235: `<stdio.h>`'s `#define __SERR 0x40`, measured; the mirror carries it).  C's other ten
// arms are carried as the reference's own text (P-51).  The reference object confirms the
// symbol: `nm build/emacs-ref/lib/fseterr.o` prints `T _fseterr`.
// [U1] config.rs provided by common
// [U1] include/gnulib_config.rs imported via common
// [U1] include/errno.rs imported via common
// [U1] include/stdio.rs imported via common
// [U1] include/fseterr.rs imported via common
// [U1] include/stdio-impl.rs imported via common

/* This file is not used on systems that have the __fseterr function,
   namely OpenBSD >= 7.6, musl libc, Haiku >= hrev58760.  */

#[unsafe(no_mangle)]
#[cfg(not(windows))]
pub unsafe extern "C" fn fseterr (fp: *mut FILE)
{
  // SAFETY: POSIX/gnulib C-ABI boundary wrapper; caller upholds pointer/descriptor preconditions and checks `errno`/return status on failure.
  unsafe {
  /* Most systems provide FILE as a struct and the necessary bitmask in
     <stdio.h>, because they need it for implementing getc() and putc() as
     fast macros.  */

  /* verbatim: only C 22-24 is this target's arm
  // /* Specification.  */
  // #include "fseterr.h"
  // 
  // #include <errno.h>
  // 
  // #include "stdio-impl.h"
  // 
  // /* This file is not used on systems that have the __fseterr function,
  //    namely OpenBSD >= 7.6, musl libc, Haiku >= hrev58760.  */
  // 
  // void
  // fseterr (FILE *fp)
  // {
  //   /* Most systems provide FILE as a struct and the necessary bitmask in
  //      <stdio.h>, because they need it for implementing getc() and putc() as
  //      fast macros.  */
  // #if defined _IO_EOF_SEEN || defined _IO_ftrylockfile || __GNU_LIBRARY__ == 1
  //   /* GNU libc, BeOS, Haiku, Linux libc5 */
  //   fp->_flags |= _IO_ERR_SEEN;
  // #elif defined __sferror || defined __DragonFly__ || defined __ANDROID__
  //   /* FreeBSD, NetBSD, OpenBSD < 7.6, DragonFly, Mac OS X, Cygwin, Minix 3, Android */
  //   fp_->_flags |= __SERR;
  // #elif defined __EMX__               /* emx+gcc */
  //   fp->_flags |= _IOERR;
  // #elif defined __minix               /* Minix */
  //   fp->_flags |= _IOERR;
  // #elif defined _IOERR                /* AIX, HP-UX, Solaris, OpenServer, UnixWare, mingw, MSVC, NonStop Kernel, OpenVMS */
  //   fp_->_flag |= _IOERR;
  // #elif defined __UCLIBC__            /* uClibc */
  //   fp->__modeflags |= __FLAG_ERROR;
  // #elif defined __QNX__               /* QNX */
  //   fp->_Mode |= 0x200 /* _MERR */;
  // #elif defined __MINT__              /* Atari FreeMiNT */
  //   fp->__error = 1;
  // #elif defined EPLAN9                /* Plan9 */
  //   if (fp->state != 0 /* CLOSED */)
  //     fp->state = 5 /* ERR */;
  // #elif 0                             /* unknown  */
  //   /* Portable fallback, based on an idea by Rich Felker.
  //      Wow! 6 system calls for something that is just a bit operation!
  //      Not activated on any system, because there is no way to repair FP when
  //      the sequence of system calls fails, and library code should not call
  //      abort().  */
  //   int saved_errno = errno;
  //   fflush (fp);
     */

  (*fp)._flags |= __SERR as c_short;

  }
}
