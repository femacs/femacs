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
    assert_eq!(interner.hash_of(s1), interner.hash_of(s2));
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

#[test]
fn round2_multirep_string_parity_and_lone_surrogates() {
    use lisp_vm::poly::string::PolyString;
    let ascii = PolyString::flat("hello world");
    assert_eq!(ascii.repr_kind(), "ascii-1b");
    assert_eq!(ascii.utf16_len(), 11);
    assert_eq!(ascii.char_len(), 11);

    let utf8 = PolyString::flat("你好🌍");
    assert_eq!(utf8.utf16_len(), 4);
    assert_eq!(utf8.char_len(), 3);
    assert_eq!(utf8.code_point_at(2), Some(0x1F30D));

    let lone = PolyString::from_utf16_units(vec![b'a' as u16, 0xD800, 0x0000, b'z' as u16]);
    assert_eq!(lone.repr_kind(), "utf16");
    assert!(lone.has_lone_surrogates());
    assert_eq!(lone.utf16_len(), 4);
    assert_eq!(lone.char_code_at(1), Some(0xD800));
    assert_eq!(lone.char_code_at(2), Some(0x0000));

    let big_l = PolyString::flat("abcdefghijklmnopqrstuvwxyz");
    let big_r = PolyString::flat("0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ");
    let rope = PolyString::concat(&big_l, &big_r);
    let flat_expected = PolyString::flat("abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ");
    assert_eq!(rope, flat_expected);
    assert_eq!(rope.stable_hash(), flat_expected.stable_hash());
    let sliced = rope.utf16_slice(26, Some(36));
    assert_eq!(sliced, PolyString::flat("0123456789"));
    assert_eq!(sliced.stable_hash(), PolyString::flat("0123456789").stable_hash());
    assert_eq!(PolyString::flat("a-b-c").split_by(&PolyString::flat("-"), None).len(), 3);
    assert_eq!(PolyString::flat("7").pad_start(4, &PolyString::flat("0")), PolyString::flat("0007"));
}

#[test]
fn round2_persistent_set_avl_subvec_record_protocol() {
    use lisp_vm::poly::collections::{
        AvlOrderedMap, AvlOrderedSet, PersistentSet, PersistentSubVec, PersistentVec, PolyRecord,
        ProtocolRegistry,
    };
    let base = PersistentVec::from_iter_items(0..1000i64);
    let sub = PersistentSubVec::new(base.clone(), 200, 350).unwrap();
    assert_eq!(sub.len(), 150);
    assert_eq!(sub.get(0), Some(&200));
    let sub2 = sub.subvec(10, 20).unwrap();
    assert_eq!(sub2.len(), 10);
    assert_eq!(sub2.get(0), Some(&210));
    assert_eq!(base.len(), 1000);

    let a = PersistentSet::from_iter_items(vec!["x", "y", "z"]);
    let b = PersistentSet::from_iter_items(vec!["y", "z", "w"]);
    assert_eq!(a.union(&b).len(), 4);
    assert_eq!(a.intersection(&b).len(), 2);
    assert_eq!(a.difference(&b).to_vec(), vec!["x"]);
    assert!(!a.is_subset(&b));

    let mut m = AvlOrderedMap::new();
    for i in 0..5000i64 {
        m = m.insert(i, i * 10);
    }
    assert_eq!(m.len(), 5000);
    assert!(m.height() <= 18);
    assert_eq!(m.min(), Some((&0, &0)));
    assert_eq!(m.max(), Some((&4999, &49990)));
    assert_eq!(m.range(&100, &109).len(), 10);
    let m2 = m.remove(&100);
    assert_eq!(m2.len(), 4999);
    assert_eq!(m.len(), 5000);

    let os = (0..100i64).rev().fold(AvlOrderedSet::new(), |acc, x| acc.insert(x));
    assert_eq!(os.min(), Some(&0));
    assert_eq!(os.max(), Some(&99));

    let r = PolyRecord::new("Point", vec!["x".into(), "y".into()], vec![10i64, 20]);
    let r2 = r.assoc("x", 99).assoc("z", 7);
    assert_eq!(r.get("x"), Some(&10));
    assert_eq!(r2.get("x"), Some(&99));
    assert_eq!(r2.get("z"), Some(&7));
    let mut reg = ProtocolRegistry::new();
    reg.define_protocol("Show", vec!["show".into()]);
    reg.extend_type("Show", "Point", "show", "point-show");
    assert_eq!(reg.resolve("Show", "show", "Point"), Some(&"point-show"));
}

