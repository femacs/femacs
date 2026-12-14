//! `#![forbid(unsafe_code)]` RFC 8259 JSON serializer and parser (`src/json.rs`, `U7` / `P-486`).
//!
//! Replaces `xpalloc`/`xmalloc`/`symset_tbl` flexible-array tables and raw `object_workspace`
//! pointers with safe `Vec<u8>`, `HashSet<isize>` symbol deduplication, and GC-safe `RootedVec`
//! object/array workspaces.

#![forbid(unsafe_code)]

use std::collections::HashSet;

use crate::common::*;
use crate::roots::RootedVec;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum JsonObjectType {
    Hashtable,
    Alist,
    Plist,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum JsonArrayType {
    Array,
    List,
}

#[derive(Clone, Copy)]
struct JsonConfiguration {
    object_type: JsonObjectType,
    array_type: JsonArrayType,
    null_object: Lisp_Object,
    false_object: Lisp_Object,
}

impl Default for JsonConfiguration {
    fn default() -> Self {
        Self {
            object_type: JsonObjectType::Hashtable,
            array_type: JsonArrayType::Array,
            null_object: QCnull(),
            false_object: QCfalse(),
        }
    }
}

fn json_parse_args(args: &[Lisp_Object], conf: &mut JsonConfiguration, parse_object_types: bool) {
    if !args.len().is_multiple_of(2) {
        let mut copy = RootedVec::from_slice(args);
        wrong_type_argument(Qplistp(), Flist_slice(copy.as_mut_slice()));
    }

    let mut i = args.len();
    while i > 0 {
        let key = args[i - 2];
        let value = args[i - 1];
        if parse_object_types && EQ(key, QCobject_type()) {
            if EQ(value, Qhash_table()) {
                conf.object_type = JsonObjectType::Hashtable;
            } else if EQ(value, Qalist()) {
                conf.object_type = JsonObjectType::Alist;
            } else if EQ(value, Qplist()) {
                conf.object_type = JsonObjectType::Plist;
            } else {
                wrong_choice(list3(Qhash_table(), Qalist(), Qplist()), value);
            }
        } else if parse_object_types && EQ(key, QCarray_type()) {
            if EQ(value, Qarray()) {
                conf.array_type = JsonArrayType::Array;
            } else if EQ(value, Qlist()) {
                conf.array_type = JsonArrayType::List;
            } else {
                wrong_choice(list2(Qarray(), Qlist()), value);
            }
        } else if EQ(key, QCnull_object()) {
            conf.null_object = value;
        } else if EQ(key, QCfalse_object()) {
            conf.false_object = value;
        } else if parse_object_types {
            wrong_choice(
                list4(
                    QCobject_type(),
                    QCarray_type(),
                    QCnull_object(),
                    QCfalse_object(),
                ),
                value,
            );
        } else {
            wrong_choice(list2(QCnull_object(), QCfalse_object()), value);
        }
        i -= 2;
    }
}

static JSON_PLAIN_CHAR: [u8; 256] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 1, 1, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0,
];

thread_local! {
    static JSON_OUT_SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    static JSON_IN_SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy)]
enum ScratchSlot {
    Out,
    In,
}

struct ScratchVec {
    buf: Vec<u8>,
    slot: ScratchSlot,
}

impl ScratchVec {
    fn take(slot: ScratchSlot, min_cap: usize) -> Self {
        let cell = match slot {
            ScratchSlot::Out => &JSON_OUT_SCRATCH,
            ScratchSlot::In => &JSON_IN_SCRATCH,
        };
        let mut buf = cell
            .try_with(|c| c.try_borrow_mut().ok().map(|mut v| core::mem::take(&mut *v)))
            .ok()
            .flatten()
            .unwrap_or_default();
        buf.clear();
        if buf.capacity() < min_cap {
            buf.reserve(min_cap);
        }
        Self { buf, slot }
    }
}

impl core::ops::Deref for ScratchVec {
    type Target = Vec<u8>;
    #[inline(always)]
    fn deref(&self) -> &Vec<u8> {
        &self.buf
    }
}

impl core::ops::DerefMut for ScratchVec {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Vec<u8> {
        &mut self.buf
    }
}

impl Drop for ScratchVec {
    fn drop(&mut self) {
        if self.buf.capacity() == 0 || self.buf.capacity() > 2 * 1024 * 1024 {
            return;
        }
        let mut returned = core::mem::take(&mut self.buf);
        returned.clear();
        let cell = match self.slot {
            ScratchSlot::Out => &JSON_OUT_SCRATCH,
            ScratchSlot::In => &JSON_IN_SCRATCH,
        };
        let _ = cell.try_with(|c| {
            if let Ok(mut guard) = c.try_borrow_mut() {
                if returned.capacity() > guard.capacity() {
                    *guard = returned;
                }
            }
        });
    }
}

const DEC_DIGITS_LUT: &[u8; 200] = b"\
0001020304050607080910111213141516171819\
2021222324252627282930313233343536373839\
4041424344454647484950515253545556575859\
6061626364656667686970717273747576777879\
8081828384858687888990919293949596979899";

#[inline(always)]
fn append_fixnum_decimal(x: EMACS_INT, buf: &mut Vec<u8>) {
    if (0..=9).contains(&x) {
        buf.push(b'0' + x as u8);
        return;
    }
    if (10..=99).contains(&x) {
        let idx = (x as usize) * 2;
        buf.extend_from_slice(&DEC_DIGITS_LUT[idx..idx + 2]);
        return;
    }
    let mut mag: u64 = if x < 0 {
        buf.push(b'-');
        x.unsigned_abs() as u64
    } else {
        x as u64
    };
    let mut tmp = [0u8; 20];
    let mut pos = 20usize;
    while mag >= 100 {
        let q = mag / 100;
        let r = ((mag % 100) as usize) * 2;
        mag = q;
        pos -= 2;
        tmp[pos..pos + 2].copy_from_slice(&DEC_DIGITS_LUT[r..r + 2]);
    }
    if mag >= 10 {
        let r = (mag as usize) * 2;
        pos -= 2;
        tmp[pos..pos + 2].copy_from_slice(&DEC_DIGITS_LUT[r..r + 2]);
    } else {
        pos -= 1;
        tmp[pos] = b'0' + (mag as u8);
    }
    buf.extend_from_slice(&tmp[pos..]);
}

