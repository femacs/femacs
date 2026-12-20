#![deny(static_mut_refs, unsafe_op_in_unsafe_fn)]
//! Lisp-visible `poly-*` subrs bridging Elisp, Eliscript, JS/TS, persistent
//! collections, tiered execution stats, GC triggers, and SDK `.d.ts` generation.

use std::ffi::CString;
use std::sync::Arc;

use crate::common::*;

use super::collections::{PersistentHamt, PersistentVec};
use super::dts_gen::generate_femacs_dts;
use super::eli_compile::compile_eli_sexpr;
use super::engine_switch::{EngineMode, dispatch_proto};
use super::interp::PolyValue;
use super::string::PolyString;
use super::{allocate_poly_pvec, poly_value_to_lisp, read_poly_pvec, with_poly_state};

unsafe fn lisp_str_to_rust(obj: Lisp_Object) -> Result<String, &'static str> {
    if !STRINGP(obj) {
        return Err("expected string argument");
    }
    // SAFETY: `STRINGP(obj)` verified above on the active Lisp thread.
    unsafe {
        let bytes = core::slice::from_raw_parts(SDATA(obj), SBYTES(obj).max(0) as usize);
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }
}

unsafe fn rust_str_to_lisp(s: &str) -> Lisp_Object {
    // SAFETY: Active Lisp thread under VM lock.
    unsafe { make_string(s.as_ptr() as *const core::ffi::c_char, s.len() as ptrdiff_t) }
}

unsafe fn signal_poly_error(msg: &str) -> ! {
    let cmsg = CString::new(msg).unwrap_or_else(|_| CString::new("poly error").unwrap());
    // SAFETY: `cmsg` is a valid NUL-terminated string live for the `error` call.
    unsafe { error(cmsg.as_ptr()) }
}

unsafe fn lisp_to_poly_simple(obj: Lisp_Object) -> PolyValue {
    if NILP(obj) {
        return PolyValue::Nil;
    }
    if EQ(obj, Qt()) {
        return PolyValue::Bool(true);
    }
    if FIXNUMP(obj) {
        return PolyValue::Int(XFIXNUM(obj) as i64);
    }
    if FLOATP(obj) {
        return PolyValue::Float(XFLOAT_DATA(obj));
    }
    if STRINGP(obj) {
        // SAFETY: `STRINGP(obj)` verified above.
        if let Ok(s) = unsafe { lisp_str_to_rust(obj) } {
            return PolyValue::Str(PolyString::flat(s));
        }
    }
    if super::is_poly_imm(obj) {
        if let Some((k, p)) = super::poly_imm_kind(obj) {
            return PolyValue::Imm(k, p);
        }
    }
    if VECTORLIKEP(obj) {
        // SAFETY: `VECTORLIKEP(obj)` verified above.
        if let Some(v) = unsafe { read_poly_pvec(obj) } {
            return v;
        }
    }
    PolyValue::Nil
}

DEFUN! ("poly-engine-mode", Fpoly_engine_mode, Spoly_engine_mode, 0, 1, 0,
       doc: "Return or set the active polyglot engine mode (`legacy', `poly_tier0', `poly_sparkplug', `poly_full').",
       (mode: Lisp_Object),
       {
  if !NILP (mode) {
    let name = match lisp_str_to_rust (mode) {
      Ok (s) => s,
      Err (e) => signal_poly_error (e),
    };
    let parsed = match EngineMode::parse (&name) {
      Some (m) => m,
      None => signal_poly_error (&format! ("unknown poly engine mode: {name}")),
    };
    with_poly_state (|s| s.engine_mode = parsed);
  }
  let cur = with_poly_state (|s| s.engine_mode.as_str ());
  rust_str_to_lisp (cur)
});

