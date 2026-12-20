# FEmacs Cross-Language Extension SDK

The `femacs` SDK exposes a single shared API surface across Elisp, Eliscript, JavaScript, and TypeScript extensions running inside the unified `lisp-vm` polyglot runtime.

## Declaration File

The canonical TypeScript declaration file is checked into [`femacs.d.ts`](femacs.d.ts) and verified byte-for-byte against `lisp_vm::poly::dts_gen::generate_femacs_dts()` (also exposed via the `(poly-sdk-dts)` Lisp primitive).

## Core Namespaces

- `femacs`: `version()`, `evalElisp(source)`, `evalEliscript(source)`, `evalJs(source)`
- `femacs.buffer`: `current()`, `insert(text)`, `text(buffer?)`
- `femacs.command`: `register(name, handler)`, `invoke(name, ...args)`
- `femacs.events`: `on(event, listener)`, `emit(event, payload?)`

## Platform Compatibility

- Module resolution (`crates/lisp/src/module_loader.rs`) supports ESM, CommonJS, TypeScript, JSON, `.eli`, and `.el`, with live namespace bindings and `package.json` `exports`.
- Native binary `.node` addons are explicitly rejected with `ERR_DLOPEN_UNSUPPORTED`.
- WinterCG helpers (`crates/lisp/src/wintercg.rs`) and 16 pure-Rust `node:*` core modules (`crates/lisp/src/node_compat.rs`) operate without external C toolchains.
