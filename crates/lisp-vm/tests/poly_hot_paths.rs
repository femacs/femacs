#![forbid(unsafe_code)]
#![cfg(feature = "poly_js")]
//! Repeated evaluation and native dispatch with the same inputs across builds.

use lisp_vm::poly::elc_transpile::transpile_elc_strict;
use lisp_vm::poly::engine_switch::dispatch_proto;
use lisp_vm::poly::{
    Constant, EngineMode, EngineStats, PolyHeap, PolyValue, eval_js_active, eval_ts_active,
    with_poly_state,
};
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

#[test]
fn repeated_script_and_elc_dispatch() {
    with_poly_state(|s| s.engine_mode = EngineMode::PolyFull);
    let mut heap = PolyHeap::new();
    let mut baseline = Default::default();
    let mut optimizing = Default::default();
    let mut stats = EngineStats::default();
    let proto = Arc::new(
        transpile_elc_strict(
            1,
            "arithmetic",
            2,
            &[1, 192, 95, 1, 83, 92, 135],
            &[Constant::Int(3)],
        )
        .expect("integer body"),
    );
    for mode in [EngineMode::PolySparkplug, EngineMode::PolyFull] {
        let mut invoke = |i| {
            dispatch_proto(
                mode,
                &mut heap,
                &mut baseline,
                &mut optimizing,
                &mut stats,
                Arc::clone(&proto),
                &[PolyValue::Int(i), PolyValue::Int(7)],
                &[],
            )
            .expect("dispatch")
        };
        for i in 0..128 {
            assert!(invoke(i).strict_eq(&PolyValue::Int(i * 3 + 6)));
        }
        let start = Instant::now();
        for i in 0..100_000 {
            assert!(invoke(black_box(i)).strict_eq(&PolyValue::Int(i * 3 + 6)));
        }
        println!("{mode:?} 100k calls: {} us", start.elapsed().as_micros());
    }
    let start = Instant::now();
    for n in 0..500 {
        let value = eval_js_active("cold", &format!("let tmp = {n}; tmp + 1;")).expect("fresh");
        assert!(value.strict_eq(&PolyValue::Int(n + 1)));
    }
    println!("cold 500 evals: {} us", start.elapsed().as_micros());
    eval_js_active("init", "let data = {answer: 42};").expect("init");
    let run_script: fn(&str, &str) -> Result<PolyValue, String> = eval_js_active;
    for (tag, eval, src) in [
        ("js", run_script, "let a = 20; let b = 22; a + b;"),
        ("ts", eval_ts_active, "const x: number = 20; x + 22;"),
        ("int", eval_js_active, "6 * 7;"),
        ("property", eval_js_active, "data.answer;"),
    ] {
        let start = Instant::now();
        for _ in 0..2000 {
            let v: PolyValue = eval(tag, black_box(src)).expect("eval");
            assert!(v.strict_eq(&PolyValue::Int(42)));
        }
        println!("{tag} 2k evals: {} us", start.elapsed().as_micros());
    }
}

#[test]
fn scripts_keep_dynamic_values_and_separate_languages() {
    with_poly_state(|s| s.engine_mode = EngineMode::PolyFull);
    eval_js_active("globals", "let counter = 0;").expect("init");
    for n in 1..=100 {
        let next = eval_js_active("counter", "counter = counter + 1; counter;").expect("update");
        assert!(next.strict_eq(&PolyValue::Int(n)));
        assert!(matches!(
            eval_js_active("compare", "1 < 2;"),
            Ok(PolyValue::Bool(true))
        ));
        let ts = eval_ts_active("typed", "const a: number = 42; a;").expect("type erasure");
        assert!(ts.strict_eq(&PolyValue::Int(42)));
        assert!(eval_js_active("typed", "const a: number = 42; a;").is_err());
    }
    for n in 0..40 {
        let result = eval_js_active("vary", &format!("{n} + 1;")).expect("fresh source");
        assert!(result.strict_eq(&PolyValue::Int(n + 1)));
    }
    with_poly_state(|s| assert!(s.heap.feedback.len() <= 16));
    assert!(
        eval_js_active("counter", "counter = counter + 1; counter;")
            .expect("reload")
            .strict_eq(&PolyValue::Int(101))
    );
}

#[test]
fn hot_eval_tiers_up_without_recompiling_each_call() {
    with_poly_state(|s| s.engine_mode = EngineMode::PolyFull);
    for _ in 0..128 {
        let r = eval_js_active("stable", "20 + 22;").expect("script");
        assert!(r.strict_eq(&PolyValue::Int(42)));
    }
    with_poly_state(|s| {
        assert_eq!(s.sparkplug.total_compiles, 1);
        assert_eq!(s.maglev.total_compiles, 1);
        assert!(s.stats.maglev_runs > 0);
    });
}

#[test]
fn warm_calls_with_large_frames_still_see_every_argument() {
    use lisp_vm::poly::{BytecodeBuilder, FrontendLang, Op};
    let mut b = BytecodeBuilder::new(704, "wide", FrontendLang::Elisp, 6);
    let mut src = 5;
    for _ in 0..20 {
        let dst = b.alloc_reg();
        b.emit(Op::Move { dst, src });
        src = dst;
    }
    b.emit(Op::Return { src });
    let proto = Arc::new(b.finish());
    let mut heap = PolyHeap::new();
    let mut baseline = Default::default();
    let mut optimizing = Default::default();
    let mut stats = EngineStats::default();
    for n in 0..100 {
        let mut args = vec![PolyValue::Int(0); 6];
        args[5] = PolyValue::Int(n);
        let result = dispatch_proto(
            EngineMode::PolyFull,
            &mut heap,
            &mut baseline,
            &mut optimizing,
            &mut stats,
            Arc::clone(&proto),
            &args,
            &[],
        )
        .expect("wide frame");
        assert!(result.strict_eq(&PolyValue::Int(n)));
    }
}