DEFUN! ("poly-eval-js", Fpoly_eval_js, Spoly_eval_js, 1, 1, 0,
       doc: "Parse, compile, and execute JavaScript source on the unified polyglot VM.",
       (source: Lisp_Object),
       {
  let src = match lisp_str_to_rust (source) {
    Ok (s) => s,
    Err (e) => signal_poly_error (e),
  };
  #[cfg(feature = "poly_js")]
  {
    let result = with_poly_state (|s| {
      let id = s.heap.alloc_id ();
      let proto = super::js_compile::compile_js_source (id, "<eval-js>", &src)?;
      let arc = Arc::new (proto);
      dispatch_proto (s.engine_mode, &mut s.heap, &mut s.sparkplug, &mut s.maglev, &mut s.stats, arc, &[], &[])
    });
    match result {
      Ok (v) => poly_value_to_lisp (&v),
      Err (e) => signal_poly_error (&e),
    }
  }
  #[cfg(not(feature = "poly_js"))]
  {
    let _ = src;
    signal_poly_error ("poly_js feature is disabled in this build");
  }
});

DEFUN! ("poly-eval-ts", Fpoly_eval_ts, Spoly_eval_ts, 1, 1, 0,
       doc: "Parse (with parse-time type erasure), compile, and execute TypeScript source.",
       (source: Lisp_Object),
       {
  let src = match lisp_str_to_rust (source) {
    Ok (s) => s,
    Err (e) => signal_poly_error (e),
  };
  #[cfg(feature = "poly_js")]
  {
    let result = with_poly_state (|s| {
      let id = s.heap.alloc_id ();
      let proto = super::js_compile::compile_ts_source (id, "<eval-ts>", &src)?;
      let arc = Arc::new (proto);
      dispatch_proto (s.engine_mode, &mut s.heap, &mut s.sparkplug, &mut s.maglev, &mut s.stats, arc, &[], &[])
    });
    match result {
      Ok (v) => poly_value_to_lisp (&v),
      Err (e) => signal_poly_error (&e),
    }
  }
  #[cfg(not(feature = "poly_js"))]
  {
    let _ = src;
    signal_poly_error ("poly_js feature is disabled in this build");
  }
});

DEFUN! ("poly-eval-eli-ir", Fpoly_eval_eli_ir, Spoly_eval_eli_ir, 1, 1, 0,
       doc: "Compile and execute a canonical Eliscript native IR S-expression bundle.",
       (bundle: Lisp_Object),
       {
  let src = match lisp_str_to_rust (bundle) {
    Ok (s) => s,
    Err (e) => signal_poly_error (e),
  };
  let result = with_poly_state (|s| {
    let id = s.heap.alloc_id ();
    let proto = compile_eli_sexpr (id, "<eli-bundle>", &src)?;
    let arc = Arc::new (proto);
    dispatch_proto (s.engine_mode, &mut s.heap, &mut s.sparkplug, &mut s.maglev, &mut s.stats, arc, &[], &[])
  });
  match result {
    Ok (v) => poly_value_to_lisp (&v),
    Err (e) => signal_poly_error (&e),
  }
});

DEFUN! ("poly-pvec-new", Fpoly_pvec_new, Spoly_pvec_new, 0, MANY, 0,
       doc: "Construct a new persistent vector containing ARGS.",
       (nargs: ptrdiff_t, args: *mut Lisp_Object),
       {
  let mut items = Vec::with_capacity (nargs.max (0) as usize);
  for i in 0..nargs.max (0) {
    items.push (lisp_to_poly_simple (*args.offset (i)));
  }
  let pvec = PersistentVec::from_iter_items (items);
  allocate_poly_pvec (pvec_type::PVEC_PERSISTENT_VEC, PolyValue::PVec (pvec), Qnil ())
});

