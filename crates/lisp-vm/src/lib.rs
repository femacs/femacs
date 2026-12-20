#![deny(static_mut_refs, unsafe_op_in_unsafe_fn)]
#![allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    dead_code,
    unused_imports,
    unused_macros,
    unused_variables,
    unused_mut,
    unused_unsafe,
    unexpected_cfgs,
    ambiguous_glob_reexports,
    unused_parens,
    unused_braces,
    unused_doc_comments,
    unreachable_code,
    unreachable_patterns,
    unused_assignments,
    unused_attributes,
    unused_labels,
    irrefutable_let_patterns,
    while_true,
    unknown_lints,
    unpredictable_function_pointer_comparisons,
    dropping_copy_types,
    clashing_extern_declarations,
    suspicious_runtime_symbol_definitions
)]

pub mod sys;
pub use sys::globals_cell::VmGlobal;
include!(concat!(env!("OUT_DIR"), "/vm_fingerprint.rs"));
#[cfg(feature = "isolate_vm")]
mod dump_identity;
#[cfg(feature = "isolate_vm")]
pub use dump_identity::portable_dump_fingerprint;
#[macro_use] pub(crate) mod sys_common;
#[macro_use] pub(crate) mod common;

#[path = "ported/lib/fingerprint.rs"] pub mod u_lib_fingerprint;
#[path = "ported/lib/memmem.rs"] pub mod u_lib_memmem;
#[path = "ported/lib/mktime.rs"] pub mod u_lib_mktime;
#[path = "ported/lib/acl-errno-valid.rs"] pub mod u_lib_acl_errno_valid;
#[path = "ported/lib/acl-internal.rs"] pub mod u_lib_acl_internal;
#[path = "ported/lib/get-permissions.rs"] pub mod u_lib_get_permissions;
#[path = "ported/lib/set-permissions.rs"] pub mod u_lib_set_permissions;
#[path = "ported/lib/allocator.rs"] pub mod u_lib_allocator;
#[path = "ported/lib/openat-proc.rs"] pub mod u_lib_openat_proc;
#[path = "ported/lib/binary-io.rs"] pub mod u_lib_binary_io;
#[path = "ported/lib/boot-time.rs"] pub mod u_lib_boot_time;
#[path = "ported/lib/byteswap.rs"] pub mod u_lib_byteswap;
#[path = "ported/lib/c-ctype.rs"] pub mod u_lib_c_ctype;
#[path = "ported/lib/c-strcasecmp.rs"] pub mod u_lib_c_strcasecmp;
#[path = "ported/lib/c-strncasecmp.rs"] pub mod u_lib_c_strncasecmp;
#[path = "ported/lib/canonicalize-lgpl.rs"] pub mod u_lib_canonicalize_lgpl;
#[path = "ported/lib/careadlinkat.rs"] pub mod u_lib_careadlinkat;
#[path = "ported/lib/close-stream.rs"] pub mod u_lib_close_stream;
#[path = "ported/lib/copy-file-range.rs"] pub mod u_lib_copy_file_range;
#[path = "ported/lib/md5-stream.rs"] pub mod u_lib_md5_stream;
#[path = "ported/lib/md5.rs"] pub mod u_lib_md5;
#[path = "ported/lib/sha1.rs"] pub mod u_lib_sha1;
#[path = "ported/lib/sha256.rs"] pub mod u_lib_sha256;
#[path = "ported/lib/sha3.rs"] pub mod u_lib_sha3;
#[path = "ported/lib/sha512.rs"] pub mod u_lib_sha512;
#[path = "ported/lib/dtoastr.rs"] pub mod u_lib_dtoastr;
#[path = "ported/lib/dtotimespec.rs"] pub mod u_lib_dtotimespec;
#[path = "ported/lib/endian.rs"] pub mod u_lib_endian;
#[path = "ported/lib/file-has-acl.rs"] pub mod u_lib_file_has_acl;
#[path = "ported/lib/filemode.rs"] pub mod u_lib_filemode;
#[path = "ported/lib/filevercmp.rs"] pub mod u_lib_filevercmp;
#[path = "ported/lib/fpending.rs"] pub mod u_lib_fpending;
#[path = "ported/lib/free.rs"] pub mod u_lib_free;
#[path = "ported/lib/fseterr.rs"] pub mod u_lib_fseterr;
#[path = "ported/lib/fstatat.rs"] pub mod u_lib_fstatat;
#[path = "ported/lib/fsusage.rs"] pub mod u_lib_fsusage;
#[path = "ported/lib/futimens.rs"] pub mod u_lib_futimens;
#[path = "ported/lib/getopt.rs"] pub mod u_lib_getopt;
#[path = "ported/lib/getopt1.rs"] pub mod u_lib_getopt1;
#[path = "ported/lib/getrandom.rs"] pub mod u_lib_getrandom;
#[path = "ported/lib/gettime.rs"] pub mod u_lib_gettime;
#[path = "ported/lib/malloc/dynarray_at_failure.rs"] pub mod u_lib_malloc_dynarray_at_failure;
#[path = "ported/lib/malloc/dynarray_emplace_enlarge.rs"] pub mod u_lib_malloc_dynarray_emplace_enlarge;
#[path = "ported/lib/malloc/dynarray_finalize.rs"] pub mod u_lib_malloc_dynarray_finalize;
#[path = "ported/lib/malloc/dynarray_resize.rs"] pub mod u_lib_malloc_dynarray_resize;
#[path = "ported/lib/malloc/dynarray_resize_clear.rs"] pub mod u_lib_malloc_dynarray_resize_clear;
#[path = "ported/lib/malloc/scratch_buffer_grow.rs"] pub mod u_lib_malloc_scratch_buffer_grow;
#[path = "ported/lib/malloc/scratch_buffer_grow_preserve.rs"] pub mod u_lib_malloc_scratch_buffer_grow_preserve;
#[path = "ported/lib/malloc/scratch_buffer_set_array_size.rs"] pub mod u_lib_malloc_scratch_buffer_set_array_size;
#[path = "ported/lib/issymlink.rs"] pub mod u_lib_issymlink;
#[path = "ported/lib/mini-gmp-gnulib.rs"] pub mod u_lib_mini_gmp_gnulib;
#[path = "ported/lib/lstat.rs"] pub mod u_lib_lstat;
#[path = "ported/lib/memeq.rs"] pub mod u_lib_memeq;
#[path = "ported/lib/mempcpy.rs"] pub mod u_lib_mempcpy;
#[path = "ported/lib/memrchr.rs"] pub mod u_lib_memrchr;
#[path = "ported/lib/memset_explicit.rs"] pub mod u_lib_memset_explicit;
#[path = "ported/lib/nanosleep.rs"] pub mod u_lib_nanosleep;
#[path = "ported/lib/nproc.rs"] pub mod u_lib_nproc;
#[path = "ported/lib/nstrftime.rs"] pub mod u_lib_nstrftime;
#[path = "ported/lib/pipe2.rs"] pub mod u_lib_pipe2;
#[path = "ported/lib/qcopy-acl.rs"] pub mod u_lib_qcopy_acl;
#[path = "ported/lib/rawmemchr.rs"] pub mod u_lib_rawmemchr;
#[path = "ported/lib/regex.rs"] pub mod u_lib_regex;
#[path = "ported/lib/sig2str.rs"] pub mod u_lib_sig2str;
#[path = "ported/lib/sigdescr_np.rs"] pub mod u_lib_sigdescr_np;
#[path = "ported/lib/stat-time.rs"] pub mod u_lib_stat_time;
#[path = "ported/lib/stdc_bit_width.rs"] pub mod u_lib_stdc_bit_width;
#[path = "ported/lib/stdc_count_ones.rs"] pub mod u_lib_stdc_count_ones;
#[path = "ported/lib/stdc_leading_zeros.rs"] pub mod u_lib_stdc_leading_zeros;
#[path = "ported/lib/stdc_memreverse8u.rs"] pub mod u_lib_stdc_memreverse8u;
#[path = "ported/lib/stdc_trailing_zeros.rs"] pub mod u_lib_stdc_trailing_zeros;
#[path = "ported/lib/stdlib.rs"] pub mod u_lib_stdlib;
#[path = "ported/lib/streq.rs"] pub mod u_lib_streq;
#[path = "ported/lib/strnul.rs"] pub mod u_lib_strnul;
#[path = "ported/lib/tempname.rs"] pub mod u_lib_tempname;
#[path = "ported/lib/time_rz.rs"] pub mod u_lib_time_rz;
#[path = "ported/lib/timegm.rs"] pub mod u_lib_timegm;
#[path = "ported/lib/timespec.rs"] pub mod u_lib_timespec;
#[path = "ported/lib/timespec-add.rs"] pub mod u_lib_timespec_add;
#[path = "ported/lib/timespec-sub.rs"] pub mod u_lib_timespec_sub;
#[path = "ported/lib/u64.rs"] pub mod u_lib_u64;
#[path = "ported/lib/unistd.rs"] pub mod u_lib_unistd;
#[path = "ported/lib/utimens.rs"] pub mod u_lib_utimens;
#[path = "ported/lib/utimensat.rs"] pub mod u_lib_utimensat;
#[path = "ported/lib/openat-die.rs"] pub mod u_lib_openat_die;
#[path = "ported/lib/save-cwd.rs"] pub mod u_lib_save_cwd;
#[path = "ported/lib/mini-gmp.rs"] pub mod u_lib_mini_gmp;

