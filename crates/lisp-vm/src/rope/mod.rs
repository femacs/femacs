//! SumTree Rope buffer backing and SIMD bridge for `crates/lisp-vm` (`C14`).
//!
//! Large buffers can switch to lazy-flat Rope-authoritative mutations
//! (`BUFFER_TEXT_ROPE_ACTIVE | BUFFER_TEXT_GAP_STALE`), preserving all gap-buffer metadata
//! (`Z`, `Z_BYTE`, markers, intervals, overlays, undo, narrowing) in `O(log N)` without
//! full-buffer `memmove`, and materializing the flat gap buffer on demand only when legacy
//! raw-pointer readers request contiguous addresses.

#![deny(static_mut_refs, unsafe_op_in_unsafe_fn)]

pub mod simd;
pub mod tree;

pub use tree::{RopeText, TextSummary};

use core::ffi::{c_char, c_void};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::alloc::memory_full;
use crate::common::*;

/// Threshold in bytes (`2 MiB`) above which buffer mutations can switch to `RopeText`-direct mode.
pub const ROPE_DIRECT_BYTES: isize = 2 * 1024 * 1024;
/// Threshold in bytes (`16 MiB`) above which buffer mutations ALWAYS stay Rope-authoritative.
pub const ROPE_ALWAYS_DIRECT_BYTES: isize = 16 * 1024 * 1024;

struct BufferRopeEntry {
    rope: Arc<RopeText>,
    rope_valid: bool,
    revision: u64,
    synced_chars_modiff: modiff_count,
    synced_z_byte: isize,
    synced_multibyte: bool,
    cached_chunk_start: usize,
    cached_chunk_end: usize,
    materialize_count: u32,
    flat_sync_budget: u32,
}

static ROPE_REGISTRY: OnceLock<Mutex<HashMap<usize, BufferRopeEntry>>> = OnceLock::new();

#[inline]
fn registry() -> &'static Mutex<HashMap<usize, BufferRopeEntry>> {
    ROPE_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

#[inline]
unsafe fn buffer_text_is_multibyte(b: *mut buffer) -> bool {
    // SAFETY: Caller supplies a valid live `*mut buffer`.
    !NILP(unsafe { BVAR!(b, enable_multibyte_characters_) })
}

#[inline]
unsafe fn read_gap_buffer_into_rope(b: *mut buffer) -> Arc<RopeText> {
    // SAFETY: Caller guarantees `b` and `(*b).text` are valid live pointers with an up-to-date
    // gap buffer (`BUFFER_TEXT_GAP_STALE == 0`).
    unsafe {
        let text = (*b).text;
        let multibyte = buffer_text_is_multibyte(b);
        let z_bytes = ((*text).z_byte - BEG_BYTE as isize).max(0) as usize;
        let before_len = ((*text).gpt_byte - BEG_BYTE as isize).clamp(0, z_bytes as isize) as usize;
        let after_len = z_bytes.saturating_sub(before_len);
        let beg = (*text).beg;
        let before = if beg.is_null() || before_len == 0 {
            &[][..]
        } else {
            core::slice::from_raw_parts(beg, before_len)
        };
        let after = if beg.is_null() || after_len == 0 {
            &[][..]
        } else {
            let after_off = ((*text).gpt_byte + (*text).gap_size - BEG_BYTE as isize) as usize;
            core::slice::from_raw_parts(beg.add(after_off), after_len)
        };
        Arc::new(RopeText::from_two_slices(before, after, multibyte))
    }
}

/// Ensure a buffer has an up-to-date `Arc<RopeText>` entry and return an `O(1)` cloned snapshot.
pub unsafe fn ensure_rope_synced(b: *mut buffer) -> Arc<RopeText> {
    // SAFETY: Caller supplies a valid live `*mut buffer` with non-null `text`.
    unsafe { snapshot_buffer_rope(b).1 }
}

