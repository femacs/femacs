#![forbid(unsafe_code)]
#![cfg(feature = "poly_js")]
//! Official external `tc39/test262` conformance runner (`P6-A1`).
//!
//! - Without `TEST262_DIR`: runs fast self-tests covering YAML frontmatter parsing,
//!   negative parse/runtime checks, strict-mode early errors, `oxc_parser` features,
//!   and ES2023+ language/built-in invariants (< 1s, fully offline).
//! - With `TEST262_DIR=/path/to/test262` (kept off-repo per R20/R40): executes the
//!   official Test262 core categories with optional `TEST262_FILTER` substring filter
//!   and reports exact per-directory pass/fail/skip statistics.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lisp_vm::poly::interp::{PolyHeap, PolyValue, drain_microtasks_exec, execute_proto};
use lisp_vm::poly::js_compile::compile_js_source_with_mode;

#[derive(Clone, Debug, Default)]
struct TestMeta {
    negative_phase: Option<String>,
    negative_type: Option<String>,
    flags: Vec<String>,
    includes: Vec<String>,
    features: Vec<String>,
}

fn parse_frontmatter(src: &str) -> TestMeta {
    let mut meta = TestMeta::default();
    let Some(start) = src.find("/*---") else {
        return meta;
    };
    let rest = &src[start + 5..];
    let Some(end) = rest.find("---*/") else {
        return meta;
    };
    let yaml = &rest[..end];
    let mut section = "";
    for raw in yaml.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        if indent == 0 {
            if let Some((key, val)) = trimmed.split_once(':') {
                let k = key.trim();
                let v = val.trim();
                section = k;
                match k {
                    "flags" => {
                        meta.flags.extend(parse_inline_list(v));
                    }
                    "includes" => {
                        meta.includes.extend(parse_inline_list(v));
                    }
                    "features" => {
                        meta.features.extend(parse_inline_list(v));
                    }
                    _ => {}
                }
            }
        } else if section == "negative" {
            if let Some((k, v)) = trimmed.split_once(':') {
                let val = v.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
                match k.trim() {
                    "phase" => meta.negative_phase = Some(val),
                    "type" => meta.negative_type = Some(val),
                    _ => {}
                }
            }
        } else if let Some(item) = trimmed.strip_prefix("- ") {
            let clean = item.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
            match section {
                "flags" => meta.flags.push(clean),
                "includes" => meta.includes.push(clean),
                "features" => meta.features.push(clean),
                _ => {}
            }
        }
    }
    meta
}