#[test]
fn round2_elc_watched_transpilation_and_watchpoint_hub() {
    use lisp_vm::poly::elc_transpile::{elc_op, transpile_elc_watched};
    use lisp_vm::poly::watchpoint::{
        bytecode_version, notify_bytecode_mutation, notify_symbol_fn_ptr, symbol_fn_version,
        watch_symbol_fn_ptr,
    };

    let code = [
        elc_op::CONSTANT,
        elc_op::CONSTANT + 1,
        elc_op::CONS,
        elc_op::CAR,
        elc_op::ADD1,
        elc_op::RETURN,
    ];
    let consts = [Constant::Int(41), Constant::Nil];
    let t = transpile_elc_watched(777, "watched_elc", 0, &code, &consts).unwrap();
    let mut heap = PolyHeap::new();
    let out = execute_proto(&mut heap, Arc::new(t.proto), &[]).unwrap();
    assert!(out.strict_eq(&PolyValue::Int(42)));

    notify_bytecode_mutation(777);
    assert!(bytecode_version(777) > t.initial_mutation_version);

    let fake_sym_ptr = 0xDEAF_BEEFusize;
    let v0 = watch_symbol_fn_ptr(fake_sym_ptr);
    notify_symbol_fn_ptr(fake_sym_ptr);
    assert!(symbol_fn_version(fake_sym_ptr) > v0);
}

#[test]
fn round2_sparkplug_polyglot_assisted_and_compile_latency() {
    let mut b = BytecodeBuilder::new(888, "poly_loop", FrontendLang::JavaScript, 1);
    let sum = b.alloc_reg();
    let zero = b.add_const(Constant::Int(0));
    b.emit(Op::LoadConst { dst: sum, idx: zero });
    let loop_pc = b.emit(Op::LoopHeader { backedge_ic: 0 });
    let one = b.alloc_reg();
    let one_c = b.add_const(Constant::Int(1));
    b.emit(Op::LoadConst { dst: one, idx: one_c });
    b.emit(Op::Add { dst: sum, lhs: sum, rhs: one, ic: 0 });
    b.emit(Op::Sub { dst: 0, lhs: 0, rhs: one, ic: 1 });
    let cond = b.alloc_reg();
    let z2 = b.alloc_reg();
    b.emit(Op::LoadConst { dst: z2, idx: zero });
    b.emit(Op::Gt { dst: cond, lhs: 0, rhs: z2 });
    b.emit(Op::JumpIfTrue { cond, target: loop_pc });
    b.emit(Op::Return { src: sum });
    let proto = Arc::new(b.finish());

    let mut cache = SparkplugCache::new();
    let compiled = cache.compile(&proto).expect("sparkplug compile");
    let compile_us = compiled.compile_nanos as f64 / 1000.0;
    println!("SPARKPLUG_COMPILE_US={compile_us:.2}");
    let mut heap = PolyHeap::new();
    let res = cache
        .execute_polyglot(&mut heap, Arc::clone(&proto), &[PolyValue::Int(100)], None)
        .unwrap();
    assert!(res.strict_eq(&PolyValue::Int(100)));
}

#[test]
fn round2_contiguous_nursery_evacuation_and_p99_gc_stats() {
    use lisp_vm::poly::gc::scavenger::{CELL_HEADER_SIZE, NurseryArena};
    let mut arena = NurseryArena::new(4096);
    let off0 = arena.bump_alloc(36, 0, 0, b"alpha").unwrap();
    assert_eq!(off0, 0);
    let off1 = arena.bump_alloc(36, 0, 0, b"beta-payload").unwrap();
    assert!(off1 >= CELL_HEADER_SIZE + 8);
    assert!(off1 % 8 == 0);

    let mut free_ptr = 0usize;
    let new0 = arena.evacuate_cell(off0, &mut free_ptr).unwrap();
    assert_eq!(new0, 0);
    assert_eq!(arena.forwarding_target(off0), Some(new0));
    assert_eq!(arena.evacuate_cell(off0, &mut free_ptr), Some(new0));
    arena.flip(free_ptr);

    let mut gc = PolyGcState::new();
    gc.nursery_limit = 256;
    let scope = gc.handles.enter_scope();
    let root = gc.alloc(36, Vec::new(), b"persistent".to_vec());
    let rh = gc.handles.create_local(root);
    for i in 0..4000u32 {
        let _ = gc.alloc(36, Vec::new(), i.to_le_bytes().to_vec());
    }
    gc.full_major_gc();
    let survived = gc.handles.read_local(rh).unwrap();
    assert!(gc.objects.contains_key(&survived.0));
    let minor_p99 = gc.stats.p99_minor_us();
    let major_p99 = gc.stats.p99_major_slice_us();
    println!("GC_MINOR_P99_US={minor_p99} GC_MAJOR_SLICE_P99_US={major_p99} MINOR_CYCLES={}", gc.stats.minor_collections);
    assert!(gc.stats.minor_collections >= 8);
    assert!(minor_p99 < 50_000);
    let _ = scope;
    gc.handles.exit_scope();
}