/// Return `(monotonic_revision, Arc<RopeText>)` snapshot in `O(1)` when already synced.
pub unsafe fn snapshot_buffer_rope(b: *mut buffer) -> (u64, Arc<RopeText>) {
    // SAFETY: Caller supplies a valid live `*mut buffer` with non-null `text`.
    unsafe {
        let text = (*b).text;
        let key = text as usize;
        let chars_modiff = (*text).chars_modiff;
        let z_byte = (*text).z_byte;
        let multibyte = buffer_text_is_multibyte(b);
        let gap_stale = ((*text).bits & BUFFER_TEXT_GAP_STALE) != 0;

        {
            let guard = registry().lock().expect("rope registry lock");
            if let Some(entry) = guard.get(&key) {
                if gap_stale
                    || (entry.rope_valid
                        && entry.synced_chars_modiff == chars_modiff
                        && entry.synced_z_byte == z_byte
                        && entry.synced_multibyte == multibyte)
                {
                    (*text).bits |= BUFFER_TEXT_ROPE_ACTIVE;
                    return (entry.revision, Arc::clone(&entry.rope));
                }
            }
        }

        // Build outside the lock to keep lock hold minimal; if gap was somehow stale
        // without an entry, recover empty rope safely.
        let rope = if gap_stale {
            Arc::new(RopeText::new(multibyte))
        } else {
            read_gap_buffer_into_rope(b)
        };

        let mut guard = registry().lock().expect("rope registry lock");
        let (prev_rev, prev_mat, prev_budget) = guard
            .get(&key)
            .map(|e| (e.revision, e.materialize_count, e.flat_sync_budget))
            .unwrap_or((0, 0, 0));
        let next_rev = prev_rev.wrapping_add(1);
        (*text).bits |= BUFFER_TEXT_ROPE_ACTIVE | BUFFER_TEXT_ROPE_TRACKED;
        guard.insert(
            key,
            BufferRopeEntry {
                rope: Arc::clone(&rope),
                rope_valid: true,
                revision: next_rev,
                synced_chars_modiff: chars_modiff,
                synced_z_byte: z_byte,
                synced_multibyte: multibyte,
                cached_chunk_start: 0,
                cached_chunk_end: 0,
                materialize_count: prev_mat,
                flat_sync_budget: prev_budget,
            },
        );
        (next_rev, rope)
    }
}

/// Return current monotonic revision for buffer `b`.
pub unsafe fn buffer_revision(b: *mut buffer) -> u64 {
    // SAFETY: Caller supplies a valid live `*mut buffer` with non-null `text`.
    unsafe {
        let text = (*b).text;
        let key = text as usize;
        let modiff = (*text).modiff as u64;
        let mut guard = registry().lock().expect("rope registry lock");
        (*text).bits |= BUFFER_TEXT_ROPE_TRACKED;
        let entry = guard.entry(key).or_insert_with(|| BufferRopeEntry {
            rope: Arc::new(RopeText::new(false)),
            rope_valid: false,
            revision: modiff,
            synced_chars_modiff: 0,
            synced_z_byte: 0,
            synced_multibyte: false,
            cached_chunk_start: 0,
            cached_chunk_end: 0,
            materialize_count: 0,
            flat_sync_budget: 0,
        });
        entry.revision
    }
}

/// Mark cached `RopeText` as unsynced after a direct flat-gap mutation while preserving
/// `flat_sync_budget` and `materialize_count`.
pub unsafe fn mark_rope_unsynced(b: *mut buffer) {
    // SAFETY: Caller guarantees flat gap buffer holds authoritative bytes (`GAP_STALE == 0`).
    unsafe {
        if b.is_null() || (*b).text.is_null() {
            return;
        }
        let text = (*b).text;
        (*text).bits &= !BUFFER_TEXT_ROPE_ACTIVE;
        let key = text as usize;
        let mut guard = registry().lock().expect("rope registry lock");
        if let Some(entry) = guard.get_mut(&key) {
            entry.rope_valid = false;
            entry.rope = Arc::new(RopeText::new(false));
            entry.revision = entry.revision.wrapping_add(1);
            entry.cached_chunk_start = 0;
            entry.cached_chunk_end = 0;
        }
    }
}

