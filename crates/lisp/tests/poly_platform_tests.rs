#![forbid(unsafe_code)]
//! Tests for `lisp` platform layer: `module_loader`, `wintercg`, and 16 `node:*` modules.

use std::collections::HashMap;
use std::path::Path;

use lisp::module_loader::{ModuleFormat, ModuleLoader};
use lisp::node_compat::{
    EventEmitter, SUPPORTED_NODE_MODULES, crypto_mod, is_supported_node_module, path_mod,
    querystring_mod, require_node_module,
};
use lisp::wintercg::{
    TextDecoder, TextEncoder, WebHeaders, WebReadableStream, WebRequest, WebResponse, WebUrl,
    atob, btoa, crypto_subtle_digest, fetch_with_handler,
};

#[test]
fn module_loader_formats_cycles_and_native_addon_rejection() {
    assert_eq!(
        ModuleLoader::classify_format(Path::new("a.mjs"), false),
        ModuleFormat::Esm
    );
    assert_eq!(
        ModuleLoader::classify_format(Path::new("a.ts"), false),
        ModuleFormat::TypeScript
    );
    assert_eq!(
        ModuleLoader::classify_format(Path::new("a.eli"), false),
        ModuleFormat::Eliscript
    );
    assert_eq!(
        ModuleLoader::classify_format(Path::new("a.el"), false),
        ModuleFormat::Elisp
    );
    assert_eq!(
        ModuleLoader::classify_format(Path::new("a.js"), true),
        ModuleFormat::Esm
    );

    let err = ModuleLoader::check_native_addon("./native/addon.node").unwrap_err();
    assert_eq!(err.code, "ERR_DLOPEN_UNSUPPORTED");

    let mut loader = ModuleLoader::new();
    let p = Path::new("virtual/mod.js");
    let (_, is_cycle1) = loader.load_namespace(p, HashMap::new()).unwrap();
    assert!(!is_cycle1);
    let (_, is_cycle2) = loader.load_namespace(p, HashMap::new()).unwrap();
    assert!(is_cycle2);
    loader.update_export(p, "count", "42");
    loader.finish_module(p);
    let ns = loader.get(p).unwrap();
    assert!(ns.evaluated);
    assert_eq!(ns.exports.get("count").map(String::as_str), Some("42"));
}

#[test]
fn wintercg_web_apis() {
    let url = WebUrl::parse("https://femacs.com/docs/intro?lang=ts#top").unwrap();
    assert_eq!(url.protocol, "https:");
    assert_eq!(url.host, "femacs.com");
    assert_eq!(url.pathname, "/docs/intro");
    assert_eq!(url.search_params(), vec![("lang".to_string(), "ts".to_string())]);
    assert_eq!(url.hash, "#top");

    let mut h = WebHeaders::new();
    h.set("Content-Type", "application/json");
    assert_eq!(h.get("content-type"), Some("application/json"));

    let req = WebRequest::new("https://femacs.com/api/ping");
    let resp = fetch_with_handler(&req, |_| WebResponse::text(200, "pong")).unwrap();
    assert!(resp.ok);
    assert_eq!(resp.body_text(), "pong");

    let enc = TextEncoder;
    let dec = TextDecoder;
    assert_eq!(dec.decode(&enc.encode("FEmacs λ")), "FEmacs λ");

    let digest = crypto_subtle_digest("SHA-256", b"femacs").unwrap();
    assert_eq!(digest.len(), 32);

    let b64 = btoa(b"polyglot");
    assert_eq!(atob(&b64).unwrap(), b"polyglot");

    let mut stream = WebReadableStream::new();
    stream.enqueue(b"hello ".to_vec());
    stream.enqueue(b"stream".to_vec());
    stream.close();
    assert_eq!(stream.read(), Some(b"hello ".to_vec()));
    assert_eq!(stream.read(), Some(b"stream".to_vec()));
    assert!(stream.is_closed());
}