#[test]
fn round2_million_slot_pvec_and_4core_nogil_zero_copy() {
    use lisp_vm::poly::collections::PersistentVec;
    let big = PersistentVec::from_iter_items(0..1_000_000i64);
    assert_eq!(big.len(), 1_000_000);
    assert_eq!(big.get(0), Some(&0));
    assert_eq!(big.get(999_999), Some(&999_999));

    let shared = Arc::new(SharedImmutableSpace::new());
    shared.publish_i64_vec("big", big);
    let mut handles = Vec::new();
    for _ in 0..4 {
        let s = Arc::clone(&shared);
        handles.push(std::thread::spawn(move || {
            let v = s.get_i64_vec("big").unwrap();
            let mut sum = 0i64;
            for i in (0..v.len()).step_by(100) {
                sum += *v.get(i).unwrap();
            }
            sum
        }));
    }
    let expected = handles.pop().unwrap().join().unwrap();
    for h in handles {
        assert_eq!(h.join().unwrap(), expected);
    }
    assert_eq!(shared.copy_bytes(), 0);
    assert!(shared.zero_copy_hits() >= 4);
    println!("NOGIL_4CORE_ZERO_COPY_BYTES={} HITS={}", shared.copy_bytes(), shared.zero_copy_hits());
}

#[test]
fn round2_maglev_5pass_and_deopt_circuit_breaker() {
    use lisp_vm::poly::maglev::deopt::{DEOPT_STORM_THRESHOLD, DeoptCircuitBreaker};
    use lisp_vm::poly::maglev::ir::{MaglevGraph, MaglevOp};
    use lisp_vm::poly::maglev::optimize::optimize_graph;
    use lisp_vm::poly::watchpoint::WatchpointId;

    let mut g = MaglevGraph::new(42, 1);
    let wp = WatchpointId(3);
    g.push_node(0, 0, MaglevOp::GuardWatchpoint(wp));
    let obj = g.push_node(0, 1, MaglevOp::AllocObject { shape_id: ShapeId::EMPTY });
    let c40 = g.push_node(0, 2, MaglevOp::ConstInt(40));
    let c2 = g.push_node(0, 3, MaglevOp::ConstInt(2));
    let sum = g.push_node(0, 4, MaglevOp::AddInt(c40, c2));
    g.push_node(0, 5, MaglevOp::StoreField { obj, slot: 0, val: sum });
    let loaded = g.push_node(0, 6, MaglevOp::LoadField { obj, slot: 0 });
    g.push_node(0, 7, MaglevOp::Return(loaded));

    let stats = optimize_graph(&mut g);
    assert!(stats.folded_constants >= 1);
    assert!(stats.elided_watchpoint_guards >= 1);
    assert!(stats.scalar_replaced_allocs >= 1);
    assert!(g.watchpoints.contains(&wp));

    let mut cb = DeoptCircuitBreaker::new();
    for i in 1..DEOPT_STORM_THRESHOLD {
        assert!(!cb.record_deopt(42), "trip too early at {i}");
    }
    assert!(cb.record_deopt(42));
    assert!(cb.is_pinned_sparkplug(42));
}

