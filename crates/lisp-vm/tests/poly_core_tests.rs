#![forbid(unsafe_code)]
//! Comprehensive tests for `lisp_vm::poly` core, Sparkplug, exact moving GC,
//! Maglev + Cranelift + deopt, and `EngineSwitch`.

use std::sync::Arc;

use lisp_vm::poly::bytecode::{BytecodeBuilder, Constant, FrontendLang, Op};
use lisp_vm::poly::collections::{
    PersistentHamt, PersistentList, PersistentQueue, PersistentVec, ProtoTable,
};
use lisp_vm::poly::elc_transpile::{elc_op, transpile_elc};
use lisp_vm::poly::eli_compile::{ELISCRIPT_IR_NODE_KINDS, compile_eli_sexpr};
use lisp_vm::poly::engine_switch::{EngineMode, EngineStats, dispatch_proto};
use lisp_vm::poly::feedback::{FeedbackVector, IcState, MAGLEV_THRESHOLD, SPARKPLUG_THRESHOLD, TypeFeedback};
use lisp_vm::poly::gc::card_table::{CARD_SIZE, CardTable};
use lisp_vm::poly::gc::scavenger::PolyGcState;
use lisp_vm::poly::gc::shared_space::SharedImmutableSpace;
use lisp_vm::poly::gc::stackmap::{StackMapEntry, StackMapTable};
use lisp_vm::poly::imm::{
    ImmKind, decode_imm, decode_small_char, encode_imm, encode_js_bool, encode_small_char,
    hash_imm, is_poly_imm_raw,
};
use lisp_vm::poly::interp::{PolyHeap, PolyValue, execute_proto};
use lisp_vm::poly::maglev::deopt::{DeoptFrameState, DeoptReason};
use lisp_vm::poly::maglev::ir::build_maglev_graph;
use lisp_vm::poly::maglev::lower_cranelift::MaglevCache;
use lisp_vm::poly::maglev::optimize::optimize_graph;
use lisp_vm::poly::shape::{DICT_MODE_THRESHOLD, PolyObjectData, PropAttr, ShapeId, ShapeTable};
use lisp_vm::poly::sparkplug::{SparkplugCache, aarch64, x86_64};
use lisp_vm::poly::string::{PolyString, StringInterner};
use lisp_vm::poly::watchpoint::{CodeId, WatchpointRegistry, WatchpointState};

fn make_add_proto(id: u64) -> Arc<lisp_vm::poly::bytecode::BytecodeProto> {
    let mut b = BytecodeBuilder::new(id, "add2", FrontendLang::JavaScript, 2);
    let dst = b.alloc_reg();
    let ic = b.alloc_ic();
    b.emit(Op::Add {
        dst,
        lhs: 0,
        rhs: 1,
        ic,
    });
    b.emit(Op::Return { src: dst });
    Arc::new(b.finish())
}

fn make_foldable_proto(id: u64) -> Arc<lisp_vm::poly::bytecode::BytecodeProto> {
    let mut b = BytecodeBuilder::new(id, "fold_arith", FrontendLang::JavaScript, 1);
    let c10 = b.alloc_reg();
    let i10 = b.add_const(Constant::Int(10));
    b.emit(Op::LoadConst { dst: c10, idx: i10 });
    let c32 = b.alloc_reg();
    let i32c = b.add_const(Constant::Int(32));
    b.emit(Op::LoadConst { dst: c32, idx: i32c });
    let sum = b.alloc_reg();
    let ic = b.alloc_ic();
    b.emit(Op::Add {
        dst: sum,
        lhs: c10,
        rhs: c32,
        ic,
    });
    let out = b.alloc_reg();
    let ic2 = b.alloc_ic();
    b.emit(Op::Add {
        dst: out,
        lhs: sum,
        rhs: 0,
        ic: ic2,
    });
    b.emit(Op::Return { src: out });
    Arc::new(b.finish())
}

