#![forbid(unsafe_code)]
//! Unified multi-language execution routing (`--engine`, `--lang`) for the `elisp` CLI.

use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use lisp::vm::poly::eli_compile::compile_eli_sexpr;
use lisp::vm::poly::engine_switch::{EngineMode, dispatch_proto};
use lisp::vm::poly::with_poly_state;

use crate::brand::{CLI_ALIASES, CLI_VERSION, InputLang, PRIMARY_CLI_NAME};

/// Intercept `--poly-info`, `--engine <mode>`, and `--lang <lang>` flags when running
/// polyglot sources directly (`.js`/`.mjs`/`.ts`/`.eli` or explicit `--lang js|ts|eliscript`).
/// Returns `Some(exit_code)` if handled, or `None` to delegate to standard `cli::run_cli`.
pub fn try_run_polyglot(raw_args: &[OsString]) -> Option<i32> {
    if raw_args.len() == 1 && raw_args[0].to_string_lossy() == "--poly-info" {
        let mode = with_poly_state(|s| s.engine_mode.as_str());
        let aliases = CLI_ALIASES
            .iter()
            .map(|a| format!("\"{a}\""))
            .collect::<Vec<_>>()
            .join(",");
        println!(
            "{{\"cli\":\"{PRIMARY_CLI_NAME}\",\"aliases\":[{aliases}],\"version\":\"{CLI_VERSION}\",\"engine\":\"{mode}\"}}"
        );
        return Some(0);
    }
    let mut engine_mode: Option<EngineMode> = None;
    let mut explicit_lang: Option<InputLang> = None;
    let mut eval_code: Option<String> = None;
    let mut target_file: Option<String> = None;
    let mut remaining: Vec<OsString> = Vec::new();

    let mut i = 0usize;
    while i < raw_args.len() {
        let arg = raw_args[i].to_string_lossy();
        match arg.as_ref() {
            "--engine" => {
                if let Some(val) = raw_args.get(i + 1) {
                    let s = val.to_string_lossy();
                    match EngineMode::parse(&s) {
                        Some(m) => engine_mode = Some(m),
                        None => {
                            eprintln!("error: unknown --engine mode `{s}`");
                            return Some(2);
                        }
                    }
                    i += 2;
                    continue;
                }
            }
            "--lang" => {
                if let Some(val) = raw_args.get(i + 1) {
                    let s = val.to_string_lossy();
                    match InputLang::parse(&s) {
                        Some(l) => explicit_lang = Some(l),
                        None => {
                            eprintln!("error: unknown --lang `{s}`");
                            return Some(2);
                        }
                    }
                    i += 2;
                    continue;
                }
            }
            "--eval" | "-e" => {
                if let Some(val) = raw_args.get(i + 1) {
                    eval_code = Some(val.to_string_lossy().into_owned());
                    i += 2;
                    continue;
                }
            }
            other => {
                if target_file.is_none() && !other.starts_with('-') {
                    if other == "run" && raw_args.get(i + 1).is_some_and(|next| !next.to_string_lossy().starts_with('-')) {
                        i += 1;
                        continue;
                    }
                    target_file = Some(other.to_string());
                }
                remaining.push(raw_args[i].clone());
            }
        }
        i += 1;
    }

    if let Some(mode) = engine_mode {
        with_poly_state(|s| s.engine_mode = mode);
    }

    let lang = explicit_lang.or_else(|| {
        target_file
            .as_deref()
            .and_then(|p| InputLang::from_path(Path::new(p)))
    });

    let poly_lang = match lang {
        Some(l @ (InputLang::JavaScript | InputLang::TypeScript | InputLang::Eliscript)) => l,
        _ => return None,
    };

    let (module_name, base_dir, source) = if let Some(code) = eval_code {
        let cwd = std::env::current_dir().unwrap_or_else(|_| Path::new(".").to_path_buf());
        let name = format!("<cli-{}>", poly_lang.as_str());
        (name, cwd, code)
    } else if let Some(file) = target_file {
        let file_path = Path::new(&file);
        let dir = file_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| Path::new(".").to_path_buf()));
        match fs::read_to_string(&file) {
            Ok(s) => (file, dir, s),
            Err(e) => {
                eprintln!("error: cannot read `{file}`: {e}");
                return Some(1);
            }
        }
    } else {
        eprintln!("error: no input provided for --lang {}", poly_lang.as_str());
        return Some(2);
    };

    // Install full safe platform bridge (`module_loader`, `wintercg`, 16 `node:*` modules).
    lisp::vm::poly::install_platform_bridge(Arc::new(
        lisp::platform_bridge::LispPlatformBridge::new(base_dir),
    ));

    let _ = remaining;
    let res = with_poly_state(|s| {
        let id = s.heap.alloc_id();
        let proto = match poly_lang {
            InputLang::Eliscript => compile_eli_sexpr(id, &module_name, &source)?,
            InputLang::JavaScript => {
                lisp::vm::poly::compile_js_source(id, &module_name, &source)?
            }
            InputLang::TypeScript => {
                lisp::vm::poly::compile_ts_source(id, &module_name, &source)?
            }
            InputLang::Elisp => unreachable!(),
        };
        let arc = Arc::new(proto);
        let out = dispatch_proto(
            s.engine_mode,
            &mut s.heap,
            &mut s.sparkplug,
            &mut s.maglev,
            &mut s.stats,
            arc,
            &[],
            &[],
        );
        lisp::vm::poly::interp::drain_microtasks_exec(&mut s.heap, 1024);
        out.map(|val| (val.to_display_string(), std::mem::take(&mut s.heap.output)))
    });

    match res {
        Ok((val_str, lines)) => {
            for line in lines {
                println!("{line}");
            }
            if val_str != "undefined" {
                println!("{val_str}");
            }
            Some(0)
        }
        Err(e) => {
            eprintln!("error: {e}");
            Some(1)
        }
    }
}