DEFUN! ("poly-pvec-push", Fpoly_pvec_push, Spoly_pvec_push, 2, 2, 0,
       doc: "Return a new persistent vector with VAL appended to PVEC.",
       (pvec: Lisp_Object, val: Lisp_Object),
       {
  match read_poly_pvec (pvec) {
    Some (PolyValue::PVec (v)) => {
      let next = v.push (lisp_to_poly_simple (val));
      allocate_poly_pvec (pvec_type::PVEC_PERSISTENT_VEC, PolyValue::PVec (next), Qnil ())
    }
    _ => signal_poly_error ("expected persistent-vec"),
  }
});

DEFUN! ("poly-pvec-ref", Fpoly_pvec_ref, Spoly_pvec_ref, 2, 2, 0,
       doc: "Return element at INDEX from PVEC, or nil if out of range.",
       (pvec: Lisp_Object, index: Lisp_Object),
       {
  if !FIXNUMP (index) {
    signal_poly_error ("expected integer index");
  }
  let idx = XFIXNUM (index);
  if idx < 0 {
    return Qnil ();
  }
  match read_poly_pvec (pvec) {
    Some (PolyValue::PVec (v)) => match v.get (idx as usize) {
      Some (item) => poly_value_to_lisp (item),
      None => Qnil (),
    },
    _ => signal_poly_error ("expected persistent-vec"),
  }
});

DEFUN! ("poly-pvec-len", Fpoly_pvec_len, Spoly_pvec_len, 1, 1, 0,
       doc: "Return the element count of persistent vector PVEC.",
       (pvec: Lisp_Object),
       {
  match read_poly_pvec (pvec) {
    Some (PolyValue::PVec (v)) => make_fixnum (v.len () as EMACS_INT),
    _ => signal_poly_error ("expected persistent-vec"),
  }
});

DEFUN! ("poly-phamt-new", Fpoly_phamt_new, Spoly_phamt_new, 0, 0, 0,
       doc: "Construct an empty persistent HAMT map.",
       (),
       {
  allocate_poly_pvec (pvec_type::PVEC_PERSISTENT_HAMT, PolyValue::PHamt (PersistentHamt::new ()), Qnil ())
});

DEFUN! ("poly-phamt-assoc", Fpoly_phamt_assoc, Spoly_phamt_assoc, 3, 3, 0,
       doc: "Return a new persistent HAMT map with KEY mapped to VAL.",
       (map: Lisp_Object, key: Lisp_Object, val: Lisp_Object),
       {
  let k = lisp_to_poly_simple (key).to_display_string ();
  let v = lisp_to_poly_simple (val);
  match read_poly_pvec (map) {
    Some (PolyValue::PHamt (m)) => {
      let next = m.insert (k, v);
      allocate_poly_pvec (pvec_type::PVEC_PERSISTENT_HAMT, PolyValue::PHamt (next), Qnil ())
    }
    _ => signal_poly_error ("expected persistent-hamt"),
  }
});

DEFUN! ("poly-phamt-get", Fpoly_phamt_get, Spoly_phamt_get, 2, 2, 0,
       doc: "Look up KEY in persistent HAMT map MAP.",
       (map: Lisp_Object, key: Lisp_Object),
       {
  let k = lisp_to_poly_simple (key).to_display_string ();
  match read_poly_pvec (map) {
    Some (PolyValue::PHamt (m)) => match m.get (&k) {
      Some (v) => poly_value_to_lisp (v),
      None => Qnil (),
    },
    _ => signal_poly_error ("expected persistent-hamt"),
  }
});

DEFUN! ("poly-phamt-len", Fpoly_phamt_len, Spoly_phamt_len, 1, 1, 0,
       doc: "Return the number of entries in persistent HAMT map MAP.",
       (map: Lisp_Object),
       {
  match read_poly_pvec (map) {
    Some (PolyValue::PHamt (m)) => make_fixnum (m.len () as EMACS_INT),
    _ => signal_poly_error ("expected persistent-hamt"),
  }
});