#[test]
fn node_compat_16_modules_and_native_rejection() {
    assert_eq!(SUPPORTED_NODE_MODULES.len(), 16);
    for spec in SUPPORTED_NODE_MODULES {
        assert!(is_supported_node_module(spec));
        let desc = require_node_module(spec).unwrap();
        assert_eq!(desc.specifier, spec);
        assert!(!desc.exports.is_empty());
    }
    let addon_err = require_node_module("bindings/foo.node").unwrap_err();
    assert!(addon_err.contains("ERR_DLOPEN_UNSUPPORTED"));

    assert_eq!(path_mod::basename("/a/b/c.ts"), "c.ts");
    assert_eq!(path_mod::extname("/a/b/c.ts"), ".ts");
    assert_eq!(crypto_mod::sha256_hex(b"abc").len(), 64);

    let mut em = EventEmitter::new();
    em.on("ready", "cb1");
    assert_eq!(em.listener_count("ready"), 1);
    assert_eq!(em.emit("ready"), vec!["cb1".to_string()]);

    let qs = querystring_mod::parse("a=1&b=2");
    assert_eq!(qs.get("a").map(String::as_str), Some("1"));
    assert_eq!(querystring_mod::stringify(&[("a", "1"), ("b", "2")]), "a=1&b=2");
}

#[cfg(feature = "vm")]
#[test]
fn live_vm_poly_subrs_and_gc_hooks() {
    use lisp::Value;
    let mut engine = lisp::Engine::minimal().expect("boot minimal VM");

    let pvec_len = engine
        .eval("(let* ((v (poly-pvec-new 10 20 30)) (v2 (poly-pvec-push v 40))) (list (poly-pvec-len v) (poly-pvec-len v2) (poly-pvec-ref v2 3)))")
        .expect("eval poly-pvec");
    assert_eq!(
        pvec_len,
        Value::List(vec![Value::Int(3), Value::Int(4), Value::Int(40)])
    );

    let phamt_val = engine
        .eval("(let* ((m (poly-phamt-new)) (m2 (poly-phamt-assoc m \"k\" 42))) (list (poly-phamt-len m) (poly-phamt-len m2) (poly-phamt-get m2 \"k\")))")
        .expect("eval poly-phamt");
    assert_eq!(
        phamt_val,
        Value::List(vec![Value::Int(0), Value::Int(1), Value::Int(42)])
    );

    let hooks = engine
        .eval("(let ((a (poly-pvec-new 1 2)) (b (poly-pvec-new 1 2))) (list (integerp (sxhash-equal a)) (equal a b) (equal (string-match \"^#<persistent-vec\" (prin1-to-string a)) 0) (type-of a)))")
        .expect("eval poly hooks");
    match hooks {
        Value::List(items) => {
            assert_eq!(items.len(), 4);
            assert_eq!(items[0], Value::Bool(true));
            assert_eq!(items[1], Value::Bool(true));
            assert_eq!(items[2], Value::Bool(true));
            assert_eq!(items[3], Value::Symbol("persistent-vec".to_string()));
        }
        other => panic!("expected 4-item list, got {other:?}"),
    }

    // Exercise GC sweep + finalization with ephemeral poly objects alongside a rooted handle.
    let survived = engine
        .eval("(let ((keep (poly-pvec-new 7 8 9)) (i 0)) (while (< i 32) (poly-pvec-new i (1+ i)) (setq i (1+ i))) (garbage-collect) (poly-pvec-ref keep 2))")
        .expect("eval GC stress");
    assert_eq!(survived, Value::Int(9));

    let js_res = engine
        .eval("(poly-eval-js \"let a = 19; let b = 23; a + b;\")")
        .expect("eval poly-eval-js");
    assert_eq!(js_res, Value::Int(42));

    let ts_res = engine
        .eval("(poly-eval-ts \"type N = number; const x: N = 40; x + 2;\")")
        .expect("eval poly-eval-ts");
    assert_eq!(ts_res, Value::Int(42));

    let eli_res = engine
        .eval("(poly-eval-eli-ir \"(module-declaration (intrinsic :prop \\\"op\\\" \\\"+\\\" (literal :val 20) (literal :val 22)))\")")
        .expect("eval poly-eval-eli-ir");
    assert_eq!(eli_res, Value::Int(42));

    let modes = engine
        .eval("(list (poly-engine-mode \"poly_tier0\") (poly-engine-mode \"poly_sparkplug\") (poly-engine-mode \"poly_full\"))")
        .expect("eval poly-engine-mode");
    assert_eq!(
        modes,
        Value::List(vec![
            Value::String("poly_tier0".to_string()),
            Value::String("poly_sparkplug".to_string()),
            Value::String("poly_full".to_string()),
        ])
    );

    let dts_val = engine.eval("(poly-sdk-dts)").expect("eval poly-sdk-dts");
    let on_disk = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/sdk/femacs.d.ts"),
    )
    .expect("read femacs.d.ts");
    assert_eq!(dts_val, Value::String(on_disk));

    let stats = engine.eval("(poly-stats)").expect("eval poly-stats");
    match stats {
        Value::String(s) => assert!(s.contains("\"mode\":\"poly_full\"")),
        other => panic!("expected stats json string, got {other:?}"),
    }

    // Live FEmacs SDK bridge: insert/read buffer text & propagate Elisp errors across languages.
    let _ = engine.eval("(poly-install-vm-bridge)").expect("install vm bridge");
    let sdk_res = engine
        .eval("(let ((b (get-buffer-create \" *sdk-test*\"))) (set-buffer b) (setq buffer-undo-list t) (poly-sdk-call \"femacs.buffer.insert\" \"hello-poly\") (poly-sdk-call \"femacs.buffer.text\"))")
        .expect("live SDK buffer roundtrip");
    assert_eq!(sdk_res, Value::String("hello-poly".to_string()));
    let eval_elisp = engine
        .eval("(poly-sdk-call \"femacs.evalElisp\" \"(+ 20 22)\")")
        .expect("live SDK evalElisp");
    assert_eq!(eval_elisp, Value::Int(42));
}

