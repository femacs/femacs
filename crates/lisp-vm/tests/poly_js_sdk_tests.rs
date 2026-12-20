#![forbid(unsafe_code)]
//! Tests for JS/TS parser & type erasure, ES2023+ built-ins, EventLoop/Promise/AsyncScope,
//! and FEmacs SDK `.d.ts` byte-for-byte parity.

use std::sync::Arc;

use lisp_vm::poly::dts_gen::generate_femacs_dts;
use lisp_vm::poly::event_loop::{EventLoopState, PromiseState};
use lisp_vm::poly::femacs_sdk::{SDK_METHODS, sdk_namespaces};
use lisp_vm::poly::imm::ImmKind;
use lisp_vm::poly::interp::{PolyHeap, PolyValue, execute_proto};
use lisp_vm::poly::js_builtins::{JsRegExp, call_builtin, construct_builtin, typed_array_get, typed_array_set};
use lisp_vm::poly::js_compile::{compile_js_source, compile_ts_source};
use lisp_vm::poly::string::PolyString;

#[test]
fn js_and_ts_compile_and_execute() {
    let mut heap = PolyHeap::new();
    let js = r#"
        function add(a, b) {
            return a + b;
        }
        let x = add(19, 23);
        let obj = { score: x };
        obj.score;
    "#;
    let proto = compile_js_source(1, "test.js", js).expect("parse+compile js");
    let res = execute_proto(&mut heap, Arc::new(proto), &[]).expect("exec js");
    assert!(res.strict_eq(&PolyValue::Int(42)));

    let ts = r#"
        interface User { id: number; name: string; }
        type Score = number;
        enum Level { Base = 10, Top }
        const bonus: Score = (Level.Top as number) + 31;
        function compute<T>(n: T): number {
            return n + bonus;
        }
        compute(1);
    "#;
    let ts_proto = compile_ts_source(2, "test.ts", ts).expect("parse+compile ts");
    let ts_res = execute_proto(&mut heap, Arc::new(ts_proto), &[]).expect("exec ts");
    assert!(ts_res.strict_eq(&PolyValue::Int(43)));
}

#[test]
fn js_optional_chaining_nullish_and_try_catch() {
    let mut heap = PolyHeap::new();
    let src = r#"
        let missing = null;
        let fallback = missing?.name ?? 77;
        let caught = 0;
        try {
            throw 9;
        } catch (err) {
            caught = err;
        }
        fallback + caught;
    "#;
    let proto = compile_js_source(3, "features.js", src).expect("compile");
    let res = execute_proto(&mut heap, Arc::new(proto), &[]).expect("exec");
    assert!(res.strict_eq(&PolyValue::Int(86)));
}

#[test]
fn js_builtins_regexp_and_typed_arrays() {
    let mut heap = PolyHeap::new();
    let abs = call_builtin(&mut heap, "Math.abs", &[PolyValue::Int(-7)]).unwrap();
    assert_eq!(abs.to_f64(), 7.0);

    let re = JsRegExp::compile("^[a-z]+-[0-9]+$", "i").unwrap();
    assert!(re.test("FEmacs-42"));
    assert!(!re.test("invalid!"));

    let buf = construct_builtin(&mut heap, "ArrayBuffer", &[PolyValue::Int(16)]).unwrap();
    let ta = construct_builtin(&mut heap, "Int32Array", &[buf]).unwrap();
    if let PolyValue::TypedArray(tid) = ta {
        typed_array_set(&mut heap, tid, 2, PolyValue::Int(123456));
        let v = typed_array_get(&heap, tid, 2).unwrap();
        assert!(v.strict_eq(&PolyValue::Int(123456)));
    } else {
        panic!("expected TypedArray");
    }

    let arr = PolyValue::Array(heap.alloc_array(vec![PolyValue::Int(1), PolyValue::Int(2)]));
    let json = call_builtin(&mut heap, "JSON.stringify", &[arr]).unwrap();
    assert_eq!(json.to_display_string(), "[1,2]");

    let undef = PolyValue::Imm(ImmKind::JsUndefined, 0);
    assert_eq!(undef.js_typeof(), "undefined");
}

#[test]
fn event_loop_promises_and_async_scope_cancellation() {
    let mut loop_state = EventLoopState::new();
    let p1 = loop_state.create_promise();
    let p2 = loop_state.then(p1, Some("ok".to_string()), None);
    assert!(loop_state.resolve_promise(p1, PolyValue::Int(99)));
    let drained = loop_state.drain_microtasks();
    assert_eq!(drained, 1);
    match loop_state.promise_state(p2) {
        Some(PromiseState::Fulfilled(v)) => assert!(v.strict_eq(&PolyValue::Int(99))),
        other => panic!("expected fulfilled child promise, got {other:?}"),
    }

    let root_scope = loop_state.open_scope("root", None);
    let child_scope = loop_state.open_scope("child", Some(root_scope));
    let pending = loop_state.create_promise();
    loop_state
        .scopes
        .get_mut(&child_scope)
        .unwrap()
        .pending_promises
        .push(pending);
    let cancelled = loop_state.cancel_scope(root_scope, PolyValue::Str(PolyString::flat("cancelled")));
    assert_eq!(cancelled, 2);
    assert!(matches!(
        loop_state.promise_state(pending),
        Some(PromiseState::Rejected(_))
    ));

    loop_state.queue_microtask("mt", PolyValue::Str(PolyString::flat("hi")));
    let _tid = loop_state.set_timeout(10, "t1");
    let (mt, tm) = loop_state.run_until_idle();
    assert_eq!((mt, tm), (1, 1));
}