DEFUN! ("poly-stats", Fpoly_stats, Spoly_stats, 0, 0, 0,
       doc: "Return a compact JSON string reporting polyglot engine and GC statistics.",
       (),
       {
  let json = with_poly_state (|s| {
    format! (
      "{{\"mode\":\"{}\",\"tier0_runs\":{},\"sparkplug_runs\":{},\"sparkplug_compiles\":{},\"maglev_runs\":{},\"maglev_compiles\":{},\"deopts\":{},\"minor_gc\":{},\"major_gc\":{},\"max_major_slice_us\":{},\"shapes\":{},\"watchpoints\":{},\"pvec_arena\":{}}}",
      s.engine_mode.as_str (),
      s.stats.tier0_runs,
      s.stats.sparkplug_runs,
      s.sparkplug.compiled_count (),
      s.stats.maglev_runs,
      s.maglev.compiled_count (),
      s.stats.deopts,
      s.gc.stats.minor_collections,
      s.gc.stats.major_collections,
      s.gc.stats.max_major_slice_us,
      s.heap.shapes.len (),
      s.heap.watchpoints.len (),
      s.pvec_arena.len ()
    )
  });
  rust_str_to_lisp (&json)
});

DEFUN! ("poly-gc-collect", Fpoly_gc_collect, Spoly_gc_collect, 0, 1, 0,
       doc: "Trigger a minor scavenge (or full major GC when MAJOR is non-nil).",
       (major: Lisp_Object),
       {
  let is_major = !NILP (major);
  let live = with_poly_state (|s| {
    if is_major {
      s.gc.major_collect_full ();
    } else {
      s.gc.minor_scavenge ();
    }
    s.gc.live_object_count ()
  });
  make_fixnum (live as EMACS_INT)
});

DEFUN! ("poly-sdk-dts", Fpoly_sdk_dts, Spoly_sdk_dts, 0, 0, 0,
       doc: "Return the generated TypeScript declaration source for the FEmacs SDK.",
       (),
       {
  let dts = generate_femacs_dts ();
  rust_str_to_lisp (&dts)
});

struct LiveVmHostBridge;

impl super::interp::PolyVmBridge for LiveVmHostBridge {
    fn call_elisp(
        &self,
        _heap: &mut super::interp::PolyHeap,
        name: &str,
        args: &[PolyValue],
    ) -> Result<PolyValue, String> {
        // SAFETY: Called synchronously on the owning Lisp thread under the active VM lock.
        unsafe {
            let outcome = crate::nonlocal::catch_vm_nonlocal(|| {
                let mut call_args = Vec::with_capacity(args.len() + 1);
                call_args.push(intern_utf8_bytes(name.as_bytes()));
                for a in args {
                    call_args.push(poly_value_to_lisp(a));
                }
                Ffuncall(call_args.len() as ptrdiff_t, call_args.as_mut_ptr())
            });
            match outcome {
                Ok(obj) => Ok(lisp_to_poly_simple(obj)),
                Err(nonlocal) => Err(format!("ElispError: {nonlocal:?}")),
            }
        }
    }

    fn eval_elisp(
        &self,
        _heap: &mut super::interp::PolyHeap,
        code: &str,
    ) -> Result<PolyValue, String> {
        // SAFETY: Called synchronously on the owning Lisp thread under the active VM lock.
        unsafe {
            let outcome = crate::nonlocal::catch_vm_nonlocal(|| {
                let lstr = rust_str_to_lisp(code);
                let parsed = crate::lread::Fread_from_string(lstr, Qnil(), Qnil());
                let form = XCAR(parsed);
                crate::eval::Feval(form, Qnil())
            });
            match outcome {
                Ok(obj) => Ok(lisp_to_poly_simple(obj)),
                Err(nonlocal) => Err(format!("ElispError: {nonlocal:?}")),
            }
        }
    }
}

DEFUN! ("poly-install-vm-bridge", Fpoly_install_vm_bridge, Spoly_install_vm_bridge, 0, 0, 0,
       doc: "Install the live VM host bridge backing `femacs.*` SDK calls on this isolate.",
       (),
       {
  super::install_vm_bridge (Arc::new (LiveVmHostBridge));
  Qt ()
});

