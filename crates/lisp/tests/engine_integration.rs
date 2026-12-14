#![forbid(unsafe_code)]
//! Real-process integration tests for `lisp::Engine`, `Value`, `Error`, `NoGil`, and cache fallback.

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Instant;

use lisp::prelude::{BootstrapMode, ConcurrencyMode, Engine, EngineConfig, Error, Value};
use lisp::rpc::{DEFAULT_MAX_FRAME_BYTES, serve_http_rpc};
use lisp::stdlib_cache::{
    ensure_unpacked, exe_pdmp_path, is_compatible_dump_file, resolve_cache_root,
};

const TEST_ENV_KEY: &str = "LISP_TEST_CASE";

fn scrub_cmd_env(cmd: &mut Command) {
    for var in ["EMACSLOADPATH", "EMACSDATA", "EMACSDOC", "EMACSPATH"] {
        cmd.env_remove(var);
    }
}

fn spawn_child_case(case: &str, cache_dir: &Path) {
    let exe = env::current_exe().expect("resolve test executable");
    let mut cmd = Command::new(exe);
    cmd.env(TEST_ENV_KEY, case)
        .env("LISP_CACHE_DIR", cache_dir);
    scrub_cmd_env(&mut cmd);
    if case == "engine_phase3_jit_ic_leaf_osr_and_gc_aba" {
        // Exercise the OSR deoptimization path independently of prior compilation debt.
        cmd.env("FEMACS_JIT_THRESHOLD", "16");
    }
    let out = cmd.output().expect("spawn child test case");
    if !out.status.success() {
        panic!(
            "integration case '{case}' failed (status={:?})\nstdout:\n{}\nstderr:\n{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        if line.contains("[A0") {
            println!("{line}");
        }
    }
}

fn case_engine_minimal_no_charsets() {
    let mut engine = Engine::minimal().expect("init minimal engine without charsets");
    let val = engine.eval("(+ 20 22)").expect("eval 42");
    assert_eq!(val, Value::Int(42));
}

fn case_engine_new_roundtrips_and_call() {
    let mut engine = Engine::new().expect("init default engine");

    assert_eq!(engine.eval("nil").expect("nil"), Value::Nil);
    assert_eq!(engine.eval("t").expect("t"), Value::Bool(true));
    assert_eq!(engine.eval("42").expect("int"), Value::Int(42));
    assert_eq!(engine.eval("2.5").expect("float"), Value::Float(2.5));
    assert_eq!(
        engine.eval("\"hello\"").expect("string"),
        Value::String("hello".to_string())
    );
    assert_eq!(
        engine.eval("(quote sym)").expect("symbol"),
        Value::Symbol("sym".to_string())
    );
    assert_eq!(
        engine.eval("(list 1 \"two\")").expect("list"),
        Value::List(vec![Value::Int(1), Value::String("two".to_string())])
    );
    assert_eq!(
        engine.eval("[10 20]").expect("vector"),
        Value::Vector(vec![Value::Int(10), Value::Int(20)])
    );
    assert_eq!(
        engine.eval("(unibyte-string 0 255 128 1)").expect("bytes"),
        Value::Bytes(vec![0, 255, 128, 1])
    );

    let sum = engine
        .call("+", &[Value::Int(20), Value::Int(22)])
        .expect("call +");
    assert_eq!(sum, Value::Int(42));

    assert_eq!(engine.concurrency(), ConcurrencyMode::NoGil);
    engine.eval("(setq it-iso-var 111)").expect("set var on first isolate");

    let mut second = Engine::new().expect("second concurrent NoGil engine succeeds");
    assert_eq!(
        second.eval("(boundp 'it-iso-var)").expect("boundp check"),
        Value::Nil
    );
    second.eval("(setq it-iso-var 222)").expect("set var on second isolate");
    assert_eq!(engine.eval("it-iso-var").expect("read first"), Value::Int(111));
    assert_eq!(second.eval("it-iso-var").expect("read second"), Value::Int(222));

    let swap_ok = eval_int(
        &mut engine,
        r#"(with-temp-buffer
             (let ((other (generate-new-buffer " *rope-swap-control*")))
               (unwind-protect
                   (progn
                     (set-buffer-multibyte nil)
                     (insert "alpha")
                     (let ((before (plist-get (femacs-rope-stats) :revision)))
                       (with-current-buffer other
                         (set-buffer-multibyte nil)
                         (insert "beta"))
                       (buffer-swap-text other)
                       (goto-char (point-max))
                       (insert "?")
                       (let ((after (plist-get (femacs-rope-stats) :revision)))
                         ;; Swap invalidation, the edit, and the fresh snapshot each advance it.
                         (if (and (= (- after before) 3) (equal (buffer-string) "beta?")) 1 0))))
                 (kill-buffer other))))"#,
    );
    assert_eq!(swap_ok, 1, "Rope revision or buffer contents changed after swap");
}

fn case_engine_register_fn_and_bytes_roundtrip() {
    let mut engine = Engine::new().expect("init engine for register_fn");

    engine
        .register_fn("rust-add-mul", |args| {
            let a = args.first().and_then(Value::as_int).unwrap_or(0);
            let b = args.get(1).and_then(Value::as_int).unwrap_or(0);
            Ok(Value::Int((a + b) * 2))
        })
        .expect("register rust-add-mul");
    assert_eq!(
        engine.eval("(rust-add-mul 10 11)").expect("call host fn"),
        Value::Int(42)
    );

    engine
        .register_fn("rust-xor-bytes", |args| {
            let bytes = args
                .first()
                .and_then(Value::as_bytes)
                .ok_or_else(|| "expected bytes argument".to_string())?;
            let xored: Vec<u8> = bytes.iter().map(|b| b ^ 0xFF).collect();
            Ok(Value::Bytes(xored))
        })
        .expect("register rust-xor-bytes");
    assert_eq!(
        engine
            .eval("(rust-xor-bytes (unibyte-string #x00 #xff #x80 #x01))")
            .expect("bytes roundtrip"),
        Value::Bytes(vec![0xff, 0x00, 0x7f, 0xfe])
    );

    engine
        .register_fn("rust-always-fail", |_args| Err("host boom".to_string()))
        .expect("register rust-always-fail");
    assert_eq!(
        engine
            .eval("(condition-case err (rust-always-fail) (error (cadr err)))")
            .expect("catch host error"),
        Value::String("host boom".to_string())
    );

    let syms = engine.complete_symbols().expect("complete symbols");
    assert!(syms.iter().any(|s| s == "rust-add-mul"));
}

fn case_engine_error_variants() {
    let mut engine = Engine::minimal().expect("init minimal engine");
    assert!(matches!(engine.eval("("), Err(Error::Syntax { .. })));
    assert!(matches!(
        engine.eval("(error \"boom\")"),
        Err(Error::Runtime { .. })
    ));
    assert!(matches!(
        engine.eval("(kill-emacs 7)"),
        Err(Error::Exit(7))
    ));
    assert!(matches!(
        engine.eval("(load \"/nonexistent/lisp-core-missing-file.el\")"),
        Err(Error::Io { .. })
    ));
}

fn case_engine_corrupt_pdmp_fallback_bad_magic() {
    let cache_root = resolve_cache_root(None);
    let layout = ensure_unpacked(&cache_root).expect("unpack stdlib cache");
    let pdmp = exe_pdmp_path(&layout.version_root);
    fs::write(&pdmp, b"BADMAGIC\x00\x00\x00\x00\x00\x00\x00\x00\xff").expect("write bad magic");

    let cfg = EngineConfig::default()
        .with_bootstrap(BootstrapMode::AutoCache)
        .with_cache_dir(&cache_root);
    let mut engine = Engine::init(cfg).expect("init falls back cleanly on bad pdmp magic");
    assert_eq!(engine.eval("(+ 20 22)").expect("eval 42"), Value::Int(42));
    let _ = fs::remove_file(&pdmp);
}

fn case_engine_corrupt_pdmp_fallback_corrupt_body() {
    let cache_root = resolve_cache_root(None);
    let layout = ensure_unpacked(&cache_root).expect("unpack stdlib cache");
    let pdmp = exe_pdmp_path(&layout.version_root);
    let mut bytes = b"DUMPEDGNUEMACS\x00\x00".to_vec();
    bytes.extend_from_slice(lisp::vm::portable_dump_fingerprint().expect("test executable fingerprint"));
    bytes.extend_from_slice(&[0xFF; 128]);
    fs::write(&pdmp, bytes).expect("write valid-magic corrupt-body pdmp");

    let cfg = EngineConfig::default()
        .with_bootstrap(BootstrapMode::AutoCache)
        .with_cache_dir(&cache_root);
    let mut engine = Engine::init(cfg).expect("init falls back cleanly on corrupt pdmp body");
    assert_eq!(engine.eval("(+ 20 22)").expect("eval 42"), Value::Int(42));
    let _ = fs::remove_file(&pdmp);
}

#[cfg(unix)]
fn case_engine_rpc_unix_pair() {
    let cache_root = resolve_cache_root(None);
    let scratch = cache_root.join("rpc-scratch");
    fs::create_dir_all(&scratch).expect("create rpc scratch");
    let handler = scratch.join("handler.el");
    fs::write(
        &handler,
        ";;; handler.el -*- lexical-binding: t -*-\n\
         (defun test-http-entry (req)\n\
           (list (cons 'status 200)\n\
                 (cons 'headers '((\"x-rpc\" . \"ok\")))\n\
                 (cons 'body (format \"%s:%s\" (alist-get 'method req) (alist-get 'path req)))))\n",
    )
    .expect("write rpc handler");

    let mut engine = Engine::new().expect("init engine for rpc");
    let (srv, mut cli) = UnixStream::pair().expect("UnixStream::pair");

    let client_thread = thread::spawn(move || {
        cli.write_all(
            br#"{"jsonrpc":"2.0","id":9,"method":"http.handle","params":{"method":"GET","path":"/ok","query":"","headers":[],"body":"","requestId":"r9"}}"#
                .as_slice(),
        )
        .expect("write request");
        cli.write_all(b"\n").expect("write newline");
        cli.flush().expect("flush");
        let mut line = String::new();
        let mut reader = BufReader::new(&cli);
        reader.read_line(&mut line).expect("read rpc response");
        line
    });

    let exit_code = serve_http_rpc(
        &mut engine,
        srv,
        &handler,
        "test-http-entry",
        DEFAULT_MAX_FRAME_BYTES,
    )
    .expect("serve_http_rpc returns cleanly");
    assert_eq!(exit_code, 0);

    let line = client_thread.join().expect("join client thread");
    let parsed: serde_json::Value = serde_json::from_str(&line).expect("parse rpc json");
    assert_eq!(parsed["id"], 9);
    assert_eq!(parsed["result"]["status"], 200);
    assert_eq!(parsed["result"]["body"], "GET:/ok");
}

fn case_engine_rpc_tcp_loopback() {
    let cache_root = resolve_cache_root(None);
    let scratch = cache_root.join("rpc-tcp-scratch");
    fs::create_dir_all(&scratch).expect("create rpc tcp scratch");
    let handler = scratch.join("handler.el");
    fs::write(
        &handler,
        ";;; handler.el -*- lexical-binding: t -*-\n\
         (defun test-tcp-http-entry (req)\n\
           (list (cons 'status 200)\n\
                 (cons 'headers '((\"x-rpc-transport\" . \"tcp\")))\n\
                 (cons 'body (format \"%s:%s\" (alist-get 'method req) (alist-get 'path req)))))\n",
    )
    .expect("write rpc tcp handler");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind tcp loopback");
    let addr = listener.local_addr().expect("listener addr");

    let client_thread = thread::spawn(move || {
        let mut cli = TcpStream::connect(addr).expect("connect rpc tcp");
        cli.write_all(
            br#"{"jsonrpc":"2.0","id":11,"method":"http.handle","params":{"method":"POST","path":"/tcp","query":"","headers":[],"body":"","requestId":"r11"}}"#
                .as_slice(),
        )
        .expect("write tcp rpc request");
        cli.write_all(b"\n").expect("write newline");
        cli.flush().expect("flush");
        let _ = cli.shutdown(std::net::Shutdown::Write);
        let mut line = String::new();
        let mut reader = BufReader::new(&cli);
        reader.read_line(&mut line).expect("read tcp rpc response");
        line
    });

    let (srv, _) = listener.accept().expect("accept tcp rpc");
    let mut engine = Engine::new().expect("init engine for tcp rpc");
    let exit_code = serve_http_rpc(
        &mut engine,
        srv,
        &handler,
        "test-tcp-http-entry",
        DEFAULT_MAX_FRAME_BYTES,
    )
    .expect("serve_http_rpc tcp returns cleanly");
    assert_eq!(exit_code, 0);

    let line = client_thread.join().expect("join client thread");
    let parsed: serde_json::Value = serde_json::from_str(&line).expect("parse tcp rpc json");
    assert_eq!(parsed["id"], 11);
    assert_eq!(parsed["result"]["status"], 200);
    assert_eq!(parsed["result"]["body"], "POST:/tcp");
}

