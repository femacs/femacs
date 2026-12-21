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

#[cfg(feature = "vm")]
#[test]
fn round3_default_elc_poly_exec_and_fload_ts_sdk_commands_hooks() {
    use lisp::Value;
    let mut engine = lisp::Engine::new().expect("boot full VM");

    // 1. Default `.elc` poly execution hook fires for pure fixed-arity byte-compiled closures.
    let elc_val = engine
        .eval("(let ((f (byte-compile (lambda (a b) (+ (* a 3) (- b 1))))) (i 0) (s 0)) (while (< i 50) (setq s (+ s (funcall f i 7)) i (1+ i))) s)")
        .expect("eval byte-compiled loop");
    assert_eq!(elc_val, Value::Int(3975));
    let stats_json = engine.eval("(poly-stats)").expect("poly-stats");
    match stats_json {
        Value::String(s) => {
            let needle = "\"elc_poly_runs\":";
            let start = s
                .find(needle)
                .map(|i| i + needle.len())
                .unwrap_or_else(|| panic!("missing elc_poly_runs in {s}"));
            let digits: String = s[start..].chars().take_while(|c| c.is_ascii_digit()).collect();
            let runs: u64 = digits.parse().unwrap_or(0);
            assert!(runs >= 50, "expected elc_poly_runs >= 50, got {runs} in {s}");
        }
        other => panic!("expected stats string, got {other:?}"),
    }

    // 2. Real `(load "plugin.ts")` inside FEmacs VM: registers command + hook + edits buffer.
    let tmp_dir = std::env::temp_dir().join(format!("femacs-round3-sdk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let plugin = tmp_dir.join("plugin.ts");
    std::fs::write(
        &plugin,
        r#"
const greeting: string = "hello-from-ts";
femacs.buffer.insert(greeting);
femacs.commands.register("round3-ts-cmd", () => {
    femacs.buffer.insert(":cmd");
});
femacs.hooks.add("round3-ts-hook", () => {
    femacs.buffer.insert(":hook");
});
"#,
    )
    .unwrap();
    let load_expr = format!(
        "(let ((b (get-buffer-create \" *round3-ts*\"))) (set-buffer b) (setq buffer-undo-list t) (load \"{}\") (garbage-collect) (call-interactively 'round3-ts-cmd) (run-hooks 'round3-ts-hook) (buffer-string))",
        plugin.display()
    );
    let buf_text = engine.eval(&load_expr).expect("load plugin.ts & invoke command/hook");
    assert_eq!(buf_text, Value::String("hello-from-ts:cmd:hook".to_string()));

    // 3. Bidirectional exception: Elisp error caught by JS try/catch, JS throw caught by condition-case.
    let js_caught = engine
        .eval("(poly-eval-js \"let out = 'none'; try { femacs.evalElisp('(signal (quote error) (list 123))'); } catch (e) { out = 'caught'; } out;\")")
        .expect("JS catches Elisp error");
    assert_eq!(js_caught, Value::String("caught".to_string()));

    let elisp_caught = engine
        .eval("(condition-case _err (poly-eval-js \"throw 'boom';\") (error 'caught-in-elisp))")
        .expect("Elisp catches JS throw");
    assert_eq!(elisp_caught, Value::Symbol("caught-in-elisp".to_string()));

    // 4. Cooperative event-loop drain subr works cleanly.
    let drained = engine.eval("(poly-drain-event-loop 16)").expect("drain event loop");
    assert!(matches!(drained, Value::Int(_)));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[cfg(feature = "vm")]
#[test]
fn round3_multifile_esm_package_exports_and_node_modules() {
    use lisp::module_loader::ModuleLoader;
    let tmp_dir = std::env::temp_dir().join(format!("femacs-round3-pkg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let app_dir = tmp_dir.join("app");
    let pkg_dir = app_dir.join("node_modules/pure-math");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    std::fs::create_dir_all(app_dir.join("src")).unwrap();

    std::fs::write(
        app_dir.join("package.json"),
        r##"{"name":"app","type":"module","imports":{"#util":"./src/util.js"}}"##,
    )
    .unwrap();
    std::fs::write(app_dir.join("src/util.js"), "export const magic = 7;\n").unwrap();
    std::fs::write(
        pkg_dir.join("package.json"),
        r#"{"name":"pure-math","type":"module","exports":{".":{"import":"./index.js"}}}"#,
    )
    .unwrap();
    std::fs::write(pkg_dir.join("index.js"), "export const answer = 42;\n").unwrap();

    let loader = ModuleLoader::new();
    let resolved_pkg = loader.resolve("pure-math", &app_dir).expect("resolve package.json exports");
    assert_eq!(resolved_pkg.file_name().and_then(|s| s.to_str()), Some("index.js"));
    let resolved_imp = loader.resolve("#util", &app_dir.join("src")).expect("resolve #util imports");
    assert_eq!(resolved_imp.file_name().and_then(|s| s.to_str()), Some("util.js"));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[cfg(feature = "vm")]
#[test]
fn round4_closures_arrows_accessors_cjs_and_http_loopback() {
    use std::sync::Arc;
    use lisp::platform_bridge::LispPlatformBridge;
    use lisp_vm::poly::interp::{PolyHeap, drain_microtasks_exec, execute_proto};
    use lisp_vm::poly::{compile_js_source, install_platform_bridge};

    let tmp_dir = std::env::temp_dir().join(format!("femacs-round4-poly-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let sub_dir = tmp_dir.join("sub");
    std::fs::create_dir_all(&sub_dir).unwrap();

    // Nested CommonJS module loaded across directories with circular-safe cache.
    std::fs::write(
        sub_dir.join("leaf.cjs"),
        "module.exports = function(n) { return n * 2; };\n",
    )
    .unwrap();
    std::fs::write(
        tmp_dir.join("entry.cjs"),
        "const dbl = require('./sub/leaf.cjs');\nmodule.exports = { answer: dbl(21) };\n",
    )
    .unwrap();

    install_platform_bridge(Arc::new(LispPlatformBridge::new(&tmp_dir)));
    let mut heap = PolyHeap::new();
    let src = r#"
import entry from "./entry.cjs";

// 1. 3-level transitive closure capture + hoisted function declarations
function outer() {
  function isNum(x) { return true; }
  return function inner(a) {
    function setKey(k) { return k; }
    function setArg(k, v) { return isNum(v) ? setKey(k) : v; }
    return setArg(a, "8080");
  };
}

// 2. Lexical `this` across nested arrow functions
class Multiplier {
  m(x) { return x * 3; }
  run() { return [1, 2].map(x => (() => this.m(x))()); }
}

// 3. Static & instance class getters
class RuleBox {
  static get rules() { return { ok: 7 }; }
  get val() { return 9; }
}

// 4. Optional chaining calls, String.raw, Buffer + crypto.getRandomValues
const optObj = null;
const optVal = optObj?.missing?.() ?? "none";
const rawStr = String.raw`a\nb`;
const rnd = Buffer.allocUnsafe(8);
crypto.getRandomValues(rnd);

// 5. RegExp character-class escapes & shorthands
const m = "--port=8080".match(/^--([^=]+)=([\s\S]*)$/);
const hexRe = /[\x00-\x08]/;

// 6. In-isolate node:http.createServer + fetch().json()
import http from "node:http";
const srv = http.createServer((req, res) => {
  res.writeHead(200, { "content-type": "application/json" });
  res.end(JSON.stringify({ ok: true, url: req.url }));
});
let httpResult = null;
await new Promise((resolve) => srv.listen(0, "127.0.0.1", resolve));
const addr = srv.address();
const resp = await fetch(`http://127.0.0.1:${addr.port}/health`);
httpResult = await resp.json();
srv.close();

JSON.stringify({
  cjs: entry.answer,
  closure: outer()("port"),
  arrow: new Multiplier().run(),
  sget: RuleBox.rules.ok,
  iget: new RuleBox().val,
  opt: optVal,
  rawLen: rawStr.length,
  rndLen: rnd.length,
  matchKey: m[1],
  matchVal: m[2],
  nonPrintable: hexRe.test("abc"),
  httpOk: httpResult.ok,
  httpUrl: httpResult.url,
});
"#;
    let id = heap.alloc_id();
    let proto = compile_js_source(id, "round4_test.mjs", src).expect("compile round4 test");
    let out = execute_proto(&mut heap, Arc::new(proto), &[]).expect("execute round4 test");
    drain_microtasks_exec(&mut heap, 64);
    let json_text = out.to_display_string();
    let v: serde_json::Value = serde_json::from_str(&json_text)
        .unwrap_or_else(|e| panic!("invalid JSON `{json_text}`: {e}"));
    assert_eq!(v["cjs"], 42);
    assert_eq!(v["closure"], "port");
    assert_eq!(v["arrow"], serde_json::json!([3, 6]));
    assert_eq!(v["sget"], 7);
    assert_eq!(v["iget"], 9);
    assert_eq!(v["opt"], "none");
    assert_eq!(v["rawLen"], 4);
    assert_eq!(v["rndLen"], 8);
    assert_eq!(v["matchKey"], "port");
    assert_eq!(v["matchVal"], "8080");
    assert_eq!(v["nonPrintable"], false);
    assert_eq!(v["httpOk"], true);
    assert_eq!(v["httpUrl"], "/health");

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