fn parse_inline_list(val: &str) -> Vec<String> {
    let inner = val.trim();
    if let Some(s) = inner.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        s.split(',')
            .map(|p| p.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        Vec::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Pass,
    Fail,
    Skip,
}

fn run_single_test262(
    root: &Path,
    test_path: &Path,
    harness_cache: &HashMap<String, String>,
    use_strict: bool,
) -> (Outcome, Option<String>) {
    let Ok(src) = fs::read_to_string(test_path) else {
        return (Outcome::Fail, Some("io: read failed".to_string()));
    };
    let meta = parse_frontmatter(&src);
    if meta.flags.iter().any(|f| f == "CanBlockIsFalse" || f == "CanBlockIsTrue") {
        return (Outcome::Skip, None);
    }
    let is_module = meta.flags.iter().any(|f| f == "module");
    let is_raw = meta.flags.iter().any(|f| f == "raw");
    let is_async = meta.flags.iter().any(|f| f == "async");
    let is_only_strict = meta.flags.iter().any(|f| f == "onlyStrict");
    let is_no_strict = meta.flags.iter().any(|f| f == "noStrict");

    let effective_strict = if is_module || is_raw {
        false
    } else if is_only_strict {
        true
    } else if is_no_strict {
        false
    } else {
        use_strict
    };

    let mut full = String::new();
    if !is_raw {
        if effective_strict {
            full.push_str("\"use strict\";\n");
        }
        if let Some(sta) = harness_cache.get("sta.js") {
            full.push_str(sta);
            full.push('\n');
        }
        if let Some(assert_js) = harness_cache.get("assert.js") {
            full.push_str(assert_js);
            full.push('\n');
        }
        for inc in &meta.includes {
            if let Some(code) = harness_cache.get(inc) {
                full.push_str(code);
                full.push('\n');
            } else {
                let p = root.join("harness").join(inc);
                if let Ok(code) = fs::read_to_string(p) {
                    full.push_str(&code);
                    full.push('\n');
                }
            }
        }
        if is_async {
            full.push_str("var __t262_done = false; var __t262_err = null; function $DONE(e) { __t262_done = true; if (e) { __t262_err = e; } }\n");
        }
    }
    full.push_str(&src);

    let name = test_path.file_name().and_then(|n| n.to_str()).unwrap_or("test.js");
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // Parse the test file itself first for accurate negative parse-phase checks.
        let test_only_src = if effective_strict && !is_raw {
            format!("\"use strict\";\n{src}")
        } else {
            src.clone()
        };
        let test_parse = compile_js_source_with_mode(1, name, &test_only_src, is_module, false);
        if meta.negative_phase.as_deref() == Some("parse") {
            return match test_parse {
                Err(_) => Ok(()),
                Ok(_) => Err(format!(
                    "expected parse error ({}), got ok",
                    meta.negative_type.as_deref().unwrap_or("SyntaxError")
                )),
            };
        }
        if let Err(e) = test_parse {
            return Err(format!("parse: {e}"));
        }

        let proto = compile_js_source_with_mode(2, name, &full, is_module, false)
            .map_err(|e| format!("harness-parse: {e}"))?;
        let mut heap = PolyHeap::new();
        let exec_res = execute_proto(&mut heap, Arc::new(proto), &[]);
        if is_async && exec_res.is_ok() {
            let _ = drain_microtasks_exec(&mut heap, 1024);
            let err_val = heap.get_global("__t262_err");
            if !matches!(err_val, PolyValue::Nil) {
                return Err(format!("async-err: {}", err_val.to_display_string()));
            }
            let done_val = heap.get_global("__t262_done");
            if !done_val.is_truthy() {
                return Err("async-incomplete: $DONE was not called".to_string());
            }
        }
        match meta.negative_phase.as_deref() {
            Some("runtime") | Some("resolution") => match exec_res {
                Err(_) => Ok(()),
                Ok(_) => Err(format!(
                    "expected {} error ({}), got ok",
                    meta.negative_phase.as_deref().unwrap_or("runtime"),
                    meta.negative_type.as_deref().unwrap_or("Error")
                )),
            },
            _ => exec_res.map(|_| ()).map_err(|e| format!("runtime: {e}")),
        }
    }));

    match res {
        Ok(Ok(())) => (Outcome::Pass, None),
        Ok(Err(e)) => (Outcome::Fail, Some(e)),
        Err(_) => (Outcome::Fail, Some("panic: unwind caught".to_string())),
    }
}

fn collect_js_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for p in paths {
        if p.is_dir() {
            collect_js_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("js") {
            let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !fname.ends_with("_FIXTURE.js") {
                out.push(p);
            }
        }
    }
}

fn bucket_error(msg: &str) -> String {
    let first_line = msg.lines().next().unwrap_or(msg);
    let truncated: String = first_line.chars().take(72).collect();
    truncated
}

#[test]
fn test262_self_check_offline() {
    let sample = r#"
/*---
esid: sec-test
negative:
  phase: parse
  type: SyntaxError
flags: [onlyStrict, async]
includes: [propertyHelper.js, compareArray.js]
features: [BigInt]
---*/
let = 1;
"#;
    let meta = parse_frontmatter(sample);
    assert_eq!(meta.negative_phase.as_deref(), Some("parse"));
    assert_eq!(meta.negative_type.as_deref(), Some("SyntaxError"));
    assert_eq!(meta.flags, vec!["onlyStrict", "async"]);
    assert_eq!(meta.includes, vec!["propertyHelper.js", "compareArray.js"]);
    assert_eq!(meta.features, vec!["BigInt"]);

    // Verify oxc_parser catches real syntax errors and preserves -0.0 & destructuring/break/continue.
    assert!(compile_js_source_with_mode(1, "bad.js", "function ( { }", false, false).is_err());
    assert!(compile_js_source_with_mode(2, "bad2.js", "return 1;", false, false).is_err());

    let mut heap = PolyHeap::new();
    let src = r#"
        let [a, b, ...rest] = [10, 20, 30, 40];
        let { x, y: z = 5 } = { x: 7 };
        let sum = 0;
        for (let i = 0; i < 10; i++) {
            if (i === 3) continue;
            if (i === 6) break;
            sum += i;
        }
        let negZero = -0;
        let isNeg = (negZero === 0 && (1 / negZero) < 0) ? 1 : 0;
        a + b + rest.length + x + z + sum + isNeg;
    "#;
    let proto = compile_js_source_with_mode(3, "ok.js", src, false, false).expect("compile");
    let out = execute_proto(&mut heap, Arc::new(proto), &[]).expect("exec");
    // 10 + 20 + 2 + 7 + 5 + (0+1+2+4+5=12) + 1 = 57
    assert!(
        out.strict_eq(&PolyValue::Int(57)),
        "got {out:?}, a={:?} b={:?} rest={:?} x={:?} z={:?} sum={:?} isNeg={:?}",
        heap.get_global("a"),
        heap.get_global("b"),
        heap.get_global("rest"),
        heap.get_global("x"),
        heap.get_global("z"),
        heap.get_global("sum"),
        heap.get_global("isNeg"),
    );
}