/// Increment revision counter on buffer `b` (used on mutations/hooks).
pub unsafe fn bump_buffer_revision(b: *mut buffer) {
    // SAFETY: Caller supplies a valid live `*mut buffer` with non-null `text`.
    unsafe {
        if b.is_null() || (*b).text.is_null() {
            return;
        }
        let text = (*b).text;
        if ((*text).bits & BUFFER_TEXT_ROPE_TRACKED) == 0 {
            return;
        }
        let key = text as usize;
        let mut guard = registry().lock().expect("rope registry lock");
        if let Some(entry) = guard.get_mut(&key) {
            entry.revision = entry.revision.wrapping_add(1);
        }
    }
}

/// Synchronize cached `chars_modiff` on `RopeText` metadata after caller bumps `MODIFF`.
pub unsafe fn sync_rope_modiff(b: *mut buffer, new_chars_modiff: modiff_count) {
    // SAFETY: Caller supplies a valid live `*mut buffer` with non-null `text`.
    unsafe {
        if b.is_null() || (*b).text.is_null() {
            return;
        }
        let text = (*b).text;
        if ((*text).bits & BUFFER_TEXT_ROPE_ACTIVE) == 0 {
            return;
        }
        let key = text as usize;
        let mut guard = registry().lock().expect("rope registry lock");
        if let Some(entry) = guard.get_mut(&key) {
            if entry.rope_valid {
                entry.synced_chars_modiff = new_chars_modiff;
                entry.synced_z_byte = (*text).z_byte;
            }
        }
    }
}

/// Decide whether an edit at `edit_byte_1based` with `extra_bytes` net growth should operate
/// directly on `RopeText` (`GAP_STALE`) or keep a recently materialized flat gap synced locally.
pub unsafe fn should_use_rope_direct(
    b: *mut buffer,
    edit_byte_1based: isize,
    extra_bytes: isize,
) -> bool {
    // SAFETY: Caller passes valid live `*mut buffer` with non-null `text`.
    unsafe {
        let text = (*b).text;
        let bits = (*text).bits;
        if (bits & BUFFER_TEXT_INHIBIT_SHRINKING) != 0 {
            return false;
        }
        if (bits & BUFFER_TEXT_GAP_STALE) != 0 {
            return true;
        }
        let total_after = ((*text).z_byte - BEG_BYTE as isize) + extra_bytes;
        if total_after < ROPE_DIRECT_BYTES {
            return false;
        }
        if total_after >= ROPE_ALWAYS_DIRECT_BYTES {
            return true;
        }
        if (edit_byte_1based - (*text).gpt_byte).abs() <= 65_536 {
            return false;
        }
        // A small append at the existing gap of an untracked unibyte buffer
        // can keep amortizing gap growth without building a Rope for every
        // successive byte string. Tracked buffers continue to update the Rope.
        if (1..=32).contains(&extra_bytes)
            && (bits & BUFFER_TEXT_ROPE_TRACKED) == 0
            && edit_byte_1based == (*text).z_byte
            && edit_byte_1based == (*text).gpt_byte
            && !buffer_text_is_multibyte(b)
        {
            return false;
        }
        let key = text as usize;
        let mut guard = registry().lock().expect("rope registry lock");
        if let Some(entry) = guard.get_mut(&key) {
            if entry.flat_sync_budget > 0 {
                if (edit_byte_1based - (*text).gpt_byte).abs() <= 65_536 {
                    return false;
                }
                entry.flat_sync_budget = entry.flat_sync_budget.saturating_sub(1);
                return true;
            }
        }
        true
    }
}

