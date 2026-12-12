#![forbid(unsafe_code)]
//! End-to-end integration tests for the standalone `elisp` binary CLI, REPL, pkg, and RPC.

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(feature = "std")]
use std::thread;

fn scrub_cmd_env(cmd: &mut Command) {
    for var in ["EMACSLOADPATH", "EMACSDATA", "EMACSDOC", "EMACSPATH"] {
        cmd.env_remove(var);
    }
}

fn run_bin(bin: &Path, cache_dir: &Path, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .current_dir("/tmp")
        .env("LISP_CACHE_DIR", cache_dir);
    scrub_cmd_env(&mut cmd);
    cmd.output().expect("execute elisp binary")
}

fn test_basic_cli_subcommands(bin: &Path, work_root: &Path, cache_dir: &Path) {
    let ver = run_bin(bin, cache_dir, &["--version"]);
    assert!(ver.status.success(), "{ver:?}");
    assert_eq!(
        String::from_utf8_lossy(&ver.stdout).trim(),
        concat!("elisp ", env!("CARGO_PKG_VERSION"))
    );

    let help = run_bin(bin, cache_dir, &["--help"]);
    assert!(help.status.success(), "{help:?}");
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("elisp <SUBCOMMAND>"), "{help_text}");
    assert!(help_text.contains("--rpc-addr"), "{help_text}");

    let bad = run_bin(bin, cache_dir, &["--unknown-flag-xyz"]);
    assert_eq!(bad.status.code(), Some(2));

    let eval_out = run_bin(bin, cache_dir, &["--no-auto-warm", "eval", "(+ 20 22)"]);
    assert!(eval_out.status.success(), "{eval_out:?}");
    assert_eq!(String::from_utf8_lossy(&eval_out.stdout).trim(), "42");
    assert!(
        eval_out.stderr.is_empty(),
        "cold boot stderr must be silent by default, got: {}",
        String::from_utf8_lossy(&eval_out.stderr)
    );

    let verbose_out = run_bin(
        bin,
        cache_dir,
        &["--no-auto-warm", "--verbose", "eval", "(+ 20 22)"],
    );
    assert!(verbose_out.status.success(), "{verbose_out:?}");
    assert!(
        String::from_utf8_lossy(&verbose_out.stderr).contains("Loading "),
        "--verbose should emit bootstrap load progress: {}",
        String::from_utf8_lossy(&verbose_out.stderr)
    );

    let cache_path = run_bin(bin, cache_dir, &["cache", "path"]);
    assert!(cache_path.status.success(), "{cache_path:?}");
    assert_eq!(
        PathBuf::from(String::from_utf8_lossy(&cache_path.stdout).trim()),
        cache_dir
    );

    let layout = lisp::stdlib_cache::layout_for_root(cache_dir);
    let guard = lisp::stdlib_cache::try_acquire_warm_lock(&layout.version_root)
        .expect("open warm lock")
        .expect("acquire warm lock before first dump");
    let blocked = run_bin(bin, cache_dir, &["cache", "warm"]);
    assert!(!blocked.status.success(), "{blocked:?}");
    assert!(blocked.stdout.is_empty(), "{blocked:?}");
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("cache warm in progress"));
    drop(guard);

    let warm_out = run_bin(bin, cache_dir, &["cache", "warm"]);
    assert!(warm_out.status.success(), "{warm_out:?}");
    // The dump name follows the executable that wrote it, not this test harness.
    let dump_path = PathBuf::from(String::from_utf8_lossy(&warm_out.stdout).trim());
    assert_eq!(dump_path.parent(), Some(layout.version_root.as_path()));
    assert!(lisp::stdlib_cache::is_valid_dump_header(&dump_path));
    assert!(!lisp::stdlib_cache::is_compatible_dump_file(&dump_path));
    let native_load = lisp::Engine::init(lisp::EngineConfig::default().with_bootstrap(
        lisp::BootstrapMode::Custom {
            dump_file: Some(dump_path),
            lisp_dir: None,
            boot_script: None,
            data_dir: None,
        },
    ));
    let error = native_load.err().expect("native loader must reject a different executable's dump");
    assert!(error.to_string().contains("not built for this Emacs executable"), "{error}");

    let guard = lisp::stdlib_cache::try_acquire_warm_lock(&layout.version_root)
        .expect("open warm lock")
        .expect("acquire warm lock after publishing a dump");
    let already_warm = run_bin(bin, cache_dir, &["cache", "warm"]);
    assert!(already_warm.status.success(), "{already_warm:?}");
    assert_eq!(already_warm.stdout, warm_out.stdout);
    drop(guard);

    let warm_gc_out = run_bin(
        bin,
        cache_dir,
        &[
            "--no-auto-warm",
            "eval",
            "(progn (setq gc-cons-threshold 200000) (require 'bytecomp) (garbage-collect) 'warm-gc-ok)",
        ],
    );
    assert!(warm_gc_out.status.success(), "{warm_gc_out:?}");
    assert!(
        String::from_utf8_lossy(&warm_gc_out.stdout).contains("warm-gc-ok"),
        "{warm_gc_out:?}"
    );

    let script = work_root.join("it_script.el");
    fs::write(
        &script,
        "#!elisp run\n(princ (format \"%s|%s\\n\" lexical-binding command-line-args-left))\n",
    )
    .expect("write script");
    let run_out = run_bin(bin, cache_dir, &["run", script.to_str().unwrap(), "a", "b"]);
    assert!(run_out.status.success(), "{run_out:?}");
    assert!(
        String::from_utf8_lossy(&run_out.stdout).contains("t|(a b)"),
        "{run_out:?}"
    );

    let clean_el = work_root.join("clean.el");
    fs::write(
        &clean_el,
        ";;; clean.el -*- lexical-binding: t -*-\n(defun it-ok (x) (+ x 1))\n(provide 'clean)\n",
    )
    .expect("write clean.el");
    let comp_ok = run_bin(bin, cache_dir, &["compile", "--strict", clean_el.to_str().unwrap()]);
    assert!(comp_ok.status.success(), "{comp_ok:?}");
    assert!(work_root.join("clean.elc").is_file());

    let warn_el = work_root.join("warn.el");
    fs::write(
        &warn_el,
        ";;; warn.el -*- lexical-binding: t -*-\n(defun it-warn () (missing-fn-xyz 1))\n(provide 'warn)\n",
    )
    .expect("write warn.el");
    let comp_fail = run_bin(bin, cache_dir, &["compile", "--strict", warn_el.to_str().unwrap()]);
    assert!(!comp_fail.status.success());

    let ert_ok = work_root.join("ert_ok.el");
    fs::write(
        &ert_ok,
        ";;; ert_ok.el -*- lexical-binding: t -*-\n(require 'ert)\n(ert-deftest it-pass () (garbage-collect) (should (= 42 (+ 20 22))))\n",
    )
    .expect("write ert_ok.el");
    let test_ok = run_bin(bin, cache_dir, &["test", ert_ok.to_str().unwrap()]);
    assert!(test_ok.status.success(), "{test_ok:?}");

    let ert_bad = work_root.join("ert_bad.el");
    fs::write(
        &ert_bad,
        ";;; ert_bad.el -*- lexical-binding: t -*-\n(require 'ert)\n(ert-deftest it-fail () (should (= 1 2)))\n",
    )
    .expect("write ert_bad.el");
    let test_bad = run_bin(bin, cache_dir, &["test", ert_bad.to_str().unwrap()]);
    assert!(!test_bad.status.success());

    let digest_out = run_bin(bin, cache_dir, &["exec", "digest", ert_ok.to_str().unwrap()]);
    assert!(digest_out.status.success(), "{digest_out:?}");
    let digest_json: serde_json::Value =
        serde_json::from_slice(&digest_out.stdout).expect("parse digest json");
    assert_eq!(digest_json["schema"], "femacs-test-digest-v1");

    #[cfg(unix)]
    {
        let sup_out = run_bin(bin, cache_dir, &["exec", "supervise", "--", "/bin/echo", "it-sup"]);
        assert!(sup_out.status.success(), "{sup_out:?}");
        let sup_json: serde_json::Value =
            serde_json::from_slice(&sup_out.stdout).expect("parse supervise json");
        assert_eq!(sup_json["schema"], "femacs-test-exec-v1");
        assert_eq!(sup_json["children_reaped"], true);
    }

    let pid = std::process::id().to_string();
    let mem_out = run_bin(bin, cache_dir, &["exec", "mem-tree", &pid]);
    assert!(mem_out.status.success(), "{mem_out:?}");
    let mem_json: serde_json::Value =
        serde_json::from_slice(&mem_out.stdout).expect("parse mem-tree json");
    assert_eq!(mem_json["schema"], "femacs-test-mem-v1");

    let mut pipe_repl = Command::new(bin);
    pipe_repl
        .args(["--no-auto-warm", "repl"])
        .env("LISP_CACHE_DIR", cache_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    scrub_cmd_env(&mut pipe_repl);
    let mut child = pipe_repl.spawn().expect("spawn piped repl");
    {
        let stdin = child.stdin.as_mut().expect("stdin pipe");
        stdin.write_all(b"(+ 19 23)\n").expect("write repl line");
    }
    let repl_out = child.wait_with_output().expect("wait repl");
    assert!(repl_out.status.success(), "{repl_out:?}");
    assert_eq!(String::from_utf8_lossy(&repl_out.stdout).trim(), "42");
}

