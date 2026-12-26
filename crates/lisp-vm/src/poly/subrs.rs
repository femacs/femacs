#![deny(static_mut_refs, unsafe_op_in_unsafe_fn)]
//! Lisp-visible `poly-*` subrs bridging Elisp, Eliscript, JS/TS, persistent
//! collections, tiered execution stats, GC triggers, `Fload` dispatch, live
//! `femacs.*` SDK callbacks/commands/hooks, and SDK `.d.ts` generation.

use std::ffi::CString;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::common::*;

use super::collections::{PersistentHamt, PersistentVec};
use super::dts_gen::generate_femacs_dts;
use super::eli_compile::compile_eli_sexpr;
use super::engine_switch::{EngineMode, dispatch_proto};
use super::interp::{PolyHeap, PolyValue};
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

fn ensure_femacs_sdk_globals(heap: &mut PolyHeap) {
    if matches!(heap.get_global("femacs"), PolyValue::Object(_)) {
        return;
    }
    let root = heap.alloc_object(None);
    let buf = heap.alloc_object(None);
    let cmds = heap.alloc_object(None);
    let hooks = heap.alloc_object(None);
    let markers = heap.alloc_object(None);
    let overlays = heap.alloc_object(None);

    let _ = heap.set_prop(&PolyValue::Object(root), "version", PolyValue::Builtin("femacs.version".to_string()));
    let _ = heap.set_prop(&PolyValue::Object(root), "evalElisp", PolyValue::Builtin("femacs.evalElisp".to_string()));
    let _ = heap.set_prop(&PolyValue::Object(root), "callElisp", PolyValue::Builtin("femacs.callElisp".to_string()));
    let _ = heap.set_prop(&PolyValue::Object(root), "buffer", PolyValue::Object(buf));
    let _ = heap.set_prop(&PolyValue::Object(root), "commands", PolyValue::Object(cmds));
    let _ = heap.set_prop(&PolyValue::Object(root), "command", PolyValue::Object(cmds));
    let _ = heap.set_prop(&PolyValue::Object(root), "hooks", PolyValue::Object(hooks));
    let _ = heap.set_prop(&PolyValue::Object(root), "markers", PolyValue::Object(markers));
    let _ = heap.set_prop(&PolyValue::Object(root), "overlays", PolyValue::Object(overlays));

    for (m, full) in [
        ("insert", "femacs.buffer.insert"),
        ("text", "femacs.buffer.text"),
        ("point", "femacs.buffer.point"),
        ("pointMin", "femacs.buffer.pointMin"),
        ("pointMax", "femacs.buffer.pointMax"),
        ("gotoChar", "femacs.buffer.gotoChar"),
        ("erase", "femacs.buffer.erase"),
        ("name", "femacs.buffer.name"),
        ("create", "femacs.buffer.create"),
        ("switchTo", "femacs.buffer.switchTo"),
    ] {
        let _ = heap.set_prop(&PolyValue::Object(buf), m, PolyValue::Builtin(full.to_string()));
    }
    let _ = heap.set_prop(&PolyValue::Object(cmds), "register", PolyValue::Builtin("femacs.commands.register".to_string()));
    let _ = heap.set_prop(&PolyValue::Object(hooks), "add", PolyValue::Builtin("femacs.hooks.add".to_string()));
    let _ = heap.set_prop(&PolyValue::Object(markers), "create", PolyValue::Builtin("femacs.markers.create".to_string()));
    let _ = heap.set_prop(&PolyValue::Object(overlays), "create", PolyValue::Builtin("femacs.overlays.create".to_string()));

    heap.set_global("femacs", PolyValue::Object(root));
}

fn ensure_live_vm_bridge() {
    with_poly_state(|s| {
        if s.heap.vm_bridge.is_none() {
            s.heap.vm_bridge = Some(Arc::new(LiveVmHostBridge));
        }
        ensure_femacs_sdk_globals(&mut s.heap);
    });
}