#[test]
fn round3_polyheap_auto_moving_gc_and_card_table_barrier() {
    let mut heap = PolyHeap::new();
    let root_id = heap.alloc_object(None);
    let child_id = heap.alloc_object(None);
    let _ = heap.set_prop(&PolyValue::Object(root_id), "child", PolyValue::Object(child_id));

    // Allocate 300 unreachable temporary objects.
    for _ in 0..300 {
        let _ = heap.alloc_object(None);
    }
    assert!(heap.objects.len() >= 302);

    // Run exact moving GC keeping only `root_id` rooted.
    let root_val = PolyValue::Object(root_id);
    let reclaimed = heap.run_minor_gc(&[], &[&root_val]);
    assert_eq!(reclaimed, 300);
    assert!(heap.objects.contains_key(&root_id));
    assert!(heap.objects.contains_key(&child_id));
    assert!(heap.gc.stats.minor_collections >= 1);

    // Promote `root_id` to OldSpace and attach a brand-new young object to verify CardTable barrier.
    let _ = heap.run_minor_gc(&[], &[&root_val]);
    let young_id = heap.alloc_object(None);
    let _ = heap.set_prop(&PolyValue::Object(root_id), "young", PolyValue::Object(young_id));
    let _ = heap.run_minor_gc(&[], &[&root_val]);
    assert!(heap.objects.contains_key(&young_id));

    // Verify SharedImmutableSpace zero-copy freezing path.
    let pv = PersistentVec::from_iter_items(vec![PolyValue::Int(1), PolyValue::Int(2), PolyValue::Int(3)]);
    assert!(heap.freeze_into_shared("frozen_vec", &PolyValue::PVec(pv)));
    assert!(heap.shared_space.get_i64_vec("frozen_vec").is_some());
}

#[test]
fn round3_sparkplug_polyglot_native_code_ptr_and_loop_osr() {
    use lisp_vm::poly::sparkplug::SparkplugMode;

    // Build a mixed-type loop function (uses Op::NewObject + Op::SetProp + Op::LoopHeader).
    let mut b = BytecodeBuilder::new(9301, "sparkplug_mixed_osr", FrontendLang::JavaScript, 3);
    b.reserve_reg(3);
    let obj = 1;
    let sum = 2;
    b.emit(Op::NewObject { dst: obj });
    let zero_c = b.add_const(Constant::Int(0));
    let one_c = b.add_const(Constant::Int(1));
    let key_c = b.add_const(Constant::Str("sum".to_string()));
    b.emit(Op::LoadConst { dst: sum, idx: zero_c });
    let loop_pc = b.emit(Op::LoopHeader { backedge_ic: 0 });
    let one = b.alloc_reg();
    b.emit(Op::LoadConst { dst: one, idx: one_c });
    b.emit(Op::Add { dst: sum, lhs: sum, rhs: one, ic: 0 });
    b.emit(Op::SetProp { obj, name_idx: key_c, val: sum, ic: 1 });
    b.emit(Op::Sub { dst: 0, lhs: 0, rhs: one, ic: 2 });
    let cond = b.alloc_reg();
    let z2 = b.alloc_reg();
    b.emit(Op::LoadConst { dst: z2, idx: zero_c });
    b.emit(Op::Gt { dst: cond, lhs: 0, rhs: z2 });
    b.emit(Op::JumpIfTrue { cond, target: loop_pc });
    let out = b.alloc_reg();
    b.emit(Op::GetProp { dst: out, obj, name_idx: key_c, ic: 3 });
    b.emit(Op::Return { src: out });
    let proto = Arc::new(b.finish());

    let mut cache = SparkplugCache::new();
    let compiled = cache.compile(&proto).expect("compile mixed polyglot sparkplug");
    assert_eq!(compiled.mode, SparkplugMode::PolyglotAssisted);
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    assert_ne!(compiled.code_ptr, 0, "native polyglot sparkplug code_ptr must be non-zero");

    let mut heap = PolyHeap::new();
    let res = cache
        .execute_polyglot(&mut heap, Arc::clone(&proto), &[PolyValue::Int(25)], None)
        .expect("execute native polyglot sparkplug");
    assert!(res.strict_eq(&PolyValue::Int(25)));
    assert_eq!(cache.polyglot_native_runs, 1);

    // True Loop OSR entry directly at `loop_pc` with pre-populated frame registers `(n=5, obj, sum=10)`.
    let osr_obj = heap.alloc_object(None);
    let osr_res = cache
        .execute_polyglot(
            &mut heap,
            Arc::clone(&proto),
            &[PolyValue::Int(5), PolyValue::Object(osr_obj), PolyValue::Int(10)],
            Some(loop_pc),
        )
        .expect("execute sparkplug loop OSR");
    assert!(osr_res.strict_eq(&PolyValue::Int(15)));
    assert_eq!(cache.osr_entries_taken, 1);
}