#[test]
fn imm_kind_roundtrip_and_hash() {
    for kind in [
        ImmKind::JsFalse,
        ImmKind::JsTrue,
        ImmKind::JsNull,
        ImmKind::JsUndefined,
        ImmKind::TheHole,
        ImmKind::DeletedEntry,
    ] {
        let raw = encode_imm(kind, 0);
        assert!(is_poly_imm_raw(raw));
        assert_eq!(decode_imm(raw), Some((kind, 0)));
        assert_ne!(hash_imm(kind, 0), 0);
    }
    let raw_t = encode_js_bool(true);
    let raw_f = encode_js_bool(false);
    assert_eq!(decode_imm(raw_t), Some((ImmKind::JsTrue, 0)));
    assert_eq!(decode_imm(raw_f), Some((ImmKind::JsFalse, 0)));

    let ch = encode_small_char('λ');
    assert_eq!(decode_small_char(ch), Some('λ'));
    assert!(!is_poly_imm_raw(2)); // fixnum tag
    assert!(!is_poly_imm_raw(1)); // discriminant 0 invalid
}

#[test]
fn shape_transitions_and_dict_fallback() {
    let mut shapes = ShapeTable::new();
    let mut obj: PolyObjectData<i64> = PolyObjectData::new(ShapeId::EMPTY, None);
    for i in 0..DICT_MODE_THRESHOLD {
        let name = format!("k{i}");
        let slot = obj.set(&mut shapes, &name, i as i64, PropAttr::DEFAULT).unwrap();
        assert_eq!(slot, i as u32);
    }
    assert!(obj.dict.is_none());
    let overflow_slot = obj.set(&mut shapes, "overflow", 999, PropAttr::DEFAULT).unwrap();
    assert_eq!(overflow_slot, u32::MAX);
    assert!(obj.dict.is_some());
    assert_eq!(obj.get(&shapes, "k5"), Some(&5));
    assert_eq!(obj.get(&shapes, "overflow"), Some(&999));
}

#[test]
fn watchpoint_invalidation_evicts_subscribers() {
    let mut reg = WatchpointRegistry::new();
    let wp = reg.intern("global:foo");
    assert!(reg.subscribe(wp, CodeId(101)));
    assert!(reg.subscribe(wp, CodeId(102)));
    assert_eq!(reg.get(wp).unwrap().state, WatchpointState::Intact);
    let evicted = reg.fire(wp);
    assert_eq!(evicted, vec![CodeId(101), CodeId(102)]);
    assert!(reg.is_code_invalidated(CodeId(101)));
    assert!(!reg.subscribe(wp, CodeId(103)));
}

#[test]
fn poly_string_rope_slice_and_intern() {
    let a = PolyString::flat("hello, ");
    let b = PolyString::flat("unified polyglot runtime world!");
    let c = PolyString::concat(&a, &b);
    assert!(c.byte_len() == a.byte_len() + b.byte_len());
    assert_eq!(c.to_owned_string(), "hello, unified polyglot runtime world!");
    let sl = c.slice_bytes(0, 5).unwrap();
    assert_eq!(sl.to_owned_string(), "hello");

    let mut interner = StringInterner::new();
    let s1 = interner.intern("shared-key");
    let s2 = interner.intern("shared-key");
    assert_eq!(s1, s2);
    assert_eq!(s1.hash_u64(), s2.hash_u64());
    assert_eq!(interner.len(), 1);
}

#[test]
fn persistent_collections_and_transients() {
    let mut pv = PersistentVec::new();
    for i in 0..100i64 {
        pv = pv.push(i);
    }
    assert_eq!(pv.len(), 100);
    assert_eq!(pv.get(42), Some(&42));
    let pv2 = pv.assoc(42, 420).unwrap();
    assert_eq!(pv.get(42), Some(&42));
    assert_eq!(pv2.get(42), Some(&420));

    let mut tr = pv.to_transient();
    tr.push(100).unwrap();
    let pv3 = tr.persistent();
    assert_eq!(pv3.len(), 101);
    assert!(tr.push(101).is_err());

    let m0 = PersistentHamt::new();
    let m1 = m0.insert("alpha".to_string(), 1).insert("beta".to_string(), 2);
    let m2 = m1.remove(&"alpha".to_string());
    assert_eq!(m1.get(&"alpha".to_string()), Some(&1));
    assert_eq!(m2.get(&"alpha".to_string()), None);
    assert_eq!(m2.get(&"beta".to_string()), Some(&2));

    let l = PersistentList::new().cons(3).cons(2).cons(1);
    assert_eq!(l.head(), Some(&1));
    assert_eq!(l.tail().head(), Some(&2));

    let q = PersistentQueue::new().enqueue(10).enqueue(20).enqueue(30);
    let (v1, q) = q.dequeue().unwrap();
    let (v2, q) = q.dequeue().unwrap();
    let (v3, _) = q.dequeue().unwrap();
    assert_eq!((v1, v2, v3), (10, 20, 30));

    let mut pt = ProtoTable::new("Seq", None);
    pt.define("count", 1);
    assert_eq!(pt.lookup("count"), Some(&1));
}

