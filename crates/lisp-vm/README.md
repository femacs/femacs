# lisp-vm

[![crates.io](https://img.shields.io/crates/v/lisp-vm?logo=rust&label=crates.io)](https://crates.io/crates/lisp-vm)
[![docs.rs](https://img.shields.io/docsrs/lisp-vm)](https://docs.rs/lisp-vm)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](https://github.com/femacs/femacs/blob/master/LICENSE)
[![Project website](https://img.shields.io/badge/docs-femacs.com-blue)](https://femacs.com/pages/lisp.html)

Standalone, zero-C-build-dependency Elisp-compatible Lisp virtual machine, garbage collector, bytecode engine, and low-level system runtime (`0.0.4`).

> Looking for the ergonomic high-level Rust embedder API (`Engine`, `Value`, `prelude`, and `std/*`)? See [`lisp`](https://crates.io/crates/lisp).
> Looking for the standalone CLI and interactive TTY REPL (`cargo install elisp`)? See [`elisp`](https://crates.io/crates/elisp).

## Capabilities

- **Zero External C Compiler Dependencies**: Builds cleanly without `cc`, `cmake`, `pkg-config`, `bindgen`, or external C `-sys` libraries, linking only against standard OS runtime libraries.
- **`host_runtime` (`HeadlessVm`)**: Anchored stack GC roots, `condition-case` isolation, cold-boot and script execution, `HostExtFn` host-callback registration (`VmValue::Bytes` unibyte buffers), and portable `.pdmp` dump/restore.
- **`sys` & Isolate Support**: Safe core algorithms, `VmGlobal`, POSIX/Windows compatibility wrappers, and opt-in `isolate_vm` thread-local `IsolateContext` storage (`IsolateScopeGuard`).
- **Safe Boundary Types**: `roots`, `nonlocal`, `state`, `safe_domain`, and `vm_primitives`.

## Feature Flags

| Feature | Default | Purpose |
| --- | --- | --- |
| `default` | `[]` | Single-process static-global VM layout preserved for editor hosts |
| `isolate_vm` | off | Opt-in per-isolate `IsolateContext` storage enabling multi-core `NoGil` execution (`Engine: Send` in [`lisp`](https://crates.io/crates/lisp)) |

## Low-Level Usage Sketch

```toml
[dependencies]
lisp-vm = { version = "0.0.4", features = ["isolate_vm"] }
```

```rust,no_run
use lisp_vm::host_runtime::{HeadlessVm, HostRuntimeConfig, VmValue};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut vm = HeadlessVm::init(HostRuntimeConfig::default())?;
    let val = vm.eval_string("(+ 20 22)")?;
    assert!(matches!(val, VmValue::Int(42)));
    Ok(())
}
```

For almost all Rust application integrations, prefer [`lisp`](https://crates.io/crates/lisp) instead of calling `lisp-vm` directly.

## Sibling Crates

- [`lisp`](https://crates.io/crates/lisp) ([docs.rs](https://docs.rs/lisp)) — High-level `Engine`, `Value`, No-GIL worker pool, `.pdmp` warm cache, `pkg`, and `lisp::stdlib`
- [`lisp-std`](https://crates.io/crates/lisp-std) ([docs.rs](https://docs.rs/lisp-std)) — 100% pure-Rust `#![forbid(unsafe_code)]` standard library modules
- [`elisp`](https://crates.io/crates/elisp) — Standalone CLI, script runner, package manager, and interactive TTY REPL

## Platform Support

| Target | Status | Verification Scope |
| --- | --- | --- |
| macOS (`x86_64-apple-darwin`) | Verified | Real host `--lib` (`46/46`), release system-only linkage, `_posix_spawn_file_actions_addchdir_np` subprocess spawn (`minos 11.0`) |
| macOS (`aarch64-apple-darwin`) | Cross-compile + Mach-O | Clean `--release` cross-compile + Mach-O (`arm64`, `minos 11.0`), `_posix_spawn_file_actions_addchdir_np`, 0 macOS >= 12.0 SDK symbols, Cranelift `aarch64` ISA |
| Linux (`aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-gnu`) | Verified | Remote `verify-linux.yml` (`ubuntu-latest` + `ubuntu-24.04-arm`) unit & release JIT/subprocess runtime, ARM64 JIT I-cache flush, Zig ELF (`max_GLIBC=2.30`) |
| Windows (`x86_64-pc-windows-msvc`) | Verified via [standalone CLI](https://github.com/femacs/femacs/actions/runs/51519561359) | The CLI loaded the warmed cache and exercised bytecode, Unicode paths, file I/O and `call-process` with JIT off and on. |
| Windows (`x86_64-pc-windows-gnu`) | Cross-check only | `cargo check` only. Native execution remains unverified. |

## License

Licensed under `GPL-3.0-or-later`. See [LICENSE](https://github.com/femacs/femacs/blob/master/LICENSE).