struct JsonOut {
    buf: ScratchVec,
    chars_delta: ptrdiff_t,
    maxdepth: c_int,
    conf: JsonConfiguration,
    qt_obj: Lisp_Object,
}

#[inline(always)]
fn string_not_unicode(obj: Lisp_Object) -> ! {
    wrong_type_argument(Qjson_value_p(), obj)
}

impl JsonOut {
    fn out_string(&mut self, str_obj: Lisp_Object, skip: usize) {
        const HEXCHAR: [u8; 16] = *b"0123456789ABCDEF";
        let buf = &mut self.buf;
        let chars_delta = &mut self.chars_delta;
        let ok = with_lisp_string_bytes(str_obj, |bytes, multibyte| -> bool {
            let start = skip.min(bytes.len());
            let tail = &bytes[start..];
            if tail.iter().all(|&b| JSON_PLAIN_CHAR[b as usize] != 0) {
                buf.reserve(tail.len() + 2);
                buf.push(b'"');
                buf.extend_from_slice(tail);
                buf.push(b'"');
                return true;
            }
            buf.reserve(tail.len() + 2);
            buf.push(b'"');

            let mut p = start;
            let end = bytes.len();
            while p < end {
                let run = p;
                while p < end && JSON_PLAIN_CHAR[bytes[p] as usize] != 0 {
                    p += 1;
                }
                if p > run {
                    buf.extend_from_slice(&bytes[run..p]);
                    continue;
                }

                let c = bytes[p];
                if c > 0x7f {
                    if multibyte {
                        let n: usize = if c <= 0xc1 {
                            return false;
                        } else if c <= 0xdf {
                            if p + 2 > end {
                                return false;
                            }
                            2
                        } else if c <= 0xef {
                            if p + 3 > end {
                                return false;
                            }
                            let v = (((c as c_int) & 0x0f) << 12)
                                + (((bytes[p + 1] as c_int) & 0x3f) << 6)
                                + ((bytes[p + 2] as c_int) & 0x3f);
                            if char_surrogate_p(v) {
                                return false;
                            }
                            3
                        } else if c <= 0xf7 {
                            if p + 4 > end {
                                return false;
                            }
                            let v = (((c as c_int) & 0x07) << 18)
                                + (((bytes[p + 1] as c_int) & 0x3f) << 12)
                                + (((bytes[p + 2] as c_int) & 0x3f) << 6)
                                + ((bytes[p + 3] as c_int) & 0x3f);
                            if v > MAX_UNICODE_CHAR {
                                return false;
                            }
                            4
                        } else {
                            return false;
                        };
                        buf.extend_from_slice(&bytes[p..p + n]);
                        *chars_delta += (n as ptrdiff_t) - 1;
                        p += n;
                    } else {
                        return false;
                    }
                } else {
                    buf.push(b'\\');
                    match c {
                        b'"' | b'\\' => buf.push(c),
                        0x08 => buf.push(b'b'),
                        0x09 => buf.push(b't'),
                        0x0a => buf.push(b'n'),
                        0x0c => buf.push(b'f'),
                        0x0d => buf.push(b'r'),
                        _ => {
                            buf.extend_from_slice(&[
                                b'u',
                                b'0',
                                b'0',
                                HEXCHAR[(c >> 4) as usize],
                                HEXCHAR[(c & 0x0f) as usize],
                            ]);
                        }
                    }
                    p += 1;
                }
            }
            buf.push(b'"');
            true
        });
        if !ok {
            string_not_unicode(str_obj);
        }
    }

    #[inline(always)]
    fn nest(&mut self) {
        self.maxdepth -= 1;
        if self.maxdepth < 0 {
            error_json_max_depth();
        }
    }

    #[inline(always)]
    fn unnest(&mut self) {
        self.maxdepth += 1;
    }

    fn out_object_cons(&mut self, obj: Lisp_Object) {
        self.nest();
        let mut seen = HashSet::with_capacity(16);
        self.buf.push(b'{');
        let is_alist = CONSP(XCAR(obj));
        let mut first = true;
        let mut tail = obj;
        FOR_EACH_TAIL!(tail, {
            let (raw_key, value) = if is_alist {
                let pair = XCAR(tail);
                CHECK_CONS(pair);
                (XCAR(pair), XCDR(pair))
            } else {
                let k = XCAR(tail);
                tail = XCDR(tail);
                CHECK_CONS(tail);
                (k, XCAR(tail))
            };
            let key = maybe_remove_pos_from_symbol(raw_key);
            CHECK_TYPE(BARE_SYMBOL_P(key), Qsymbolp(), key);

            if seen.insert(XLI(key)) {
                if !first {
                    self.buf.push(b',');
                }
                first = false;

                let key_str = SYMBOL_NAME(key);
                let skip = if !is_alist && SBYTES(key_str) > 1 && SREF(key_str, 0) == b':' {
                    1
                } else {
                    0
                };
                self.out_string(key_str, skip);
                self.buf.push(b':');
                self.out_something(value);
            }
        });
        CHECK_LIST_END(tail, obj);
        self.buf.push(b'}');
        self.unnest();
    }

    fn out_object_hash(&mut self, obj: Lisp_Object) {
        self.nest();
        self.buf.push(b'{');
        let pairs = hash_table_collect_pairs(obj);
        let mut first = true;
        for (k, v) in pairs {
            if !first {
                self.buf.push(b',');
            }
            first = false;
            CHECK_STRING(k);
            self.out_string(k, 0);
            self.buf.push(b':');
            self.out_something(v);
        }
        self.buf.push(b'}');
        self.unnest();
    }