#[cfg(feature = "vm")]
#[test]
fn round2_loopback_http_fetch_zlib_and_js_node_imports() {
    use lisp::platform_bridge::LispPlatformBridge;

    // End-to-end offline loopback HTTP server <-> pure-Rust fetch() roundtrip.
    let (url, handle) =
        LispPlatformBridge::spawn_loopback_http_server("{\"ok\":true}".to_string(), "application/json".to_string())
            .expect("spawn loopback");
    let (status, headers, body) =
        LispPlatformBridge::http_fetch_local(&url, "GET", "").expect("fetch loopback");
    handle.join().unwrap().unwrap();
    assert_eq!(status, 200);
    assert_eq!(headers.get("content-type"), Some("application/json"));
    assert_eq!(body, "{\"ok\":true}");

    // Pure-Rust flate2 gzip/gunzip roundtrip (`node:zlib`).
    let payload = b"femacs-polyglot-zlib-payload-0123456789";
    let gz = LispPlatformBridge::gzip_bytes(payload).expect("gzip");
    let raw = LispPlatformBridge::gunzip_bytes(&gz).expect("gunzip");
    assert_eq!(raw.as_slice(), payload);

    // Live `import ... from "node:path"` and `node:crypto` inside JS executed on Engine::minimal().
    let mut engine = lisp::Engine::minimal().expect("boot minimal VM");
    let path_out = engine
        .eval_js("import { basename } from 'node:path'; basename('/a/b/c.ts');")
        .expect("js import node:path");
    assert_eq!(path_out, "\"c.ts\"");
    let sha_out = engine
        .eval_js("import { createHash } from 'node:crypto'; createHash('abc');")
        .expect("js import node:crypto");
    assert!(sha_out.contains("ba7816bf8f01cfea"));
}