/// Attempt an `O(log N)` Rope-authoritative insertion without touching the gap buffer.
///
/// Returns `true` if the buffer switched to/continued in `GAP_STALE` Rope-authoritative mode
/// (the caller MUST update `Z`/`ZV`/`Z_BYTE`/`ZV_BYTE`/`MODIFF`/markers/intervals and skip
/// `move_gap_both`/`make_gap`/`memcpy`).
/// Returns `false` if the gap buffer should be mutated normally; if `ROPE_ACTIVE` is already set,
/// updates `RopeText` in lockstep.
pub unsafe fn try_rope_insert(
    b: *mut buffer,
    bytepos_1based: isize,
    bytes: &[u8],
    new_chars_modiff: modiff_count,
) -> bool {
    // SAFETY: Caller supplies a valid live `*mut buffer` and slice `bytes`.
    unsafe {
        let text = (*b).text;
        let bits = (*text).bits;
        if (bits & BUFFER_TEXT_INHIBIT_SHRINKING) != 0 {
            invalidate_buffer_rope(b);
            return false;
        }
        let gap_stale = (bits & BUFFER_TEXT_GAP_STALE) != 0;
        let rope_active = (bits & BUFFER_TEXT_ROPE_ACTIVE) != 0;
        let use_rope_direct = should_use_rope_direct(b, bytepos_1based, bytes.len() as isize);

        if !use_rope_direct {
            if !rope_active {
                bump_buffer_revision(b);
                return false;
            }
            let off = (bytepos_1based - BEG_BYTE as isize).max(0) as usize;
            let chars_modiff = (*text).chars_modiff;
            let z_byte = (*text).z_byte;
            let multibyte = buffer_text_is_multibyte(b);
            let key = text as usize;
            let mut guard = registry().lock().expect("rope registry lock");
            if let Some(entry) = guard.get_mut(&key) {
                if entry.rope_valid
                    && entry.synced_chars_modiff == chars_modiff
                    && entry.synced_z_byte == z_byte
                    && entry.synced_multibyte == multibyte
                {
                    let rope_mut = Arc::make_mut(&mut entry.rope);
                    rope_mut.insert_bytes(off, bytes);
                    entry.revision = entry.revision.wrapping_add(1);
                    entry.synced_chars_modiff = new_chars_modiff;
                    entry.synced_z_byte = (rope_mut.byte_len() as isize) + BEG_BYTE as isize;
                    entry.cached_chunk_start = 0;
                    entry.cached_chunk_end = 0;
                    return false;
                }
                entry.rope_valid = false;
                entry.rope = Arc::new(RopeText::new(false));
                entry.revision = entry.revision.wrapping_add(1);
                entry.cached_chunk_start = 0;
                entry.cached_chunk_end = 0;
            }
            (*text).bits &= !BUFFER_TEXT_ROPE_ACTIVE;
            return false;
        }

        // Ensure rope exists and reflects pre-insert text.
        if !gap_stale {
            let _ = snapshot_buffer_rope(b);
        }
        let off = (bytepos_1based - BEG_BYTE as isize).max(0) as usize;
        let key = text as usize;
        let mut guard = registry().lock().expect("rope registry lock");
        if let Some(entry) = guard.get_mut(&key) {
            let rope_mut = Arc::make_mut(&mut entry.rope);
            rope_mut.insert_bytes(off, bytes);
            entry.rope_valid = true;
            entry.revision = entry.revision.wrapping_add(1);
            entry.synced_chars_modiff = new_chars_modiff;
            entry.synced_z_byte = (rope_mut.byte_len() as isize) + BEG_BYTE as isize;
            entry.cached_chunk_start = 0;
            entry.cached_chunk_end = 0;
        }
        (*text).bits |= BUFFER_TEXT_ROPE_ACTIVE | BUFFER_TEXT_GAP_STALE;
        true
    }
}