    fn out_array(&mut self, obj: Lisp_Object) {
        self.nest();
        let n = ASIZE(obj);
        self.buf.reserve((n as usize).saturating_mul(4) + 2);
        self.buf.push(b'[');
        for i in 0..n {
            if i > 0 {
                self.buf.push(b',');
            }
            self.out_something(AREF(obj, i));
        }
        self.buf.push(b']');
        self.unnest();
    }

    fn out_float(&mut self, f: Lisp_Object) {
        let x = XFLOAT_DATA(f);
        if !x.is_finite() {
            signal_json_inf_or_nan(f);
        }
        float_append_decimal(x, &mut self.buf);
    }

    #[inline(always)]
    fn out_something(&mut self, obj: Lisp_Object) {
        if EQ(obj, self.conf.null_object) {
            self.buf.extend_from_slice(b"null");
        } else if EQ(obj, self.conf.false_object) {
            self.buf.extend_from_slice(b"false");
        } else if FIXNUMP(obj) {
            append_fixnum_decimal(XFIXNUM(obj), &mut self.buf);
        } else if STRINGP(obj) {
            self.out_string(obj, 0);
        } else if EQ(obj, self.qt_obj) {
            self.buf.extend_from_slice(b"true");
        } else if NILP(obj) {
            self.buf.extend_from_slice(b"{}");
        } else if CONSP(obj) {
            self.out_object_cons(obj);
        } else if FLOATP(obj) {
            self.out_float(obj);
        } else if HASH_TABLE_P(obj) {
            self.out_object_hash(obj);
        } else if VECTORP(obj) {
            self.out_array(obj);
        } else if BIGNUMP(obj) {
            bignum_append_decimal(obj, &mut self.buf);
        } else {
            wrong_type_argument(Qjson_value_p(), obj);
        }
    }
}

fn serialize_to_out(object: Lisp_Object, kw_args: &[Lisp_Object]) -> JsonOut {
    let mut conf = JsonConfiguration::default();
    json_parse_args(kw_args, &mut conf, false);

    let init_cap = if VECTORP(object) {
        (ASIZE(object) as usize)
            .saturating_mul(16)
            .clamp(64, 1 << 20)
    } else {
        256
    };
    let mut jo = JsonOut {
        buf: ScratchVec::take(ScratchSlot::Out, init_cap),
        chars_delta: 0,
        maxdepth: 50,
        conf,
        qt_obj: Qt(),
    };

    let count = SPECPDL_INDEX();
    if !NILP(Vfloat_output_format.get()) {
        specbind(Qfloat_output_format(), Qnil());
    }
    jo.out_something(object);
    unbind_to(count, Qnil());
    jo
}

pub fn json_serialize_slice(args: &[Lisp_Object]) -> Lisp_Object {
    let jo = serialize_to_out(args[0], &args[1..]);
    make_unibyte_string_bytes(&jo.buf)
}

pub fn json_insert_slice(args: &[Lisp_Object]) -> Lisp_Object {
    let jo = serialize_to_out(args[0], &args[1..]);

    let pt = current_buffer_pt();
    let pt_byte = current_buffer_pt_byte();
    prepare_to_modify_buffer_simple(pt, pt);
    let pt = current_buffer_pt();
    let pt_byte = current_buffer_pt_byte();
    move_gap_both(pt, pt_byte);
    write_into_current_buffer_gap(&jo.buf);

    let ub_buffer = !current_buffer_multibyte_p();
    let inserted_bytes = jo.buf.len() as ptrdiff_t;
    let inserted = if ub_buffer {
        inserted_bytes
    } else {
        inserted_bytes - jo.chars_delta
    };
    eassert!(inserted > 0);

    insert_from_gap_1(inserted, inserted_bytes, false);
    invalidate_current_buffer_caches(pt, pt + inserted);
    adjust_after_insert(
        pt,
        pt_byte,
        pt + inserted,
        pt_byte + inserted_bytes,
        inserted,
    );
    signal_after_change(pt, 0, inserted);
    update_compositions(pt, pt, CHECK_BORDER);
    SET_PT_BOTH(pt + inserted, pt_byte + inserted_bytes);

    Qnil()
}

pub(crate) fn count_utf8_chars(bytes: &[u8]) -> ptrdiff_t {
    let mut nchars: ptrdiff_t = 0;
    for &b in bytes {
        if (b & 0xc0) != 0x80 {
            nchars += 1;
        }
    }
    nchars
}

pub(crate) fn count_newlines_slice(bytes: &[u8]) -> ptrdiff_t {
    let mut nls: ptrdiff_t = 0;
    for &b in bytes {
        if b == b'\n' {
            nls += 1;
        }
    }
    nls
}

trait JsonSource {
    fn cursor(&self) -> usize;
    fn at_eof(&self) -> bool;
    fn get_if_possible(&mut self) -> c_int;
    fn put_back(&mut self);
    fn tail_slice(&self) -> Option<&[u8]>;
    fn advance(&mut self, n: usize);
    fn try_copy_four_plain(&mut self, dst: &mut Vec<u8>) -> bool;
    fn skip_whitespace_opt(&mut self) -> Option<c_int>;
    fn compute_error_pos_line(&self, byte: ptrdiff_t) -> (ptrdiff_t, ptrdiff_t);
}

struct SliceSource {
    bytes: ScratchVec,
    cursor: usize,
    multibyte: bool,
}

impl JsonSource for SliceSource {
    #[inline(always)]
    fn cursor(&self) -> usize {
        self.cursor
    }

    #[inline(always)]
    fn at_eof(&self) -> bool {
        self.cursor >= self.bytes.len()
    }

    #[inline(always)]
    fn get_if_possible(&mut self) -> c_int {
        if self.cursor >= self.bytes.len() {
            return -1;
        }
        let b = self.bytes[self.cursor];
        self.cursor += 1;
        b as c_int
    }

    #[inline(always)]
    fn put_back(&mut self) {
        debug_assert!(self.cursor > 0);
        self.cursor -= 1;
    }

    #[inline(always)]
    fn tail_slice(&self) -> Option<&[u8]> {
        Some(&self.bytes[self.cursor..])
    }

    #[inline(always)]
    fn advance(&mut self, n: usize) {
        self.cursor += n;
    }