DEFUN! ("poly-sdk-call", Fpoly_sdk_call, Spoly_sdk_call, 1, 2, 0,
       doc: "Call a live `femacs.*` SDK endpoint (METHOD, optional SOURCE/ARG).",
       (method: Lisp_Object, arg: Lisp_Object),
       {
  let name = match lisp_str_to_rust (method) {
    Ok (s) => s,
    Err (e) => signal_poly_error (e),
  };
  let arg_str = if STRINGP (arg) {
    lisp_str_to_rust (arg).unwrap_or_default ()
  } else {
    String::new ()
  };
  let bridge = LiveVmHostBridge;
  let res = match name.as_str () {
    "femacs.version" => Ok (PolyValue::Str (PolyString::flat (super::femacs_sdk::sdk_version ()))),
    "femacs.evalElisp" => with_poly_state (|s| super::interp::PolyVmBridge::eval_elisp (&bridge, &mut s.heap, &arg_str)),
    "femacs.evalJs" => super::eval_js_active ("<sdk-eval-js>", &arg_str),
    "femacs.evalEliscript" => super::eval_eli_ir_active ("<sdk-eval-eli>", &arg_str),
    "femacs.buffer.insert" => with_poly_state (|s| {
      super::interp::PolyVmBridge::call_elisp (&bridge, &mut s.heap, "insert", &[PolyValue::Str (PolyString::flat (arg_str.as_str ()))])
    }),
    "femacs.buffer.text" => with_poly_state (|s| {
      super::interp::PolyVmBridge::call_elisp (&bridge, &mut s.heap, "buffer-string", &[])
    }),
    "femacs.buffer.point" => with_poly_state (|s| {
      super::interp::PolyVmBridge::call_elisp (&bridge, &mut s.heap, "point", &[])
    }),
    "femacs.buffer.name" => with_poly_state (|s| {
      super::interp::PolyVmBridge::call_elisp (&bridge, &mut s.heap, "buffer-name", &[])
    }),
    other => with_poly_state (|s| {
      let args = if arg_str.is_empty () {
        Vec::new ()
      } else {
        vec![PolyValue::Str (PolyString::flat (arg_str.as_str ()))]
      };
      super::interp::PolyVmBridge::call_elisp (&bridge, &mut s.heap, other, &args)
    }),
  };
  match res {
    Ok (v) => poly_value_to_lisp (&v),
    Err (e) => signal_poly_error (&e),
  }
});

/// Register all `poly-*` subrs inside `syms_of_vm_all()`.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn syms_of_poly() {
    // SAFETY: Invoked once during single-threaded VM cold boot in `syms_of_vm_all()`.
    unsafe {
        defsubr(Spoly_engine_mode.as_mut_ptr());
        defsubr(Spoly_eval_js.as_mut_ptr());
        defsubr(Spoly_eval_ts.as_mut_ptr());
        defsubr(Spoly_eval_eli_ir.as_mut_ptr());
        defsubr(Spoly_pvec_new.as_mut_ptr());
        defsubr(Spoly_pvec_push.as_mut_ptr());
        defsubr(Spoly_pvec_ref.as_mut_ptr());
        defsubr(Spoly_pvec_len.as_mut_ptr());
        defsubr(Spoly_phamt_new.as_mut_ptr());
        defsubr(Spoly_phamt_assoc.as_mut_ptr());
        defsubr(Spoly_phamt_get.as_mut_ptr());
        defsubr(Spoly_phamt_len.as_mut_ptr());
        defsubr(Spoly_stats.as_mut_ptr());
        defsubr(Spoly_gc_collect.as_mut_ptr());
        defsubr(Spoly_sdk_dts.as_mut_ptr());
        defsubr(Spoly_install_vm_bridge.as_mut_ptr());
        defsubr(Spoly_sdk_call.as_mut_ptr());
    }
}
