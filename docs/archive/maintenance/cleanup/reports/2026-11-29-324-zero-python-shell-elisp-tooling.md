# CLN324 — Zero Python/Shell Auxiliary Glue: Pure FEmacs `elisp` Tooling & P-102 Retirement (NO PUBLISH, 2026-11-29)

## Summary

Replaced all auxiliary Python/Shell glue scripts across repository build, packaging, resource generation, Android/macOS verification, runtime preservation, ERT/L5 runners, and G4 modernization contract suites with pure FEmacs `elisp` implementations, retaining only the three external ecosystem-forced scripts (`docs/install.sh`, `packaging/homebrew/elisp.rb`, `packaging/homebrew/femacs.rb`), static fixtures/data, and upstream verbatim trees. Version remains `0.0.1` pending user confirmation before publishing `v0.0.2`.

## Key Changes

1. **Runtime & Caller Support**:
   - Added pure-Rust ZIP inspection/manipulation primitives `std-zip-entries`, `std-zip-read-entry`, and `std-zip-build` in `crates/lisp-std/src/archive.rs` & `crates/lisp/stdlib/std/archive.el` (covered in `crates/lisp/tests/std_batteries_integration.rs`).
   - Added `femacs-build/src/tooling.rs` helpers (`elisp_program()`, `elisp_script_args()`) and updated `femacs-build/src/{main,runtime,macos,standalone,manuals,cargo_build,probes,android/*}.rs` plus `tools/testing/suites/suite-static.el` and `packaging/npm/femacs/package.json` (`0` `python3` references remaining).
2. **Pure Elisp Tooling Migration (`52/52` strict zero-warning `.el` files)**:
   - Rewrote packaging/build/generation/check scripts (`packaging/npm/femacs/scripts/{build,test}.el`, `tools/{zig-linux-linker,version-resources,module-api,library-corrections,gen-macos-runtime,gen-macos-exports,gen-doc,bootstrap-resources,build-manuals,check-coding-eol}.el`).
   - Rewrote Android, ERT/L5, macOS acceptance, runtime ownership, and contract suites (`tools/{android-archive,probe-inputs,gen-config-json,gen-emacs-config,gen-android-assets,check-android-apk,check-android-assertions,check-android-constants,check-android-imports,check-android-layout,android-device,android-readiness,check-ert,l5-sweep,runtime-owner,local-acceptance,test-macos-delivery,test-macos-ime,test-macos-drag,test-macos-background-gc,test-macos-stability,test-ert-harness,test-tooling-modernization}.el`), fixed `tools/test-repository-bootstrap.el` (`tools/bootstrap-resources.el`), and tightened docstring/import compliance in existing `tools/*.el`.
3. **P-102 Retirement Ledger & Inventory Sync**:
   - Retired `302` remaining non-external `.py`/`.sh` files in [`docs/retired-scaffolding.md`](../../../docs/retired-scaffolding.md) Section 十三 with exact `HEAD` (`634fc6df`) byte sizes, SHA-256 digests, replacement paths, and `git show 634fc6df:<path>` recovery commands.
   - Synced [`maintenance/tooling-inventory.json`](../../../maintenance/tooling-inventory.json) (`239` baseline `entries` + `121` `new_entries`) and [`AGENTS.md`](../../../AGENTS.md) §7.

## Local Verification Evidence

- **Cargo Tests & 5-Crate Packaging (`controlled-run --profile build`, `exit_code=0`)**:
  - `cargo test -p lisp-vm --lib --features isolate_vm`: `17/17` passed.
  - `cargo test -p lisp-std -p lisp -p elisp`: `lisp-std` `9/9`, `lisp` `23/23` + `engine_integration` (`13` cases) + `std_batteries_integration` (`4` suites), `elisp` `4/4` + `cli_integration`.
  - `cargo test -p femacs-build`: `123/123` passed.
  - `cargo package -p lisp-vm -p lisp-std -p femacs -p lisp -p elisp --no-verify --allow-dirty`: succeeded for all 5 crates.
- **Elisp Strict Compile, Gates & `fe-test` (`FEMACS_ELISP` on rebuilt pre-`v0.0.2` `elisp`)**:
  - Strict `byte-compile-error-on-warn t` across `tools/*.el`, `tools/testing/**/*.el`, and `packaging/npm/femacs/scripts/*.el`: `52/52` compiled with `0` warnings.
  - Direct runs: `test-tooling-modernization.el` (`6/6`), `android-archive.el --selftest`, `check-own-voice.el` (`0` failures across `799` ported occurrences / `334` files), `check-unsafe-boundary.el` (`0` errors, `178` forbid files, `6,458/6,458` `SAFETY:` blocks, `0` `static_mut_items`), `check-cli-options.el`, `check-crate-boundaries.el` (`standalone=8`), `check-ledger-ticks.el` (`0` failures), `test-ert-harness.el` (`12/12`), `test-macos-stability.el` (`3/3`).
  - `fe-test --suite self`: `9/9` passed.
  - `fe-test --suite static --no-cache` (`controlled-run --profile runtime`, `exit_code=0`): `7/7` passed (`26.575s` wall, `1.42x` concurrency).

## Cleanup & Recovery Boundaries

- **Retired Transient Artifacts**: Removed `target/`, `build/*`, and `tools/__pycache__`; retained `dist/lisp` and `dist/macos/Femacs.app`.
- **Recovery**: Rebuild any Rust crate/test with `cargo`; restore any retired script from `git show 634fc6df:<path>`.
- **Release Hold**: No `git push`, `git tag`, version bump (`0.0.1`), or publish executed.