    #[inline(always)]
    fn try_copy_four_plain(&mut self, dst: &mut Vec<u8>) -> bool {
        if self.bytes.len().saturating_sub(self.cursor) < 4 {
            return false;
        }
        let idx = self.cursor;
        let four = [
            self.bytes[idx],
            self.bytes[idx + 1],
            self.bytes[idx + 2],
            self.bytes[idx + 3],
        ];
        if JSON_PLAIN_CHAR[four[0] as usize] != 0
            && JSON_PLAIN_CHAR[four[1] as usize] != 0
            && JSON_PLAIN_CHAR[four[2] as usize] != 0
            && JSON_PLAIN_CHAR[four[3] as usize] != 0
        {
            dst.extend_from_slice(&four);
            self.cursor += 4;
            true
        } else {
            false
        }
    }

    #[inline(always)]
    fn skip_whitespace_opt(&mut self) -> Option<c_int> {
        let mut pos = self.cursor;
        let len = self.bytes.len();
        while pos < len {
            let b = self.bytes[pos];
            if !matches!(b, 0x20 | 0x09 | 0x0d | 0x0a) {
                self.cursor = pos + 1;
                return Some(b as c_int);
            }
            pos += 1;
        }
        self.cursor = len;
        None
    }

    fn compute_error_pos_line(&self, byte: ptrdiff_t) -> (ptrdiff_t, ptrdiff_t) {
        let b = (byte as usize).min(self.bytes.len());
        let pos = if self.multibyte {
            count_utf8_chars(&self.bytes[..b])
        } else {
            b as ptrdiff_t
        };
        let line = count_newlines_slice(&self.bytes[..b]) + 1;
        (pos, line)
    }
}

struct BufferSource {
    cursor: usize,
    total_len: usize,
    start_pt: ptrdiff_t,
    start_pt_byte: ptrdiff_t,
    end_byte: ptrdiff_t,
    chunk: [u8; 256],
    chunk_base: usize,
    chunk_len: usize,
}

impl JsonSource for BufferSource {
    #[inline(always)]
    fn cursor(&self) -> usize {
        self.cursor
    }

    #[inline(always)]
    fn at_eof(&self) -> bool {
        self.cursor >= self.total_len
    }

    #[inline]
    fn get_if_possible(&mut self) -> c_int {
        if self.cursor >= self.total_len {
            return -1;
        }
        let idx = self.cursor;
        if !(idx >= self.chunk_base && idx < self.chunk_base + self.chunk_len) {
            let from_byte = self.start_pt_byte + idx as ptrdiff_t;
            let got = current_buffer_copy_chunk(from_byte, self.end_byte, &mut self.chunk);
            if got == 0 {
                return -1;
            }
            self.chunk_base = idx;
            self.chunk_len = got;
        }
        let b = self.chunk[idx - self.chunk_base];
        self.cursor += 1;
        b as c_int
    }

    #[inline(always)]
    fn put_back(&mut self) {
        debug_assert!(self.cursor > 0);
        self.cursor -= 1;
    }

    #[inline(always)]
    fn tail_slice(&self) -> Option<&[u8]> {
        None
    }

    #[inline(always)]
    fn advance(&mut self, n: usize) {
        self.cursor += n;
    }

    #[inline]
    fn try_copy_four_plain(&mut self, dst: &mut Vec<u8>) -> bool {
        if self.total_len.saturating_sub(self.cursor) < 4 {
            return false;
        }
        let idx = self.cursor;
        if idx >= self.chunk_base && idx + 4 <= self.chunk_base + self.chunk_len {
            let rel = idx - self.chunk_base;
            let four = [
                self.chunk[rel],
                self.chunk[rel + 1],
                self.chunk[rel + 2],
                self.chunk[rel + 3],
            ];
            if JSON_PLAIN_CHAR[four[0] as usize] != 0
                && JSON_PLAIN_CHAR[four[1] as usize] != 0
                && JSON_PLAIN_CHAR[four[2] as usize] != 0
                && JSON_PLAIN_CHAR[four[3] as usize] != 0
            {
                dst.extend_from_slice(&four);
                self.cursor += 4;
                return true;
            }
        }
        false
    }

    #[inline]
    fn skip_whitespace_opt(&mut self) -> Option<c_int> {
        loop {
            let c = self.get_if_possible();
            if c < 0 {
                return None;
            }
            if !matches!(c, 0x20 | 0x09 | 0x0d | 0x0a) {
                return Some(c);
            }
        }
    }

    fn compute_error_pos_line(&self, byte: ptrdiff_t) -> (ptrdiff_t, ptrdiff_t) {
        let target_byte = self.start_pt_byte + byte;
        let pos = BYTE_TO_CHAR(target_byte) - self.start_pt;
        let line = current_buffer_count_newlines(self.start_pt_byte, target_byte) + 1;
        (pos, line)
    }
}

struct SafeJsonParser<S: JsonSource> {
    source: S,
    available_depth: c_int,
    conf: JsonConfiguration,
    object_workspace: RootedVec,
    byte_workspace: Vec<u8>,
    arrays_since_quit: u8,
}

impl SafeJsonParser<SliceSource> {
    fn from_lisp_string(string: Lisp_Object, conf: JsonConfiguration) -> Self {
        let mut bytes = ScratchVec::take(ScratchSlot::In, SBYTES(string) as usize);
        copy_lisp_string_bytes_to_vec(string, &mut bytes);
        Self {
            source: SliceSource {
                bytes,
                cursor: 0,
                multibyte: STRING_MULTIBYTE(string),
            },
            available_depth: 10000,
            conf,
            object_workspace: RootedVec::with_capacity(64),
            byte_workspace: Vec::with_capacity(512),
            arrays_since_quit: 0,
        }
    }
}

