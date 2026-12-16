# CLN327 — Pinned `cargo-x 0.4.2` Adoption, `std-proc-run` Pipe Deadlock & `tree-sitter 0.27.2` Fixes (2026-12-02)

## Summary

Adopted workspace-pinned `cargo-x = "=0.4.2"` (`crates/femacs-x`, `.cargo/config.toml`, `x.toml`, `Cargo.toml`, `Cargo.lock`) and resolved both FEmacs bugs blocking full `build-terminal` and `build-macos`: fixed the synchronous `stdin.write_all` pipe deadlock in `crates/lisp-std/src/system.rs` alongside temp-file piping in `tools/bootstrap-resources.el`, and added `tree-sitter 0.27.2` SDK acceptance (verified identical `api.h` SHA-256 and ABI `15` to `0.27.1`) in `femacs-build/src/treesit.rs`. Verified every gate, unit suite, and full end-to-end `cargo x build-terminal` + `cargo x build-macos` build, then cleaned transient `target/` (`2.2G`) and `build/*` (`1011M`).

## Key Changes & Verification Evidence

1. **`std-proc-run` Pipe Deadlock Fix & `tools/bootstrap-resources.el` Parity**:
   - Updated `crates/lisp-std/src/system.rs` (`%std-proc-run`) to spawn concurrent `stdout`/`stderr` reader threads BEFORE feeding `stdin` on a dedicated writer thread, eliminating OS pipe buffer deadlocks and ensuring `timeout-ms` stays bounded. Added `#[cfg(unix)]` regression test `std_proc_run_large_stdin_does_not_deadlock` (`256 KiB` via `cat`).
   - Updated `tools/bootstrap-resources.el` (`bootstrap-resources--pipe-run`) to feed non-nil `stdin-bytes` through `call-process` with a temp input file and `no-conversion` coding systems so `build-terminal`/`build-macos` also run cleanly against released `elisp 0.0.2`. Verified `elisp compile --strict tools/bootstrap-resources.el` (`0` warnings) and updated `maintenance/tooling-inventory.json`.
   - `cargo test --locked -p lisp-std`: `10/10` passed.
2. **`tree-sitter 0.27.2` SDK Support (`femacs-build/src/treesit.rs`, `docs/repository-bootstrap.md`)**:
   - Verified host `tree-sitter 0.27.2` `include/tree_sitter/api.h` matches `SDK_HEADER` (`f8480415ae20cb5e0fd519ba44c84268c5acb4c918106238fc1d328d91431783`) and ABI `15`.
   - Updated `femacs-build/src/treesit.rs` (`is_supported_sdk_version`) to accept both `0.27.1` and `0.27.2`, recording the matched `sdk_version` in `build-receipt.json`, and added unit test `supported_sdk_versions_accept_0271_and_0272_only`.
   - `cargo x test-build`: `124/124` passed.
3. **Workspace-Pinned `cargo-x 0.4.2`**:
   - Added `crates/femacs-x` (`cargo-x = "=0.4.2"`, `#![forbid(unsafe_code)]`, calling `cargo_x::run_os`), `.cargo/config.toml` `[alias] x`, `x.toml` (`check-all`, `build-{terminal,macos,lisp,elisp}`, `femacs-build`, `release`, `test-{static,self,lisp,femacs-build}`, `check-{own-voice,unsafe-boundary,crate-boundaries,cli-options,ledger-ticks,bootstrap}`, without spurious `"--"` before `"{{args}}"` on strict-arg `.el` scripts), `.gitignore` (`/.x-cache/`), `tools/unsafe-boundary-manifest.json`, and updated `AGENTS.md` + `README.md`.
   - Verified `cargo x --version` (`cargo-x 0.4.2`), `cargo x --list`, `cargo x --dry-run check-own-voice -- --selftest`, `cargo x check-own-voice -- --selftest` (`20/20`), `cargo x check-own-voice` (`0` own-voice violations), `cargo x check-crate-boundaries`, `cargo x check-unsafe-boundary`, `cargo x test-static` (`7/7`), and `cargo x test-self` (`9/9`).
4. **End-to-End Builds & Smoke Verification (`controlled-run --profile build`, `exit_code=0`)**:
   - `cargo x build-terminal` + smoke (`(+ 20 22)` -> `42`): passed (`run_id=5b7d897bef6248a4bbf3ac37e7180d23`, `284.218s`).
   - `cargo x build-macos` + `codesign --verify --deep --strict dist/macos/Femacs.app` + smoke (`(+ 20 22)` -> `42`): passed (`run_id=41db915d09194c7dada793a739aeac4b`, `325.489s`).

## Cleanup & Recovery Boundaries

- **Retired Transient Artifacts**: Removed `target/` (`2.2G`), `build/*` (`1011M`), `tools/__pycache__`, and `.x-cache/`.
- **Retained**: `dist/lisp` (`210M`) and freshly rebuilt/signed `dist/macos/Femacs.app` (`235M`).
- **Recovery**: Rebuild any target or suite cleanly via `cargo x build-terminal`, `cargo x build-macos`, or `cargo x check-all`.