/// Perform an `O(log N)` Rope-authoritative deletion (`BUFFER_TEXT_GAP_STALE` set).
pub unsafe fn try_rope_delete(
    b: *mut buffer,
    from_byte_1based: isize,
    to_byte_1based: isize,
    new_chars_modiff: modiff_count,
) -> bool {
    // SAFETY: Caller supplies a valid live `*mut buffer` with valid byte range.
    unsafe {
        let text = (*b).text;
        let bits = (*text).bits;
        if (bits & BUFFER_TEXT_INHIBIT_SHRINKING) != 0 {
            invalidate_buffer_rope(b);
            return false;
        }
        let gap_stale = (bits & BUFFER_TEXT_GAP_STALE) != 0;
        if !gap_stale {
            let _ = snapshot_buffer_rope(b);
        }
        let start = (from_byte_1based - BEG_BYTE as isize).max(0) as usize;
        let end = (to_byte_1based - BEG_BYTE as isize).max(start as isize) as usize;
        let key = text as usize;
        let mut guard = registry().lock().expect("rope registry lock");
        if let Some(entry) = guard.get_mut(&key) {
            let rope_mut = Arc::make_mut(&mut entry.rope);
            rope_mut.delete_byte_range(start, end);
            entry.rope_valid = true;
            entry.revision = entry.revision.wrapping_add(1);
            entry.synced_chars_modiff = new_chars_modiff;
            entry.synced_z_byte = (rope_mut.byte_len() as isize) + BEG_BYTE as isize;
            entry.cached_chunk_start = 0;
            entry.cached_chunk_end = 0;
        }
        (*text).bits |= BUFFER_TEXT_ROPE_ACTIVE | BUFFER_TEXT_GAP_STALE;
        true
    }
}

/// Keep an active `RopeText` updated in lockstep after a flat gap-buffer deletion (never sets `GAP_STALE`).
pub unsafe fn sync_rope_delete_lockstep(
    b: *mut buffer,
    from_byte_1based: isize,
    to_byte_1based: isize,
    new_chars_modiff: modiff_count,
) {
    // SAFETY: Caller supplies a valid live `*mut buffer` with valid byte range.
    unsafe {
        let text = (*b).text;
        let bits = (*text).bits;
        if (bits & BUFFER_TEXT_INHIBIT_SHRINKING) != 0 || (bits & BUFFER_TEXT_ROPE_ACTIVE) == 0 {
            bump_buffer_revision(b);
            return;
        }
        let start = (from_byte_1based - BEG_BYTE as isize).max(0) as usize;
        let end = (to_byte_1based - BEG_BYTE as isize).max(start as isize) as usize;
        let chars_modiff = (*text).chars_modiff;
        let z_byte = (*text).z_byte;
        let multibyte = buffer_text_is_multibyte(b);
        let key = text as usize;
        let mut guard = registry().lock().expect("rope registry lock");
        if let Some(entry) = guard.get_mut(&key) {
            if entry.rope_valid
                && entry.synced_chars_modiff == chars_modiff
                && entry.synced_z_byte == z_byte
                && entry.synced_multibyte == multibyte
            {
                let rope_mut = Arc::make_mut(&mut entry.rope);
                rope_mut.delete_byte_range(start, end);
                entry.revision = entry.revision.wrapping_add(1);
                entry.synced_chars_modiff = new_chars_modiff;
                entry.synced_z_byte = (rope_mut.byte_len() as isize) + BEG_BYTE as isize;
                entry.cached_chunk_start = 0;
                entry.cached_chunk_end = 0;
                return;
            }
            entry.rope_valid = false;
            entry.rope = Arc::new(RopeText::new(false));
            entry.revision = entry.revision.wrapping_add(1);
            entry.cached_chunk_start = 0;
            entry.cached_chunk_end = 0;
        }
        (*text).bits &= !BUFFER_TEXT_ROPE_ACTIVE;
    }
}

/// Fast-path inline check: if `BUFFER_TEXT_GAP_STALE` is set, materialize Rope bytes back into
/// the flat gap buffer so callers requesting raw contiguous pointers work identically.
#[inline(always)]
pub unsafe fn ensure_gap_materialized(b: *mut buffer) {
    // SAFETY: Caller passes valid `*mut buffer`; only accesses `(*b).text`.
    unsafe {
        if b.is_null() || (*b).text.is_null() {
            return;
        }
        if ((*(*b).text).bits & BUFFER_TEXT_GAP_STALE) != 0 {
            materialize_gap_slow(b);
        }
    }
}