impl SafeJsonParser<BufferSource> {
    fn from_current_buffer(conf: JsonConfiguration) -> Self {
        let start_pt = current_buffer_pt();
        let start_pt_byte = current_buffer_pt_byte();
        let zv = current_buffer_zv();
        let end_byte = if start_pt == zv {
            start_pt_byte
        } else {
            current_buffer_zv_byte()
        };
        let total_len = (end_byte - start_pt_byte).max(0) as usize;
        Self {
            source: BufferSource {
                cursor: 0,
                total_len,
                start_pt,
                start_pt_byte,
                end_byte,
                chunk: [0; 256],
                chunk_base: 0,
                chunk_len: 0,
            },
            available_depth: 10000,
            conf,
            object_workspace: RootedVec::with_capacity(64),
            byte_workspace: Vec::with_capacity(512),
            arrays_since_quit: 0,
        }
    }
}

impl<S: JsonSource> SafeJsonParser<S> {
    fn signal_error(&self, error_sym: Lisp_Object) -> ! {
        let byte = self.source.cursor() as ptrdiff_t;
        let (pos, line) = self.source.compute_error_pos_line(byte);
        xsignal3(error_sym, INT_TO_INTEGER(line), Qnil(), INT_TO_INTEGER(pos))
    }

    #[inline(always)]
    fn at_eof(&self) -> bool {
        self.source.at_eof()
    }

    #[inline(always)]
    fn get_if_possible(&mut self) -> c_int {
        self.source.get_if_possible()
    }

    #[inline(always)]
    fn get_byte(&mut self) -> u8 {
        let c = self.source.get_if_possible();
        if c < 0 {
            self.signal_error(Qjson_end_of_file());
        }
        c as u8
    }

    #[inline(always)]
    fn put_back(&mut self) {
        self.source.put_back();
    }

    #[inline(always)]
    fn try_copy_four_plain(&mut self) -> bool {
        self.source.try_copy_four_plain(&mut self.byte_workspace)
    }

    #[inline(always)]
    fn skip_whitespace(&mut self) -> c_int {
        match self.source.skip_whitespace_opt() {
            Some(c) => c,
            None => self.signal_error(Qjson_end_of_file()),
        }
    }

    #[inline(always)]
    fn skip_whitespace_if_possible(&mut self) -> c_int {
        self.source.skip_whitespace_opt().unwrap_or(-1)
    }

    #[inline(always)]
    fn hex_value(c: c_int) -> c_int {
        if (b'0' as c_int..=b'9' as c_int).contains(&c) {
            c - b'0' as c_int
        } else if (b'A' as c_int..=b'F' as c_int).contains(&c) {
            c - b'A' as c_int + 10
        } else if (b'a' as c_int..=b'f' as c_int).contains(&c) {
            c - b'a' as c_int + 10
        } else {
            -1
        }
    }

    fn parse_unicode(&mut self) -> c_int {
        let mut v = [0u8; 4];
        for slot in &mut v {
            let c = Self::hex_value(self.get_byte() as c_int);
            if c < 0 {
                self.signal_error(Qjson_escape_sequence_error());
            }
            *slot = c as u8;
        }
        ((v[0] as c_int) << 12)
            | ((v[1] as c_int) << 8)
            | ((v[2] as c_int) << 4)
            | (v[3] as c_int)
    }

    fn parse_string(&mut self, intern: bool, leading_colon: bool) -> Lisp_Object {
        self.byte_workspace.clear();
        if leading_colon {
            self.byte_workspace.push(b':');
        }
        if let Some(tail) = self.source.tail_slice() {
            let plain = tail
                .iter()
                .position(|&b| JSON_PLAIN_CHAR[b as usize] == 0)
                .unwrap_or(tail.len());
            if !leading_colon && tail.get(plain) == Some(&b'"') {
                let nchars = plain as ptrdiff_t;
                let obj = if intern {
                    intern_multibyte_bytes(&tail[..plain], nchars)
                } else {
                    make_multibyte_string_bytes(&tail[..plain], nchars)
                };
                self.source.advance(plain + 1);
                return obj;
            }
            self.byte_workspace.extend_from_slice(&tail[..plain]);
            self.source.advance(plain);
        }
        let mut chars_delta: ptrdiff_t = 0;

        loop {
            if self.try_copy_four_plain() {
                continue;
            }

            let mut c = self.get_byte() as c_int;
            if JSON_PLAIN_CHAR[c as usize] != 0 {
                self.byte_workspace.push(c as u8);
                continue;
            }

            if c == b'"' as c_int {
                let nbytes = self.byte_workspace.len() as ptrdiff_t;
                let nchars = nbytes - chars_delta;
                return if intern {
                    intern_multibyte_bytes(&self.byte_workspace, nchars)
                } else {
                    make_multibyte_string_bytes(&self.byte_workspace, nchars)
                };
            }

            if (c & 0x80) != 0 {
                self.byte_workspace.push(c as u8);
                let c1 = self.get_byte();
                if (c1 as c_int & 0xc0) != 0x80 {
                    self.signal_error(Qjson_utf8_decode_error());
                }
                self.byte_workspace.push(c1);
                if c <= 0xc1 {
                    self.signal_error(Qjson_utf8_decode_error());
                } else if c <= 0xdf {
                    chars_delta += 1;
                } else if c <= 0xef {
                    let c2 = self.get_byte();
                    if (c2 as c_int & 0xc0) != 0x80 {
                        self.signal_error(Qjson_utf8_decode_error());
                    }
                    let v = ((c & 0x0f) << 12) + ((c1 as c_int & 0x3f) << 6) + (c2 as c_int & 0x3f);
                    if v < 0x800 || (0xd800..=0xdfff).contains(&v) {
                        self.signal_error(Qjson_utf8_decode_error());
                    }
                    self.byte_workspace.push(c2);
                    chars_delta += 2;
                } else if c <= 0xf7 {
                    let c2 = self.get_byte();
                    let c3 = self.get_byte();
                    if (c2 as c_int & 0xc0) != 0x80 || (c3 as c_int & 0xc0) != 0x80 {
                        self.signal_error(Qjson_utf8_decode_error());
                    }
                    let v = ((c & 0x07) << 18)
                        + ((c1 as c_int & 0x3f) << 12)
                        + ((c2 as c_int & 0x3f) << 6)
                        + (c3 as c_int & 0x3f);
                    if !(0x10000..=0x10ffff).contains(&v) {
                        self.signal_error(Qjson_utf8_decode_error());
                    }
                    self.byte_workspace.push(c2);
                    self.byte_workspace.push(c3);
                    chars_delta += 3;
                } else {
                    self.signal_error(Qjson_utf8_decode_error());
                }
            } else if c == b'\\' as c_int {
                c = self.get_byte() as c_int;
                match c as u8 {
                    b'"' => self.byte_workspace.push(b'"'),
                    b'\\' => self.byte_workspace.push(b'\\'),
                    b'/' => self.byte_workspace.push(b'/'),
                    b'b' => self.byte_workspace.push(0x08),
                    b'f' => self.byte_workspace.push(0x0c),
                    b'n' => self.byte_workspace.push(0x0a),
                    b'r' => self.byte_workspace.push(0x0d),
                    b't' => self.byte_workspace.push(0x09),
                    b'u' => {
                        let mut num = self.parse_unicode();
                        if (0xd800..0xdc00).contains(&num) {
                            if self.get_byte() != b'\\' {
                                self.signal_error(Qjson_invalid_surrogate_error());
                            }
                            if self.get_byte() != b'u' {
                                self.signal_error(Qjson_invalid_surrogate_error());
                            }
                            let num2 = self.parse_unicode();
                            if !(0xdc00..0xe000).contains(&num2) {
                                self.signal_error(Qjson_invalid_surrogate_error());
                            }
                            num = 0x10000 + (((num - 0xd800) << 10) | (num2 - 0xdc00));
                        } else if (0xdc00..0xe000).contains(&num) {
                            self.signal_error(Qjson_invalid_surrogate_error());
                        }

                        if num < 0x80 {
                            self.byte_workspace.push(num as u8);
                        } else if num < 0x800 {
                            self.byte_workspace.push((0xc0 | (num >> 6)) as u8);
                            self.byte_workspace.push((0x80 | (num & 0x3f)) as u8);
                            chars_delta += 1;
                        } else if num < 0x10000 {
                            self.byte_workspace.push((0xe0 | (num >> 12)) as u8);
                            self.byte_workspace.push((0x80 | ((num >> 6) & 0x3f)) as u8);
                            self.byte_workspace.push((0x80 | (num & 0x3f)) as u8);
                            chars_delta += 2;
                        } else {
                            self.byte_workspace.push((0xf0 | (num >> 18)) as u8);
                            self.byte_workspace
                                .push((0x80 | ((num >> 12) & 0x3f)) as u8);
                            self.byte_workspace.push((0x80 | ((num >> 6) & 0x3f)) as u8);
                            self.byte_workspace.push((0x80 | (num & 0x3f)) as u8);
                            chars_delta += 3;
                        }
                    }
                    _ => self.signal_error(Qjson_escape_sequence_error()),
                }
            } else {
                self.signal_error(Qjson_parse_error());
            }
        }
    }