fn test_cli_rpc_tcp_loopback(bin: &Path, work_root: &Path, cache_dir: &Path) {
    let handler = work_root.join("cli_rpc_handler.el");
    fs::write(
        &handler,
        ";;; cli_rpc_handler.el -*- lexical-binding: t -*-\n\
         (defun femacs-http-handle (req)\n\
           (list (cons 'status 200)\n\
                 (cons 'headers '((\"x-cli\" . \"elisp\")))\n\
                 (cons 'body (format \"%s:%s\" (alist-get 'method req) (alist-get 'path req)))))\n",
    )
    .expect("write cli rpc handler");

    let probe = TcpListener::bind("127.0.0.1:0").expect("probe ephemeral port");
    let addr = probe.local_addr().expect("probe addr");
    drop(probe);

    let mut cmd = Command::new(bin);
    cmd.args([
        "--no-auto-warm",
        "--rpc",
        "http",
        "--rpc-addr",
        &addr.to_string(),
        "--rpc-handler",
        handler.to_str().expect("utf8 handler path"),
    ])
    .env("LISP_CACHE_DIR", cache_dir)
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    scrub_cmd_env(&mut cmd);
    let child = cmd.spawn().expect("spawn rpc server");

    let mut stream = None;
    for _ in 0..80 {
        if let Ok(s) = TcpStream::connect(addr) {
            stream = Some(s);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let mut conn = stream.expect("connect to elisp --rpc-addr listener");
    writeln!(
        conn,
        "{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"http.handle\",\"params\":{{\"method\":\"GET\",\"path\":\"/cli\",\"query\":\"\",\"headers\":[],\"body\":\"\",\"requestId\":\"r7\"}}}}"
    )
    .expect("write rpc request");
    conn.flush().expect("flush rpc request");
    let _ = conn.shutdown(std::net::Shutdown::Write);
    let mut line = String::new();
    BufReader::new(&conn)
        .read_line(&mut line)
        .expect("read rpc response");
    drop(conn);

    let parsed: serde_json::Value = serde_json::from_str(&line).expect("parse rpc json");
    assert_eq!(parsed["id"], 7);
    assert_eq!(parsed["result"]["status"], 200);
    assert_eq!(parsed["result"]["body"], "GET:/cli");

    let out = child.wait_with_output().expect("wait rpc exit");
    assert!(out.status.success(), "{out:?}");
}

#[cfg(feature = "std")]
fn test_init_and_pkg_cli_workflow(bin: &Path, work_dir: &Path, cache_dir: &Path) {
    use lisp::prelude::{Engine, EngineConfig};

    let wf = work_dir.join("pkg-workflow");
    let _ = fs::remove_dir_all(&wf);
    fs::create_dir_all(&wf).unwrap();

    // 1. Local `--path` dependency `local-math`.
    let dep_local = wf.join("local-math");
    let init_local = run_bin(
        bin,
        cache_dir,
        &["init", dep_local.to_str().unwrap(), "--name", "local-math"],
    );
    assert!(init_local.status.success(), "{init_local:?}");
    fs::write(
        dep_local.join("src/local-math.el"),
        ";;; local-math.el -*- lexical-binding: t; -*-\n(defun local-math-double (x) (* 2 x))\n(provide 'local-math)\n",
    )
    .unwrap();

    // 2. Remote `--url` tarball served over localhost HTTP.
    let remote_src = wf.join("remote-fmt-src");
    fs::create_dir_all(remote_src.join("src")).unwrap();
    fs::write(
        remote_src.join("lisp.toml"),
        "[package]\nname = \"remote-fmt\"\nversion = \"0.3.0\"\n",
    )
    .unwrap();
    fs::write(
        remote_src.join("src/remote-fmt.el"),
        ";;; remote-fmt.el -*- lexical-binding: t; -*-\n(defun remote-fmt-tag (n) (format \"val=%d\" n))\n(provide 'remote-fmt)\n",
    )
    .unwrap();

    let mut srv_eng =
        Engine::init(EngineConfig::default().with_cache_dir(cache_dir)).expect("init srv engine");
    let tgz_path = wf.join("remote-fmt.tar.gz");
    let port = srv_eng
        .eval(&format!(
            "(progn
               (require 'std/archive)
               (require 'std/fs)
               (require 'std/http)
               (std-tar-pack {:?} {:?} t)
               (let ((srv (std-http-server-start \"127.0.0.1:0\")))
                 (setq it-pkg-srv-id (gethash \"id\" srv))
                 (gethash \"port\" srv)))",
            remote_src.to_string_lossy(),
            tgz_path.to_string_lossy()
        ))
        .expect("pack and start pkg http server")
        .as_int()
        .expect("pkg server port");

    let tgz_path_str = tgz_path.to_string_lossy().into_owned();
    let srv_thread = thread::spawn(move || {
        for _ in 0..2 {
            srv_eng
                .eval(&format!(
                    "(let ((req (std-http-server-accept it-pkg-srv-id 30000)))
                       (when req
                         (std-http-server-respond
                          it-pkg-srv-id
                          (gethash \"id\" req)
                          200
                          '((\"content-type\" . \"application/gzip\"))
                          (std-fs-read-bytes {:?}))))",
                    tgz_path_str
                ))
                .expect("serve tar.gz");
        }
        srv_eng.eval("(std-http-server-stop it-pkg-srv-id)").unwrap();
    });

    // 3. `elisp init`, `pkg add`, `pkg list`, `pkg update`, `run`, `test`, `pkg remove`.
    let app = wf.join("my-app");
    let run_cli = |args: &[&str], cwd: &Path| {
        let mut c = Command::new(bin);
        scrub_cmd_env(&mut c);
        c.current_dir(cwd)
            .env("LISP_CACHE_DIR", cache_dir)
            .env("LISP_NO_AUTO_WARM", "1")
            .args(args);
        let o = c.output().expect("run cli");
        assert!(
            o.status.success(),
            "cli {:?} failed:\nstdout:\n{}\nstderr:\n{}",
            args,
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr),
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    };

    run_cli(&["init", app.to_str().unwrap(), "--name", "my-app"], &wf);
    run_cli(
        &["pkg", "add", "local-math", "--path", "../local-math"],
        &app,
    );
    let url = format!("http://127.0.0.1:{port}/remote-fmt.tar.gz");
    run_cli(&["pkg", "add", "remote-fmt", "--url", &url], &app);

    let list_out = run_cli(&["pkg", "list"], &app);
    assert!(list_out.contains("local-math"), "{list_out}");
    assert!(list_out.contains("remote-fmt v0.3.0"), "{list_out}");

    run_cli(&["pkg", "update"], &app);
    srv_thread.join().expect("join pkg server");

    fs::write(
        app.join("src/main.el"),
        ";;; main.el -*- lexical-binding: t; -*-\n\
         (require 'local-math)\n\
         (require 'remote-fmt)\n\
         (defun my-app-run (n)\n  \
           (remote-fmt-tag (local-math-double n)))\n\
         (when (not (bound-and-true-p ert--running-tests))\n  \
           (princ (concat (my-app-run 21) \"\\n\")))\n\
         (provide 'main)\n",
    )
    .unwrap();
    fs::write(
        app.join("tests/main-test.el"),
        ";;; main-test.el -*- lexical-binding: t; -*-\n\
         (require 'ert)\n\
         (defvar ert--running-tests t)\n\
         (require 'main)\n\
         (ert-deftest my-app-integration-test ()\n  \
           (should (equal (my-app-run 21) \"val=42\")))\n",
    )
    .unwrap();

    let run_out = run_cli(&["run"], &app);
    assert_eq!(run_out.trim(), "val=42");

    run_cli(&["test"], &app);

    run_cli(&["pkg", "remove", "local-math"], &app);
    assert!(!app.join(".lisp-packages/local-math").exists());
}

fn test_dogfood_v002_regressions(bin: &Path, work_root: &Path, cache_dir: &Path) {
    // 1. Async `make-process` + `accept-process-output` under both no-gil and gil modes.
    for mode in ["no-gil", "gil"] {
        let out = run_bin(
            bin,
            cache_dir,
            &[
                &format!("--concurrency={mode}"),
                "--no-auto-warm",
                "--batch",
                "-Q",
                "--eval",
                "(let* ((buf (generate-new-buffer \" *async-it*\"))
                        (p (let ((process-connection-type nil))
                             (make-process :name \"async-it\"
                                           :buffer buf
                                           :command '(\"/bin/sh\" \"-c\" \"printf 'async-hello\\\\n'\")
                                           :connection-type 'pipe
                                           :noquery t)))
                        (ticks 0))
                   (unwind-protect
                       (progn
                         (while (and (process-live-p p) (< ticks 200))
                           (accept-process-output p 0.025)
                           (setq ticks (1+ ticks)))
                         (princ (format \"%s|%s|%s\"
                                        (process-status p)
                                        (process-exit-status p)
                                        (string-trim (with-current-buffer buf (buffer-string))))))
                     (when (process-live-p p) (ignore-errors (kill-process p)))
                     (when (buffer-live-p buf) (kill-buffer buf))))",
            ],
        );
        assert!(out.status.success(), "mode={mode}: {out:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("exit|0|async-hello")
                && stdout.contains("Process async-it finished"),
            "mode={mode}: {out:?}"
        );
    }

    // 2. `-f batch-byte-compile` forwards trailing operands and honors `byte-compile-error-on-warn`.
    let bc1 = work_root.join("bc1.el");
    let bc2 = work_root.join("bc2.el");
    let bc_warn = work_root.join("bc_warn.el");
    fs::write(
        &bc1,
        ";;; bc1.el -*- lexical-binding: t -*-\n(defun bc1-fn (x) (+ x 1))\n(provide 'bc1)\n",
    )
    .expect("write bc1.el");
    fs::write(
        &bc2,
        ";;; bc2.el -*- lexical-binding: t -*-\n(defun bc2-fn (x) (+ x 2))\n(provide 'bc2)\n",
    )
    .expect("write bc2.el");
    fs::write(
        &bc_warn,
        ";;; bc_warn.el -*- lexical-binding: t -*-\n(defun bc-warn-fn (unused) 1)\n(provide 'bc_warn)\n",
    )
    .expect("write bc_warn.el");

    let bc_ok = run_bin(
        bin,
        cache_dir,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "-f",
            "batch-byte-compile",
            bc1.to_str().unwrap(),
            bc2.to_str().unwrap(),
        ],
    );
    assert!(bc_ok.status.success(), "{bc_ok:?}");
    assert!(work_root.join("bc1.elc").is_file(), "bc1.elc missing");
    assert!(work_root.join("bc2.elc").is_file(), "bc2.elc missing");

    let bc_strict = run_bin(
        bin,
        cache_dir,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "--eval",
            "(setq byte-compile-error-on-warn t)",
            "-f",
            "batch-byte-compile",
            bc_warn.to_str().unwrap(),
        ],
    );
    assert!(
        !bc_strict.status.success(),
        "strict batch-byte-compile must fail on warning: {bc_strict:?}"
    );

    // 3. `emacs-lisp-mode-syntax-table` carries balanced brackets and comments/strings/symbols.
    let syn_out = run_bin(
        bin,
        cache_dir,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "--eval",
            "(with-temp-buffer
               (emacs-lisp-mode)
               (insert \"(let (([key value] entry)) key)\")
               (goto-char 8)
               (let ((end (scan-sexps (point) 1)))
                 (princ (format \"%c%c%c%c%c|%s\"
                                (char-syntax ?\\[)
                                (char-syntax ?\\])
                                (char-syntax ?|)
                                (char-syntax ?\\;)
                                (char-syntax ?\\\")
                                (buffer-substring 8 end)))))",
        ],
    );
    assert!(syn_out.status.success(), "{syn_out:?}");
    assert_eq!(
        String::from_utf8_lossy(&syn_out.stdout).trim(),
        "()_<\"|[key value]"
    );

    // 4. `ert-run-tests-batch` prints backtrace+condition for failures without aborting later tests.
    let ert_out = run_bin(
        bin,
        cache_dir,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "-l",
            "ert",
            "--eval",
            "(progn
               (ert-deftest it-bt-fail () (should (= 1 2)))
               (ert-deftest it-bt-pass () (should (= 1 1)))
               (ert-run-tests-batch-and-exit))",
        ],
    );
    assert!(!ert_out.status.success());
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&ert_out.stdout),
        String::from_utf8_lossy(&ert_out.stderr)
    );
    assert!(combined.contains("Test it-bt-fail backtrace:"), "{combined}");
    assert!(combined.contains("Test it-bt-fail condition:"), "{combined}");
    assert!(combined.contains("FAILED  1/2  it-bt-fail"), "{combined}");
    assert!(combined.contains("passed  2/2  it-bt-pass"), "{combined}");
    assert!(
        combined.contains("Ran 2 tests, 1 results as expected, 1 unexpected"),
        "{combined}"
    );
    assert!(!combined.contains("UNKNOWN  it-bt-pass"), "{combined}");

    // 5. P0 #1/#2: batch scripts receive unknown flags in `command-line-args-left`,
    //    `--` stays at the head of `command-line-args-left` without triggering exit 2,
    //    and `--script` populates `command-line-args` with `-scriptload <file>`.
    let custom_opt_ok = run_bin(
        bin,
        cache_dir,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "--eval",
            "(progn (princ (format \"%S\" command-line-args-left)) (setq command-line-args-left nil))",
            "--stage0",
            "--output",
            "foo",
        ],
    );
    assert!(custom_opt_ok.status.success(), "{custom_opt_ok:?}");
    assert_eq!(
        String::from_utf8_lossy(&custom_opt_ok.stdout).trim(),
        "(\"--stage0\" \"--output\" \"foo\")"
    );

    let unconsumed_opt = run_bin(bin, cache_dir, &["--no-auto-warm", "--batch", "-Q", "--unknown-opt"]);
    assert_eq!(unconsumed_opt.status.code(), Some(2));

    let dashdash_keep = run_bin(
        bin,
        cache_dir,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "--eval",
            "(princ (format \"%S\" command-line-args-left))",
            "--",
            "a",
            "b",
        ],
    );
    assert!(dashdash_keep.status.success(), "{dashdash_keep:?}");
    assert_eq!(
        String::from_utf8_lossy(&dashdash_keep.stdout).trim(),
        "(\"--\" \"a\" \"b\")"
    );

    let script_args_probe = work_root.join("script_args_probe.el");
    fs::write(
        &script_args_probe,
        "(let ((tail (member \"-scriptload\" command-line-args))\n\
               (self (and load-file-name (file-truename load-file-name))))\n\
           (princ (format \"%s|%S\"\n\
                          (if (and tail (cadr tail) self (equal (file-truename (cadr tail)) self)) \"matched\" \"missed\")\n\
                          command-line-args-left)))\n",
    )
    .expect("write script_args_probe.el");
    let script_out = run_bin(
        bin,
        cache_dir,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "--script",
            script_args_probe.to_str().unwrap(),
            "--",
            "arg1",
        ],
    );
    assert!(script_out.status.success(), "{script_out:?}");
    assert_eq!(
        String::from_utf8_lossy(&script_out.stdout).trim(),
        "matched|(\"--\" \"arg1\")"
    );

    // 6. Stdlib parity: time-date (`seconds-to-time`), `compile` vars, `url-parse`/`url-util`,
    //    `calendar-date-is-valid-p`, `eldoc`, `imenu`, `flymake`, `project`, `pp-to-string`, and
    //    `atomic-change-group` (commit + rollback) & ERT multi-line continuation.
    let stdlib_out = run_bin(
        bin,
        cache_dir,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "--eval",
            "(progn
               (require 'compile)
               (require 'url-parse)
               (require 'url-util)
               (require 'calendar)
               (require 'eldoc)
               (require 'imenu)
               (require 'flymake)
               (require 'project)
               (let* ((tval (seconds-to-time 1700000000))
                      (u (url-generic-parse-url \"file:///tmp/hello%20world.eli\"))
                      (unhex (url-unhex-string (url-filename u)))
                      (diag (flymake-make-diagnostic (current-buffer) 8 15 :error \"boom\"))
                      (applied (with-temp-buffer
                                 (insert \"stable\")
                                 (atomic-change-group (erase-buffer) (insert \"applied\"))
                                 (buffer-string)))
                      (rolled-back (with-temp-buffer
                                     (insert \"stable\")
                                     (condition-case nil
                                         (atomic-change-group
                                           (erase-buffer)
                                           (insert \"bad\")
                                           (error \"boom\"))
                                       (error nil))
                                     (buffer-string)))
                      (pp-str (pp-to-string '(a b c d e f g h i j k l m n o p q r s t u v w x y z 1 2 3 4 5)))
                      (pf-str (with-temp-buffer
                                (process-file \"/bin/sh\" nil t nil \"-c\" \"printf pf-ok\")
                                (buffer-string)))
                      (ind-str (with-temp-buffer
                                 (insert \"a\\nb\\n\")
                                 (indent-region (point-min) (point-max) 2)
                                 (buffer-string)))
                      (opened-name (let ((f (make-temp-file \"elisp-ffn-\" nil \".el\")))
                                     (unwind-protect
                                         (buffer-name (find-file-noselect f))
                                       (when (get-file-buffer f)
                                         (kill-buffer (get-file-buffer f)))
                                       (delete-file f)))))
                 (princ (format \"%S|%s|%s|%s|%s|%s|%s|%s|%s|%s|%s|%s|%s|%s|%s|%s|%s\"
                                (listp tval)
                                (boundp 'compilation-error-regexp-alist-alist)
                                unhex
                                (calendar-date-is-valid-p '(2 29 2024))
                                (calendar-date-is-valid-p '(2 29 2023))
                                (calendar-date-is-valid-p '(13 1 2024))
                                (boundp 'eldoc-documentation-functions)
                                (fboundp 'imenu--make-index-alist)
                                (fboundp 'imenu--subalist-p)
                                (and (boundp 'next-error-last-buffer)
                                     (eq (flymake-diagnostic-beg diag) 8)
                                     (eq (flymake-diagnostic-end diag) 15)
                                     (eq (flymake-diagnostic-type diag) :error)
                                     (equal (flymake-diagnostic-text diag) \"boom\"))
                                (stringp (project-root '(vc . \"/tmp\")))
                                applied
                                rolled-back
                                (> (length pp-str) 20)
                                pf-str
                                (equal ind-str \"  a\\n  b\\n\")
                                (stringp opened-name)))))",
        ],
    );
    assert!(stdlib_out.status.success(), "{stdlib_out:?}");
    assert_eq!(
        String::from_utf8_lossy(&stdlib_out.stdout).trim(),
        "t|t|/tmp/hello world.eli|t|nil|nil|t|t|t|t|t|applied|stable|t|pf-ok|t|t"
    );

    // 7. ERT multi-line condition pretty-printing does not abort remaining tests.
    let ert_multiline = run_bin(
        bin,
        cache_dir,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "--eval",
            "(progn
               (require 'ert)
               (ert-deftest dogfood-ml-fail ()
                 (should-not '((code . \"apply-error\") (message . \"long message 012345678901234567890123456789\") (operation . document-statistics))))
               (ert-deftest dogfood-ml-pass ()
                 (should (= (+ 1 2) 3)))
               (ert-run-tests-batch-and-exit))",
        ],
    );
    assert_eq!(ert_multiline.status.code(), Some(1), "{ert_multiline:?}");
    let ert_ml_combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&ert_multiline.stdout),
        String::from_utf8_lossy(&ert_multiline.stderr)
    );
    assert!(
        ert_ml_combined.contains("Ran 2 tests, 1 results as expected, 1 unexpected"),
        "expected both tests to run cleanly without abort:\n{ert_ml_combined}"
    );
    assert!(!ert_ml_combined.contains("Aborted:"), "{ert_ml_combined}");
    assert!(!ert_ml_combined.contains("UNKNOWN"), "{ert_ml_combined}");
}

fn test_warm_bytecode_pdmp_and_runtime_defaults(bin: &Path, tmp_root: &Path) {
    const UNICODE_CHECK: &str = r#"(let ((case-fold-search t))
        (princ (format "%S" (list (and (pdumper-stats) t)
                                  (get-char-code-property ?Λ 'general-category)
                                  (downcase ?Λ)
                                  (string-match-p "^λ" "Λopen")
                                  (string-match-p "[[:alnum:]]" "中")
                                  (string-match-p "[[:alnum:]]" "😀")))))"#;

    let warm_cache = tmp_root.join("warm-cache");
    let unicode_args = ["--no-auto-warm", "--batch", "-Q", "--eval", UNICODE_CHECK];
    let cold_unicode = run_bin(bin, &warm_cache, &unicode_args);
    assert!(
        cold_unicode.status.success(),
        "cold Unicode check failed: {cold_unicode:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&cold_unicode.stdout).trim(),
        "(nil Lu 955 0 0 nil)"
    );

    let warm = run_bin(
        bin,
        &warm_cache,
        &["cache", "warm", "--cache-dir", warm_cache.to_str().unwrap(), "--quiet"],
    );
    assert!(warm.status.success(), "cache warm failed: {warm:?}");

    let warm_unicode = run_bin(bin, &warm_cache, &unicode_args);
    assert!(
        warm_unicode.status.success(),
        "warm Unicode check failed: {warm_unicode:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&warm_unicode.stdout).trim(),
        "(t Lu 955 0 0 nil)"
    );

    let out = run_bin(
        bin,
        &warm_cache,
        &[
            "--batch",
            "-Q",
            "--eval",
            "(princ (format \"%S|%S|%S|%S|%S|%S\" \
                     (compiled-function-p (symbol-function 'cconv-fv)) \
                     (compiled-function-p (symbol-function 'macroexpand-all)) \
                     (compiled-function-p (symbol-function 'subr-name)) \
                     (>= gc-cons-threshold 16777216) \
                     (and (boundp 'comment-start) (boundp 'comment-start-skip) (boundp 'comment-end)) \
                     (and (fboundp 'backward-up-list) (fboundp 'display-buffer) (fboundp 'thing-at-point))))",
        ],
    );
    assert!(out.status.success(), "warmed batch failed: {out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "t|t|t|t|t|t"
    );

    let bc_mode = run_bin(
        bin,
        &warm_cache,
        &[
            "--batch",
            "-Q",
            "--eval",
            "(progn \
               (require 'bytecomp) \
               (let ((byte-compile-error-on-warn t)) \
                 (byte-compile (lambda () \
                   (setq comment-start \";; \" comment-end \"\") \
                   (backward-up-list 1) \
                   (display-buffer (current-buffer)) \
                   (thing-at-point 'symbol) \
                   (back-to-indentation) \
                   (beginning-of-defun) \
                   (end-of-defun) \
                   (previous-error 1) \
                   (compilation-start \"true\")))))",
        ],
    );
    assert!(bc_mode.status.success(), "strict byte-compile symbols failed: {bc_mode:?}");

    // Keep the packed bytecode standard library, but force this disposable cache
    // through the same cold fallback as a cache left over from an older binary.
    let mut dump_path =
        lisp::stdlib_cache::versioned_cache_dir(&warm_cache).join(bin.file_stem().unwrap());
    dump_path.set_extension("pdmp");
    {
        let mut dump = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(dump_path)
            .expect("open warmed dump");
        let start_of_fingerprint = SeekFrom::Start(16);
        let mut byte = [0];
        dump.seek(start_of_fingerprint).expect("seek to dump fingerprint");
        dump.read_exact(&mut byte).expect("read dump fingerprint");
        dump.seek(start_of_fingerprint).expect("seek to dump fingerprint");
        dump.write_all(&[byte[0] ^ 1]).expect("invalidate dump fingerprint");
    }

    let mut cmd = Command::new(bin);
    cmd.env("LISP_CACHE_DIR", &warm_cache)
        .env_remove("FEMACS_JIT")
        .env_remove("FEMACS_JIT_THRESHOLD")
        .args([
            "--no-auto-warm",
            "--batch",
            "-Q",
            "--eval",
            r#"(progn
                 (when (pdumper-stats) (error "Expected stale dump to cold-boot"))
                 (let* ((table (make-hash-table :test 'eql))
                        (loop-fn (make-byte-code
                                  #x101
                                  (unibyte-string #o123 #o211 #o300 #o126
                                                  #o301 #o267 #o207)
                                  (vector 0 table) 3))
                        (before (plist-get (femacs-jit-status) :osr-hits)))
                   (puthash t 0 table)
                   (unless (= (funcall loop-fn 3000) 0)
                     (error "Unexpected switch loop result"))
                   (unless (> (plist-get (femacs-jit-status) :osr-hits) before)
                     (error "Expected the first user loop to enter OSR after cold boot"))))"#,
        ]);
    scrub_cmd_env(&mut cmd);
    let stale = cmd.output().expect("run first user loop after stale dump");
    assert!(stale.status.success(), "stale dump OSR regression: {stale:?}");
}

fn test_upstream_backports(bin: &Path, work_dir: &Path, cache_dir: &Path) {
    // 1. Upstream GNU Emacs 32 regexp linear-time memoization, backref guard & adaptive match.
    let re_out = run_bin(
        bin,
        cache_dir,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "--eval",
            r#"(progn
               (require 'cl-lib)
               (let* ((t0 (float-time))
                      (redos-match (string-match "\\`\\(a+\\)+b\\'" (concat (make-string 30 ?a) "!")))
                      (redos-dt (- (float-time) t0))
                      (haystack (concat "with " (concat "url(\\" (make-string 33 ?\\)) " and url(a) in text"))
                      (adaptive
                       (and (string-match
                             (concat
                              "\\`.*?\\("
                              "url\\((\\)[[:space:]]*\\(?:\\\\.\\|[^()[:space:]\n'\"]\\)+"
                              "[[:space:]]*\\()\\)"
                              "\\)")
                             haystack)
                            (match-string 1 haystack)))
                      (backref
                       (and (string-match "\\(a*\\)a*bc*\\1d" "aabad")
                            (match-string 0 "aabad"))))
                 (unless (< redos-dt 0.5)
                   (error "ReDoS took %.3fs" redos-dt))
                 (princ (format "%S|%s|%s" redos-match adaptive backref))))"#,
        ],
    );
    assert!(re_out.status.success(), "regexp memoization check failed: {re_out:?}");
    assert_eq!(
        String::from_utf8_lossy(&re_out.stdout).trim(),
        "nil|url(a)|aabad"
    );

    // 2. Upstream uuid.el + labeled-narrow-to-region end marker + dir-locals skip in bytecomp.
    let dir_locals = work_dir.join(".dir-locals.el");
    fs::write(&dir_locals, "((nil . ((tab-width . 2))))\n").expect("write .dir-locals.el");
    let misc_out = run_bin(
        bin,
        cache_dir,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "--eval",
            &format!(
                "(progn
                   (require 'uuid)
                   (let* ((u (uuid-to-string (uuid-v4)))
                          (u7 (uuid-to-string (uuid-v7)))
                          (nil-u (uuid-to-string uuid-nil))
                          (valid-u (and (stringp u) (eq (length u) 36)
                                        (stringp u7) (eq (length u7) 36)
                                        (stringp nil-u) (string= nil-u \"00000000-0000-0000-0000-000000000000\")))
                          (dl-skip (eq (byte-compile-file {:?}) 'no-byte-compile))
                          (narrow-end
                           (with-temp-buffer
                             (insert \"abcd\")
                             (with-restriction 2 3
                               (goto-char (point-max))
                               (insert \"Z\"))
                             (buffer-string))))
                     (princ (format \"%S|%S|%s\" valid-u dl-skip narrow-end))))",
                dir_locals.to_string_lossy()
            ),
        ],
    );
    assert!(misc_out.status.success(), "upstream misc check failed: {misc_out:?}");
    assert_eq!(
        String::from_utf8_lossy(&misc_out.stdout).trim(),
        "t|t|abZcd"
    );
    let _ = fs::remove_file(&dir_locals);
    let _ = fs::remove_file(work_dir.join(".dir-locals.elc"));
}

fn test_kill_emacs_hook_implicit_and_explicit_exit(
    bin: &Path,
    work_dir: &Path,
    cache_dir: &Path,
) {
    let batch_script_out = work_dir.join("hook-batch-script.txt");
    let run_script_out = work_dir.join("hook-run-script.txt");
    let eval_out = work_dir.join("hook-batch-eval.txt");
    let explicit_out = work_dir.join("hook-explicit-exit.txt");
    for path in [&batch_script_out, &run_script_out, &eval_out, &explicit_out] {
        let _ = fs::remove_file(path);
    }

    let script_path = work_dir.join("kill-hook-implicit.el");
    fs::write(
        &script_path,
        "(add-hook 'kill-emacs-hook
                   (lambda ()
                     (with-temp-buffer
                       (insert \"ran\\n\")
                       (append-to-file (point-min) (point-max) (getenv \"HOOK_OUT\")))))\n",
    )
    .expect("write kill-hook-implicit.el");

    let run_with_out = |out_file: &Path, args: &[&str]| {
        let mut cmd = Command::new(bin);
        cmd.args(args)
            .current_dir("/tmp")
            .env("LISP_CACHE_DIR", cache_dir)
            .env("HOOK_OUT", out_file);
        scrub_cmd_env(&mut cmd);
        cmd.output().expect("execute elisp hook test")
    };

    // 1. Implicit normal exit from `--batch -Q --script <file>`
    let out1 = run_with_out(
        &batch_script_out,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "--script",
            script_path.to_str().unwrap(),
        ],
    );
    assert!(out1.status.success(), "batch script hook failed: {out1:?}");
    assert_eq!(fs::read_to_string(&batch_script_out).unwrap(), "ran\n");

    // 2. Implicit normal exit from `--batch -Q --eval ...`
    let out2 = run_with_out(
        &eval_out,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "--eval",
            "(add-hook 'kill-emacs-hook (lambda () (with-temp-buffer (insert \"ran\\n\") (append-to-file (point-min) (point-max) (getenv \"HOOK_OUT\")))))",
        ],
    );
    assert!(out2.status.success(), "batch eval hook failed: {out2:?}");
    assert_eq!(fs::read_to_string(&eval_out).unwrap(), "ran\n");

    // 3. Implicit normal exit from `elisp run <file>`
    let out3 = run_with_out(
        &run_script_out,
        &["--no-auto-warm", "run", script_path.to_str().unwrap()],
    );
    assert!(out3.status.success(), "run subcommand hook failed: {out3:?}");
    assert_eq!(fs::read_to_string(&run_script_out).unwrap(), "ran\n");

    // 4. Explicit `(kill-emacs 0)` still executes `kill-emacs-hook` exactly once
    let out4 = run_with_out(
        &explicit_out,
        &[
            "--no-auto-warm",
            "--batch",
            "-Q",
            "--eval",
            "(progn (add-hook 'kill-emacs-hook (lambda () (with-temp-buffer (insert \"ran\\n\") (append-to-file (point-min) (point-max) (getenv \"HOOK_OUT\"))))) (kill-emacs 0))",
        ],
    );
    assert!(out4.status.success(), "explicit kill-emacs hook failed: {out4:?}");
    assert_eq!(fs::read_to_string(&explicit_out).unwrap(), "ran\n");

    for path in [
        &script_path,
        &batch_script_out,
        &run_script_out,
        &eval_out,
        &explicit_out,
    ] {
        let _ = fs::remove_file(path);
    }
}

fn test_subprocess_and_macos_spawn_symbol_compat(
    bin: &Path,
    work_dir: &Path,
    cache_dir: &Path,
) {
    let sub_dir = work_dir.join("spawn-cwd-check");
    fs::create_dir_all(&sub_dir).expect("create subprocess cwd dir");
    let canonical_sub = fs::canonicalize(&sub_dir).unwrap_or_else(|_| sub_dir.clone());
    let expected_pwd = canonical_sub
        .to_string_lossy()
        .trim_end_matches('/')
        .to_string();
    let default_dir = format!("{expected_pwd}/");
    let elisp_probe = format!(
        "(progn
           (require 'std/proc)
           (let* ((default-directory {default_dir:?})
                  (sync-out (with-temp-buffer
                              (let ((rc (call-process \"sh\" nil t nil \"-c\" \"pwd\")))
                                (list rc (string-trim (buffer-string))))))
                  (std-res (std-proc-run \"sh\" '(\"-c\" \"pwd\") (list (list \"cwd\" {default_dir:?}))))
                  (std-ok (gethash \"ok\" std-res))
                  (std-out (string-trim (gethash \"stdout\" std-res \"\")))
                  (async-buf (generate-new-buffer \" *it-proc*\"))
                  (proc (make-process
                         :name \"it-proc\"
                         :buffer async-buf
                         :command '(\"sh\" \"-c\" \"pwd; echo async-ok\")
                         :noquery t)))
             (while (process-live-p proc)
               (accept-process-output proc 0.05))
             (let ((async-exit (process-exit-status proc))
                   (async-out (with-current-buffer async-buf
                                (prog1 (string-trim (buffer-string))
                                  (kill-buffer (current-buffer))))))
               (unless (equal sync-out (list 0 {expected_pwd:?}))
                 (error \"call-process mismatch: %S\" sync-out))
               (unless (and std-ok (equal std-out {expected_pwd:?}))
                 (error \"std-proc-run mismatch: %S %S\" std-ok std-out))
               (unless (and (eql async-exit 0)
                            (string-match-p \"async-ok\" async-out))
                 (error \"make-process mismatch: %S %S\" async-exit async-out))
               (princ \"spawn-ok\"))))",
        default_dir = default_dir,
        expected_pwd = expected_pwd,
    );

    for jit_flag in ["1", "0"] {
        let mut cmd = Command::new(bin);
        cmd.args(["--no-auto-warm", "--batch", "-Q", "--eval", &elisp_probe])
            .current_dir("/tmp")
            .env("LISP_CACHE_DIR", cache_dir)
            .env("FEMACS_JIT", jit_flag);
        scrub_cmd_env(&mut cmd);
        let out = cmd.output().expect("execute subprocess compatibility probe");
        assert!(
            out.status.success(),
            "subprocess probe failed under FEMACS_JIT={jit_flag}: {out:?}"
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "spawn-ok",
            "unexpected stdout under FEMACS_JIT={jit_flag}: {out:?}"
        );
    }

    #[cfg(target_os = "macos")]
    {
        let nm_out = Command::new("/usr/bin/nm")
            .args(["-u", "-m"])
            .arg(bin)
            .output()
            .expect("run /usr/bin/nm on elisp binary");
        assert!(nm_out.status.success(), "/usr/bin/nm failed: {nm_out:?}");
        let nm_text = String::from_utf8_lossy(&nm_out.stdout);
        assert!(
            !nm_text.lines().any(|line| {
                line.contains("_posix_spawn_file_actions_addchdir")
                    && !line.contains("_posix_spawn_file_actions_addchdir_np")
            }),
            "macOS binary must not import macOS 26-only _posix_spawn_file_actions_addchdir:\n{nm_text}"
        );
        assert!(
            nm_text
                .lines()
                .any(|line| line.contains("_posix_spawn_file_actions_addchdir_np")),
            "macOS binary must import _posix_spawn_file_actions_addchdir_np for macOS >=10.15 compatibility"
        );
    }

    let _ = fs::remove_dir_all(&sub_dir);
}

fn main() {
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_elisp"));
    let tmp_root = env::temp_dir().join(format!("elisp-it-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_root);
    let cache_dir = tmp_root.join("cache");
    let work_dir = tmp_root.join("work");
    fs::create_dir_all(&cache_dir).expect("create cache dir");
    fs::create_dir_all(&work_dir).expect("create work dir");

    println!("running elisp basic cli subcommand checks");
    test_basic_cli_subcommands(&bin, &work_dir, &cache_dir);

    println!("running elisp dogfood v0.0.2 regression checks");
    test_dogfood_v002_regressions(&bin, &work_dir, &cache_dir);

    println!("running elisp subprocess & macOS spawn symbol compat checks");
    test_subprocess_and_macos_spawn_symbol_compat(&bin, &work_dir, &cache_dir);

    println!("running elisp warm bytecode pdmp & runtime defaults checks");
    test_warm_bytecode_pdmp_and_runtime_defaults(&bin, &tmp_root);

    println!("running elisp upstream backports checks");
    test_upstream_backports(&bin, &work_dir, &cache_dir);

    println!("running elisp kill-emacs-hook implicit & explicit exit checks");
    test_kill_emacs_hook_implicit_and_explicit_exit(&bin, &work_dir, &cache_dir);

    println!("running elisp --rpc-addr tcp loopback check");
    test_cli_rpc_tcp_loopback(&bin, &work_dir, &cache_dir);

    #[cfg(feature = "std")]
    {
        println!("running elisp init & pkg workflow check");
        test_init_and_pkg_cli_workflow(&bin, &work_dir, &cache_dir);
    }

    let _ = fs::remove_dir_all(&tmp_root);
    println!("cli_integration: all elisp CLI integration cases passed");
}