#[test]
fn tier0_interp_elc_and_eli_compile() {
    let mut heap = PolyHeap::new();
    let add_proto = make_add_proto(1);
    let res = execute_proto(&mut heap, Arc::clone(&add_proto), &[PolyValue::Int(19), PolyValue::Int(23)]).unwrap();
    assert!(res.strict_eq(&PolyValue::Int(42)));

    // `.elc`: (param0 + 1) -> return
    let elc_code = [elc_op::ADD1, elc_op::RETURN];
    let elc_proto = transpile_elc(2, "inc", 1, &elc_code, &[]).unwrap();
    let elc_res = execute_proto(&mut heap, Arc::new(elc_proto), &[PolyValue::Int(41)]).unwrap();
    assert!(elc_res.strict_eq(&PolyValue::Int(42)));

    // Eliscript 50 IR kinds coverage & S-expr execution.
    assert_eq!(ELISCRIPT_IR_NODE_KINDS.len(), 50);
    let sexpr = "(module-declaration (intrinsic :prop \"op\" \"+\" (literal :val 20) (literal :val 22)))";
    let eli_proto = compile_eli_sexpr(3, "eli_add", sexpr).unwrap();
    let eli_res = execute_proto(&mut heap, Arc::new(eli_proto), &[]).unwrap();
    assert!(eli_res.strict_eq(&PolyValue::Int(42)));

    // Feedback vector promotion checks.
    let mut fv = FeedbackVector::new(1, 2);
    fv.record_type(0, TypeFeedback::Int);
    assert!(fv.slots[0].ty.is_int_only());
    assert!(matches!(fv.slots[0].ic, IcState::Uninit));
    fv.record_ic(0, ShapeId::EMPTY, 0, false);
    assert!(matches!(fv.slots[0].ic, IcState::Monomorphic { .. }));
}

#[test]
fn sparkplug_x86_64_and_aarch64_emission() {
    let proto = make_add_proto(10);
    let x86 = x86_64::emit_x86_64(&proto);
    assert!(x86.supported_all);
    assert!(!x86.bytes.is_empty());
    assert!(!x86.safepoints.is_empty());

    let arm = aarch64::emit_aarch64(&proto);
    assert!(arm.supported_all);
    assert!(!arm.words.is_empty());
    assert_eq!(arm.to_bytes().len() % 4, 0);

    #[cfg(target_arch = "x86_64")]
    {
        let mut cache = SparkplugCache::new();
        let compiled = cache.compile(&proto).expect("sparkplug compile");
        assert_eq!(compiled.arch, "x86_64");
        let out = cache
            .execute_int(&compiled, &[PolyValue::Int(17), PolyValue::Int(25)])
            .expect("sparkplug exec");
        assert!(out.strict_eq(&PolyValue::Int(42)));
    }
}