#[cold]
#[inline(never)]
unsafe fn materialize_gap_slow(b: *mut buffer) {
    // SAFETY: Called only when `BUFFER_TEXT_GAP_STALE` is set on live `b`; copies all Rope
    // chunks into heap-backed `(*(*b).text).beg`, preserving pdumper/gap-anchor invariants.
    unsafe {
        let text = (*b).text;
        let key = text as usize;
        let rope_opt = {
            let guard = registry().lock().expect("rope registry lock");
            guard
                .get(&key)
                .filter(|e| e.rope_valid)
                .map(|e| Arc::clone(&e.rope))
        };
        let Some(rope) = rope_opt else {
            (*text).bits &= !BUFFER_TEXT_GAP_STALE;
            return;
        };

        let nbytes = rope.byte_len() as ptrdiff_t;
        let nchars = rope.char_len() as ptrdiff_t;
        let gap = GAP_BYTES_DFL as ptrdiff_t;
        let alloc_bytes = nbytes + gap + 1;

        if pdumper_object_p((*text).beg as *mut c_void) {
            (*text).beg = std::ptr::null_mut();
        }
        let p = xrealloc((*text).beg as *mut c_void, alloc_bytes as usize) as *mut u8;
        if p.is_null() {
            memory_full(alloc_bytes as usize);
        }
        __lsan_ignore_object(p as *const c_void);

        let before_len = (BUF_PT_BYTE(b) - BEG_BYTE as isize).clamp(0, nbytes) as usize;
        let after_len = (nbytes as usize).saturating_sub(before_len);
        let gap_usize = gap as usize;
        if before_len > 0 {
            let dst_before = core::slice::from_raw_parts_mut(p, before_len);
            rope.copy_byte_range(0, before_len, dst_before);
        }
        if after_len > 0 {
            let dst_after = core::slice::from_raw_parts_mut(p.add(before_len + gap_usize), after_len);
            rope.copy_byte_range(before_len, nbytes as usize, dst_after);
        }
        *p.add(before_len) = 0;
        *p.add(nbytes as usize + gap_usize) = 0;

        let gpt_char = rope.byte_to_char(before_len) as ptrdiff_t + BEG as isize;
        (*text).beg = p;
        (*text).z = BEG as isize + nchars;
        (*text).z_byte = BEG_BYTE as isize + nbytes;
        (*text).gpt = gpt_char.clamp(BEG as isize, (*text).z);
        (*text).gpt_byte = BEG_BYTE as isize + before_len as isize;
        (*text).gap_size = gap;
        (*text).bits &= !BUFFER_TEXT_GAP_STALE;

        let mut guard = registry().lock().expect("rope registry lock");
        if let Some(entry) = guard.get_mut(&key) {
            entry.synced_chars_modiff = (*text).chars_modiff;
            entry.synced_z_byte = (*text).z_byte;
            entry.materialize_count = entry.materialize_count.saturating_add(1);
            entry.flat_sync_budget = 65_536;
        }
    }
}

/// Fetch a byte or the trailing NUL anchor from a buffer with a stale gap.
#[inline]
pub unsafe fn rope_fetch_byte(b: *mut buffer, bytepos_1based: isize) -> u8 {
    // SAFETY: Caller supplies a live buffer on the VM thread with `GAP_STALE`
    // and `BEG_BYTE <= bytepos_1based <= Z_BYTE`.
    unsafe {
        let text = (*b).text;
        if bytepos_1based == (*text).z_byte {
            return 0;
        }
        let key = text as usize;
        let off = (bytepos_1based - BEG_BYTE as isize) as usize;
        let guard = registry().lock().expect("rope registry lock");
        if let Some(entry) = guard.get(&key) {
            return entry.rope.byte_at(off);
        }
        0
    }
}

/// Copy `[start_byte_1based, end_byte_1based)` directly out of `RopeText` into `dst`.
pub unsafe fn rope_copy_range(
    b: *mut buffer,
    start_byte_1based: isize,
    end_byte_1based: isize,
    dst: *mut u8,
) {
    // SAFETY: Caller ensures `dst` holds `end_byte_1based - start_byte_1based` writable bytes.
    unsafe {
        let start = (start_byte_1based - BEG_BYTE as isize).max(0) as usize;
        let end = (end_byte_1based - BEG_BYTE as isize).max(start as isize) as usize;
        let len = end - start;
        if len == 0 {
            return;
        }
        let key = (*b).text as usize;
        let rope = {
            let guard = registry().lock().expect("rope registry lock");
            guard.get(&key).map(|e| Arc::clone(&e.rope))
        };
        if let Some(r) = rope {
            let out = core::slice::from_raw_parts_mut(dst, len);
            r.copy_byte_range(start, end, out);
        }
    }
}