    fn create_integer(
        &self,
        integer_overflow: bool,
        negative: bool,
        value: EMACS_UINT,
    ) -> Lisp_Object {
        if !integer_overflow {
            if negative {
                let v = value as u64;
                if v <= (INTMAX_MAX as u64) + 1 {
                    return INT_TO_INTEGER((0isize).wrapping_sub(v as isize));
                }
            } else if value <= INTMAX_MAX as EMACS_UINT {
                return INT_TO_INTEGER(value as isize);
            }
        }

        let (result, parsed_len) = string_to_number_bytes(&self.byte_workspace, 10);
        if parsed_len != self.byte_workspace.len() {
            self.signal_error(Qjson_error());
        }
        result
    }

    fn create_float(&self) -> Lisp_Object {
        let (value, parsed_len, out_of_range) = strtod_bytes(&self.byte_workspace);
        if out_of_range {
            self.signal_error(Qjson_number_out_of_range());
        } else if parsed_len != self.byte_workspace.len() {
            self.signal_error(Qjson_error());
        } else {
            make_float(value)
        }
    }

    #[inline(always)]
    fn try_finish_slice_int(
        &mut self,
        c_in: c_int,
    ) -> Option<Result<(bool, EMACS_UINT, bool, c_int), Lisp_Object>> {
        let tail = self.source.tail_slice()?;
        let mut pos = 0usize;
        let mut negative = false;
        let first_digit = if c_in == b'-' as c_int {
            negative = true;
            if tail.is_empty() {
                self.signal_error(Qjson_end_of_file());
            }
            let d = tail[0];
            pos = 1;
            if !d.is_ascii_digit() {
                self.source.advance(1);
                self.signal_error(Qjson_parse_error());
            }
            d
        } else {
            if !((b'0' as c_int..=b'9' as c_int).contains(&c_in)) {
                self.signal_error(Qjson_parse_error());
            }
            c_in as u8
        };

        let mut integer = (first_digit - b'0') as EMACS_UINT;
        let mut integer_overflow = false;
        if integer != 0 {
            while pos < tail.len() {
                let d = tail[pos];
                if !d.is_ascii_digit() {
                    break;
                }
                pos += 1;
                let (prod, mul_ovf) = integer.overflowing_mul(10);
                integer = prod;
                integer_overflow |= mul_ovf;
                let (sum, add_ovf) = integer.overflowing_add((d - b'0') as EMACS_UINT);
                integer = sum;
                integer_overflow |= add_ovf;
            }
        }

        let next = tail.get(pos).copied();
        if matches!(next, None) || !matches!(next, Some(b'.' | b'e' | b'E')) {
            if !integer_overflow {
                if negative {
                    let v = integer as u64;
                    if v <= (INTMAX_MAX as u64) + 1 {
                        self.source.advance(pos);
                        return Some(Err(INT_TO_INTEGER((0isize).wrapping_sub(v as isize))));
                    }
                } else if integer <= INTMAX_MAX as EMACS_UINT {
                    self.source.advance(pos);
                    return Some(Err(INT_TO_INTEGER(integer as isize)));
                }
            }
        }

        // Slow path for decimals, exponents, or bignum overflow: materialize `byte_workspace`.
        self.byte_workspace.clear();
        self.byte_workspace.push(c_in as u8);
        self.byte_workspace.extend_from_slice(&tail[..pos]);
        match next {
            None => {
                self.source.advance(pos);
                Some(Err(self.create_integer(
                    integer_overflow,
                    negative,
                    integer,
                )))
            }
            Some(b) => {
                self.source.advance(pos + 1);
                Some(Ok((negative, integer, integer_overflow, b as c_int)))
            }
        }
    }