#[test]
fn repeated_property_reads_follow_shape_and_value_changes() {
    eval_js_active("init", "let p = {x: 1};").expect("initialize");
    for _ in 0..4 {
        assert!(
            eval_js_active("read", "p.x;")
                .expect("read")
                .strict_eq(&PolyValue::Int(1))
        );
    }
    with_poly_state(|s| {
        assert!(
            s.heap
                .feedback
                .values()
                .any(|v| v.slots.iter().any(|slot| slot.hits > 0))
        );
    });
    for (script, expected) in [
        ("p.x = 2;", 2),
        ("p = {y: 9, x: 3};", 3),
        ("p = {get x() { return 4; }};", 4),
    ] {
        eval_js_active("change", script).expect("change object");
        let value = eval_js_active("read", "p.x;").expect("read again");
        assert!(value.strict_eq(&PolyValue::Int(expected)), "got {value:?}");
    }
}

#[test]
fn computed_accessors_share_the_receiver_and_preserve_side_effects() {
    eval_js_active("setup", r#"
        let reads = 0;
        let writes = 0;
        let key = "x";
        let obj = {
            value: 4,
            get x() { reads += 1; return this.value; },
            set x(v) { writes += 1; this.value = v; }
        };
    "#).expect("getter and setter");
    for src in ["obj.x;", "obj['x'];", "obj[key];", "obj?.['x'];"] {
        let value = eval_js_active("read", src).expect("read getter");
        assert!(value.strict_eq(&PolyValue::Int(4)), "{src}: {value:?}");
    }
    eval_js_active("write", "obj[key] = 17; obj['x'] = 19;").expect("write setter");
    for (src, expected) in [("reads;", 4), ("writes;", 2), ("obj.value;", 19)] {
        let value = eval_js_active("check", src).expect("accessor results");
        assert!(value.strict_eq(&PolyValue::Int(expected)), "{src}: {value:?}");
    }
    let value = eval_ts_active("typed", "const name: string = 'x'; obj[name];").expect("TS key");
    assert!(value.strict_eq(&PolyValue::Int(19)));
}

#[test]
fn keyed_caches_validate_the_name_and_respect_property_changes() {
    eval_js_active("setup", "let p = {x: 1, y: 2}; let k = 'x'; let v = 0;").expect("setup");
    for (key, value) in [("x", 3), ("x", 5), ("y", 7), ("y", 11), ("x", 13)] {
        eval_js_active("change", &format!("k = '{key}'; v = {value};")).expect("key");
        eval_js_active("store", "p[k] = v;").expect("store");
        let got = eval_js_active("read", "p[k];").expect("read");
        assert!(got.strict_eq(&PolyValue::Int(value)));
    }
    let values = eval_js_active("values", "p.x * 100 + p.y;").expect("both fields");
    assert!(values.strict_eq(&PolyValue::Int(1311)));
    eval_js_active("lock", "Object.defineProperty(p, 'x', {writable: false}); v = 77;")
        .expect("disable writes");
    eval_js_active("store", "p[k] = v;").expect("guarded write");
    let got = eval_js_active("read", "p[k];").expect("read protected value");
    assert!(got.strict_eq(&PolyValue::Int(13)));
    eval_js_active("replace", "p = {get x() { return 33; }};").expect("change receiver");
    let got = eval_js_active("read", "p[k];").expect("new getter");
    assert!(got.strict_eq(&PolyValue::Int(33)));
    let got = eval_js_active("array", "let a = [1,2]; a[1] = 9; a[1];").expect("array");
    assert!(got.strict_eq(&PolyValue::Int(9)));
}

#[test]
fn keyed_store_hits_stop_at_dictionary_and_proxy_boundaries() {
    eval_js_active("setup", "let p = {x: 0}; let k = 'x'; let v = 1;").expect("setup");
    for _ in 0..3 {
        eval_js_active("store", "p[k] = v;").expect("warm store");
    }
    with_poly_state(|s| {
        assert!(s.heap.feedback.values().any(|feedback| {
            feedback.slots.iter().any(|slot| slot.hits >= 2)
        }));
    });
    eval_js_active("delete", "delete p.x; v = 22;").expect("dictionary transition");
    eval_js_active("store", "p[k] = v;").expect("recreate");
    let got = eval_js_active("read", "p[k];").expect("dictionary read");
    assert!(got.strict_eq(&PolyValue::Int(22)));
    eval_js_active("proxy", r#"
        let seen = 0;
        p = new Proxy(p, {
            get: function(t, name) { return t[name] + 1; },
            set: function(t, name, value) { seen += 1; t[name] = value; return true; }
        });
        v = 40;
    "#).expect("proxy");
    eval_js_active("store", "p[k] = v;").expect("trapped store");
    let got = eval_js_active("read", "p[k];").expect("trapped load");
    assert!(got.strict_eq(&PolyValue::Int(41)));
    let seen = eval_js_active("count", "seen;").expect("trap count");
    assert!(seen.strict_eq(&PolyValue::Int(1)));
}