/// Remove rope registry entry when a `buffer_text` is freed.
pub unsafe fn drop_buffer_rope(text_ptr: *const buffer_text) {
    // SAFETY: Pointer key only used for hash table lookup.
    unsafe {
        if text_ptr.is_null() {
            return;
        }
        let mut guard = registry().lock().expect("rope registry lock");
        guard.remove(&(text_ptr as usize));
    }
}

/// Materialize flat gap (if stale) and invalidate rope cache (used on multibyte toggle / swap),
/// preserving `flat_sync_budget` so recently-materialized flat readers do not thrash.
pub unsafe fn invalidate_buffer_rope(b: *mut buffer) {
    // SAFETY: Caller supplies valid `*mut buffer`.
    unsafe {
        if b.is_null() || (*b).text.is_null() {
            return;
        }
        ensure_gap_materialized(b);
        mark_rope_unsynced(b);
    }
}

unsafe fn resolve_buffer_arg(buffer_arg: Lisp_Object) -> *mut buffer {
    // SAFETY: Standard Lisp buffer argument resolution on VM thread.
    unsafe {
        if NILP(buffer_arg) {
            current_buffer!()
        } else {
            CHECK_BUFFER(buffer_arg);
            XBUFFER(buffer_arg)
        }
    }
}

/// Return Rope SumTree & SIMD diagnostics for BUFFER (default current buffer).
pub extern "C-unwind" fn Ffemacs_rope_stats(buffer_arg: Lisp_Object) -> Lisp_Object {
    // SAFETY: Runs on active Lisp thread; builds heap plist/values safely.
    unsafe {
        let b = resolve_buffer_arg(buffer_arg);
        let (rev, rope) = snapshot_buffer_rope(b);
        let sum = rope.summary();
        let gap_stale = ((*(*b).text).bits & BUFFER_TEXT_GAP_STALE) != 0;
        let mut items = [
            intern_c_string(c":simd".as_ptr()),
            build_utf8_str(simd::active_simd_backend()),
            intern_c_string(c":bytes".as_ptr()),
            make_int(sum.bytes as intmax_t),
            intern_c_string(c":chars".as_ptr()),
            make_int(sum.chars as intmax_t),
            intern_c_string(c":lines".as_ptr()),
            make_int(sum.lines as intmax_t),
            intern_c_string(c":utf16".as_ptr()),
            make_int(sum.utf16 as intmax_t),
            intern_c_string(c":max-line-bytes".as_ptr()),
            make_int(sum.max_line_bytes as intmax_t),
            intern_c_string(c":chunks".as_ptr()),
            make_int(rope.chunk_count() as intmax_t),
            intern_c_string(c":depth".as_ptr()),
            make_int(rope.depth() as intmax_t),
            intern_c_string(c":revision".as_ptr()),
            make_int(rev as intmax_t),
            intern_c_string(c":gap-stale".as_ptr()),
            if gap_stale { Qt() } else { Qnil() },
        ];
        Flist(items.len() as ptrdiff_t, items.as_mut_ptr())
    }
}

/// Convert 1-based LINE number in BUFFER to 1-based buffer char position in `O(log N)`.
pub extern "C-unwind" fn Ffemacs_rope_line_to_pos(
    line_arg: Lisp_Object,
    buffer_arg: Lisp_Object,
) -> Lisp_Object {
    // SAFETY: Runs on active Lisp thread with validated integer/buffer arguments.
    unsafe {
        CHECK_FIXNUM(line_arg);
        let b = resolve_buffer_arg(buffer_arg);
        let rope = ensure_rope_synced(b);
        let line_1based = XFIXNUM(line_arg).max(1) as usize;
        let (_bpos, cpos) = rope.line_to_byte_and_char(line_1based - 1);
        make_int((cpos as isize + BEG as isize) as intmax_t)
    }
}

