# FEmacs Documentation

In-repo index of active guides, crate documentation, design specifications, and release/testing references.

- **Website**: [femacs.com](https://femacs.com/) ([source](index.html))
- **Homebrew Tap**: [femacs/homebrew-tap](https://github.com/femacs/homebrew-tap)
- **Languages**: [docs/i18n/README.md](i18n/README.md) ([English README](../README.md) · [简体中文 README](i18n/zh-CN/README.md))

## Getting Started &amp; Installation

- [Installation Guide](install.md) — Homebrew (`femacs/tap/elisp`, `femacs/tap/femacs`), `install.sh`, npm, Cargo, `Fe.app` setup, and troubleshooting.
- [Standalone Lisp &amp; CLI Guide](pages/lisp.html) — interactive web guide for `elisp`, `lisp`, `lisp-std`, and `lisp-vm`.
- [Repository Bootstrap &amp; Clean Build](repository-bootstrap.md) — `cargo x`, resource generation stages, and clean-export verification.
- [macOS Packaging (`fe-packaging`)](../crates/fe-packaging/README.md) — branded `Fe.app`, disk image, and SHA-256 manifest (ad-hoc signed).

## Crates &amp; Packages

- [`elisp`](../crates/elisp/README.md) — standalone CLI, script/shebang runner, TTY REPL, `init`/`pkg`, compiler, ERT runner, JSON-RPC worker.
- [`lisp`](../crates/lisp/README.md) — high-level embeddable Rust runtime (`Engine`, `Value`, No-GIL, feature flags).
- [`lisp-std`](../crates/lisp-std/README.md) — 100% pure-Rust (`#![forbid(unsafe_code)]`) standard library (`22` `std/*` modules).
- [`lisp-vm`](../crates/lisp-vm/README.md) — low-level headless VM, GC, bytecode engine, `.pdmp` dump/restore, `isolate_vm`.
- [`femacs`](../crates/femacs/README.md) — macOS CLI launchers (`femacs` and `fe`).
- [`packaging/npm/femacs`](../packaging/npm/femacs/README.md) — zero-dependency npm distribution wrapper.

## Architecture &amp; Design

- [Standalone Lisp Core (`lisp-core.md`)](design/lisp-core.md) — 4-crate layering, `isolate_vm` No-GIL model, pure-Rust `lisp-std`, and release checklist.
- [Native Platform Architecture](design/native-platform-architecture.md) — platform shell boundaries (macOS Cocoa, Linux, Windows, Android).
- [VM, GC &amp; JIT Architecture](design/vm-gc-jit-architecture.md) — evaluator, collector, and Cranelift JIT design.
- [Polyglot Engine Design](design/polyglot-engine.md) — unified polyglot runtime design notes.
- [FEmacs SDK](sdk/README.md) — SDK documentation and TypeScript declarations (`docs/sdk/femacs.d.ts`).
- [Native Test Framework (`fe-test`)](design/test-framework.md) — pure Elisp test scheduler, cache, and static gates.
- [Runtime Modernization Report](runtime-modernization.md) — bounded measurements and research history.
- [Modernization Scope](modernization.md) — ordered modernization plan and retired boundaries.
- [Retired Scaffolding Ledger](retired-scaffolding.md) — historical bring-up aggregators removed from the tree.

## Status, Testing &amp; Platform Support

- [Support Matrix](support-matrix.md) — verified runtime and cross-compile boundaries across macOS, Linux, Windows, and Android.
- [Windows x64 CLI checks](support-matrix.md#windows-cli-acceptance) — MSVC build and smoke tests, with runner logs.
- [Current State](current-state.md) — latest dated local build and acceptance notes.
- [Testing Strategy](testing-strategy.md) — local, functional, and differential acceptance runs.
- [Acceptance Notes](acceptance.md) — historical acceptance records and command recipes.

## Releases &amp; Distribution

- [Multi-Channel Release Process](release-process.md) — `femacs-build release` workflow for crates.io, GitHub Releases, npm, [Homebrew Tap](https://github.com/femacs/homebrew-tap), and `install.sh`.
- [Shell Installer (`install.sh`)](install.sh) — published at `https://femacs.com/install.sh`.

## Archives &amp; Porting Reference

- `docs/porting/` — historical C-to-Rust porting maps, inventories, and per-module ledgers.
- `docs/archive/` — superseded reviews, spikes, and dated stage handoffs kept for provenance.