pub mod nonlocal;
pub mod roots;
pub mod state;
pub mod vm_primitives;
pub mod safe_domain;
pub mod host_runtime;
pub mod rope;
pub mod jit;
pub mod gc_engine;
pub mod poly;
pub mod worker_pool;
pub mod worker_bridge;
pub use host_runtime::ConcurrencyMode;
pub use vm_primitives::editor_main;
pub(crate) mod safe_cmds;
pub(crate) mod safe_buffer;
pub(crate) mod safe_callint;
pub(crate) mod safe_casefiddle;
pub(crate) mod safe_casetab;
pub(crate) mod safe_category;
pub(crate) mod safe_character;
pub(crate) mod safe_data;
pub(crate) mod safe_doc;
pub(crate) mod safe_floatfns;
pub(crate) mod safe_json;
pub(crate) mod safe_keymap;
pub(crate) mod safe_macros;
pub(crate) mod safe_marker;
pub(crate) mod safe_search;
pub(crate) mod safe_sort;
pub(crate) mod safe_syntax;
pub(crate) mod safe_textprop;
pub(crate) mod safe_undo;
pub(crate) mod safe_window;
#[path = "ported/src/include/buildobj.rs"] pub(crate) mod buildobj;
#[path = "ported/src/include/macuvs.rs"] pub(crate) mod macuvs;
const _: () = assert!(macuvs::mac_uvs_table_adobe_japan1_bytes.len() == 73655);
#[cfg(feature = "have_window_system")]
pub(crate) use common::frame_image_accessors;
#[path = "ported/src/dispnew.rs"] pub(crate) mod dispnew;
#[path = "ported/src/frame.rs"] pub(crate) mod frame;
#[path = "ported/src/scroll.rs"] pub(crate) mod scroll;
#[path = "ported/src/xdisp.rs"] pub(crate) mod xdisp;
#[path = "ported/src/menu.rs"] pub(crate) mod menu;
#[path = "ported/src/window.rs"] pub(crate) mod window;
#[path = "ported/src/charset.rs"] pub(crate) mod charset;
#[path = "ported/src/coding.rs"] pub(crate) mod coding;
#[path = "ported/src/category.rs"] pub(crate) mod category;
#[path = "ported/src/ccl.rs"] pub(crate) mod ccl;
#[path = "ported/src/character.rs"] pub(crate) mod character;
#[path = "ported/src/chartab.rs"] pub(crate) mod chartab;
#[path = "ported/src/bidi.rs"] pub(crate) mod bidi;
#[path = "ported/src/cm.rs"] pub(crate) mod cm;
#[path = "ported/src/term.rs"] pub(crate) mod term;
#[path = "ported/src/terminal.rs"] pub(crate) mod terminal;
#[path = "ported/src/xfaces.rs"] pub(crate) mod xfaces;
#[path = "ported/src/emacs.rs"] pub(crate) mod emacs;
#[path = "ported/src/keyboard.rs"] pub(crate) mod keyboard;
#[path = "ported/src/macros.rs"] pub(crate) mod macros;
#[path = "ported/src/keymap.rs"] pub(crate) mod keymap;
#[path = "ported/src/sysdep.rs"] pub(crate) mod sysdep;
#[path = "ported/src/bignum.rs"] pub(crate) mod bignum;
#[path = "ported/src/buffer.rs"] pub(crate) mod buffer;
#[path = "ported/src/filelock.rs"] pub(crate) mod filelock;
#[path = "ported/src/insdel.rs"] pub(crate) mod insdel;
#[path = "ported/src/marker.rs"] pub(crate) mod marker;
#[path = "ported/src/minibuf.rs"] pub(crate) mod minibuf;
#[path = "ported/src/fileio.rs"] pub(crate) mod fileio;
#[path = "ported/src/dired.rs"] pub(crate) mod dired;
#[path = "ported/src/cmds.rs"] pub(crate) mod cmds;
#[path = "ported/src/casetab.rs"] pub(crate) mod casetab;
#[path = "ported/src/casefiddle.rs"] pub(crate) mod casefiddle;
#[path = "ported/src/indent.rs"] pub(crate) mod indent;
#[path = "ported/src/search.rs"] pub(crate) mod search;
#[path = "ported/src/regex-emacs.rs"] pub(crate) mod regex_emacs;
#[path = "ported/src/undo.rs"] pub(crate) mod undo;
#[path = "ported/src/alloc.rs"] pub(crate) mod alloc;
#[path = "ported/src/pdumper.rs"] pub(crate) mod pdumper;
#[path = "ported/src/data.rs"] pub(crate) mod data;
#[path = "ported/src/doc.rs"] pub(crate) mod doc;
#[path = "ported/src/editfns.rs"] pub(crate) mod editfns;
#[path = "ported/src/callint.rs"] pub(crate) mod callint;
#[path = "ported/src/eval.rs"] pub(crate) mod eval;
#[path = "ported/src/floatfns.rs"] pub(crate) mod floatfns;
#[path = "ported/src/fns.rs"] pub(crate) mod fns;
#[path = "ported/src/sort.rs"] pub(crate) mod sort;
#[path = "ported/src/font.rs"] pub(crate) mod font;
#[path = "ported/src/print.rs"] pub(crate) mod print;
#[path = "ported/src/lread.rs"] pub(crate) mod lread;
#[path = "ported/src/syntax.rs"] pub(crate) mod syntax;
#[path = "ported/src/bytecode.rs"] pub(crate) mod bytecode;
#[path = "ported/src/comp.rs"] pub(crate) mod comp;
#[path = "ported/src/dynlib.rs"] pub(crate) mod dynlib;
#[path = "ported/src/emacs-module.rs"] pub(crate) mod emacs_module;
#[path = "ported/src/process.rs"] pub(crate) mod process;
#[path = "ported/src/gnutls.rs"] pub(crate) mod gnutls;
#[path = "ported/src/callproc.rs"] pub(crate) mod callproc;
#[path = "ported/src/region-cache.rs"] pub(crate) mod region_cache;
#[path = "ported/src/sound.rs"] pub(crate) mod sound;
#[path = "ported/src/timefns.rs"] pub(crate) mod timefns;
#[path = "ported/src/atimer.rs"] pub(crate) mod atimer;
#[path = "ported/src/doprnt.rs"] pub(crate) mod doprnt;
#[path = "ported/src/intervals.rs"] pub(crate) mod intervals;
#[path = "ported/src/textprop.rs"] pub(crate) mod textprop;
#[path = "ported/src/composite.rs"] pub(crate) mod composite;
#[path = "ported/src/xml.rs"] pub(crate) mod xml;
#[path = "ported/src/lcms.rs"] pub(crate) mod lcms;
#[path = "ported/src/profiler.rs"] pub(crate) mod profiler;
#[path = "ported/src/decompress.rs"] pub(crate) mod decompress;
#[path = "ported/src/thread.rs"] pub(crate) mod thread;
#[path = "ported/src/systhread.rs"] pub(crate) mod systhread;
#[path = "ported/src/sqlite.rs"] pub(crate) mod sqlite;
#[path = "ported/src/treesit.rs"] pub(crate) mod treesit;
#[path = "ported/src/itree.rs"] pub(crate) mod itree;
#[path = "ported/src/json.rs"] pub(crate) mod json;
#[cfg(feature = "have_ns")] #[path = "ported/src/fontset.rs"] pub(crate) mod fontset;
#[cfg(feature = "have_ns")] #[path = "ported/src/fringe.rs"] pub(crate) mod fringe;
#[cfg(feature = "have_ns")] #[path = "ported/src/image.rs"] pub(crate) mod image;
#[path = "ported/src/terminfo.rs"] pub(crate) mod terminfo;
#[path = "ported/src/kqueue.rs"] pub(crate) mod kqueue;
#[cfg(feature = "have_ns")] #[path = "ported/src/abi_shim.rs"] pub(crate) mod abi_shim;