/// Convert 1-based char position POS in BUFFER to 0-based UTF-16 code unit offset in `O(log N)`.
pub extern "C-unwind" fn Ffemacs_rope_charpos_to_utf16(
    pos_arg: Lisp_Object,
    buffer_arg: Lisp_Object,
) -> Lisp_Object {
    // SAFETY: Runs on active Lisp thread with validated integer/buffer arguments.
    unsafe {
        CHECK_FIXNUM(pos_arg);
        let b = resolve_buffer_arg(buffer_arg);
        let rope = ensure_rope_synced(b);
        let cpos = (XFIXNUM(pos_arg) - BEG as isize).max(0) as usize;
        let bpos = rope.char_to_byte(cpos);
        make_int(rope.byte_to_utf16(bpos) as intmax_t)
    }
}

/// Convert 0-based UTF-16 code unit offset in BUFFER to 1-based buffer char position in `O(log N)`.
pub extern "C-unwind" fn Ffemacs_rope_utf16_to_charpos(
    u16_arg: Lisp_Object,
    buffer_arg: Lisp_Object,
) -> Lisp_Object {
    // SAFETY: Runs on active Lisp thread with validated integer/buffer arguments.
    unsafe {
        CHECK_FIXNUM(u16_arg);
        let b = resolve_buffer_arg(buffer_arg);
        let rope = ensure_rope_synced(b);
        let u16_off = XFIXNUM(u16_arg).max(0) as usize;
        let bpos = rope.utf16_to_byte(u16_off);
        make_int((rope.byte_to_char(bpos) as isize + BEG as isize) as intmax_t)
    }
}

DEFUN!(
    "femacs-rope-stats",
    Ffemacs_rope_stats_subr,
    Sfemacs_rope_stats,
    0,
    1,
    0,
    doc: "Return Rope SumTree and SIMD diagnostics for BUFFER (or current buffer).",
    (buffer_arg: Lisp_Object),
    { Ffemacs_rope_stats(buffer_arg) }
);

DEFUN!(
    "femacs-rope-line-to-pos",
    Ffemacs_rope_line_to_pos_subr,
    Sfemacs_rope_line_to_pos,
    1,
    2,
    0,
    doc: "Return the buffer char position of 1-based LINE in BUFFER in O(log N) time.",
    (line_arg: Lisp_Object, buffer_arg: Lisp_Object),
    { Ffemacs_rope_line_to_pos(line_arg, buffer_arg) }
);

DEFUN!(
    "femacs-rope-charpos-to-utf16",
    Ffemacs_rope_charpos_to_utf16_subr,
    Sfemacs_rope_charpos_to_utf16,
    1,
    2,
    0,
    doc: "Convert 1-based char position POS in BUFFER to 0-based UTF-16 offset.",
    (pos_arg: Lisp_Object, buffer_arg: Lisp_Object),
    { Ffemacs_rope_charpos_to_utf16(pos_arg, buffer_arg) }
);

DEFUN!(
    "femacs-rope-utf16-to-charpos",
    Ffemacs_rope_utf16_to_charpos_subr,
    Sfemacs_rope_utf16_to_charpos,
    1,
    2,
    0,
    doc: "Convert 0-based UTF-16 offset in BUFFER to 1-based buffer char position.",
    (u16_arg: Lisp_Object, buffer_arg: Lisp_Object),
    { Ffemacs_rope_utf16_to_charpos(u16_arg, buffer_arg) }
);

/// Register Rope/SIMD primitives with the Lisp symbol table.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn syms_of_rope() {
    defsubr_global(&Sfemacs_rope_stats);
    defsubr_global(&Sfemacs_rope_line_to_pos);
    defsubr_global(&Sfemacs_rope_charpos_to_utf16);
    defsubr_global(&Sfemacs_rope_utf16_to_charpos);
}