fn case_engine_nogil_multi_thread_parallel_and_gc_stress() {
    let mut handles = Vec::new();
    for tid in 0..4_i64 {
        handles.push(thread::spawn(move || {
            let mut eng = Engine::new().expect("init NoGil engine in worker thread");
            eng.eval(&format!("(setq worker-id {tid})")).expect("set worker-id");
            for round in 0..8_i64 {
                let form = format!(
                    "(let ((acc 0) (i 0))
                       (while (< i 250)
                         (let ((s (format \"w%d-r%d-%d\" worker-id {round} i)))
                           (setq acc (+ acc (length s))))
                         (setq i (1+ i)))
                       (garbage-collect)
                       acc)"
                );
                let out = eng.eval(&form).expect("gc stress loop");
                assert!(out.as_int().unwrap_or(0) > 1000);
            }
            assert_eq!(eng.eval("worker-id").expect("read worker-id"), Value::Int(tid));
            tid
        }));
    }
    let mut results: Vec<i64> = handles.into_iter().map(|h| h.join().expect("join")).collect();
    results.sort_unstable();
    assert_eq!(results, vec![0, 1, 2, 3]);
}

fn case_engine_nogil_send_across_threads() {
    let mut eng = Engine::new().expect("init engine on creator thread");
    eng.eval("(defun send-add (x) (+ x 100))").expect("defun send-add");

    let moved_back = thread::spawn(move || {
        assert_eq!(eng.eval("(send-add 23)").expect("eval moved"), Value::Int(123));
        eng.gc().expect("gc on worker thread");
        eng.eval("(setq moved-state \"ok\")").expect("mutate moved");
        eng
    })
    .join()
    .expect("join moved engine thread");

    let mut eng = moved_back;
    assert_eq!(
        eng.eval("(list (send-add 7) moved-state)").expect("eval returned engine"),
        Value::List(vec![Value::Int(107), Value::String("ok".to_string())])
    );
}

fn case_engine_nogil_std_task_chan_sync() {
    let mut eng = Engine::new().expect("init engine for std concurrency");
    let chan_val = eng
        .eval(
            "(progn
               (require 'std/chan)
               (let ((ch (std-chan-make 2)))
                 (list
                   (std-chan-try-send ch 'a)
                   (std-chan-try-send ch 'b)
                   (std-chan-try-send ch 'c)
                   (std-chan-len ch)
                   (cdr (std-chan-recv ch))
                   (car (std-chan-try-recv ch))
                   (car (std-chan-try-recv ch))
                   (car (std-chan-recv-timeout ch 5))
                   (std-chan-close ch)
                   (std-chan-closed-p ch)
                   (cdr (std-chan-recv ch)))))",
        )
        .expect("std/chan test");
    assert_eq!(
        chan_val,
        Value::List(vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::Nil,
            Value::Int(2),
            Value::Symbol("a".to_string()),
            Value::Symbol("ok".to_string()),
            Value::Symbol("empty".to_string()),
            Value::Symbol("timeout".to_string()),
            Value::Bool(true),
            Value::Bool(true),
            Value::Nil,
        ])
    );

    let sync_val = eng
        .eval(
            "(progn
               (require 'std/sync)
               (let ((a (std-atomic-make 10))
                     (m (std-mutex-make 5))
                     (s (std-shared-make)))
                 (std-atomic-add a 7)
                 (let ((cas-ok (std-atomic-cas a 17 42))
                       (cas-bad (std-atomic-cas a 99 0)))
                   (std-with-mutex m
                     (std-mutex-set m 99))
                   (std-shared-set s \"k1\" '(1 2))
                   (std-shared-set s \"k2\" \"v2\")
                   (std-shared-del s \"k2\")
                   (list (std-atomic-load a) cas-ok cas-bad
                         (std-mutex-get m)
                         (std-shared-get s \"k1\")
                         (std-shared-keys s)))))",
        )
        .expect("std/sync test");
    assert_eq!(
        sync_val,
        Value::List(vec![
            Value::Int(42),
            Value::Bool(true),
            Value::Nil,
            Value::Int(99),
            Value::List(vec![Value::Int(1), Value::Int(2)]),
            Value::List(vec![Value::String("k1".to_string())]),
        ])
    );

    let task_val = eng
        .eval(
            "(progn
               (require 'std/task)
               (require 'std/chan)
               (require 'std/sync)
               (let* ((ch (std-chan-make 8))
                      (atom (std-atomic-make 0))
                      (t1 (std-task-spawn
                            (format \"(progn (std-chan-send %d 'from-t1) (std-atomic-add %d 10) 111)\"
                                    ch atom)))
                      (t2 (std-task-spawn
                            (format \"(progn (std-chan-send %d 'from-t2) (std-atomic-add %d 20) 222)\"
                                    ch atom)))
                      (r1 (std-task-await t1))
                      (r2 (std-task-await t2))
                      (pool (std-task-pool-create 2))
                      (pt (std-task-pool-submit pool (lambda (x) (* x 3)) 14))
                      (pt-lex (std-task-pool-submit pool (eval '(lambda (x) (* x 4)) t) 5)))
                 (defun it-rec-sq (n)
                   (if (<= n 0) 0 (* n n)))
                 (let ((mapped (std-task-parallel-map #'it-rec-sq '(1 2 3 4 5 6) 2))
                       (pr (std-task-await pt))
                       (pr-lex (std-task-await pt-lex)))
                   (std-task-pool-shutdown pool)
                   (list r1 r2 (std-atomic-load atom) (std-chan-len ch) mapped pr pr-lex))))",
        )
        .expect("std/task test");
    assert_eq!(
        task_val,
        Value::List(vec![
            Value::Int(111),
            Value::Int(222),
            Value::Int(30),
            Value::Int(2),
            Value::List(vec![
                Value::Int(1),
                Value::Int(4),
                Value::Int(9),
                Value::Int(16),
                Value::Int(25),
                Value::Int(36),
            ]),
            Value::Int(42),
            Value::Int(20),
        ])
    );
}

fn count_open_fds() -> usize {
    #[cfg(any(target_os = "macos", target_os = "freebsd"))]
    {
        fs::read_dir("/dev/fd").map(|rd| rd.count()).unwrap_or(0)
    }
    #[cfg(target_os = "linux")]
    {
        fs::read_dir("/proc/self/fd").map(|rd| rd.count()).unwrap_or(0)
    }
    #[cfg(not(any(target_os = "macos", target_os = "freebsd", target_os = "linux")))]
    {
        0
    }
}

fn case_engine_nogil_lifecycle_no_fd_leak() {
    {
        let mut warm = Engine::new().expect("warmup engine");
        assert_eq!(warm.eval("(+ 1 1)").unwrap(), Value::Int(2));
    }
    let baseline = count_open_fds();
    for i in 0..12 {
        let mut eng = Engine::new().expect("lifecycle engine");
        assert_eq!(
            eng.eval(&format!("(+ {i} 10)")).unwrap(),
            Value::Int(i + 10)
        );
    }
    let after = count_open_fds();
    assert!(
        after <= baseline + 2,
        "FD leak detected across NoGil engine lifecycles: baseline={baseline} after={after}"
    );
}

fn case_engine_gil_mode_preserves_single_init() {
    let cfg = EngineConfig::default().with_concurrency(ConcurrencyMode::Gil);
    let mut eng = Engine::init(cfg.clone()).expect("first Gil engine init");
    assert_eq!(eng.concurrency(), ConcurrencyMode::Gil);
    assert_eq!(eng.eval("(+ 20 22)").expect("eval in Gil"), Value::Int(42));

    match Engine::init(cfg) {
        Err(Error::AlreadyInitialized) => {}
        Ok(_) => panic!("second Gil engine init unexpectedly succeeded"),
        Err(other) => {
            panic!("second Gil engine init must fail with AlreadyInitialized, got {other:?}")
        }
    }

    let spawn_err = eng.eval("(progn (require 'std/task) (std-task-spawn \"(+ 1 2)\"))");
    assert!(
        matches!(spawn_err, Err(Error::Runtime { .. })),
        "std-task-spawn in Gil mode must fail explicitly, got {spawn_err:?}"
    );
}

#[cfg(target_os = "macos")]
fn parse_vmmap_size_kib(tok: &str) -> Option<f64> {
    if let Some(v) = tok.strip_suffix('G') {
        v.parse::<f64>().ok().map(|n| n * 1024.0 * 1024.0)
    } else if let Some(v) = tok.strip_suffix('M') {
        v.parse::<f64>().ok().map(|n| n * 1024.0)
    } else if let Some(v) = tok.strip_suffix('K') {
        v.parse::<f64>().ok()
    } else {
        tok.parse::<f64>().ok().map(|n| n / 1024.0)
    }
}

#[cfg(target_os = "macos")]
fn current_macos_footprint_and_malloc_kib() -> Option<(f64, f64)> {
    let out = Command::new("vmmap")
        .args(["-summary", &std::process::id().to_string()])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut footprint_kib = None;
    let mut live_malloc_kib = None;
    let mut in_zones = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("Physical footprint:") {
            footprint_kib = parse_vmmap_size_kib(rest.trim());
        } else if trimmed.starts_with("MALLOC ZONE") {
            in_zones = true;
        } else if in_zones {
            if trimmed.is_empty() && live_malloc_kib.is_some() {
                break;
            }
            let cols: Vec<&str> = trimmed.split_whitespace().collect();
            if let Some(allocated_kib) = cols.get(6).and_then(|col| parse_vmmap_size_kib(col)) {
                if cols[0] == "TOTAL" {
                    live_malloc_kib = Some(allocated_kib);
                    break;
                }
                // A single malloc zone can be listed without a TOTAL row.
                *live_malloc_kib.get_or_insert(0.0) += allocated_kib;
            }
        }
    }
    match (footprint_kib, live_malloc_kib) {
        (Some(fp), Some(ml)) => Some((fp, ml)),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn current_macos_live_malloc_kib() -> Option<f64> {
    current_macos_footprint_and_malloc_kib().map(|(_, ml)| ml)
}

#[cfg(target_os = "macos")]
fn assert_macos_mappings_reclaimed() {
    let pid = std::process::id().to_string();
    let summary_out = Command::new("vmmap")
        .args(["-summary", &pid])
        .output()
        .expect("run vmmap -summary");
    assert!(summary_out.status.success(), "vmmap -summary failed");
    let summary_text = String::from_utf8_lossy(&summary_out.stdout);
    let jit_lines: Vec<&str> = summary_text
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with("JS JIT") || trimmed.starts_with("JIT ")
        })
        .collect();
    assert!(
        jit_lines.is_empty(),
        "expected all MAP_JIT regions unmapped after isolate drops, found: {jit_lines:?}"
    );

    let full_out = Command::new("vmmap").arg(&pid).output().expect("run vmmap");
    assert!(full_out.status.success(), "vmmap failed");
    let full_text = String::from_utf8_lossy(&full_out.stdout);
    let pdmp_lines: Vec<&str> = full_text
        .lines()
        .filter(|line| line.contains(".pdmp"))
        .collect();
    assert!(
        pdmp_lines.is_empty(),
        "expected all .pdmp mappings unmapped after isolate drops, found: {pdmp_lines:?}"
    );

    let live_malloc_kib = current_macos_live_malloc_kib().expect("read final live malloc KiB");
    println!(
        "[A03] post_drop_verify live_malloc_kib={live_malloc_kib:.1} pdmp_mappings=0 jit_regions=0"
    );
    assert!(
        live_malloc_kib < 4096.0,
        "expected post-drop live malloc < 4096 KiB, got {live_malloc_kib:.1} KiB"
    );
}

#[cfg(target_os = "linux")]
fn assert_linux_mappings_reclaimed() {
    let maps = fs::read_to_string("/proc/self/maps").expect("read /proc/self/maps");
    let pdmp_lines: Vec<&str> = maps.lines().filter(|line| line.contains(".pdmp")).collect();
    assert!(
        pdmp_lines.is_empty(),
        "expected all .pdmp mappings unmapped after isolate drops, found: {pdmp_lines:?}"
    );
    let jit_lines: Vec<&str> = maps
        .lines()
        .filter(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            cols.len() == 5 && cols[1] == "r-xp"
        })
        .collect();
    assert!(
        jit_lines.is_empty(),
        "expected all anonymous executable JIT regions unmapped after isolate drops, found: {jit_lines:?}"
    );
    let rss = current_rss_kib().unwrap_or(0);
    println!("[A03] post_drop_verify rss_kib={rss} pdmp_mappings=0 jit_regions=0");
}

#[cfg(not(target_os = "macos"))]
fn current_rss_kib() -> Option<u64> {
    #[cfg(unix)]
    {
        let out = Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().ok()
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn eval_int(eng: &mut Engine, code: &str) -> i64 {
    eng.eval(code)
        .unwrap_or_else(|e| panic!("eval failed for `{code}`: {e:?}"))
        .as_int()
        .unwrap_or_else(|| panic!("expected int result for `{code}`"))
}

fn case_engine_nogil_8thread_gc_jit_isolation() {
    // 1. Interleaved dual-isolate check on the SAME OS thread (per Codex Phase 1 review):
    // verifies per-isolate JIT cache, bytecode IC, function_def_epoch, and GC stats stay isolated.
    {
        let mut eng_a = Engine::new().expect("init eng_a");
        let mut eng_b = Engine::new().expect("init eng_b");
        eng_a
            .eval(
                "(progn
                   (defun iso-fn (x) (+ x 100))
                   (byte-compile 'iso-fn)
                   (defun iso-loop (n)
                     (let ((i 0) (s 0))
                       (while (< i n)
                         (setq s (+ s (iso-fn i)) i (1+ i)))
                       s))
                   (byte-compile 'iso-loop))",
            )
            .expect("setup eng_a");
        eng_b
            .eval(
                "(progn
                   (defun iso-fn (x) (+ x 200))
                   (byte-compile 'iso-fn)
                   (defun iso-loop (n)
                     (let ((i 0) (s 0))
                       (while (< i n)
                         (setq s (+ s (iso-fn i)) i (1+ i)))
                       s))
                   (byte-compile 'iso-loop))",
            )
            .expect("setup eng_b");

        assert_eq!(eval_int(&mut eng_a, "(iso-loop 100)"), 4950 + 100 * 100);
        assert_eq!(eval_int(&mut eng_b, "(iso-loop 100)"), 4950 + 100 * 200);

        // Redefine `iso-fn` ONLY inside eng_a; eng_b's epoch/IC/cache must stay unaffected.
        eng_a
            .eval("(fset 'iso-fn (byte-compile (lambda (x) (+ x 500))))")
            .expect("redefine iso-fn in eng_a");

        assert_eq!(eval_int(&mut eng_a, "(iso-loop 100)"), 4950 + 100 * 500);
        assert_eq!(eval_int(&mut eng_b, "(iso-loop 100)"), 4950 + 100 * 200);
        let jit_a = eng_a
            .eval("(let ((st (femacs-jit-status))) (list (plist-get st :compiles) (plist-get st :hits)))")
            .expect("jit status a");
        let jit_b = eng_b
            .eval("(let ((st (femacs-jit-status))) (list (plist-get st :compiles) (plist-get st :hits)))")
            .expect("jit status b");
        if let (Value::List(a), Value::List(b)) = (&jit_a, &jit_b) {
            assert!(a[0].as_int().unwrap_or(0) > 0 && a[1].as_int().unwrap_or(0) > 0, "jit_a={jit_a:?}");
            assert!(b[0].as_int().unwrap_or(0) > 0 && b[1].as_int().unwrap_or(0) > 0, "jit_b={jit_b:?}");
        } else {
            panic!("unexpected jit stats: a={jit_a:?} b={jit_b:?}");
        }
        let gc_nb = eval_int(&mut eng_a, "(plist-get (femacs-gc-stats) :nursery-bytes)");
        assert!(gc_nb > 0, "expected positive nursery-bytes, got {gc_nb}");

        let b_compile_us_before = eval_int(&mut eng_b, "(plist-get (femacs-jit-status) :compile-us)");
        let aot_obj_path = resolve_cache_root(None).join(format!("a01-iso-{}.o", std::process::id()));
        let _ = fs::remove_file(&aot_obj_path);
        let aot_bytes = eval_int(
            &mut eng_a,
            &format!(
                "(femacs-jit-compile-aot 'iso-fn \"{}\")",
                aot_obj_path.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"")
            ),
        );
        let _ = fs::remove_file(&aot_obj_path);
        assert!(aot_bytes > 64, "expected AOT object bytes > 64, got {aot_bytes}");
        assert_eq!(eval_int(&mut eng_a, "(plist-get (femacs-jit-status) :aot-units)"), 1);
        assert_eq!(eval_int(&mut eng_a, "(plist-get (femacs-jit-status) :aot-bytes)"), aot_bytes);
        assert_eq!(eval_int(&mut eng_b, "(plist-get (femacs-jit-status) :aot-units)"), 0);
        assert_eq!(eval_int(&mut eng_b, "(plist-get (femacs-jit-status) :aot-bytes)"), 0);
        assert_eq!(
            eval_int(&mut eng_b, "(plist-get (femacs-jit-status) :compile-us)"),
            b_compile_us_before
        );

        let completed_before =
            eval_int(&mut eng_a, "(plist-get (femacs-worker-status) :completed)");
        let async_aot_path =
            resolve_cache_root(None).join(format!("a01-async-iso-{}.o", std::process::id()));
        let _ = fs::remove_file(&async_aot_path);
        let async_job = eval_int(
            &mut eng_a,
            &format!(
                "(femacs-worker-submit-aot 'iso-fn \"{}\")",
                async_aot_path
                    .to_string_lossy()
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
            ),
        );
        assert!(async_job > 0, "expected positive async AOT job id, got {async_job}");
        let wait_deadline = Instant::now() + std::time::Duration::from_secs(5);
        while Instant::now() < wait_deadline {
            if eval_int(&mut eng_b, "(plist-get (femacs-worker-status) :completed)")
                > completed_before
            {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            eng_b.eval("(femacs-worker-poll)").expect("eng_b poll nil"),
            Value::Nil
        );
        assert_eq!(
            eng_b
                .eval(&format!("(femacs-worker-poll {async_job})"))
                .expect("eng_b targeted poll nil"),
            Value::Nil
        );
        assert_eq!(eval_int(&mut eng_b, "(plist-get (femacs-jit-status) :aot-units)"), 0);
        assert_eq!(eval_int(&mut eng_b, "(plist-get (femacs-jit-status) :aot-bytes)"), 0);
        assert_eq!(
            eval_int(&mut eng_b, "(plist-get (femacs-jit-status) :compile-us)"),
            b_compile_us_before
        );

        let async_bytes = eval_int(
            &mut eng_a,
            &format!(
                "(let* ((res (femacs-worker-poll))
                        (item (car res)))
                   (if (and (= (length res) 1)
                            (= (plist-get item :job) {async_job})
                            (eq (plist-get item :kind) 'aot)
                            (null (plist-get item :error))
                            (> (plist-get item :bytes) 64))
                       (plist-get item :bytes)
                     -1))"
            ),
        );
        let _ = fs::remove_file(&async_aot_path);
        assert!(async_bytes > 64, "eng_a failed to receive async AOT outcome: {async_bytes}");
        assert_eq!(eval_int(&mut eng_a, "(plist-get (femacs-jit-status) :aot-units)"), 2);
        assert_eq!(
            eval_int(&mut eng_a, "(plist-get (femacs-jit-status) :aot-bytes)"),
            aot_bytes + async_bytes
        );
        assert_eq!(eval_int(&mut eng_b, "(plist-get (femacs-jit-status) :aot-units)"), 0);
        assert_eq!(eval_int(&mut eng_b, "(plist-get (femacs-jit-status) :aot-bytes)"), 0);
        assert_eq!(
            eval_int(&mut eng_b, "(plist-get (femacs-jit-status) :compile-us)"),
            b_compile_us_before
        );
    }

    // 2. 8-thread concurrent NoGil GC + JIT + fset isolation stress (A01).
    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::with_capacity(8);
    for tid in 0..8_i64 {
        let b = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let mut eng = Engine::new().expect("init NoGil thread engine");
            let offset = (tid + 1) * 100;
            eng.eval(&format!(
                "(progn
                   (setq lexical-binding t)
                   (defun p1-target (x) (+ x {offset}))
                   (byte-compile 'p1-target)
                   (defun p1-driver (n)
                     (let ((i 0) (acc 0) (clos (lambda (y) (+ y {offset}))))
                       (while (< i n)
                         (let ((cell (cons i acc)))
                           (setq acc (+ (cdr cell) (car cell) (p1-target i) (funcall clos 1))))
                         (setq i (1+ i)))
                       acc))
                   (byte-compile 'p1-driver))"
            ))
            .expect("compile thread functions");

            b.wait();
            // Sum of i + (i + offset) + (1 + offset) for i in 0..n
            // = n*(n-1) + n*(2*offset + 1)
            let n = 1_500_i64;
            let expected_initial = n * (n - 1) + n * (2 * offset + 1);
            for round in 0..4 {
                let got = eval_int(&mut eng, &format!("(p1-driver {n})"));
                assert_eq!(got, expected_initial, "tid={tid} round={round}");
                if round == 1 {
                    eng.eval("(garbage-collect)").expect("explicit gc");
                }
            }

            let new_offset = offset + 17;
            eng.eval(&format!(
                "(fset 'p1-target (byte-compile (lambda (x) (+ x {new_offset}))))"
            ))
            .expect("redefine p1-target");
            let expected_updated = n * (n - 1) + n * (offset + new_offset + 1);
            for round in 0..3 {
                let got = eval_int(&mut eng, &format!("(p1-driver {n})"));
                assert_eq!(got, expected_updated, "tid={tid} post-redef round={round}");
            }

            let compiles = eval_int(&mut eng, "(plist-get (femacs-jit-status) :compiles)");
            let hits = eval_int(&mut eng, "(plist-get (femacs-jit-status) :hits)");
            let nursery_bytes = eval_int(&mut eng, "(plist-get (femacs-gc-stats) :nursery-bytes)");
            assert!(compiles > 0 && hits > 0, "tid={tid} compiles={compiles} hits={hits}");
            assert!(nursery_bytes > 0, "tid={tid} nursery_bytes={nursery_bytes}");
            tid
        }));
    }
    let mut tids: Vec<i64> = handles.into_iter().map(|h| h.join().expect("join a01 thread")).collect();
    tids.sort_unstable();
    assert_eq!(tids, (0..8).collect::<Vec<_>>());
    println!("[A01] 8-thread + dual-isolate interleaved GC+JIT+fset isolation passed");
}

fn detect_physical_cpu_cores() -> usize {
    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu") {
            let mut siblings = std::collections::BTreeSet::new();
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(s) = name.to_str() else { continue };
                let Some(rest) = s.strip_prefix("cpu") else {
                    continue;
                };
                if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                if let Ok(raw) = fs::read_to_string(entry.path().join("topology/thread_siblings_list"))
                {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        siblings.insert(trimmed.to_string());
                    }
                }
            }
            if !siblings.is_empty() {
                return siblings.len();
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("sysctl").args(["-n", "hw.physicalcpu"]).output() {
            if out.status.success() {
                if let Ok(n) = String::from_utf8_lossy(&out.stdout).trim().parse::<usize>() {
                    if n > 0 {
                        return n;
                    }
                }
            }
        }
    }
    thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

fn case_engine_nogil_4core_scaling() {
    let workload_src = "(progn
      (setq lexical-binding t)
      (defun a02-leaf (x) (+ x 3))
      (byte-compile 'a02-leaf)
      (defun a02-run (n)
        (let ((i 0) (acc 0) (f (symbol-function 'a02-leaf)))
          (while (< i n)
            (let ((pair (cons i acc)))
              (setq acc (+ (cdr pair) (car pair) (funcall f i))))
            (setq i (1+ i)))
          acc))
      (byte-compile 'a02-run)
      (a02-run 64))";

    let iters: i64 = if cfg!(debug_assertions) { 400_000 } else { 2_000_000 };
    let expected = iters * (iters - 1) + 3 * iters;

    let mut engines = Vec::with_capacity(4);
    for _ in 0..4 {
        let mut eng = Engine::new().expect("init scaling engine");
        let warm = eval_int(&mut eng, workload_src);
        assert_eq!(warm, 64 * 63 + 3 * 64);
        engines.push(eng);
    }

    // 1-thread serial across 4 pre-warmed independent isolates
    let form = format!("(a02-run {iters})");
    let t0_serial = Instant::now();
    for eng in &mut engines {
        let got = eval_int(eng, &form);
        assert_eq!(got, expected);
    }
    let serial_dur = t0_serial.elapsed();

    // 4-thread parallel across the same 4 independent isolates (measure compute only, matching serial `&mut engines`)
    let start_barrier = Arc::new(Barrier::new(5));
    let done_barrier = Arc::new(Barrier::new(5));
    let mut handles = Vec::with_capacity(4);
    for mut eng in engines {
        let sb = Arc::clone(&start_barrier);
        let db = Arc::clone(&done_barrier);
        let f = form.clone();
        handles.push(thread::spawn(move || {
            sb.wait();
            let got = eval_int(&mut eng, &f);
            db.wait();
            (got, eng)
        }));
    }
    let t0_parallel = Instant::now();
    start_barrier.wait();
    done_barrier.wait();
    let parallel_dur = t0_parallel.elapsed();
    let mut returned_engines = Vec::with_capacity(4);
    for h in handles {
        let (got, eng) = h.join().expect("join scaling worker");
        assert_eq!(got, expected);
        returned_engines.push(eng);
    }
    drop(returned_engines);

    let speedup = serial_dur.as_secs_f64() / parallel_dur.as_secs_f64().max(1e-9);
    println!(
        "[A02-direct] serial_ms={:.2} parallel_ms={:.2} speedup={:.2}x (debug={})",
        serial_dur.as_secs_f64() * 1000.0,
        parallel_dur.as_secs_f64() * 1000.0,
        speedup,
        cfg!(debug_assertions),
    );
    let logical_cpus = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let physical_cores = detect_physical_cpu_cores().min(logical_cpus).max(1);
    let min_speedup = match physical_cores {
        4.. => {
            if cfg!(debug_assertions) {
                2.0
            } else {
                3.0
            }
        }
        3 => {
            if cfg!(debug_assertions) {
                1.6
            } else {
                2.2
            }
        }
        2 => {
            if cfg!(debug_assertions) {
                1.3
            } else {
                1.6
            }
        }
        _ => 0.5,
    };
    assert!(
        speedup >= min_speedup,
        "4-core NoGil direct scaling below threshold: {speedup:.2}x < {min_speedup:.2}x"
    );

    // Ensure warm `.pdmp` exists so `std-task-parallel-map` workers isolate cleanly without 4x cold boot cost.
    let cache_root = resolve_cache_root(None);
    let layout = ensure_unpacked(&cache_root).expect("unpack stdlib cache for A02");
    if !is_compatible_dump_file(&layout.pdmp_path) {
        let mut cold_builder = Engine::init(
            EngineConfig::cold_stdlib()
                .with_cache_dir(&cache_root)
                .with_concurrency(ConcurrencyMode::NoGil),
        )
        .expect("cold init to warm pdmp for A02");
        let _ = cold_builder.eval("(+ 1 2)").expect("cold pre-dump eval for A02");
        cold_builder
            .dump_image(&layout.pdmp_path)
            .expect("dump warm pdmp for A02");
    }

    // Real A02 entry: time `std-task-parallel-map` with 1 worker vs 4 workers on identical hot
    // byte-compiled `funcall` + `cons` + JIT workload across 16 work-stealing chunks and assert
    // exact numeric outputs.
    let pmap_items: usize = 16;
    let pmap_iters: i64 = if cfg!(debug_assertions) { 300_000 } else { 1_000_000 };
    // Per iteration: (i+3) + (i+5) + (i+6) + (i+10) = 4*i + 24 => sum = 2*n*(n-1) + 24*n = 2*n*n + 22*n.
    let pmap_expected = 2 * pmap_iters * pmap_iters + 22 * pmap_iters;
    let mut pool_eng = Engine::new().expect("init std-task scaling engine");
    pool_eng
        .eval(
            "(progn
               (setq lexical-binding t)
               (require 'std/task)
               (defun a02-map-hot (n)
                 (let ((f (lambda (x) (+ x 3)))
                       (g (lambda (x) (+ x 5)))
                       (i 0)
                       (acc 0))
                   (while (< i n)
                     (let ((c (cons (funcall f i) (funcall g i))))
                       (setq acc (+ acc (car c) (cdr c) (funcall f (car c)) (funcall g (cdr c)))))
                     (setq i (1+ i)))
                   acc))
               (byte-compile 'a02-map-hot))",
        )
        .expect("setup a02-map-hot");

    let items_form = format!("(make-list {pmap_items} {pmap_iters})");
    let t0_w1 = Instant::now();
    let res_w1 = pool_eng
        .eval(&format!("(std-task-parallel-map #'a02-map-hot {items_form} 1)"))
        .expect("std-task-parallel-map 1 worker");
    let dur_w1 = t0_w1.elapsed();
    let expected_vec = vec![Value::Int(pmap_expected); pmap_items];
    assert_eq!(res_w1, Value::List(expected_vec.clone()), "1-worker result mismatch");

    let t0_w4 = Instant::now();
    let res_w4 = pool_eng
        .eval(&format!("(std-task-parallel-map #'a02-map-hot {items_form} 4)"))
        .expect("std-task-parallel-map 4 workers");
    let dur_w4 = t0_w4.elapsed();
    assert_eq!(res_w4, Value::List(expected_vec), "4-worker result mismatch");

    let pmap_speedup = dur_w1.as_secs_f64() / dur_w4.as_secs_f64().max(1e-9);
    println!(
        "[A02] std-task-parallel-map w1_ms={:.2} w4_ms={:.2} speedup={:.2}x (min={:.2}x physical_cores={} logical_cpus={} debug={})",
        dur_w1.as_secs_f64() * 1000.0,
        dur_w4.as_secs_f64() * 1000.0,
        pmap_speedup,
        min_speedup,
        physical_cores,
        logical_cpus,
        cfg!(debug_assertions),
    );
    assert!(
        pmap_speedup >= min_speedup,
        "4-core NoGil std-task-parallel-map scaling below threshold: {pmap_speedup:.2}x < {min_speedup:.2}x"
    );
}

fn case_engine_nogil_200_lifecycle_zero_leak() {
    let run_one_round = "(progn
      (let ((f (byte-compile (lambda (x) (+ x 7))))
            (i 0)
            (s 0))
        (while (< i 3000)
          (let ((c (cons i s)))
            (setq s (+ (cdr c) (car c) (funcall f i))))
          (setq i (1+ i)))
        (list s
              (plist-get (femacs-jit-status) :compiles)
              (plist-get (femacs-gc-stats) :nursery-bytes))))";

    // Step 1: Ensure a warm `.pdmp` exists in cache so 200-round lifecycle covers warm `.pdmp`
    // mapping + teardown cleanly without paying 200x cold bootstrap time.
    let cache_root = resolve_cache_root(None);
    let layout = ensure_unpacked(&cache_root).expect("unpack stdlib cache for A03");
    if !is_compatible_dump_file(&layout.pdmp_path) {
        let mut cold_builder = Engine::init(
            EngineConfig::cold_stdlib()
                .with_cache_dir(&cache_root)
                .with_concurrency(ConcurrencyMode::NoGil),
        )
        .expect("cold init to warm pdmp for A03");
        let _ = cold_builder.eval("(+ 1 2)").expect("cold pre-dump eval");
        cold_builder
            .dump_image(&layout.pdmp_path)
            .expect("dump warm pdmp for A03");
    }

    // Warmup 5 rounds on warm `.pdmp`.
    for _ in 0..5 {
        let mut eng = Engine::new().expect("warmup lifecycle engine");
        assert_eq!(eng.booted_from_dump(), Ok(true), "expected warm pdmp boot");
        let _ = eng.eval(run_one_round).expect("warmup eval");
    }

    #[cfg(target_os = "macos")]
    {
        let mut mid_fp = Vec::new();
        let mut tail_fp = Vec::new();
        let mut mid_malloc = Vec::new();
        let mut tail_malloc = Vec::new();
        for round in 0..200_usize {
            {
                let mut eng = Engine::new().expect("lifecycle 200 engine");
                let res = eng.eval(run_one_round).expect("lifecycle eval");
                if round == 0 {
                    assert_eq!(eng.booted_from_dump(), Ok(true));
                    if let Value::List(items) = &res {
                        assert!(items[1].as_int().unwrap_or(0) > 0, "JIT must compile in round 0");
                        assert!(items[2].as_int().unwrap_or(0) > 0, "Nursery must init in round 0");
                    }
                }
            }
            let sample = round == 0
                || round == 50
                || (round >= 100 && (round % 10 == 0 || round == 199));
            if sample {
                if let Some((fp, ml)) = current_macos_footprint_and_malloc_kib() {
                    if (100..150).contains(&round) {
                        mid_fp.push(fp);
                        mid_malloc.push(ml);
                    } else if round >= 150 {
                        tail_fp.push(fp);
                        tail_malloc.push(ml);
                    }
                    if round % 50 == 0 || round == 199 {
                        println!("[A03-warm] round={round} footprint_kib={fp:.1} live_malloc_kib={ml:.1}");
                    }
                }
            }
        }

        if !mid_fp.is_empty() && !tail_fp.is_empty() {
            let avg_mid_fp = mid_fp.iter().sum::<f64>() / mid_fp.len() as f64;
            let avg_tail_fp = tail_fp.iter().sum::<f64>() / tail_fp.len() as f64;
            let fp_growth_kib = avg_tail_fp - avg_mid_fp;
            let avg_mid_ml = mid_malloc.iter().sum::<f64>() / mid_malloc.len() as f64;
            let avg_tail_ml = tail_malloc.iter().sum::<f64>() / tail_malloc.len() as f64;
            let ml_growth_kib = avg_tail_ml - avg_mid_ml;
            println!(
                "[A03] warm_200 footprint avg_100_150={avg_mid_fp:.1} KiB avg_150_200={avg_tail_fp:.1} KiB growth={fp_growth_kib:.1} KiB; live_malloc avg_100_150={avg_mid_ml:.1} KiB avg_150_200={avg_tail_ml:.1} KiB growth={ml_growth_kib:.1} KiB"
            );
            assert!(
                fp_growth_kib < 2048.0,
                "200-round warm Engine lifecycle dirty footprint leaked >= 2 MiB: growth={fp_growth_kib:.1} KiB"
            );
            assert!(
                ml_growth_kib < 2048.0,
                "200-round warm Engine lifecycle live malloc leaked >= 2 MiB: growth={ml_growth_kib:.1} KiB"
            );
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let mut mid_rss = Vec::new();
        let mut tail_rss = Vec::new();
        for round in 0..200_usize {
            {
                let mut eng = Engine::new().expect("lifecycle 200 engine");
                let res = eng.eval(run_one_round).expect("lifecycle eval");
                if round == 0 {
                    assert_eq!(eng.booted_from_dump(), Ok(true));
                    if let Value::List(items) = &res {
                        assert!(items[1].as_int().unwrap_or(0) > 0, "JIT must compile in round 0");
                        assert!(items[2].as_int().unwrap_or(0) > 0, "Nursery must init in round 0");
                    }
                }
            }
            if round >= 100 {
                if let Some(rss) = current_rss_kib() {
                    if round < 150 {
                        mid_rss.push(rss);
                    } else {
                        tail_rss.push(rss);
                    }
                    if round % 25 == 0 || round == 199 {
                        println!("[A03-warm] round={round} rss_kib={rss}");
                    }
                }
            } else if round % 50 == 0 {
                if let Some(rss) = current_rss_kib() {
                    println!("[A03-warm] round={round} rss_kib={rss}");
                }
            }
        }

        if !mid_rss.is_empty() && !tail_rss.is_empty() {
            let avg_mid = mid_rss.iter().sum::<u64>() as f64 / mid_rss.len() as f64;
            let avg_tail = tail_rss.iter().sum::<u64>() as f64 / tail_rss.len() as f64;
            let growth_kib = avg_tail - avg_mid;
            println!(
                "[A03] warm_200 avg_100_150={avg_mid:.1} KiB avg_150_200={avg_tail:.1} KiB growth={growth_kib:.1} KiB"
            );
            assert!(
                growth_kib < 2048.0,
                "200-round warm Engine lifecycle leaked >= 2 MiB: growth={growth_kib:.1} KiB"
            );
        }
    }

    // Step 2: Also verify 12-round cold-boot Engine create/JIT/GC/drop lifecycle stability.
    let mut cold_first: Vec<f64> = Vec::new();
    let mut cold_second: Vec<f64> = Vec::new();
    for round in 0..12_usize {
        {
            let mut eng = Engine::init(
                EngineConfig::cold_stdlib()
                    .with_cache_dir(&cache_root)
                    .with_concurrency(ConcurrencyMode::NoGil),
            )
            .expect("cold lifecycle engine");
            assert_eq!(eng.booted_from_dump(), Ok(false));
            let _ = eng.eval(run_one_round).expect("cold lifecycle eval");
        }
        #[cfg(target_os = "macos")]
        let sample_kib = current_macos_live_malloc_kib();
        #[cfg(not(target_os = "macos"))]
        let sample_kib = current_rss_kib().map(|v| v as f64);
        if let Some(val) = sample_kib {
            if round < 6 {
                cold_first.push(val);
            } else {
                cold_second.push(val);
            }
        }
    }
    if !cold_first.is_empty() && !cold_second.is_empty() {
        let avg_a = cold_first.iter().sum::<f64>() / cold_first.len() as f64;
        let avg_b = cold_second.iter().sum::<f64>() / cold_second.len() as f64;
        let cold_growth_kib = avg_b - avg_a;
        #[cfg(target_os = "macos")]
        println!(
            "[A03] cold_12 live_malloc avg_0_6={avg_a:.1} KiB avg_6_12={avg_b:.1} KiB growth={cold_growth_kib:.1} KiB"
        );
        #[cfg(not(target_os = "macos"))]
        println!(
            "[A03] cold_12 avg_0_6={avg_a:.1} KiB avg_6_12={avg_b:.1} KiB growth={cold_growth_kib:.1} KiB"
        );
        assert!(
            cold_growth_kib < 2048.0,
            "12-round cold Engine lifecycle leaked >= 2 MiB: growth={cold_growth_kib:.1} KiB"
        );
    }
    #[cfg(target_os = "macos")]
    assert_macos_mappings_reclaimed();
    #[cfg(target_os = "linux")]
    assert_linux_mappings_reclaimed();
}

fn case_engine_phase2_gc_slot_escape_and_minor_reclaim() {
    let mut eng = Engine::new().expect("init engine");
    let ok = eval_int(
        &mut eng,
        "(progn
           (require 'bytecomp)
           (defun p2-it-eph (n)
             (let ((lexical-binding t))
               (eval `(let ((f (lambda (x) (+ x 1))) (i 0) (s 0))
                        (while (< i ,n)
                          (setq s (funcall f s) i (1+ i)))
                        s)
                     t)))
           (garbage-collect)
           (femacs-gc-reset-stats)
           (let ((t0 gc-elapsed)
                 (g0 gcs-done))
             (p2-it-eph 60000)
             (let* ((st (femacs-gc-stats))
                    (nbytes (plist-get st :nursery-bytes))
                    (reclaimed (plist-get st :minor-reclaimed))
                    (promoted (plist-get st :minor-promoted))
                    (maj (plist-get st :major-completed))
                    (dt (- gc-elapsed t0))
                    (dg (- gcs-done g0))
                    (ratio (if (> (+ reclaimed promoted) 0)
                               (/ (float reclaimed) (+ reclaimed promoted))
                             0.0)))
               (unless (and (= nbytes 1048576)
                            (>= (plist-get st :minor-count) 1)
                            (>= ratio 0.98)
                            (= maj 0)
                            (= dg 0)
                            (> dt 0.0))
                 (error \"phase2 minor reclaim check failed: %S dt=%S dg=%S\" st dt dg))))
           (defvar p2-it-bunbind nil)
           (garbage-collect)
           (let ((old-vec (make-vector 4 nil))
                 (old-cons (cons nil nil))
                 (old-sym (make-symbol \"p2-it-sym\"))
                 (old-swp (make-symbol \"p2-it-swp\")))
             (aset old-vec 1 old-sym)
             (aset old-vec 2 old-swp)
             (garbage-collect)
             (let ((mk1 (byte-compile (lambda (v) (aset v 0 (cons 101 202)))))
                   (mk2 (byte-compile (lambda (c) (setcar c (cons 303 404)))))
                   (mk3 (byte-compile (lambda (s) (set s (cons 505 606)))))
                   (mk4 (byte-compile (lambda ()
                                        (setq p2-it-bunbind (cons 707 808))
                                        (let ((p2-it-bunbind 'shadowed))
                                          p2-it-bunbind))))
                   (mk5 (byte-compile (lambda (s)
                                        (let ((symbols-with-pos-enabled t))
                                          (put (position-symbol s 1) 'p2-prop (cons 909 919)))))))
               (funcall mk1 old-vec)
               (funcall mk2 old-cons)
               (funcall mk3 old-sym)
               (funcall mk4)
               (funcall mk5 old-swp))
             (femacs-gc-reset-stats)
             (p2-it-eph 150000)
             (let ((st2 (femacs-gc-stats)))
               (unless (and (equal (aref old-vec 0) '(101 . 202))
                            (equal (car old-cons) '(303 . 404))
                            (equal (symbol-value old-sym) '(505 . 606))
                            (equal p2-it-bunbind '(707 . 808))
                            (equal (get old-swp 'p2-prop) '(909 . 919))
                            (>= (plist-get st2 :minor-count) 3))
                 (error \"phase2 slot escape check failed: %S\" st2)))
             (let ((saved-nil-plist (copy-sequence (symbol-plist nil))))
               (unwind-protect
                   (progn
                     (setplist nil (list 'p2-nil-prop (cons 111 222)))
                     (p2-it-eph 100000)
                     (let ((gc-cons-threshold 80000)
                           (i 0)
                           (keep nil))
                       (while (< i 5000)
                         (setq keep (cons (make-vector 64 nil) keep)
                               i (1+ i)))
                       (setq keep nil)
                       (let ((j 0))
                         (while (< j 180000)
                           (cons j j)
                           (setq j (1+ j)))))
                     (unless (equal (get nil 'p2-nil-prop) '(111 . 222))
                       (error \"phase2 nil plist escape check failed\")))
                 (setplist nil saved-nil-plist)))
             (let ((p2-it-ctrl (make-vector 1000000 nil))
                   (p2-it-large (make-vector 1000001 nil))
                   (p2-it-fresh nil))
               (garbage-collect)
               (let ((store-ctrl (lambda () (aset p2-it-ctrl 999999 (cons 1000000 1000001)) nil))
                     (store-large (lambda () (aset p2-it-large 1000000 (cons 2000000 2000001)) nil))
                     (store-fresh (lambda () (setq p2-it-fresh (make-vector 1000001 (cons 4000000 4000001))) nil))
                     (store-major (lambda () (aset p2-it-large 1000000 (cons 3000000 3000001)) nil)))
                 (funcall store-ctrl)
                 (funcall store-large)
                 (funcall store-fresh)
                 (femacs-gc-reset-stats)
                 (p2-it-eph 150000)
                 (let ((st3 (femacs-gc-stats)))
                   (unless (and (equal (aref p2-it-ctrl 999999) '(1000000 . 1000001))
                                (equal (aref p2-it-large 1000000) '(2000000 . 2000001))
                                (equal (aref p2-it-fresh 1000000) '(4000000 . 4000001))
                                (>= (plist-get st3 :minor-count) 7)
                                (= (plist-get st3 :major-completed) 0))
                     (error \"phase2 large vector minor escape failed: %S\" st3)))
                 (setq p2-it-fresh nil)
                 (garbage-collect)
                 (funcall store-major)
                 (femacs-gc-reset-stats)
                 (let ((gc-cons-threshold 20000)
                       (gc-cons-percentage 0.01)
                       (keep nil)
                       (k 0))
                   (while (and (< k 200000) (= (plist-get (femacs-gc-stats) :major-completed) 0))
                     (setq keep (cons (cons k k) keep)
                           k (1+ k)))
                   (ignore keep))
                 (unless (and (>= (plist-get (femacs-gc-stats) :major-completed) 1)
                              (equal (aref p2-it-large 1000000) '(3000000 . 3000001)))
                   (error \"phase2 large vector incremental major trace failed\"))))
             (defvar p2-mut-args nil)
             (let ((p2-mut-args nil))
               (setq p2-mut-args (list '+ '(progn (setcar (cdr (cdr p2-mut-args)) 40) 1) 2))
               (unless (eql (eval p2-mut-args) 41)
                 (error \"phase2 mutable MANY form failed: %S\" p2-mut-args))
               (setq p2-mut-args (list 'cons '(progn (setcar (cdr (cdr p2-mut-args)) 40) 1) 2))
               (unless (equal (eval p2-mut-args) '(1 . 40))
                 (error \"phase2 mutable fixed-arity form failed: %S\" p2-mut-args))
               (setq p2-mut-args (list 'cons '(progn (setcar (cdr (cdr p2-mut-args)) (list 'cons 40 50)) (cons 1 2)) 2))
               (unless (equal (eval p2-mut-args) '((1 . 2) 40 . 50))
                 (error \"phase2 mutable fixed-arity cons-root form failed: %S\" p2-mut-args)))
             (garbage-collect)
             (femacs-gc-reset-stats)
             (let* ((gc-cons-threshold most-positive-fixnum)
                    (n 33500)
                    (marker (cons 71 83))
                    (vectors (make-vector n nil)))
               (dotimes (i n)
                 (aset vectors i (vector marker)))
               (let ((minors (plist-get (femacs-gc-stats) :minor-count)))
                 (unless (and (<= 1 minors 4)
                              (eq (aref (aref vectors 0) 0) marker)
                              (eq (aref (aref vectors (1- n)) 0) marker)
                              (equal marker '(71 . 83)))
                   (error \"retained vectors retriggered minor GC: %S\" minors))))
             1))",
    );
    assert_eq!(ok, 1);
}

fn case_engine_minor_gc_bitmap_survivors() {
    let mut eng = Engine::new().expect("init engine");
    let sum = eval_int(
        &mut eng,
        r#"(progn
             (garbage-collect)
             (femacs-gc-reset-stats)
             (let ((gc-cons-threshold most-positive-fixnum)
                   (keep (make-vector 8192 nil))
                   (sum 0))
               (dotimes (i (length keep))
                 (aset keep i (cons i nil)))
               (dotimes (round 5)
                 (dotimes (i 70000) (cons i round))
                 (dotimes (i (length keep))
                   (setcdr (aref keep i) (cons (+ i round) round))))
               (dotimes (i (length keep))
                 (let ((item (aref keep i)))
                   (unless (and (= (car item) i) (= (cadr item) (+ i 4)) (= (cddr item) 4))
                     (error "A nursery edge changed at %d" i))
                   (setq sum (+ sum (cadr item)))))
               (let ((stats (femacs-gc-stats)))
                 (unless (and (>= (plist-get stats :minor-count) 5)
                              (>= (plist-get stats :minor-reclaimed) 250000)
                              (> (plist-get stats :minor-promoted) 0)
                              (zerop (plist-get stats :major-completed)))
                   (error "Expected nursery reclamation and promotion: %S" stats)))
               sum))"#,
    );
    assert_eq!(sum, 33_583_104);
}

fn case_engine_phase3_jit_ic_leaf_osr_and_gc_aba() {
    let mut eng = Engine::new().expect("init engine");
    let ok = eval_int(
        &mut eng,
        "(progn
           (require 'bytecomp)
           (require 'cl-lib)
           (let ((run-check
                  (lambda (enable-jit)
                    (femacs-jit-set-enabled enable-jit)
                    ;; Lexical closure & direct defun calls + polymorphic site
                    (defalias 'p3-it-helper (byte-compile (lambda (x) (+ x 3))))
                    (let ((drv-lex (byte-compile (lambda (f n)
                                                   (let ((i 0) (s 0))
                                                     (while (< i n)
                                                       (setq s (+ s (funcall f i))
                                                             i (1+ i)))
                                                     s))))
                          (drv-dir (byte-compile (lambda (n)
                                                   (let ((i 0) (s 0))
                                                     (while (< i n)
                                                       (setq s (+ s (p3-it-helper i))
                                                             i (1+ i)))
                                                     s))))
                          (f1 (byte-compile (lambda (x) (+ x 3))))
                          (f2 (byte-compile (lambda (x) (* x 2)))))
                      (unless (= (funcall drv-lex f1 400) (+ (/ (* 399 400) 2) 1200))
                        (error \"phase3 lexical funcall failed\"))
                      (unless (= (funcall drv-lex f2 400) (* (/ (* 399 400) 2) 2))
                        (error \"phase3 polymorphic switch failed\"))
                      (unless (= (funcall drv-dir 400) (+ (/ (* 399 400) 2) 1200))
                        (error \"phase3 direct defun failed\"))
                      ;; fset & advice invalidation
                      (fset 'p3-it-helper (byte-compile (lambda (x) (+ x 5))))
                      (unless (= (funcall drv-dir 400) (+ (/ (* 399 400) 2) 2000))
                        (error \"phase3 fset invalidation failed\"))
                      (defun p3-it-adv (v) (+ v 1))
                      (advice-add 'p3-it-helper :filter-return #'p3-it-adv)
                      (unless (= (funcall drv-dir 10) (+ (/ (* 9 10) 2) 60))
                        (error \"phase3 advice-add invalidation failed\"))
                      (advice-remove 'p3-it-helper #'p3-it-adv)
                      ;; Bignum overflow deopt
                      (let ((ovf-drv (byte-compile (lambda (f v)
                                                     (let ((i 0) (r nil))
                                                       (while (< i 300)
                                                         (setq r (funcall f v) i (1+ i)))
                                                       r)))))
                        (funcall ovf-drv f1 1)
                        (unless (= (funcall ovf-drv f1 most-positive-fixnum)
                                   (+ most-positive-fixnum 3))
                          (error \"phase3 add overflow deopt failed\"))
                        (funcall ovf-drv f2 2)
                        (unless (= (funcall ovf-drv f2 most-positive-fixnum)
                                   (* most-positive-fixnum 2))
                          (error \"phase3 mul overflow deopt failed\")))
                      ;; A tiny lexical call site may be cached before its callee compiles.
                      (when enable-jit
                        (let* ((drv (byte-compile (lambda (fn x) (funcall fn x))))
                               (leaf (byte-compile (lambda (x) (+ x 3))))
                               (code (aref leaf 1)))
                          (femacs-jit-compile drv)
                          (garbage-collect)
                          (let ((misses (plist-get (femacs-jit-status) :ic-misses)))
                            (dotimes (_ 8)
                              (unless (= (funcall drv leaf 10) 13)
                                (error \"phase3 cold tiny leaf result changed\")))
                            (unless (= (plist-get (femacs-jit-status) :ic-misses) (1+ misses))
                              (error \"phase3 cold tiny leaf kept probing the JIT cache\")))
                          (aset (aref leaf 2) 0 40)
                          (unless (= (funcall drv leaf 10) 50)
                            (error \"phase3 cold tiny leaf cached a constant value\"))
                          (aset code 2 #o132)
                          (unless (= (funcall drv leaf 10) -30)
                            (error \"phase3 cold tiny leaf ignored bytecode mutation\"))))
                      ;; Two-argument bitwise subrs use guarded fixnums and the generic fallback.
                      (let ((bit-drv (byte-compile (lambda (fn x y) (funcall fn x y))))
                            (wide (ash 1 80)))
                        (when enable-jit
                          (unless (femacs-jit-compile bit-drv)
                            (error \"phase3 bitwise driver did not compile\")))
                        (dolist (entry '((logand 6) (logior -1) (logxor -7)))
                          (let ((fn (car entry)) (expected (cadr entry)))
                            (funcall bit-drv fn -2 7)
                            (unless (= (funcall bit-drv fn -2 7) expected)
                              (error \"phase3 tagged fixnum result wrong: %s\" fn))
                            (unless (= (funcall bit-drv fn wide -1) (funcall fn wide -1))
                              (error \"phase3 bitwise bignum fallback failed: %s\" fn))
                            (unless (condition-case nil (progn (funcall bit-drv fn 1.5 7) nil)
                                      (wrong-type-argument t))
                              (error \"phase3 invalid bitwise argument accepted: %s\" fn))))
                        (fset 'p3-it-bitwise (symbol-function 'logand))
                        (funcall bit-drv 'p3-it-bitwise 6 3)
                        (unless (= (funcall bit-drv 'p3-it-bitwise 6 3) 2)
                          (error \"phase3 bitwise alias failed\"))
                        (fset 'p3-it-bitwise (lambda (_x _y) 99))
                        (unless (= (funcall bit-drv 'p3-it-bitwise 6 3) 99)
                          (error \"phase3 bitwise alias reused invalidated cache\")))
                      ;; The switch consumes both operands on every verified successor.
                      (let* ((table (make-hash-table :test 'eq :size 2))
                             ;; dup; constant 0; switch; then four constant/return pairs.
                             (fn (make-byte-code
                                  #x101 (unibyte-string #o211 #o300 #o267
                                                       #o301 #o207 #o302 #o207
                                                       #o303 #o207 #o304 #o207)
                                  (vector table 'miss 'first 'second 'new-target) 3))
                             (hash-calls 0))
                        (puthash 'a 5 table)
                        (puthash 'b 7 table)
                        (when enable-jit (femacs-jit-compile fn))
                        (let ((hits (plist-get (femacs-jit-status) :hits)))
                          (unless (equal (mapcar fn '(a b other)) '(first second miss))
                            (error \"phase3 switch successors failed\"))
                          (when (and enable-jit (<= (plist-get (femacs-jit-status) :hits) hits))
                            (error \"phase3 switch did not enter native code\")))
                        (puthash 'a 7 table)
                        (unless (eq (funcall fn 'a) 'second)
                          (error \"phase3 switch ignored the live destination\"))
                        (puthash 'a 9 table)
                        (unless (eq (funcall fn 'a) 'new-target)
                          (error \"phase3 switch did not resume at the unseen destination\"))
                        (let ((equal-table (make-hash-table :test 'equal)))
                          (puthash (copy-sequence \"string-key\") 5 equal-table)
                          (puthash '(compound key) 9 equal-table)
                          (aset (aref fn 2) 0 equal-table)
                          (unless (and (eq (funcall fn (copy-sequence \"string-key\")) 'first)
                                       (eq (funcall fn (list 'compound 'key)) 'new-target))
                            (error \"phase3 switch lost equal semantics\")))
                        (define-hash-table-test 'p3-it-switch-test #'eq
                          (lambda (_key) (setq hash-calls (1+ hash-calls)) 0))
                        (let ((custom (make-hash-table :test 'p3-it-switch-test)))
                          (puthash 'a 7 custom)
                          (aset (aref fn 2) 0 custom)
                          (setq hash-calls 0)
                          (unless (and (eq (funcall fn 'a) 'second) (= hash-calls 1))
                            (error \"phase3 switch repeated a Lisp hash callback\"))))
                      ;; A jump table that lost leading entries must still reach the
                      ;; surviving tail; the packed scan only covers exact tables.
                      (let* ((table (make-hash-table :test 'eq :size 4))
                             ;; dup; constant 0; switch; then five constant/return pairs.
                             (fn (make-byte-code
                                  #x101 (unibyte-string #o211 #o300 #o267
                                                       #o301 #o207 #o302 #o207
                                                       #o303 #o207 #o304 #o207
                                                       #o305 #o207)
                                  (vector table 'miss 'first 'second 'third 'fourth) 3)))
                        (puthash 'a 5 table)
                        (puthash 'b 7 table)
                        (puthash 'c 9 table)
                        (puthash 'd 11 table)
                        (when enable-jit (femacs-jit-compile fn))
                        (remhash 'a table)
                        (remhash 'b table)
                        (unless (equal (mapcar fn '(a b c d other))
                                       '(miss miss third fourth miss))
                          (error \"phase3 switch lost surviving entries after deletion\"))
                        (remhash 'c table)
                        (unless (eq (funcall fn 'd) 'fourth)
                          (error \"phase3 switch lost its last surviving entry\"))
                        (remhash 'd table)
                        (unless (eq (funcall fn 'c) 'miss)
                          (error \"phase3 switch matched an emptied jump table\")))
                      ;; A single live entry is looked up without the packed scan.
                      (let* ((table (make-hash-table :test 'eq :size 1))
                             (fn (make-byte-code
                                  #x101 (unibyte-string #o211 #o300 #o267
                                                       #o301 #o207 #o302 #o207)
                                  (vector table 'miss 'first) 3)))
                        (puthash 'a 5 table)
                        (when enable-jit (femacs-jit-compile fn))
                        (unless (and (eq (funcall fn 'a) 'first)
                                     (eq (funcall fn 'b) 'miss))
                          (error \"phase3 switch failed a single-entry table\"))
                        (remhash 'a table)
                        (unless (eq (funcall fn 'a) 'miss)
                          (error \"phase3 switch matched a cleared single-entry table\")))
                      ;; clrhash leaves the capacity but no live entries.
                      (let* ((table (make-hash-table :test 'eq :size 2))
                             (fn (make-byte-code
                                  #x101 (unibyte-string #o211 #o300 #o267
                                                       #o301 #o207 #o302 #o207
                                                       #o303 #o207)
                                  (vector table 'miss 'first 'second) 3)))
                        (puthash 'a 5 table)
                        (puthash 'b 7 table)
                        (when enable-jit (femacs-jit-compile fn))
                        (clrhash table)
                        (unless (equal (mapcar fn '(a b other)) '(miss miss miss))
                          (error \"phase3 switch matched a cleared jump table\")))
                      (let* ((table (make-hash-table :test 'eql))
                             ;; On t, switch jumps back to sub1 with the new counter.
                             (loop-fn (make-byte-code
                                       #x101 (unibyte-string #o123 #o211 #o300 #o126
                                                            #o301 #o267 #o207)
                                       (vector 0 table) 3))
                             (osr-hits (plist-get (femacs-jit-status) :osr-hits)))
                        (puthash t 0 table)
                        (unless (= (funcall loop-fn 3000) 0)
                          (error \"phase3 switch backedge result failed\"))
                        (when (and enable-jit
                                   (<= (plist-get (femacs-jit-status) :osr-hits) osr-hits))
                          (error \"phase3 switch backedge did not enter OSR\")))
                      ;; Mutable constants vector & in-place mutable bytecode string (JIT=t & JIT=nil)
                      (let ((mut-c (byte-compile (lambda (x) (+ x 3))))
                            (mut-drv (byte-compile (lambda (fn x)
                                                     (let ((i 0) (r 0))
                                                       (while (< i 900)
                                                         (setq r (funcall fn x) i (1+ i)))
                                                       r)))))
                        (unless (= (funcall mut-drv mut-c 10) 13)
                          (error \"phase3 mut-c before failed\"))
                        (unless (= (funcall mut-c 10) 13)
                          (error \"phase3 mut-c direct before failed\"))
                        (aset (aref mut-c 2) 0 40)
                        (unless (and (= (funcall mut-drv mut-c 10) 50)
                                     (= (funcall mut-c 10) 50))
                          (error \"phase3 mutable constants failed jit=%S\" enable-jit))
                        (aset (aref mut-c 2) 0 3.5)
                        (unless (and (= (funcall mut-drv mut-c 10) 13.5)
                                     (= (funcall mut-c 10) 13.5))
                          (error \"phase3 mutable constants float deopt failed jit=%S\" enable-jit)))
                      (let ((mut-b (byte-compile (lambda (x) (+ x 3))))
                            (mut-b-drv (byte-compile (lambda (fn x)
                                                       (let ((i 0) (r 0))
                                                         (while (< i 900)
                                                           (setq r (funcall fn x) i (1+ i)))
                                                         r)))))
                        (unless (and (= (funcall mut-b-drv mut-b 10) 13)
                                     (= (funcall mut-b 10) 13))
                          (error \"phase3 mut-b before failed\"))
                        (unless (= (aref (aref mut-b 1) 2) 92)
                          (error \"unexpected bytecode opcode at index 2\"))
                        ;; Replace Bplus (0134 = 92) with Bdiff (0132 = 90): (- x 3)
                        (aset (aref mut-b 1) 2 90)
                        (unless (and (= (funcall mut-b-drv mut-b 10) 7)
                                     (= (funcall mut-b 10) 7))
                          (error \"phase3 mutable bytecode string failed jit=%S\" enable-jit)))
                      ;; On-stack mid-frame bytecode mutation (Tier-1 regular, IC-full caller, OSR loop, direct aset)
                      (let* ((ref-sub (byte-compile (lambda (x hook) (funcall hook) (- x 3))))
                             (f (byte-compile (lambda (x hook) (funcall hook) (+ x 3))))
                             (c1 (aref f 1))
                             (c2 (aref ref-sub 1))
                             (diff-idx nil)
                             (hook-calls 0))
                        (unless (and (equal (aref f 2) (aref ref-sub 2))
                                     (= (length c1) (length c2)))
                          (error \"phase3 on-stack regular setup mismatch\"))
                        (let ((k 0))
                          (while (< k (length c1))
                            (unless (= (aref c1 k) (aref c2 k))
                              (setq diff-idx k))
                            (setq k (1+ k))))
                        (when enable-jit
                          (femacs-jit-compile f))
                        (let ((r1 (funcall f 10 (lambda ()
                                                  (setq hook-calls (1+ hook-calls))
                                                  (aset (aref f 1) diff-idx (aref c2 diff-idx)))))
                              (r2 (funcall f 10 #'ignore)))
                          (unless (and (= r1 7) (= r2 7) (= hook-calls 1))
                            (error \"phase3 on-stack regular deopt failed jit=%S r1=%S r2=%S hooks=%S\"
                                   enable-jit r1 r2 hook-calls))))
                      (let* ((ref-sub (byte-compile (lambda (x hook) (ignore (funcall hook 0)) (- x 3))))
                             (outer (byte-compile (lambda (x hook) (ignore (funcall hook 0)) (+ x 3))))
                             (inner (byte-compile (lambda (cb) (funcall cb) 0)))
                             (c1 (aref outer 1))
                             (c2 (aref ref-sub 1))
                             (diff-idx nil)
                             (hook-calls 0)
                             (drv (byte-compile (lambda (fn a b)
                                                  (let ((i 0) (r 0))
                                                    (while (< i 30)
                                                      (setq r (funcall fn a b) i (1+ i)))
                                                    r)))))
                        (let ((k 0))
                          (while (< k (length c1))
                            (unless (= (aref c1 k) (aref c2 k))
                              (setq diff-idx k))
                            (setq k (1+ k))))
                        (funcall drv outer 10 (lambda (_) (funcall inner #'ignore)))
                        (let ((r1 (funcall outer 10
                                           (lambda (_)
                                             (setq hook-calls (1+ hook-calls))
                                             (funcall inner (lambda ()
                                                              (aset (aref outer 1) diff-idx (aref c2 diff-idx)))))))
                              (r2 (funcall outer 10 (lambda (_) (funcall inner #'ignore)))))
                          (unless (and (= r1 7) (= r2 7) (= hook-calls 1))
                            (error \"phase3 on-stack ic-full deopt failed jit=%S r1=%S r2=%S hooks=%S\"
                                   enable-jit r1 r2 hook-calls))))
                      (let* ((osr-sub (byte-compile (lambda (n hook)
                                                      (let ((i 0) (res 0))
                                                        (while (< i n)
                                                          (when (= i 700) (funcall hook))
                                                          (setq res (- i 3))
                                                          (setq i (1+ i)))
                                                        res))))
                             (osr-f (byte-compile (lambda (n hook)
                                                    (let ((i 0) (res 0))
                                                      (while (< i n)
                                                        (when (= i 700) (funcall hook))
                                                        (setq res (+ i 3))
                                                        (setq i (1+ i)))
                                                      res))))
                             (c1 (aref osr-f 1))
                             (c2 (aref osr-sub 1))
                             (diff-idx nil)
                             (osr-hooks 0)
                             (st-before (femacs-jit-status)))
                        (unless (and (equal (aref osr-f 2) (aref osr-sub 2))
                                     (= (length c1) (length c2)))
                          (error \"phase3 on-stack osr setup mismatch\"))
                        (let ((k 0))
                          (while (< k (length c1))
                            (unless (= (aref c1 k) (aref c2 k))
                              (setq diff-idx k))
                            (setq k (1+ k))))
                        (let ((r1 (funcall osr-f 1300 (lambda ()
                                                        (setq osr-hooks (1+ osr-hooks))
                                                        (aset (aref osr-f 1) diff-idx (aref c2 diff-idx)))))
                              (st-after (femacs-jit-status))
                              (r2 (funcall osr-f 1300 #'ignore)))
                          (unless (and (= r1 1296)
                                       (= r2 1296)
                                       (= osr-hooks 1)
                                       (or (not enable-jit)
                                           (> (plist-get st-after :osr-hits)
                                              (plist-get st-before :osr-hits))))
                            (error \"phase3 on-stack osr deopt failed jit=%S r1=%S r2=%S hooks=%S before=%S after=%S\"
                                   enable-jit r1 r2 osr-hooks st-before st-after))))
                      (let* ((ref-sub (byte-compile (lambda (x code idx byte) (aset code idx byte) (- x 3))))
                             (direct-f (byte-compile (lambda (x code idx byte) (aset code idx byte) (+ x 3))))
                             (c1 (aref direct-f 1))
                             (c2 (aref ref-sub 1))
                             (diff-idx nil))
                        (let ((k 0))
                          (while (< k (length c1))
                            (unless (= (aref c1 k) (aref c2 k))
                              (setq diff-idx k))
                            (setq k (1+ k))))
                        (when enable-jit
                          (femacs-jit-compile direct-f))
                        (unless (and (= (funcall direct-f 10 c1 diff-idx (aref c2 diff-idx)) 7)
                                     (= (funcall direct-f 10 c1 diff-idx (aref c2 diff-idx)) 7))
                          (error \"phase3 direct aset self-modifying deopt failed jit=%S\" enable-jit)))))))
             (funcall run-check t)
             (funcall run-check nil)
             (femacs-jit-set-enabled t)
             (let ((threshold (plist-get (femacs-jit-status) :threshold)))
               (when (<= 2 threshold 64)
                 ;; A non-tiny target must still promote through the ordinary Tier 1 counter.
                 (let ((caller (byte-compile (lambda (f x) (funcall f x))))
                       (target (byte-compile (lambda (x) (+ (* x 2) 12)))))
                   (garbage-collect)
                   (femacs-jit-compile caller)
                   (let ((compiled (plist-get (femacs-jit-status) :compiles)))
                     (unless (and (= (funcall caller target 1) 14)
                                  (= (plist-get (femacs-jit-status) :compiles) compiled))
                       (error \"phase3 native caller compiled a cold IC target\"))
                     (dotimes (_ threshold)
                       (unless (= (funcall caller target 2) 16)
                         (error \"phase3 native caller changed its IC target result\")))
                     (unless (> (plist-get (femacs-jit-status) :compiles) compiled)
                       (error \"phase3 native caller did not promote a hot IC target\"))))))
             ;; A rejected target retains the normal call path without reopening its IC.
             (let ((threshold (plist-get (femacs-jit-status) :threshold)))
               (when (<= 2 threshold 64)
                 (defalias 'p3-it-rejected
                   (byte-compile (lambda (x)
                                   (catch 'p3-it-rejection
                                     (if (< x 0)
                                         (throw 'p3-it-rejection 7)
                                       (+ x 4))))))
                 (let ((caller (byte-compile
                                (lambda (n x)
                                  (let ((i 0) (sum 0))
                                    (while (< i n)
                                      (setq sum (+ sum (p3-it-rejected x))
                                            i (1+ i)))
                                    sum))))
                       (gc-cons-threshold most-positive-fixnum))
                   (garbage-collect)
                   (femacs-jit-compile caller)
                   (let ((bailouts (plist-get (femacs-jit-status) :bailouts))
                         (warmup (+ threshold 2)))
                     (unless (= (funcall caller warmup -1) (* warmup 7))
                       (error \"phase3 rejected target lost its catch handler\"))
                     (unless (> (plist-get (femacs-jit-status) :bailouts) bailouts)
                       (error \"phase3 test target was not rejected\")))
                   (let* ((misses (plist-get (femacs-jit-status) :ic-misses))
                          (result (funcall caller 64 10))
                          (delta (- (plist-get (femacs-jit-status) :ic-misses) misses)))
                     (unless (= result 896)
                       (error \"phase3 rejected target changed its result\"))
                     ;; Status collection and the surrounding evaluator share the counter.
                     (unless (< delta 4)
                       (error \"phase3 native caller kept retrying a rejected target: %S misses\" delta)))
                   (garbage-collect)
                   (unless (= (funcall caller 1 -1) 7)
                     (error \"phase3 rejected target failed after GC\"))
                   (fset 'p3-it-rejected (byte-compile (lambda (x) (+ x 40))))
                   (unless (= (funcall caller 1 10) 50)
                     (error \"phase3 rejected inline cache did not follow fset\")))))
             ;; Dynamic 1-arg leaf + variable-watcher bailout + mutable constants/arglist
             (defvar p3-it-watch 0)
             (defvar p3-it-other 0)
             (let ((watched 0)
                   (dyn-fn (byte-compile (eval '(lambda (p3-it-watch) (+ p3-it-watch 3)) nil)))
                   (drv (byte-compile (lambda (f n)
                                        (let ((i 0) (s 0))
                                          (while (< i n)
                                            (setq s (+ s (funcall f i)) i (1+ i)))
                                          s)))))
               (unless (= (funcall drv dyn-fn 400) (+ (/ (* 399 400) 2) 1200))
                 (error \"phase3 dyn leaf failed\"))
               (let ((w (lambda (_s _v op _w) (when (eq op 'let) (setq watched (1+ watched))))))
                 (add-variable-watcher 'p3-it-watch w)
                 (unwind-protect
                     (progn
                       (unless (= (funcall drv dyn-fn 400) (+ (/ (* 399 400) 2) 1200))
                         (error \"phase3 dyn leaf under watcher failed\"))
                       (unless (= watched 400)
                         (error \"phase3 watcher bailout count=%S\" watched)))
                   (remove-variable-watcher 'p3-it-watch w)))
               ;; Mutate dynamic leaf constant slot 3 -> 40
               (let ((consts (aref dyn-fn 2))
                     (c-idx 0))
                 (while (< c-idx (length consts))
                   (when (eql (aref consts c-idx) 3)
                     (aset consts c-idx 40))
                   (setq c-idx (1+ c-idx))))
               (unless (= (funcall drv dyn-fn 10) (+ (/ (* 9 10) 2) 400))
                 (error \"phase3 dyn leaf mutable constants failed\"))
               ;; Mutate arglist car p3-it-watch -> p3-it-other; IC must bail cleanly and read dynamic p3-it-watch
               (setcar (aref dyn-fn 0) 'p3-it-other)
               (let ((p3-it-watch 99))
                 (unless (= (funcall drv dyn-fn 1) 139)
                   (error \"phase3 dyn leaf mutated arglist failed\"))))
             ;; OSR while + cl-return + throw + unwind-protect + VarSet young escape
             (let ((osr-ret (byte-compile (lambda (n)
                                            (cl-block out
                                              (let ((i 0))
                                                (while (< i n)
                                                  (when (= i 400) (cl-return-from out (+ i 9)))
                                                  (setq i (1+ i)))
                                                -1)))))
                   (osr-uwp (byte-compile (lambda (n fn)
                                            (unwind-protect
                                                (let ((i 0))
                                                  (while (< i n)
                                                    (when (= i 400) (throw 'p3-tag 'caught))
                                                    (setq i (1+ i))))
                                              (funcall fn)))))
                   (cleaned 0))
               (unless (= (funcall osr-ret 900) 409)
                 (error \"phase3 osr cl-return failed\"))
               (unless (eq (catch 'p3-tag (funcall osr-uwp 900 (lambda () (setq cleaned (1+ cleaned)))))
                           'caught)
                 (error \"phase3 osr throw failed\"))
               (unless (= cleaned 1)
                 (error \"phase3 osr unwind-protect failed\")))
             (defvar p3-it-esc nil)
             (femacs-gc-reset-stats)
             (let ((osr-esc (byte-compile (lambda (n)
                                            (let ((i 0))
                                              (while (< i n)
                                                (setq p3-it-esc (cons i (+ i 1)))
                                                (setq i (1+ i))))))))
               (funcall osr-esc 350000)
               (unless (>= (plist-get (femacs-gc-stats) :minor-count) 5)
                 (error \"phase3 osr varset minor-count < 5\"))
               (garbage-collect)
               (unless (equal p3-it-esc '(349999 . 350000))
                 (error \"phase3 osr varset escape corrupted\")))
             ;; Post-Major-GC ABA + active JIT frame GC
             (let ((drv (byte-compile (lambda (f n)
                                        (let ((i 0) (s 0))
                                          (while (< i n)
                                            (setq s (+ s (funcall f 1)) i (1+ i)))
                                          s)))))
               (funcall drv (byte-compile (lambda (x) (+ x 3))) 400)
               (dotimes (_ 60) (byte-compile (lambda (x) (+ x 77))))
               (garbage-collect)
               (unless (= (funcall drv (byte-compile (lambda (x) (+ x 8))) 400) 3600)
                 (error \"phase3 post-gc ABA mismatch\")))
             (defun p3-it-gc-inner (i)
               (if (= (% i 150) 0) (progn (garbage-collect) (+ i 1)) (+ i 1)))
             (byte-compile 'p3-it-gc-inner)
             (let ((outer (byte-compile (lambda (n)
                                          (let ((i 0) (s 0))
                                            (while (< i n)
                                              (setq s (+ s (p3-it-gc-inner i)) i (1+ i)))
                                            s)))))
               (unless (= (funcall outer 450) (+ (/ (* 449 450) 2) 450))
                 (error \"phase3 gc inside active jit frame failed\")))
             1))",
    );
    assert_eq!(ok, 1);
}

fn case_engine_jit_fixnums_and_generic_calls() {
    let mut eng = Engine::new().expect("engine");
    let result = eval_int(
        &mut eng,
        r#"(progn
             (femacs-jit-set-enabled t)
             (let ((sum (byte-compile (lambda (n initial)
                                        (let ((acc initial))
                                          (dotimes (i n) (setq acc (+ acc i)))
                                          acc))))
                   (caller (byte-compile (lambda (fn arg) (funcall fn arg))))
                   (inc (byte-compile (lambda (x) (1+ x))))
                   (dec (byte-compile (lambda (x) (1- x))))
                   (neg (byte-compile (lambda (x) (- x))))
                   (diff (byte-compile (lambda (x y) (- x y))))
                   (target (make-symbol "native-generic-call")))
               (dolist (fn (list sum caller inc dec neg diff)) (femacs-jit-compile fn))
               (let ((hi most-positive-fixnum) (lo most-negative-fixnum))
                 (unless (and (= (funcall inc hi) (+ hi 1))
                              (= (funcall dec lo) (- lo 1))
                              (= (funcall neg lo) (- lo))
                              (= (funcall diff hi -1) (+ hi 1))
                              (= (funcall diff lo 1) (- lo 1))
                              (= (funcall sum 1000 -1) 499499)
                              (= (funcall sum 4 hi) (+ hi 6))
                              (= (funcall sum 0 3.5) 3.5)
                              (= (funcall sum 4 3.5) 9.5))
                   (error "native fixnum or fused sum result changed")))
               (fset target (symbol-function 'length))
               (garbage-collect)
               (let ((arg '(a b c)) (misses (plist-get (femacs-jit-status) :ic-misses)))
                 (dotimes (_ 32)
                   (unless (= (funcall caller target arg) 3)
                     (error "generic native call result changed")))
                 (unless (= (plist-get (femacs-jit-status) :ic-misses) (1+ misses))
                   (error "generic native call repeated IC resolution"))
                 (fset target (lambda (_arg) 17))
                 (unless (= (funcall caller target arg) 17)
                   (error "generic native call ignored redefinition")))
               ;; Verify &optional / &rest JIT execution, wna, and active bytecode mutation deopt
               (let* ((opt-fn (byte-compile (lambda (a &optional b &rest rest)
                                              (list a b rest))))
                      (hook-fn (byte-compile (lambda (x &optional hook)
                                               (when hook (funcall hook))
                                               (+ x 3))))
                      (sub-hook (byte-compile (lambda (x &optional hook)
                                                (when hook (funcall hook))
                                                (- x 3))))
                      (op-fn (byte-compile
                              (lambda (s1 s2 sym alist n vec)
                                (let ((symbols-with-pos-enabled t))
                                  (list (symbolp sym)
                                        (symbolp (position-symbol sym 1))
                                        (assq sym alist)
                                        (member 'b '(a b c))
                                        (nthcdr 1 '(x y z))
                                        (elt vec n)
                                        (string= s1 s2)
                                        (string< s1 s2)))))))
                 (dolist (fn (list opt-fn hook-fn op-fn)) (femacs-jit-compile fn))
                 (unless (and (equal (funcall opt-fn 1) '(1 nil nil))
                              (equal (funcall opt-fn 1 2) '(1 2 nil))
                              (equal (funcall opt-fn 1 2 3 4) '(1 2 (3 4)))
                              (eq (condition-case nil (funcall opt-fn) (wrong-number-of-arguments 'wna)) 'wna))
                   (error "&optional/&rest JIT result mismatch"))
                 (unless (equal (funcall op-fn "ab" "ac" 'k '((a . 1) (k . 9)) 1 [10 20 30])
                                '(t t (k . 9) (b c) (y z) 20 nil t))
                   (error "new JIT opcodes mismatch"))
                 ;; Direct subr IC NonLocalExit unwind test (SUBR_FIXED and SUBR_MANY)
                 (let ((subr-caller (byte-compile (lambda (v) (list (length v) (concat v v))))))
                   (femacs-jit-compile subr-caller)
                   (dotimes (_ 3)
                     (unless (equal (funcall subr-caller "ab") '(2 "abab"))
                       (error "subr IC call mismatch")))
                   (unless (eq (condition-case nil (funcall subr-caller 42) (wrong-type-argument 'wta)) 'wta)
                     (error "subr IC error unwind mismatch")))
                 ;; Mid-frame bytecode mutation deopt on &optional JIT closure
                 (let* ((code (copy-sequence (aref hook-fn 1)))
                        (alt (aref sub-hook 1))
                        (res (funcall hook-fn 10 (lambda ()
                                                   (dotimes (i (length alt))
                                                     (aset (aref hook-fn 1) i (aref alt i)))))))
                   (unless (and (= res 7) (= (funcall hook-fn 10) 7))
                     (error "expected active &optional deopt to return 7, got %S" res))
                   (ignore-errors code)))
               42))"#,
    );
    assert_eq!(result, 42);
}

fn case_engine_pdmp_stale_fingerprint_invalidation_and_warm_gc_jit() {
    let cache_root = resolve_cache_root(None).join("stale-fp-check");
    let _ = fs::remove_dir_all(&cache_root);
    let layout = ensure_unpacked(&cache_root).expect("unpack stdlib cache for stale fp");

    // 1. A `.pdmp` with matching magic but stale 32-byte VM build fingerprint must be rejected
    // cleanly by `is_compatible_dump_file` and cause `AutoCache` to cold-boot safely.
    let mut stale_bytes = b"DUMPEDGNUEMACS\x00\x00".to_vec();
    stale_bytes.extend_from_slice(&[0xAAu8; 32]);
    stale_bytes.extend_from_slice(&[0u8; 64]);
    fs::write(&layout.pdmp_path, stale_bytes).expect("write stale-fingerprint pdmp");
    assert!(!is_compatible_dump_file(&layout.pdmp_path));

    let mut cold_eng = Engine::init(
        EngineConfig::default()
            .with_cache_dir(&cache_root)
            .with_concurrency(ConcurrencyMode::NoGil),
    )
    .expect("AutoCache must cold-boot cleanly when pdmp fingerprint is stale");
    assert_eq!(cold_eng.booted_from_dump(), Ok(false));
    cold_eng
        .dump_image(&layout.pdmp_path)
        .expect("dump fresh compatible pdmp");
    assert!(is_compatible_dump_file(&layout.pdmp_path));
    drop(cold_eng);

    // 2. Next `AutoCache` boot restores warm `.pdmp` and activates per-isolate GC + JIT + No-GIL workers.
    let mut warm_eng = Engine::init(
        EngineConfig::default()
            .with_cache_dir(&cache_root)
            .with_concurrency(ConcurrencyMode::NoGil),
    )
    .expect("AutoCache boots warm compatible pdmp");
    assert_eq!(warm_eng.booted_from_dump(), Ok(true));

    let val = eval_int(
        &mut warm_eng,
        "(progn
           (require 'bytecomp)
           (let ((f (byte-compile (lambda (x) (+ x 5))))
                 (drv (byte-compile (lambda (fn n)
                                      (let ((i 0) (s 0))
                                        (while (< i n)
                                          (setq s (+ s (car (cons (funcall fn i) nil)))
                                                i (1+ i)))
                                        s)))))
             (funcall drv f 120000)))",
    );
    let expected = 120000_i64 * 119999 / 2 + 120000 * 5;
    assert_eq!(val, expected);

    let st = warm_eng.runtime_stats();
    assert!(st.nursery_bytes > 0, "expected initialized nursery in warm isolate: {st:?}");
    assert!(st.minor_count > 0, "expected minor GC collections in warm isolate: {st:?}");
    assert!(st.jit_enabled, "expected Cranelift JIT enabled in warm isolate: {st:?}");
    assert!(st.jit_compiles > 0, "expected JIT compilations in warm isolate: {st:?}");
    assert!(st.jit_hits > 0, "expected JIT hits in warm isolate: {st:?}");

    let par_ok = eval_int(
        &mut warm_eng,
        "(progn
           (setq lexical-binding t)
           (require 'bytecomp)
           (require 'std/task)
           (defun p4-w-work (n)
             (let ((f (lambda (x) (+ x 3))) (i 0) (s 0))
               (while (< i n)
                 (setq s (+ s (car (cons (funcall f i) nil)))
                       i (1+ i)))
               (list s (plist-get (femacs-gc-stats) :minor-count) (plist-get (femacs-jit-status) :compiles))))
           (byte-compile 'p4-w-work)
           (let* ((res (std-task-parallel-map #'p4-w-work (list 40000 40000 40000 40000) 4))
                  (exp (+ (/ (* 40000 39999) 2) (* 40000 3))))
             (dolist (item res)
               (unless (and (= (nth 0 item) exp)
                            (> (nth 1 item) 0)
                            (> (nth 2 item) 0))
                 (error \"warm No-GIL worker GC/JIT check failed: %S\" item)))
             1))",
    );
    assert_eq!(par_ok, 1);
    let _ = fs::remove_dir_all(&cache_root);
}

fn case_engine_phase4_incremental_major_finalizer_and_eval_leaf_gc_order() {
    let mut eng = Engine::new().expect("engine");

    // Drop completed evaluator frames and overwrite dead pointer-shaped stack spills
    // before judging reachability with the conservative stack scanner.
    #[inline(never)]
    fn scrub_conservative_test_stack() {
        let mut buf = [0u64; 512];
        std::hint::black_box(&mut buf);
    }

    // 1. Unreachable finalizer must run exactly once on automatic incremental Major GC
    // (never pinned as a strong root by MajorSeed), and must not re-run on explicit GC.
    assert_eq!(
        eval_int(
            &mut eng,
            "(progn
               (defvar p4-ut-fin-count 0)
               (defun p4-ut-fin-cb () (setq p4-ut-fin-count (1+ p4-ut-fin-count)))
               (setq gc-cons-threshold 1000000 gc-cons-percentage 0.0)
               (garbage-collect)
               (make-finalizer #'p4-ut-fin-cb)
               0)",
        ),
        0,
    );
    scrub_conservative_test_stack();

    let unreachable_ok = eval_int(
        &mut eng,
        "(let ((s 0))
           (eval (cons 'progn (cons '(make-vector 2000000 nil) (make-list 1000 '(+ 1 3)))))
           (setq s (eval (cons 'progn (cons '(make-vector 2000000 nil) (make-list 1000 '(+ 1 3))))))
           (let ((maj (plist-get (femacs-gc-stats) :major-completed))
                 (before-explicit p4-ut-fin-count))
             (garbage-collect)
             (let ((after-explicit p4-ut-fin-count))
               (unless (and (>= maj 1) (= before-explicit 1) (= after-explicit 1) (= s 4))
                 (error \"unexpected unreachable finalizer counts: maj=%S before=%S after=%S s=%S\"
                        maj before-explicit after-explicit s))
               1)))",
    );
    assert_eq!(unreachable_ok, 1);

    // 2. Strongly-referenced finalizer must stay alive across automatic Major GC,
    // then run exactly once when dropped in a separate evaluation.
    let while_live = eval_int(
        &mut eng,
        "(progn
           (defvar p4-ut-live-count 0)
           (defun p4-ut-live-cb () (setq p4-ut-live-count (1+ p4-ut-live-count)))
           (setq gc-cons-threshold 1000000 gc-cons-percentage 0.0)
           (garbage-collect)
           (defvar p4-ut-keep (make-finalizer #'p4-ut-live-cb))
           (eval (cons 'progn (cons '(make-vector 2000000 nil) (make-list 1000 '(+ 1 3)))))
           (eval (cons 'progn (cons '(make-vector 2000000 nil) (make-list 1000 '(+ 1 3)))))
           p4-ut-live-count)",
    );
    assert_eq!(while_live, 0, "live finalizer ran unexpectedly before release");

    assert_eq!(eval_int(&mut eng, "(progn (setq p4-ut-keep nil) 0)"), 0);
    scrub_conservative_test_stack();

    let live_ok = eval_int(
        &mut eng,
        "(progn
           (eval (cons 'progn (cons '(make-vector 2000000 nil) (make-list 1000 '(+ 1 3)))))
           (eval (cons 'progn (cons '(make-vector 2000000 nil) (make-list 1000 '(+ 1 3)))))
           (let ((after-auto p4-ut-live-count))
             (garbage-collect)
             (unless (and (= after-auto 1) (= p4-ut-live-count 1))
               (error \"unexpected live->dead finalizer counts: live=%S auto=%S explicit=%S\"
                      0 after-auto p4-ut-live-count))
             1))",
    );
    assert_eq!(live_ok, 1);

    // 3. eval_sub leaf fast path must yield to normal rooted eval_sub when GC is pending so
    // callbacks/finalizers/post-gc-hook run BEFORE reading operator/variables and with backtrace.
    let leaf_gc_ok = eval_int(
        &mut eng,
        "(progn
           (setq lexical-binding nil)
           (defvar p4-leaf-x 10)
           (defvar p4-leaf-fin-k nil)
           (defvar p4-leaf-hook-k nil)
           (defvar p4-leaf-fin-runs 0)
           (defvar p4-leaf-hook-runs 0)
           (defun p4-leaf-find-k ()
             (let ((found nil))
               (mapbacktrace
                (lambda (evald func args _flags)
                  (when (and (null found)
                             (null evald)
                             (eq func '+)
                             (consp args)
                             (eq (car args) 'p4-leaf-x)
                             (integerp (cadr args)))
                    (setq found (cadr args)))))
               found))
           (defun p4-leaf-fin-cb ()
             (setq p4-leaf-fin-runs (1+ p4-leaf-fin-runs))
             (let ((k (p4-leaf-find-k)))
               (when (integerp k)
                 (setq p4-leaf-fin-k k
                       p4-leaf-x 10000))))
           (defun p4-leaf-hook-cb ()
             (setq p4-leaf-hook-runs (1+ p4-leaf-hook-runs))
             (let ((k (p4-leaf-find-k)))
               (when (integerp k)
                 (setq p4-leaf-hook-k k
                       p4-leaf-x (+ p4-leaf-x 500)))))
           (let ((forms nil) (k 999) (expr nil))
             (while (>= k 0)
               (setq forms (cons (list '+ 'p4-leaf-x k) forms)
                     k (1- k)))
             (setq expr (cons 'list (cons '(make-vector 2000000 nil) forms)))
             (setq gc-cons-threshold 1000000 gc-cons-percentage 0.0)
             (garbage-collect)
             (setq p4-leaf-x 10
                   p4-leaf-fin-k nil
                   p4-leaf-hook-k nil
                   p4-leaf-fin-runs 0
                   p4-leaf-hook-runs 0)
             (make-finalizer #'p4-leaf-fin-cb)
             nil
             (let ((post-gc-hook (list #'p4-leaf-hook-cb)))
               (let ((xs (eval expr)))
                 (unless (and (= p4-leaf-fin-runs 1)
                              (= p4-leaf-hook-runs 1)
                              (integerp p4-leaf-fin-k)
                              (eql p4-leaf-hook-k p4-leaf-fin-k)
                              (eql (nth (1+ p4-leaf-fin-k) xs) (+ 10500 p4-leaf-fin-k))
                              (or (= p4-leaf-fin-k 0)
                                  (eql (nth p4-leaf-fin-k xs) (+ 10 (1- p4-leaf-fin-k)))))
                   (error \"leaf GC order regression: fin-runs=%S hook-runs=%S fin-k=%S hook-k=%S prev=%S cur=%S x=%S\"
                          p4-leaf-fin-runs p4-leaf-hook-runs p4-leaf-fin-k p4-leaf-hook-k
                          (and (integerp p4-leaf-fin-k) (> p4-leaf-fin-k 0) (nth p4-leaf-fin-k xs))
                          (and (integerp p4-leaf-fin-k) (nth (1+ p4-leaf-fin-k) xs))
                          p4-leaf-x))
                 1))))",
    );
    assert_eq!(leaf_gc_ok, 1);
}

fn main() {
    if let Ok(case) = env::var(TEST_ENV_KEY) {
        match case.as_str() {
            "engine_minimal_no_charsets" => case_engine_minimal_no_charsets(),
            "engine_new_roundtrips_and_call" => case_engine_new_roundtrips_and_call(),
            "engine_register_fn_and_bytes_roundtrip" => {
                case_engine_register_fn_and_bytes_roundtrip()
            }
            "engine_error_variants" => case_engine_error_variants(),
            "engine_corrupt_pdmp_fallback_bad_magic" => {
                case_engine_corrupt_pdmp_fallback_bad_magic()
            }
            "engine_corrupt_pdmp_fallback_corrupt_body" => {
                case_engine_corrupt_pdmp_fallback_corrupt_body()
            }
            #[cfg(unix)]
            "engine_rpc_unix_pair" => case_engine_rpc_unix_pair(),
            "engine_rpc_tcp_loopback" => case_engine_rpc_tcp_loopback(),
            "engine_nogil_multi_thread_parallel_and_gc_stress" => {
                case_engine_nogil_multi_thread_parallel_and_gc_stress()
            }
            "engine_nogil_send_across_threads" => case_engine_nogil_send_across_threads(),
            "engine_nogil_std_task_chan_sync" => case_engine_nogil_std_task_chan_sync(),
            "engine_nogil_lifecycle_no_fd_leak" => case_engine_nogil_lifecycle_no_fd_leak(),
            "engine_gil_mode_preserves_single_init" => case_engine_gil_mode_preserves_single_init(),
            "engine_nogil_8thread_gc_jit_isolation" => case_engine_nogil_8thread_gc_jit_isolation(),
            "engine_nogil_4core_scaling" => case_engine_nogil_4core_scaling(),
            "engine_nogil_200_lifecycle_zero_leak" => case_engine_nogil_200_lifecycle_zero_leak(),
            "engine_phase2_gc_slot_escape_and_minor_reclaim" => {
                case_engine_phase2_gc_slot_escape_and_minor_reclaim()
            }
            "engine_minor_gc_bitmap_survivors" => case_engine_minor_gc_bitmap_survivors(),
            "engine_phase3_jit_ic_leaf_osr_and_gc_aba" => {
                case_engine_phase3_jit_ic_leaf_osr_and_gc_aba()
            }
            "engine_jit_fixnums_and_generic_calls" => case_engine_jit_fixnums_and_generic_calls(),
            "engine_pdmp_stale_fingerprint_invalidation_and_warm_gc_jit" => {
                case_engine_pdmp_stale_fingerprint_invalidation_and_warm_gc_jit()
            }
            "engine_phase4_incremental_major_finalizer_and_eval_leaf_gc_order" => {
                case_engine_phase4_incremental_major_finalizer_and_eval_leaf_gc_order()
            }
            other => panic!("unknown integration test case: {other}"),
        }
        return;
    }

    let tmp_root = env::temp_dir().join(format!("lisp-it-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_root);
    let cache_dir = tmp_root.join("cache");
    fs::create_dir_all(&cache_dir).expect("create temp cache dir");

    for case in [
        "engine_minimal_no_charsets",
        "engine_new_roundtrips_and_call",
        "engine_register_fn_and_bytes_roundtrip",
        "engine_error_variants",
        "engine_corrupt_pdmp_fallback_bad_magic",
        "engine_corrupt_pdmp_fallback_corrupt_body",
        #[cfg(unix)]
        "engine_rpc_unix_pair",
        "engine_rpc_tcp_loopback",
        "engine_nogil_multi_thread_parallel_and_gc_stress",
        "engine_nogil_send_across_threads",
        "engine_nogil_std_task_chan_sync",
        "engine_nogil_lifecycle_no_fd_leak",
        "engine_gil_mode_preserves_single_init",
        "engine_nogil_8thread_gc_jit_isolation",
        "engine_nogil_4core_scaling",
        "engine_nogil_200_lifecycle_zero_leak",
        "engine_phase2_gc_slot_escape_and_minor_reclaim",
        "engine_minor_gc_bitmap_survivors",
        "engine_phase3_jit_ic_leaf_osr_and_gc_aba",
        "engine_jit_fixnums_and_generic_calls",
        "engine_pdmp_stale_fingerprint_invalidation_and_warm_gc_jit",
        "engine_phase4_incremental_major_finalizer_and_eval_leaf_gc_order",
    ] {
        println!("running integration subprocess case: {case}");
        spawn_child_case(case, &cache_dir);
    }

    let _ = fs::remove_dir_all(&tmp_root);
    println!("engine_integration: all integration cases passed");
}
