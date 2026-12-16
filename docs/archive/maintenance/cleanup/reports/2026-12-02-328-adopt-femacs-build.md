# CLN328 — Replace Build Driver Crate with `femacs-build` Under `cargo-x 0.4.2` (2026-12-02)

## Summary

Replaced the legacy build-driver crate name and directory across the entire workspace and repository (`femacs-build/` at repository root, package and binary `femacs-build`), updated `[workspace].members`, `Cargo.lock`, `.github/workflows/ci.yml`, `x.toml` (`[driver]`, `[test-build]`, `check-all`), `crates/lisp/src/exec.rs`, `packaging/src/lib.rs`, `tools/**`, `docs/**`, `maintenance/**`, and refreshed `maintenance/tooling-inventory.json` (`26` file hashes/sizes updated), while preserving both completed FEmacs fixes (`%std-proc-run` pipe deadlock in `crates/lisp-std/src/system.rs` + `tools/bootstrap-resources.el`, and `tree-sitter 0.27.2` SDK acceptance in `femacs-build/src/treesit.rs`). Re-verified every test suite, static gate, `cargo x build-terminal`, and `cargo x build-macos` end to end, then cleaned transient `target/` (`903M`), `build/*` (`1020M`), and `.x-cache/`.

## Key Changes & Verification Evidence

1. **Workspace Build Driver Migration (`femacs-build/`, `x.toml`, `Cargo.lock`)**:
   - Moved build driver crate to `femacs-build/`, updated `Cargo.toml` / `femacs-build/Cargo.toml` / `Cargo.lock` (`cargo metadata --locked --offline --no-deps`), replaced `[driver]` and `[test-build]` tasks in `x.toml`, and updated `.github/workflows/ci.yml` to run `cargo x build-terminal` and `cargo x build-macos`.
   - Updated `crates/lisp/src/exec.rs`, `packaging/src/lib.rs`, `tools/{check-android-apk,check-android-imports,check-crate-boundaries,check-own-voice,check-unsafe-boundary,l5-sweep,test-repository-bootstrap,test-tooling-modernization}.el`, `tools/testing/{fe-test,fe-test-dsl,fe-test-cache,fe-test-scheduler,suites/suite-smoke,suites/suite-static,tests/fe-test-self-tests}.el`, `tools/unsafe-boundary-manifest.json`, `tools/fixtures/runtime-acceptance-plan.json`, `AGENTS.md`, `README.md`, `packaging/{README,npm/femacs/README}.md`, `build-support/`, `docs/`, and `maintenance/`.
2. **Test Suites & Static Gates (`controlled-run --profile build`, `exit_code=0`)**:
   - `cargo x --version` -> `cargo-x 0.4.2`; `cargo x --list` lists `build-terminal`, `build-macos`, `build-lisp`, `build-elisp`, `driver`, `release`, `test-static`, `test-self`, `test-lisp`, `test-build`, `check-all`.
   - `cargo test --locked -p lisp-std`: `10 passed; 0 failed` (including `std_proc_run_large_stdin_does_not_deadlock`).
   - `cargo x test-build`: `124 passed; 0 failed` (including `supported_sdk_versions_accept_0271_and_0272_only`).
   - `cargo x test-self`: `9/9` passed.
   - `cargo x test-static`: `7/7` passed (`wall=31.440s`).
3. **End-to-End Builds & Smoke Verification (`controlled-run --profile build`, `exit_code=0`)**:
   - `cargo x build-terminal` + smoke (`build/terminal/port/src/emacs -Q --batch --eval '(princ (+ 20 22))'` -> `"42"`): passed (`run_id=0ed988e7d37f4f0797cdd122ac0c1e33`, `299.803s`).
   - `cargo x build-macos` + `codesign --verify --deep --strict dist/macos/Femacs.app` + smoke (`(+ 20 22)` -> `"42"`): passed (`run_id=cb7f97e170bd41cd907d658ccf0754f4`, `305.725s`).

## Cleanup & Recovery Boundaries

- **Retired Transient Artifacts**: Removed `target/` (`903M`), `build/*` (`1020M`), and `.x-cache/` (`build/` now `0`).
- **Retained**: `dist/lisp` (`210M`) and freshly rebuilt/signed `dist/macos/Femacs.app` (`235M`).
- **Recovery**: Rebuild any target or suite cleanly via `cargo x build-terminal`, `cargo x build-macos`, or `cargo x check-all`.