    fn parse_number(&mut self, c_in: c_int) -> Lisp_Object {
        let (negative, integer, integer_overflow, mut c) =
            if let Some(res) = self.try_finish_slice_int(c_in) {
                match res {
                    Err(fast_val) => return fast_val,
                    Ok(state) => state,
                }
            } else {
                let mut c = c_in;
                self.byte_workspace.clear();
                self.byte_workspace.push(c as u8);

                let mut negative = false;
                if c == b'-' as c_int {
                    negative = true;
                    c = self.get_byte() as c_int;
                    self.byte_workspace.push(c as u8);
                }
                if !(b'0' as c_int..=b'9' as c_int).contains(&c) {
                    self.signal_error(Qjson_parse_error());
                }

                let mut integer = (c - b'0' as c_int) as EMACS_UINT;
                let mut integer_overflow = false;

                if integer == 0 {
                    if self.at_eof() {
                        return INT_TO_INTEGER(0);
                    }
                    c = self.get_byte() as c_int;
                } else {
                    loop {
                        if self.at_eof() {
                            return self.create_integer(integer_overflow, negative, integer);
                        }
                        c = self.get_byte() as c_int;
                        if !(b'0' as c_int..=b'9' as c_int).contains(&c) {
                            break;
                        }
                        self.byte_workspace.push(c as u8);

                        let (prod, mul_ovf) = integer.overflowing_mul(10);
                        integer = prod;
                        integer_overflow |= mul_ovf;
                        let (sum, add_ovf) =
                            integer.overflowing_add((c - b'0' as c_int) as EMACS_UINT);
                        integer = sum;
                        integer_overflow |= add_ovf;
                    }
                }
                (negative, integer, integer_overflow, c)
            };

        let mut is_float = false;
        if c == b'.' as c_int {
            self.byte_workspace.push(c as u8);
            is_float = true;
            c = self.get_byte() as c_int;
            self.byte_workspace.push(c as u8);
            if !(b'0' as c_int..=b'9' as c_int).contains(&c) {
                self.signal_error(Qjson_parse_error());
            }
            loop {
                if self.at_eof() {
                    return self.create_float();
                }
                c = self.get_byte() as c_int;
                if !(b'0' as c_int..=b'9' as c_int).contains(&c) {
                    break;
                }
                self.byte_workspace.push(c as u8);
            }
        }
        if c == b'e' as c_int || c == b'E' as c_int {
            self.byte_workspace.push(c as u8);
            is_float = true;
            c = self.get_byte() as c_int;
            self.byte_workspace.push(c as u8);
            if c == b'-' as c_int || c == b'+' as c_int {
                c = self.get_byte() as c_int;
                self.byte_workspace.push(c as u8);
            }
            if !(b'0' as c_int..=b'9' as c_int).contains(&c) {
                self.signal_error(Qjson_parse_error());
            }
            loop {
                if self.at_eof() {
                    return self.create_float();
                }
                c = self.get_byte() as c_int;
                if !(b'0' as c_int..=b'9' as c_int).contains(&c) {
                    break;
                }
                self.byte_workspace.push(c as u8);
            }
        }

        self.put_back();
        if is_float {
            self.create_float()
        } else {
            self.create_integer(integer_overflow, negative, integer)
        }
    }

    fn parse_array(&mut self) -> Lisp_Object {
        let mut c = self.skip_whitespace();
        let first = self.object_workspace.len();
        let mut head = Qnil();
        let mut tail = Qnil();

        if c != b']' as c_int {
            self.available_depth -= 1;
            if self.available_depth < 0 {
                self.signal_error(Qjson_object_too_deep());
            }
            loop {
                let element = self.parse_value(c);
                match self.conf.array_type {
                    JsonArrayType::Array => {
                        self.object_workspace.push(element);
                    }
                    JsonArrayType::List => {
                        let nc = Fcons(element, Qnil());
                        if NILP(head) {
                            head = nc;
                        } else {
                            XSETCDR(tail, nc);
                        }
                        tail = nc;
                    }
                }

                c = self.skip_whitespace();
                if c == b']' as c_int {
                    self.available_depth += 1;
                    break;
                }
                if c != b',' as c_int {
                    self.signal_error(Qjson_parse_error());
                }
                c = self.skip_whitespace();
            }
        }

        match self.conf.array_type {
            JsonArrayType::Array => {
                let len = self.object_workspace.len() - first;
                if len == 0 {
                    return make_vector(0, Qnil());
                }
                self.arrays_since_quit = self.arrays_since_quit.wrapping_add(1);
                if self.arrays_since_quit == 0 || len >= 64 {
                    maybe_quit();
                }
                // The parser workspace roots every element until the new vector is initialized.
                let vec_obj = Fvector_slice(&mut self.object_workspace.as_mut_slice()[first..]);
                self.object_workspace.truncate(first);
                vec_obj
            }
            JsonArrayType::List => head,
        }
    }

    fn parse_object_member_value(&mut self) -> Lisp_Object {
        let mut c = self.skip_whitespace();
        if c != b':' as c_int {
            self.signal_error(Qjson_parse_error());
        }
        c = self.skip_whitespace();
        self.parse_value(c)
    }