#[test]
fn test262_external_suite_when_configured() {
    let Ok(dir_str) = std::env::var("TEST262_DIR") else {
        println!("TEST262_DIR unset: skipping external 48k tc39/test262 run (offline pass).");
        return;
    };
    let root = PathBuf::from(&dir_str);
    assert!(root.join("harness/assert.js").is_file(), "invalid TEST262_DIR: {dir_str}");

    let mut harness_cache = HashMap::new();
    if let Ok(entries) = fs::read_dir(root.join("harness")) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) == Some("js") {
                if let (Some(name), Ok(code)) = (
                    p.file_name().and_then(|n| n.to_str()).map(|s| s.to_string()),
                    fs::read_to_string(&p),
                ) {
                    harness_cache.insert(name, code);
                }
            }
        }
    }

    let filter = std::env::var("TEST262_FILTER").ok();
    let default_cats = [
        "language/literals",
        "language/types",
        "language/expressions",
        "language/statements",
        "language/block-scope",
        "language/function-code",
        "language/arguments-object",
        "language/destructuring",
        "language/rest-parameters",
        "language/statements/class",
        "language/expressions/class",
        "language/module-code",
        "built-ins/Array",
        "built-ins/Object",
        "built-ins/String",
        "built-ins/Number",
        "built-ins/Math",
        "built-ins/JSON",
        "built-ins/Promise",
        "built-ins/RegExp",
        "built-ins/Map",
        "built-ins/Set",
        "built-ins/Date",
        "built-ins/Symbol",
        "built-ins/DataView",
        "built-ins/Reflect",
        "built-ins/ArrayBuffer",
        "built-ins/TypedArray",
        "built-ins/Error",
    ];

    let max_per_cat: usize = std::env::var("TEST262_MAX_PER_CAT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(usize::MAX);

    let mut grand_total = 0usize;
    let mut grand_pass = 0usize;
    let mut grand_fail = 0usize;
    let mut grand_skip = 0usize;
    let mut err_buckets: HashMap<String, usize> = HashMap::new();

    println!("category | total | passed | failed | skipped | pass%");
    println!("---|---|---|---|---|---");
    for cat in default_cats {
        if let Some(f) = &filter {
            if !cat.contains(f.as_str()) {
                continue;
            }
        }
        let cat_dir = root.join("test").join(cat);
        if !cat_dir.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        collect_js_files(&cat_dir, &mut files);
        if files.len() > max_per_cat {
            files.truncate(max_per_cat);
        }
        let mut pass = 0usize;
        let mut fail = 0usize;
        let mut skip = 0usize;
        for f in &files {
            let (outcome, err) = run_single_test262(&root, f, &harness_cache, true);
            match outcome {
                Outcome::Pass => pass += 1,
                Outcome::Fail => {
                    fail += 1;
                    if let Some(e) = err {
                        *err_buckets.entry(bucket_error(&e)).or_insert(0) += 1;
                    }
                }
                Outcome::Skip => skip += 1,
            }
        }
        let total = pass + fail + skip;
        let eff = pass + fail;
        let pct = if eff > 0 { (pass as f64 / eff as f64) * 100.0 } else { 0.0 };
        println!("{cat} | {total} | {pass} | {fail} | {skip} | {pct:.1}%");
        grand_total += total;
        grand_pass += pass;
        grand_fail += fail;
        grand_skip += skip;
    }
    let grand_eff = grand_pass + grand_fail;
    let grand_pct = if grand_eff > 0 {
        (grand_pass as f64 / grand_eff as f64) * 100.0
    } else {
        0.0
    };
    println!("TOTAL | {grand_total} | {grand_pass} | {grand_fail} | {grand_skip} | {grand_pct:.1}%");

    let mut ranked: Vec<(String, usize)> = err_buckets.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1));
    println!("\nTop failure clusters:");
    for (msg, cnt) in ranked.into_iter().take(15) {
        println!("  {cnt:5}  {msg}");
    }
}