#[test]
fn round3_maglev_cranelift_cfg_loop_epoch_and_overflow_deopt() {
    use lisp_vm::poly::maglev::ir::build_maglev_graph;
    use lisp_vm::poly::maglev::lower_cranelift::{MaglevCache, MaglevRunOutcome};
    use lisp_vm::poly::watchpoint::notify_symbol_fn_ptr;

    // 1. Multi-block CFG loop: sum(1..=n) lowered via Cranelift SSA Variables.
    let mut b = BytecodeBuilder::new(9401, "cfg_sum", FrontendLang::JavaScript, 1);
    let acc = b.alloc_reg();
    let zero_c = b.add_const(Constant::Int(0));
    let one_c = b.add_const(Constant::Int(1));
    b.emit(Op::LoadConst { dst: acc, idx: zero_c });
    let loop_pc = b.emit(Op::LoopHeader { backedge_ic: 0 });
    let z = b.alloc_reg();
    b.emit(Op::LoadConst { dst: z, idx: zero_c });
    let cond = b.alloc_reg();
    b.emit(Op::Gt { dst: cond, lhs: 0, rhs: z });
    let exit_j = b.emit(Op::JumpIfFalse { cond, target: 0 });
    b.emit(Op::Add { dst: acc, lhs: acc, rhs: 0, ic: 0 });
    let one = b.alloc_reg();
    b.emit(Op::LoadConst { dst: one, idx: one_c });
    b.emit(Op::Sub { dst: 0, lhs: 0, rhs: one, ic: 1 });
    b.emit(Op::Jump { target: loop_pc });
    let end_pc = b.emit(Op::Return { src: acc });
    b.patch_jump(exit_j, end_pc);
    let loop_proto = b.finish();

    let mut cache = MaglevCache::new();
    let g_loop = build_maglev_graph(&loop_proto, None, &[]);
    let compiled_loop = cache.compile(&g_loop).expect("compile CFG loop");
    #[cfg(feature = "cranelift_jit")]
    assert_eq!(compiled_loop.backend, "cranelift");
    assert!(matches!(
        cache.execute_int_with_deopt(&compiled_loop, &[PolyValue::Int(10)]),
        MaglevRunOutcome::Value(v) if v.strict_eq(&PolyValue::Int(55))
    ));

    // 2. Inline atomic Watchpoint epoch guard triggers real native Deopt.
    let mut b2 = BytecodeBuilder::new(9402, "wp_guarded", FrontendLang::JavaScript, 1);
    let dst = b2.alloc_reg();
    b2.emit(Op::Add { dst, lhs: 0, rhs: 0, ic: 0 });
    b2.emit(Op::Return { src: dst });
    let wp_proto = b2.finish();
    let wp_id = lisp_vm::poly::watchpoint::WatchpointId(77);
    let g_wp = build_maglev_graph(&wp_proto, None, &[wp_id]);
    let compiled_wp = cache.compile(&g_wp).expect("compile wp guarded");
    assert!(matches!(
        cache.execute_int_with_deopt(&compiled_wp, &[PolyValue::Int(21)]),
        MaglevRunOutcome::Value(v) if v.strict_eq(&PolyValue::Int(42))
    ));
    // Bump the exact atomic slot mapped to wp_id (77) -> native code MUST deopt!
    lisp_vm::poly::watchpoint::bump_epoch_slot(wp_id);
    match cache.execute_int_with_deopt(&compiled_wp, &[PolyValue::Int(21)]) {
        MaglevRunOutcome::Deopt { .. } => {}
        other => panic!("expected native Watchpoint epoch Deopt, got {other:?}"),
    }

    // 3. Hardware i64 overflow triggers real native Deopt with exact originating bc_pc.
    let _ = notify_symbol_fn_ptr;
    let mut b3 = BytecodeBuilder::new(9403, "ovf_guarded", FrontendLang::JavaScript, 1);
    let ovf_dst = b3.alloc_reg();
    b3.emit(Op::Add { dst: ovf_dst, lhs: 0, rhs: 0, ic: 0 });
    b3.emit(Op::Return { src: ovf_dst });
    let ovf_proto = b3.finish();
    let g_ovf = build_maglev_graph(&ovf_proto, None, &[]);
    let compiled_ovf = cache.compile(&g_ovf).expect("compile overflow guarded");
    match cache.execute_int_with_deopt(&compiled_ovf, &[PolyValue::Int(i64::MAX)]) {
        #[cfg(feature = "cranelift_jit")]
        MaglevRunOutcome::Deopt { bc_pc } => assert_eq!(bc_pc, 0),
        #[cfg(not(feature = "cranelift_jit"))]
        MaglevRunOutcome::Unsupported => {}
        other => panic!("expected hardware overflow Deopt, got {other:?}"),
    }
}