    fn parse_object(&mut self) -> Lisp_Object {
        let mut c = self.skip_whitespace();
        let first = self.object_workspace.len();
        let mut head = Qnil();
        let mut tail = Qnil();

        if c != b'}' as c_int {
            self.available_depth -= 1;
            if self.available_depth < 0 {
                self.signal_error(Qjson_object_too_deep());
            }

            loop {
                if c != b'"' as c_int {
                    self.signal_error(Qjson_parse_error());
                }

                match self.conf.object_type {
                    JsonObjectType::Hashtable => {
                        let key = self.parse_string(false, false);
                        self.object_workspace.push(key);
                        let value = self.parse_object_member_value();
                        self.object_workspace.push(value);
                    }
                    JsonObjectType::Alist => {
                        let key = self.parse_string(true, false);
                        let value = self.parse_object_member_value();
                        let nc = Fcons(Fcons(key, value), Qnil());
                        if NILP(head) {
                            head = nc;
                        } else {
                            XSETCDR(tail, nc);
                        }
                        tail = nc;
                    }
                    JsonObjectType::Plist => {
                        let key = self.parse_string(true, true);
                        let value = self.parse_object_member_value();
                        let kcell = Fcons(key, Qnil());
                        let vcell = Fcons(value, Qnil());
                        XSETCDR(kcell, vcell);
                        if NILP(head) {
                            head = kcell;
                        } else {
                            XSETCDR(tail, kcell);
                        }
                        tail = vcell;
                    }
                }

                c = self.skip_whitespace();
                if c == b'}' as c_int {
                    self.available_depth += 1;
                    break;
                }
                if c != b',' as c_int {
                    self.signal_error(Qjson_parse_error());
                }
                c = self.skip_whitespace();
            }
        }

        match self.conf.object_type {
            JsonObjectType::Hashtable => {
                let npairs = ((self.object_workspace.len() - first) >> 1) as EMACS_INT;
                let tbl = make_equal_hash_table(npairs, Weak_None);
                let mut i = first;
                while i < self.object_workspace.len() {
                    let k = self.object_workspace[i];
                    let v = self.object_workspace[i + 1];
                    Fputhash(k, v, tbl);
                    i += 2;
                }
                self.object_workspace.truncate(first);
                tbl
            }
            JsonObjectType::Alist | JsonObjectType::Plist => head,
        }
    }

    #[inline(always)]
    fn is_token_char(c: c_int) -> bool {
        (b'A' as c_int..=b'Z' as c_int).contains(&c)
            || (b'a' as c_int..=b'z' as c_int).contains(&c)
            || (b'0' as c_int..=b'9' as c_int).contains(&c)
            || c == b'-' as c_int
    }

    #[inline(always)]
    fn finish_literal(&mut self, suffix: &[u8]) {
        if let Some(tail) = self.source.tail_slice() {
            if tail.starts_with(suffix)
                && !tail
                    .get(suffix.len())
                    .is_some_and(|&next| Self::is_token_char(next.into()))
            {
                self.source.advance(suffix.len());
                return;
            }
        }

        // For buffer input and invalid literals, consume bytes individually so
        // refilling the buffer and reporting the error position work as before.
        for &expected in suffix {
            if self.get_if_possible() != expected.into() {
                self.signal_error(Qjson_parse_error());
            }
        }
        let next = self.get_if_possible();
        if Self::is_token_char(next) {
            self.signal_error(Qjson_parse_error());
        }
        if next >= 0 {
            self.put_back();
        }
    }

    fn parse_value(&mut self, c: c_int) -> Lisp_Object {
        match c as u8 {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string(false, false),
            b'0'..=b'9' | b'-' => self.parse_number(c),
            b't' => {
                self.finish_literal(b"rue");
                Qt()
            }
            b'f' => {
                self.finish_literal(b"alse");
                self.conf.false_object
            }
            b'n' => {
                self.finish_literal(b"ull");
                self.conf.null_object
            }
            _ => self.signal_error(Qjson_parse_error()),
        }
    }

    fn parse(&mut self) -> Lisp_Object {
        let first = self.skip_whitespace();
        self.parse_value(first)
    }
}

pub fn string_byte_to_pos_impl(obj: Lisp_Object, byte: ptrdiff_t) -> ptrdiff_t {
    eassert!(STRINGP(obj));
    eassert!(byte <= SBYTES(obj));
    if STRING_MULTIBYTE(obj) {
        let bytes = lisp_string_bytes_vec(obj);
        count_utf8_chars(&bytes[..(byte.max(0) as usize)])
    } else {
        byte
    }
}

pub fn string_byte_to_line_impl(obj: Lisp_Object, byte: ptrdiff_t) -> ptrdiff_t {
    eassert!(STRINGP(obj));
    eassert!(byte <= SBYTES(obj));
    let bytes = lisp_string_bytes_vec(obj);
    count_newlines_slice(&bytes[..(byte.max(0) as usize)])
}

pub fn buffer_byte_to_pos_impl(_obj: Lisp_Object, byte: ptrdiff_t) -> ptrdiff_t {
    BYTE_TO_CHAR(current_buffer_pt_byte() + byte) - current_buffer_pt()
}

pub fn buffer_byte_to_line_impl(_obj: Lisp_Object, byte: ptrdiff_t) -> ptrdiff_t {
    let pt_byte = current_buffer_pt_byte();
    current_buffer_count_newlines(pt_byte, pt_byte + byte)
}

pub fn json_parse_string_slice(args: &[Lisp_Object]) -> Lisp_Object {
    let string = args[0];
    CHECK_STRING(string);
    let mut conf = JsonConfiguration::default();
    json_parse_args(&args[1..], &mut conf, true);

    let mut parser = SafeJsonParser::from_lisp_string(string, conf);
    let result = parser.parse();
    if parser.skip_whitespace_if_possible() >= 0 {
        parser.signal_error(Qjson_trailing_content());
    }
    result
}

pub fn json_parse_buffer_slice(args: &[Lisp_Object]) -> Lisp_Object {
    let mut conf = JsonConfiguration::default();
    json_parse_args(args, &mut conf, true);

    let mut parser = SafeJsonParser::from_current_buffer(conf);
    let result = parser.parse();

    let byte = current_buffer_pt_byte() + parser.source.cursor() as ptrdiff_t;
    let position = if !current_buffer_multibyte_p() {
        byte
    } else {
        BYTE_TO_CHAR(byte)
    };
    SET_PT_BOTH(position, byte);
    result
}
