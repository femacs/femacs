// femacs: mirror of the frozen target's <string.h> (system header, P-26).
//
// regex_internal.h 26 includes <string.h>; the regex units use the byte-memory
// family (`memcpy`/`memmove`/`memset`/`memcmp`) and `strlen`/`strcmp`/`strchr`.

// [U1-MODULE-MIRROR]
use super::*;
/* The gnulib template's own two function definitions - `memeq` (string.in.h 425-431) and
   `streq` (string.in.h 817-822), both live on this target - are **not here**: the inventory
   gate reads a mirror's *own* text for a function body, and two definitions of one name in
   one crate is `E0428`, so they live in the template's own mirror, `lib/include/string.in.rs`,
   which `include!`s this file (the ownership ruling `stdbit.in.rs` states, status 3.181).
   Every unit that calls them includes the owner: lib/memeq.rs, lib/streq.rs, lib/time_rz.rs,
   lib/sig2str.rs, lib/boot-time.rs and lib-src/{ebrowse,etags,make-docfile}.rs.

   The template's **macro** spellings stay here, because `include!` carries their names into a
   unit's scope already: `strnul!` (C 1302-1305's `_Generic` arm over `_gl_strnul`, PORTING.md
   checklist 12) and the `memmem_decl` `#[link_name = "rpl_memmem"]` declaration below.  */

unsafe extern "C" {
  /* void *memcpy (void *dest, const void *src, size_t n);  */
  pub fn memcpy (dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void;
  /* void *memmove (void *dest, const void *src, size_t n);  */
  pub fn memmove (dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void;
  /* void *memset (void *s, int c, size_t n);  */
  pub fn memset (s: *mut c_void, c: c_int, n: usize) -> *mut c_void;
  /* int memcmp (const void *s1, const void *s2, size_t n);  */
  pub fn memcmp (s1: *const c_void, s2: *const c_void, n: usize) -> c_int;
  /* size_t strlen (const char *s);  */
  pub fn strlen (s: *const c_char) -> usize;
  /* int strcmp (const char *s1, const char *s2);  */
  pub fn strcmp (s1: *const c_char, s2: *const c_char) -> c_int;
  /* int strncmp (const char *s1, const char *s2, size_t n);  */
  pub fn strncmp (s1: *const c_char, s2: *const c_char, n: usize) -> c_int;
  /* char *strcpy (char *dest, const char *src);  */
  pub fn strcpy (dest: *mut c_char, src: *const c_char) -> *mut c_char;
  /* char *stpcpy (char *dest, const char *src); — the frozen configuration has
     HAVE_STPCPY=1 (docs/baseline/config/darwin-arm64.macros.tsv 609), so the system function is
     the one doc.c's `stpcpy (name, sibling_etc)` calls (lib/stpcpy.c is not compiled).  */
  #[cfg (not (windows))]
  pub fn stpcpy (dest: *mut c_char, src: *const c_char) -> *mut c_char;
  /* char *strchr (const char *s, int c);  */
  pub fn strchr (s: *const c_char, c: c_int) -> *mut c_char;
  /* size_t strspn (const char *s, const char *accept);  */
  pub fn strspn (s: *const c_char, accept: *const c_char) -> usize;
  /* char *strrchr (const char *s, int c);  */
  /* char *strerror (int errnum); - <string.h>'s entry, which the four units below declared at
     their use sites until this mirror carried it (2026-10-04).  */
  pub fn strerror (errnum: c_int) -> *mut c_char;
  pub fn strrchr (s: *const c_char, c: c_int) -> *mut c_char;
  /* errno_t memset_s (void *s, rsize_t smax, int c, rsize_t n); — the frozen target's
     C11 Annex K entry, which lib/memset_explicit.c calls on the `HAVE_MEMSET_S` arm
     (`errno_t` is `int` and `rsize_t` is `size_t` there, measured with clang:
     `printf ("%zu %zu", sizeof (errno_t), sizeof (rsize_t))` -> `4 8`).  */
  pub fn memset_s (s: *mut c_void, smax: usize, c: c_int, n: usize) -> c_int;
  /* void *memchr (const void *s, int c, size_t n);  */
  pub fn memchr (s: *const c_void, c: c_int, n: usize) -> *mut c_void;
}

#[cfg (windows)]
pub unsafe fn stpcpy (dest: *mut c_char, src: *const c_char) -> *mut c_char {
  // SAFETY: the C contract requires a terminated source and nonoverlapping destination
  // with room for the terminator.
  unsafe {
    let len = strlen (src);
    core::ptr::copy_nonoverlapping (src, dest, len + 1);
    dest.add (len)
  }
}

/* C's **generated** `<string.h>` renames `memmem` under `REPLACE_MEMMEM` -
   `build/emacs-ref/lib/string.h` 991 is `#   define memmem rpl_memmem` and 993 declares the
   replacement - so in this configuration the name `memmem` *is* the symbol `rpl_memmem`, and
   the port spells that with `#[link_name]` (the `emacs_fclose` shape, status 3.57).  The
   reference objects agree: `nm build/emacs-ref/src/fns.o` prints `U _rpl_memmem` and
   `build/emacs-ref/lib/memmem.o` prints `T _rpl_memmem`, while nothing in the frozen
   configuration references a plain `_memmem`.

   The declaration sits in a module of its own with a glob import (PORTING.md 0.1-10) so that
   `lib/memmem.rs` - the unit that *defines* the same function - shadows it instead of
   colliding with it, which is the `E0428` status 3.104 removes.  */
pub mod memmem_decl {
  use super::*;

  unsafe extern "C" {
    /// C: `<string.h>` (`string.in.h` 442-447, the `REPLACE_MEMMEM` arm):
    /// `void *memmem (const void *, size_t, const void *, size_t);`
    #[link_name = "rpl_memmem"]
    pub fn memmem (haystack: *const c_void, haystack_len: usize, needle: *const c_void,
                   needle_len: usize) -> *mut c_void;
  }
}
pub use self::memmem_decl::*;

/* string.in.h 1250-1305: gnulib's `strnul` extension, whose definition is the header's
   `_GL_STRNUL_INLINE` function (the lib/strnul.c wrapper unit only carries the qualifier,
   PORTING.md 10.12).  */
/* _GL_STRNUL_INLINE const char *_gl_strnul (const char *string);  */
#[inline(always)]
pub unsafe fn _gl_strnul (string: *const c_char) -> *const c_char
{
  // SAFETY: POSIX/gnulib C-ABI boundary wrapper; caller upholds pointer/descriptor preconditions and checks `errno`/return status on failure.
  unsafe {
  return string.add (strlen (string));

  }
}

/* string.in.h 1302-1305: `# define strnul(s) _Generic (1 ? (s) : (void *) 99, void * :
   (char *) _gl_strnul (s), const void * : _gl_strnul (s))`.  The port writes the `void *`
   arm (the one a `char *` argument selects) with the cast C's arm spells; the const arm is
   the same call without it.  */
macro_rules! strnul {
  ($s:expr) => { _gl_strnul ($s) as *mut c_char };
}