#[test]
fn aarch64_sparkplug_abi_and_native_osr_polyglot() {
    use lisp_vm::poly::sparkplug::aarch64::{emit_aarch64, emit_aarch64_polyglot};

    let mut b = BytecodeBuilder::new(9501, "aarch64_abi_check", FrontendLang::JavaScript, 2);
    b.reserve_reg(2);
    let r_sum = 1;
    let c0 = b.add_const(Constant::Int(0));
    let c1 = b.add_const(Constant::Int(1));
    let loop_pc = b.emit(Op::LoopHeader { backedge_ic: 0 });
    let r_one = b.alloc_reg();
    b.emit(Op::LoadConst { dst: r_one, idx: c1 });
    b.emit(Op::Add {
        dst: r_sum,
        lhs: r_sum,
        rhs: r_one,
        ic: 0,
    });
    b.emit(Op::Sub {
        dst: 0,
        lhs: 0,
        rhs: r_one,
        ic: 1,
    });
    let r_cond = b.alloc_reg();
    let r_z = b.alloc_reg();
    b.emit(Op::LoadConst { dst: r_z, idx: c0 });
    b.emit(Op::Gt {
        dst: r_cond,
        lhs: 0,
        rhs: r_z,
    });
    b.emit(Op::JumpIfTrue {
        cond: r_cond,
        target: loop_pc,
    });
    b.emit(Op::Return { src: r_sum });
    let proto = Arc::new(b.finish());

    // Verify AAPCS64 callee-saved x19/x20 save/restore in pure-i64 emitter.
    let raw_arm = emit_aarch64(&proto);
    assert!(raw_arm.words.contains(&0xA9BF_53F3), "missing stp x19, x20, [sp, #-16]!");
    assert!(raw_arm.words.contains(&0xA8C1_53F3), "missing ldp x19, x20, [sp], #16");

    // Verify OSR dispatch table (ldr w9, [x19, #0]) and 32-bit zero-extended helper return check (mov w9, w0).
    let poly_arm = emit_aarch64_polyglot(&proto);
    assert!(poly_arm.words.contains(&0xB940_0269), "missing ldr w9, [x19, #0] OSR dispatch");
    assert!(poly_arm.words.contains(&0x2A00_03E9), "missing mov w9, w0 zero-extension");
    assert!(!poly_arm.words.contains(&0xAA00_03E9), "unexpected 64-bit mov x9, x0 for i32 return");

    // Exercise native execution (runs on x86_64 locally AND natively on aarch64 Linux CI).
    let mut cache = SparkplugCache::new();
    let mut heap = PolyHeap::new();
    let res = cache
        .execute_polyglot(
            &mut heap,
            Arc::clone(&proto),
            &[PolyValue::Int(25), PolyValue::Int(0)],
            Some(loop_pc),
        )
        .expect("sparkplug polyglot OSR run");
    assert!(res.strict_eq(&PolyValue::Int(25)), "got {res:?}");
    assert!(cache.osr_entries_taken >= 1);

    // Also exercise exception handling via Throw inside native Sparkplug polyglot path.
    let mut tb = BytecodeBuilder::new(9502, "sparkplug_throw_catch", FrontendLang::JavaScript, 0);
    let err_reg = tb.alloc_reg();
    let push_pc = tb.emit(Op::PushHandler {
        catch_pc: 0,
        err_reg,
    });
    let r_err = tb.alloc_reg();
    let c42 = tb.add_const(Constant::Int(42));
    tb.emit(Op::LoadConst { dst: r_err, idx: c42 });
    tb.emit(Op::Throw { src: r_err });
    tb.emit(Op::PopHandler);
    let catch_pc = tb.current_pc();
    tb.patch_jump(push_pc, catch_pc);
    tb.emit(Op::Return { src: err_reg });
    let throw_proto = Arc::new(tb.finish());
    let caught = cache
        .execute_polyglot(&mut heap, throw_proto, &[], None)
        .expect("sparkplug try/catch run");
    assert!(caught.strict_eq(&PolyValue::Int(42)));
    assert!(cache.polyglot_native_runs >= 1);
}