fn eval_poly_file_inner(path_str: &str) -> Result<PolyValue, String> {
    ensure_live_vm_bridge();
    let p = Path::new(path_str);
    let source = fs::read_to_string(p).map_err(|e| format!("cannot read `{path_str}`: {e}"))?;
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
    match ext {
        "eli" => super::eval_eli_ir_active(path_str, &source),
        "ts" | "mts" | "cts" => super::eval_ts_active(path_str, &source),
        _ => super::eval_js_active(path_str, &source),
    }
}

/// Entry point called by `ported/src/lread.rs::Fload` when loading `.js`/`.mjs`/`.cjs`/`.ts`/`.mts`/`.eli`.
///
/// # Safety
/// Called on the active Lisp thread holding the VM lock with valid `Lisp_Object` arguments.
pub unsafe fn load_poly_file_from_lisp(file: Lisp_Object, noerror: Lisp_Object) -> Lisp_Object {
    // SAFETY: `file` is validated `STRINGP` by `Fload`.
    let path_str = match unsafe { lisp_str_to_rust(file) } {
        Ok(s) => s,
        Err(e) => {
            if !NILP(noerror) {
                return Qnil();
            }
            // SAFETY: active Lisp thread.
            unsafe { signal_poly_error(e) }
        }
    };
    match eval_poly_file_inner(&path_str) {
        Ok(_) => Qt(),
        Err(e) => {
            if !NILP(noerror) {
                return Qnil();
            }
            // SAFETY: active Lisp thread.
            unsafe { signal_poly_error(&e) }
        }
    }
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
  ensure_live_vm_bridge ();
  let src = match lisp_str_to_rust (source) {
    Ok (s) => s,
    Err (e) => signal_poly_error (e),
  };
  #[cfg(feature = "poly_js")]
  {
    let result = super::eval_js_active ("<eval-js>", &src);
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
       doc: "Parse, type-strip, compile, and execute TypeScript source on the unified polyglot VM.",
       (source: Lisp_Object),
       {
  ensure_live_vm_bridge ();
  let src = match lisp_str_to_rust (source) {
    Ok (s) => s,
    Err (e) => signal_poly_error (e),
  };
  #[cfg(feature = "poly_js")]
  {
    let result = super::eval_ts_active ("<eval-ts>", &src);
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

DEFUN! ("poly-eli-eval-and-call", Fpoly_eli_eval_and_call, Spoly_eli_eval_and_call, 2, MANY, 0,
       doc: "Load an Eliscript IR bundle into the polyglot VM and invoke exported FN-NAME with ARGS.",
       (nargs: ptrdiff_t, args: *mut Lisp_Object),
       {
  if nargs < 2 {
    signal_poly_error ("expected (poly-eli-eval-and-call BUNDLE FN-NAME &rest ARGS)");
  }
  let bundle = match lisp_str_to_rust (*args.offset (0)) {
    Ok (s) => s,
    Err (e) => signal_poly_error (e),
  };
  let fn_name = match lisp_str_to_rust (*args.offset (1)) {
    Ok (s) => s,
    Err (e) => signal_poly_error (e),
  };
  let mut call_args = Vec::with_capacity ((nargs - 2).max (0) as usize);
  for i in 2..nargs {
    call_args.push (lisp_to_poly_simple (*args.offset (i)));
  }
  let result = with_poly_state (|s| -> Result<PolyValue, String> {
    let id = s.heap.alloc_id ();
    let proto = compile_eli_sexpr (id, "<eli-bootstrap>", &bundle)?;
    let _ = dispatch_proto (
      s.engine_mode,
      &mut s.heap,
      &mut s.sparkplug,
      &mut s.maglev,
      &mut s.stats,
      Arc::new (proto),
      &[],
      &[],
    )?;
    let callee = s.heap.get_global (&fn_name);
    match callee {
      PolyValue::Closure (cl) => {
        let frame = super::interp::InterpFrame::new (Arc::clone (&cl.proto), cl.upvalues.clone (), &call_args);
        super::interp::resume_frame (&mut s.heap, frame)
      }
      _ => Err (format! ("Eliscript function `{fn_name}` not found in bundle")),
    }
  });
  match result {
    Ok (v) => poly_value_to_lisp (&v),
    Err (e) => signal_poly_error (&e),
  }
});

DEFUN! ("poly-load-file", Fpoly_load_file, Spoly_load_file, 1, 1, 0,
       doc: "Load and execute a `.js', `.mjs', `.cjs', `.ts', `.mts', or `.eli' file directly.",
       (file: Lisp_Object),
       {
  let path_str = match lisp_str_to_rust (file) {
    Ok (s) => s,
    Err (e) => signal_poly_error (e),
  };
  match eval_poly_file_inner (&path_str) {
    Ok (v) => poly_value_to_lisp (&v),
    Err (e) => signal_poly_error (&e),
  }
});

DEFUN! ("poly-invoke-callback", Fpoly_invoke_callback, Spoly_invoke_callback, 1, MANY, 0,
       doc: "Invoke a registered JS/TS SDK callback closure stored by `femacs.commands.register' or `femacs.hooks.add'.",
       (nargs: ptrdiff_t, args: *mut Lisp_Object),
       {
  if nargs < 1 || !FIXNUMP (*args.offset (0)) {
    signal_poly_error ("expected integer callback id");
  }
  let cid = XFIXNUM (*args.offset (0)) as u64;
  let mut call_args = Vec::with_capacity ((nargs - 1).max (0) as usize);
  for i in 1..nargs {
    call_args.push (lisp_to_poly_simple (*args.offset (i)));
  }
  let res = with_poly_state (|s| -> Result<PolyValue, String> {
    let cb = s
      .heap
      .get_sdk_callback (cid)
      .ok_or_else (|| format! ("unknown SDK callback #{cid}"))?;
    match cb {
      PolyValue::Closure (cl) => {
        let frame = super::interp::InterpFrame::new (Arc::clone (&cl.proto), cl.upvalues.clone (), &call_args);
        super::interp::resume_frame (&mut s.heap, frame)
      }
      _ => Err (format! ("SDK callback #{cid} is not callable")),
    }
  });
  match res {
    Ok (v) => poly_value_to_lisp (&v),
    Err (e) => signal_poly_error (&e),
  }
});

DEFUN! ("poly-drain-event-loop", Fpoly_drain_event_loop, Spoly_drain_event_loop, 0, 1, 0,
       doc: "Drain up to MAX-STEPS cooperative Promise microtasks on the active isolate.",
       (max_steps: Lisp_Object),
       {
  let limit = if FIXNUMP (max_steps) {
    (XFIXNUM (max_steps).max (1)) as usize
  } else {
    64usize
  };
  let drained = with_poly_state (|s| super::interp::drain_microtasks_exec (&mut s.heap, limit));
  make_fixnum (drained as EMACS_INT)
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
       doc: "Return a compact JSON string reporting polyglot engine, .elc, Sparkplug, Maglev, and GC statistics.",
       (),
       {
  let json = with_poly_state (|s| {
    format! (
      "{{\"mode\":\"{}\",\"tier0_runs\":{},\"sparkplug_runs\":{},\"sparkplug_compiles\":{},\"sparkplug_polyglot_native_runs\":{},\"sparkplug_osr_entries\":{},\"maglev_runs\":{},\"maglev_compiles\":{},\"deopts\":{},\"elc_poly_runs\":{},\"elc_affine_runs\":{},\"elc_poly_compiles\":{},\"elc_watchpoint_invalidations\":{},\"minor_gc\":{},\"major_gc\":{},\"max_major_slice_us\":{},\"gc_live\":{},\"shapes\":{},\"watchpoints\":{},\"pvec_arena\":{}}}",
      s.engine_mode.as_str (),
      s.stats.tier0_runs,
      s.stats.sparkplug_runs,
      s.sparkplug.compiled_count (),
      s.sparkplug.polyglot_native_runs,
      s.sparkplug.osr_entries_taken,
      s.stats.maglev_runs,
      s.maglev.compiled_count (),
      s.stats.deopts,
      s.stats.elc_poly_runs,
      s.elc_affine_runs,
      s.stats.elc_poly_compiles,
      s.stats.elc_watchpoint_invalidations,
      s.heap.gc.stats.minor_collections,
      s.heap.gc.stats.major_collections,
      s.heap.gc.stats.max_major_slice_us,
      s.heap.gc.live_object_count (),
      s.heap.shapes.len (),
      s.heap.watchpoints.len (),
      s.pvec_arena.len ()
    )
  });
  rust_str_to_lisp (&json)
});

DEFUN! ("poly-gc-collect", Fpoly_gc_collect, Spoly_gc_collect, 0, 1, 0,
       doc: "Trigger a minor scavenge (or full major GC when MAJOR is non-nil) on the active PolyHeap.",
       (major: Lisp_Object),
       {
  let is_major = !NILP (major);
  let live = with_poly_state (|s| {
    let extra: Vec<PolyValue> = s.pvec_arena.values ().map (|e| e.value.clone ()).collect ();
    let refs: Vec<&PolyValue> = extra.iter ().collect ();
    if is_major {
      let _ = s.heap.run_minor_gc (&[], &refs);
      s.heap.gc.major_collect_full ();
    } else {
      let _ = s.heap.run_minor_gc (&[], &refs);
    }
    s.heap.gc.live_object_count ()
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

struct PolyHandlerGuard {
    expected: *mut handler,
    active: bool,
}

impl PolyHandlerGuard {
    #[inline]
    fn pop_now(&mut self) {
        if self.active {
            self.active = false;
            // SAFETY: Pops the local `CONDITION_CASE` frame pushed by `with_poly_condition_catch`
            // when it is still at the head of `handlerlist!()` on the active VM-lock-owning thread.
            unsafe {
                if !self.expected.is_null() && handlerlist!() == self.expected {
                    handlerlist!() = (*self.expected).next;
                }
            }
        }
    }
}

impl Drop for PolyHandlerGuard {
    #[inline]
    fn drop(&mut self) {
        self.pop_now();
    }
}

/// Run an Elisp callback/eval inside a local `CONDITION_CASE(t)` handler so JS `try/catch`
/// intercepts Elisp signals without leaving a stale/popped frame on `handlerlist!()`.
///
/// # Safety
/// Must be called synchronously on the owning Lisp thread holding the active VM lock.
unsafe fn with_poly_condition_catch<F: FnOnce() -> Lisp_Object>(body: F) -> Result<PolyValue, String> {
    // SAFETY: Caller holds the VM lock on the active Lisp thread; pushes a scoped handler frame
    // guarded by `PolyHandlerGuard` and pops it before returning or re-propagating foreign exits.
    unsafe {
        let c = crate::eval::push_handler_nosignal(Qt(), CONDITION_CASE);
        if c.is_null() {
            return Err("failed to push poly condition handler (out of memory)".to_string());
        }
        let mut guard = PolyHandlerGuard {
            expected: c,
            active: true,
        };
        let outcome = crate::nonlocal::catch_vm_nonlocal(body);
        guard.pop_now();
        match outcome {
            Ok(obj) => Ok(lisp_to_poly_simple(obj)),
            Err(nonlocal) => {
                if nonlocal.target == c {
                    Err(format!("ElispError: {nonlocal:?}"))
                } else {
                    crate::nonlocal::resume_vm_nonlocal(nonlocal)
                }
            }
        }
    }
}

struct LiveVmHostBridge;

impl super::interp::PolyVmBridge for LiveVmHostBridge {
    fn call_elisp(
        &self,
        _heap: &mut PolyHeap,
        name: &str,
        args: &[PolyValue],
    ) -> Result<PolyValue, String> {
        // Real command registration: store JS/TS closure & bind interactive Elisp command.
        if name == "__poly_register_command__" {
            let cmd_name = args
                .first()
                .map(|v| v.to_display_string())
                .ok_or_else(|| "femacs.commands.register requires command name".to_string())?;
            let handler = args
                .get(1)
                .cloned()
                .ok_or_else(|| "femacs.commands.register requires handler closure".to_string())?;
            let cid = _heap.register_sdk_callback(handler);
            let elisp_src = format!(
                "(fset '{cmd_name} (lambda (&rest _poly_args) (interactive) (poly-invoke-callback {cid})))"
            );
            return self.eval_elisp(_heap, &elisp_src);
        }
        // Real hook attachment: store JS/TS closure & attach Elisp hook function.
        if name == "__poly_add_hook__" {
            let hook_name = args
                .first()
                .map(|v| v.to_display_string())
                .ok_or_else(|| "femacs.hooks.add requires hook name".to_string())?;
            let handler = args
                .get(1)
                .cloned()
                .ok_or_else(|| "femacs.hooks.add requires handler closure".to_string())?;
            let cid = _heap.register_sdk_callback(handler);
            let elisp_src = format!(
                "(let ((fn (lambda (&rest _poly_args) (poly-invoke-callback {cid})))) (if (fboundp 'add-hook) (add-hook '{hook_name} fn) (set '{hook_name} (cons fn (if (boundp '{hook_name}) (symbol-value '{hook_name}) nil)))))"
            );
            return self.eval_elisp(_heap, &elisp_src);
        }
        // SAFETY: Called synchronously on the owning Lisp thread under the active VM lock.
        unsafe {
            with_poly_condition_catch(|| {
                let mut call_args = Vec::with_capacity(args.len() + 1);
                call_args.push(intern_utf8_bytes(name.as_bytes()));
                for a in args {
                    call_args.push(poly_value_to_lisp(a));
                }
                Ffuncall(call_args.len() as ptrdiff_t, call_args.as_mut_ptr())
            })
        }
    }

    fn eval_elisp(
        &self,
        _heap: &mut PolyHeap,
        code: &str,
    ) -> Result<PolyValue, String> {
        // SAFETY: Called synchronously on the owning Lisp thread under the active VM lock.
        unsafe {
            with_poly_condition_catch(|| {
                let lstr = rust_str_to_lisp(code);
                let parsed = crate::lread::Fread_from_string(lstr, Qnil(), Qnil());
                let form = XCAR(parsed);
                crate::eval::Feval(form, Qnil())
            })
        }
    }
}

DEFUN! ("poly-install-vm-bridge", Fpoly_install_vm_bridge, Spoly_install_vm_bridge, 0, 0, 0,
       doc: "Install the live VM host bridge backing `femacs.*` SDK calls on this isolate.",
       (),
       {
  super::install_vm_bridge (Arc::new (LiveVmHostBridge));
  with_poly_state (|s| ensure_femacs_sdk_globals (&mut s.heap));
  Qt ()
});

DEFUN! ("poly-sdk-call", Fpoly_sdk_call, Spoly_sdk_call, 1, 2, 0,
       doc: "Call a live `femacs.*` SDK endpoint (METHOD, optional SOURCE/ARG).",
       (method: Lisp_Object, arg: Lisp_Object),
       {
  ensure_live_vm_bridge ();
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
        defsubr(Spoly_eli_eval_and_call.as_mut_ptr());
        defsubr(Spoly_load_file.as_mut_ptr());
        defsubr(Spoly_invoke_callback.as_mut_ptr());
        defsubr(Spoly_drain_event_loop.as_mut_ptr());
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