#[test]
fn gc_scavenger_card_table_weakref_and_shared_space() {
    let mut gc = PolyGcState::new();
    gc.gc_every_alloc = true;

    let scope = gc.handles.enter_scope();
    let root_obj = gc.alloc(36, Vec::new(), b"root".to_vec());
    let root_h = gc.handles.create_local(root_obj);
    let ephem = gc.alloc(36, Vec::new(), b"dead".to_vec());
    let weak_obj = gc.alloc_weak_ref(ephem);
    let weak_h = gc.handles.create_local(weak_obj);

    // Trigger scavenging under stress mode; live root survives & gets promoted.
    for _ in 0..8 {
        let _ = gc.alloc(36, Vec::new(), b"junk".to_vec());
    }
    let live_root = gc.handles.read_local(root_h).unwrap();
    assert!(gc.objects.contains_key(&live_root.0));
    let live_weak = gc.handles.read_local(weak_h).unwrap();
    assert!(gc.objects.get(&live_weak.0).unwrap().weak_target.is_none());

    // Old -> young write barrier dirties the 512B card table.
    let child = gc.alloc(36, Vec::new(), b"child".to_vec());
    gc.write_field(live_root, 0, child);
    assert!(gc.cards.dirty_count() >= 1 || !gc.objects.get(&live_root.0).unwrap().in_old_space);
    let mut ct = CardTable::new(16);
    ct.mark_dirty(CARD_SIZE * 3 + 12);
    assert!(ct.is_dirty(CARD_SIZE * 3));
    assert_eq!(ct.drain_dirty(), vec![3]);
    assert_eq!(ct.dirty_count(), 0);

    // Major GC incremental pause budget check.
    gc.major_collect_full();
    assert!(gc.stats.max_major_slice_us <= 50_000);
    assert!(gc.stats.major_collections >= 1);
    let _ = scope;
    gc.handles.exit_scope();

    // StackMap lookup check.
    let mut sm = StackMapTable::new();
    sm.record(StackMapEntry {
        pc_offset: 16,
        bc_pc: 3,
        frame_slots: 4,
        ref_bitmap: 0b0101,
    });
    sm.sort();
    assert_eq!(sm.lookup(16).unwrap().ref_bitmap, 0b0101);

    // SharedImmutableSpace zero-copy sharing across threads.
    let shared = Arc::new(SharedImmutableSpace::new());
    let p = make_add_proto(999);
    shared.publish_proto(Arc::clone(&p));
    let s1 = shared.intern_string("immutable-key");
    let shared_clone = Arc::clone(&shared);
    let handle = std::thread::spawn(move || {
        let fetched = shared_clone.get_proto(999).unwrap();
        let s2 = shared_clone.intern_string("immutable-key");
        (fetched.id, s2)
    });
    let (fid, s2) = handle.join().unwrap();
    assert_eq!(fid, 999);
    assert!(Arc::ptr_eq(&s1, &s2));
}

#[test]
fn maglev_optimize_cranelift_deopt_and_engine_switch() {
    let mut heap = PolyHeap::new();
    let proto = make_foldable_proto(77);
    let wp = heap.watchpoints.intern("global:x");
    heap.watchpoints.mark_intact(wp);

    let mut graph = build_maglev_graph(&proto, None, &[wp]);
    let opt = optimize_graph(&mut graph);
    assert!(opt.folded_constants >= 1);

    let mut mc = MaglevCache::new();
    let compiled = mc.compile(&graph).expect("maglev compile");
    let out = mc.execute_int(&compiled, &[PolyValue::Int(8)]).unwrap();
    assert!(out.strict_eq(&PolyValue::Int(50)));

    // Deoptimization frame reconstruction fallback.
    let deopt = DeoptFrameState {
        proto: Arc::clone(&proto),
        resume_pc: 0,
        saved_regs: vec![PolyValue::Int(8)],
        saved_upvalues: Vec::new(),
        reason: DeoptReason::WatchpointFired("global:x changed".to_string()),
    };
    let fb = deopt.execute_fallback(&mut heap).unwrap();
    assert!(fb.strict_eq(&PolyValue::Int(50)));

    // EngineSwitch progression across all 4 modes.
    let mut sp = SparkplugCache::new();
    let mut stats = EngineStats::default();
    let add_proto = make_add_proto(88);
    assert_eq!(EngineMode::parse("poly_tier0"), Some(EngineMode::PolyTier0));
    assert_eq!(EngineMode::parse("poly_sparkplug"), Some(EngineMode::PolySparkplug));
    assert_eq!(EngineMode::parse("poly_full"), Some(EngineMode::PolyFull));
    assert_eq!(EngineMode::parse("legacy"), Some(EngineMode::Legacy));

    for _ in 0..(SPARKPLUG_THRESHOLD + 2) {
        let v = dispatch_proto(
            EngineMode::PolySparkplug,
            &mut heap,
            &mut sp,
            &mut mc,
            &mut stats,
            Arc::clone(&add_proto),
            &[PolyValue::Int(20), PolyValue::Int(22)],
            &[],
        )
        .unwrap();
        assert!(v.strict_eq(&PolyValue::Int(42)));
    }
    for _ in 0..(MAGLEV_THRESHOLD + 2) {
        let v = dispatch_proto(
            EngineMode::PolyFull,
            &mut heap,
            &mut sp,
            &mut mc,
            &mut stats,
            Arc::clone(&add_proto),
            &[PolyValue::Int(20), PolyValue::Int(22)],
            &[],
        )
        .unwrap();
        assert!(v.strict_eq(&PolyValue::Int(42)));
    }
    assert!(stats.tier0_runs >= 1);
    assert!(stats.sparkplug_runs >= 1 || stats.maglev_runs >= 1);
}