#[test]
fn elc_strict_transpile_matches_ported_bytecode_opcodes() {
    use lisp_vm::poly::elc_transpile::{elc_op, transpile_elc_strict};
    use lisp_vm::poly::engine_switch::{EngineMode, EngineStats, dispatch_proto};
    use lisp_vm::poly::maglev::lower_cranelift::MaglevCache;

    // Exact GNU/FEmacs bytecode for `(byte-compile (lambda (a b) (+ (* a 3) (- b 1))))`:
    // stack-ref1, const0(3), Bmult(0o137), stack-ref1, Bsub1(0o123), Bplus(0o134), Breturn(0o207).
    let code = [1u8, 192, 95, 1, 83, 92, 135];
    let consts = [Constant::Int(3)];
    let proto = Arc::new(
        transpile_elc_strict(9601, "elc_arith_exact", 2, &code, &consts)
            .expect("exact bytecode must transpile strictly"),
    );

    let mut heap = PolyHeap::new();
    let mut sparkplug = SparkplugCache::new();
    let mut maglev = MaglevCache::new();
    let mut stats = EngineStats::default();

    let single = dispatch_proto(
        EngineMode::PolyFull,
        &mut heap,
        &mut sparkplug,
        &mut maglev,
        &mut stats,
        Arc::clone(&proto),
        &[PolyValue::Int(10), PolyValue::Int(7)],
        &[],
    )
    .expect("eval f(10, 7)");
    assert!(single.strict_eq(&PolyValue::Int(36)), "expected 36, got {single:?}");

    // Exercise Tier 0 -> Tier 1 Sparkplug -> Tier 2 Maglev across 60 invocations.
    let mut sum50 = 0i64;
    for i in 0..60i64 {
        let out = dispatch_proto(
            EngineMode::PolyFull,
            &mut heap,
            &mut sparkplug,
            &mut maglev,
            &mut stats,
            Arc::clone(&proto),
            &[PolyValue::Int(i), PolyValue::Int(7)],
            &[],
        )
        .expect("eval f(i, 7)");
        let val = match out {
            PolyValue::Int(n) => n,
            other => panic!("expected Int, got {other:?}"),
        };
        assert_eq!(val, i * 3 + 6);
        if i < 50 {
            sum50 += val;
        }
    }
    assert_eq!(sum50, 3975);
    assert!(stats.tier0_runs >= 1);
    assert!(stats.sparkplug_runs + stats.maglev_runs >= 1);

    // Verify `Bstack_set` (0o262): offset=1 overwrites the slot immediately below TOS.
    // For `(lambda (a b) ...)` initial stack is [a, b]. Push const0(99) -> [a, b, 99].
    // `stack-set 1` pops 99 and stores into stack[len - 1] = b slot -> [a, 99].
    // `return` pops and returns 99.
    let stack_set_code = [elc_op::CONSTANT, elc_op::STACK_SET, 1, elc_op::RETURN];
    let stack_set_proto = Arc::new(
        transpile_elc_strict(9602, "elc_stack_set_exact", 2, &stack_set_code, &[Constant::Int(99)])
            .expect("stack-set bytecode must transpile strictly"),
    );
    let ss_out = execute_proto(&mut heap, stack_set_proto, &[PolyValue::Int(10), PolyValue::Int(20)])
        .expect("exec stack-set");
    assert!(ss_out.strict_eq(&PolyValue::Int(99)), "expected 99, got {ss_out:?}");

    // Strict mode must reject branch/comparison opcodes (e.g. `GOTO`, `LSS`).
    assert!(transpile_elc_strict(9603, "reject_cmp", 2, &[elc_op::LSS, elc_op::RETURN], &[]).is_none());
    assert!(transpile_elc_strict(9604, "reject_goto", 0, &[elc_op::GOTO, 0, 0], &[]).is_none());
}