#[test]
fn femacs_sdk_dts_matches_checked_in_file() {
    assert!(!SDK_METHODS.is_empty());
    assert_eq!(
        sdk_namespaces(),
        vec![
            "femacs",
            "femacs.buffer",
            "femacs.command",
            "femacs.hooks",
            "femacs.markers",
            "femacs.overlays",
            "femacs.events",
        ]
    );
    let generated = generate_femacs_dts();
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let path = std::path::Path::new(manifest_dir).join("../../docs/sdk/femacs.d.ts");
    let on_disk = std::fs::read_to_string(&path).expect("read docs/sdk/femacs.d.ts");
    assert_eq!(generated, on_disk);
}

#[cfg(feature = "poly_js")]
#[test]
fn round2_json_parse_rfc8259_and_full_regexp() {
    use lisp_vm::poly::js_builtins::{JsRegExp, json_parse, json_stringify};
    let mut heap = PolyHeap::new();
    let parsed = json_parse(&mut heap, r#"{"a":1,"b":[true,null,"hi\n\"x\""],"c":{"u":"\u0041"}}"#).unwrap();
    let ser = json_stringify(&heap, &parsed);
    assert!(ser.contains("\"a\":1"));
    assert!(ser.contains("\"u\":\"A\""));
    assert!(json_parse(&mut heap, "{bad json}").is_err());

    let re = JsRegExp::compile(r"(?<word>[a-z]+)-(\d{2,4})", "i").unwrap();
    let m = re.exec_full("ID=FOO-1234!").unwrap();
    assert_eq!(m.captures[0].as_deref(), Some("FOO"));
    assert_eq!(m.captures[1].as_deref(), Some("1234"));
    assert_eq!(m.named[0].0, "word");
    assert_eq!(re.replace_str("a-12 b-345", "$1:$2", true), "a:12 b:345");

    let br = JsRegExp::compile(r"(\w+)=\1", "").unwrap();
    assert!(br.test("foo=foo"));
    assert!(!br.test("foo=bar"));
    let la = JsRegExp::compile(r"foo(?!bar)", "").unwrap();
    assert!(la.test("foobaz"));
    assert!(!la.test("foobar"));
}

#[cfg(feature = "poly_js")]
#[test]
fn round2_es2023_templates_loops_switch_operators_and_closures() {
    let mut heap = PolyHeap::new();
    let r = compile_js_source(201, "ops.js", "let x = 2 ** 10; x + (~0);").unwrap();
    let out = execute_proto(&mut heap, Arc::new(r), &[]).unwrap();
    assert!(out.strict_eq(&PolyValue::Int(1023)));

    let t = compile_js_source(202, "tpl.js", "let who = \"FEmacs\"; `hi ${who}!`;").unwrap();
    let tout = execute_proto(&mut heap, Arc::new(t), &[]).unwrap();
    assert_eq!(tout.to_display_string(), "hi FEmacs!");

    let f = compile_js_source(203, "forof.js", "let s = 0; for (const x of [1, 2, 3, 4]) { s += x; } s;").unwrap();
    let fout = execute_proto(&mut heap, Arc::new(f), &[]).unwrap();
    assert!(fout.strict_eq(&PolyValue::Int(10)));

    let sw = compile_js_source(204, "sw.js", "let k = 2; let out = 0; switch (k) { case 1: out = 10; break; case 2: out = 42; break; default: out = -1; } out;").unwrap();
    let swout = execute_proto(&mut heap, Arc::new(sw), &[]).unwrap();
    assert!(swout.strict_eq(&PolyValue::Int(42)));

    let dw = compile_js_source(205, "dw.js", "let n = 0; do { n += 1; } while (n < 5); n;").unwrap();
    let dwout = execute_proto(&mut heap, Arc::new(dw), &[]).unwrap();
    assert!(dwout.strict_eq(&PolyValue::Int(5)));

    let js_json = compile_js_source(206, "json.js", "let o = JSON.parse('{\"k\":42}'); o.k;").unwrap();
    let jout = execute_proto(&mut heap, Arc::new(js_json), &[]).unwrap();
    assert!(jout.strict_eq(&PolyValue::Int(42)));

    // Shared mutable closure upvalue cell test.
    let counter_src = r#"
        function makeCounter(start) {
            return () => {
                start = start + 1;
                return start;
            };
        }
        let c = makeCounter(40);
        c();
        c();
    "#;
    let cproto = compile_js_source(207, "counter.js", counter_src).unwrap();
    let cout = execute_proto(&mut heap, Arc::new(cproto), &[]).unwrap();
    assert!(cout.strict_eq(&PolyValue::Int(42)));
}
