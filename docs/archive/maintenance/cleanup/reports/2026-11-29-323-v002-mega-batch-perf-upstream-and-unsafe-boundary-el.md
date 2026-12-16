# CLN323 — Pre-`v0.0.2` Mega-Batch: Bytecode/`.pdmp` Warmup, 0 Warnings, Upstream 32 Backports, Batch 4 Script Migration & Clean `58/61` Verification (NO PUBLISH, 2026-11-29)

## Summary

Completed a comprehensive pre-`v0.0.2` engineering batch on `/crates` and `/tools` ahead of release (holding version at `0.0.1` without any `git push`, `git tag`, or package/channel publish pending unified user confirmation):

1. **Wave A — Runtime/Startup Performance Breakthrough (`~88x` Load, `>107x` Startup), `0` Warnings, & Full Non-Org `58/61` Parity**:
   - Eliminated all `806` workspace compiler warnings across `lisp-vm`, `lisp-std`, `lisp`, and `elisp` (`crates/lisp-vm/src/{lib.rs,nonlocal.rs,roots.rs,state.rs}` and `crates/lisp-vm/src/ported/src/include/{frame,lisp}.rs`).
   - Upgraded `CacheAction::Warm` (`crates/elisp/src/cli.rs`) to an atomic two-phase warmup (`Phase 1`: unpack & byte-compile stdlib `.el` -> `.elc` excluding bootstrap headers; `Phase 2`: cold-boot precompiled `.elc`s and dump a compact `4.3 MB` `elisp.pdmp`, vs prior `9.0 MB`), and hooked `maybe_auto_warm` into both `Batch` and `RpcHttp` CLI paths.
   - Tuned headless bootstrap/runtime GC thresholds in `crates/lisp/stdlib/core-boot.el` (`>= 64 MiB` boot / `>= 16 MiB` runtime), preloaded `pcase` + `cl-macs` prior to `cl-defgeneric function-documentation`, added verbatim `crates/lisp/stdlib/thingatpt.el` + `core-prelude.el` registration, and completed headless definitions/autoloads for `comment-start`, `comment-start-skip`, `comment-end`, `backward-up-list`, `thing-at-point`, `beginning-of-defun`, `end-of-defun`, `back-to-indentation`, `help-add-fundoc-usage`, `display-buffer`, `previous-error`, and `compilation-start`, covered by `crates/elisp/tests/cli_integration.rs` (`test_warm_bytecode_pdmp_and_runtime_defaults`).
   - Warmed CLI startup dropped from `4.309s` to **`0.040s`** (`>107x`); `Eliscript` compiler module loading dropped from `7,489ms` to **`84–87ms`** (`~88x`, `gcs=0`, `0.000s` GC time, `~10x` faster than uncompiled reference `32.0.50` at `866ms`).
2. **Wave B — Selective Upstream Mainline (`fd7afced403..9aae50ef83d`) Backports**:
   - **VM & Regexp Engine (`crates/lisp-vm/src/ported/src/`)**: linear-time regexp failure memoization (`regex-emacs.rs`, commits `94f9962bc9a` & `6a540ecc6ab..99ae346b55f`), `process.rs` (`7c4217593d7` `infd < 0` guards, `ec35554e20d` unwind current buffer), `coding.rs` (`2b555e1230a` chunk-boundary CR decode), `editfns.rs` (`a1c2410ea51` `with-restriction` end marker), `alloc.rs` (`beb9c3b95a5` hash allocation accounting order), `pdumper.rs` (`59c8b0078da` `dump_cold_bignum` bounds), `lread.rs` (`7b33defc7e1`, `874b8ffe935`, `d40b966aa60`, `fabf4b6b9d4` obarray bounds/power-of-two/clear accounting), and `fns.rs` (`7078878dd80` / `8ef8a9bff99` `compute_hash_index_bits`).
   - **Stdlib (`crates/lisp/stdlib/`)**: added `emacs-lisp/bindat.el` and `emacs-lisp/uuid.el` (`uuid-v4`, `uuid-v7`, `uuid-nil`), plus upstream `files.el` (`538d2e32558`) and `bytecomp.el` (`538d2e32558`, `b2461fc84b5`, `9666ff14c0d`, `f15f047dba1`) fixes, verified by `test_upstream_backports`.
   - **macOS Native Window Layer (`platform/macos/nsterm.swift`)**: ported `ns_displays_reconfigured` (`499bc8ec268`, `97f8f5e8ad9`) and `ns_safe_redisplay()` / `inLiveResize` guards in `layoutSublayers` & `draggingUpdated` (`4587e776a02`, `2d82a114c02`).
3. **Wave C — Script Migration Batch 4 (`check-unsafe-boundary.el`)**:
   - Rewrote `tools/check-unsafe-boundary.py` (`40,111` B, SHA-256 `5ab5bfb8b50a32ac61c5f73b4400726b35dd48227a2974186806f4cb4624c8dc`) 1:1 into pure FEmacs [`tools/check-unsafe-boundary.el`](../../../tools/check-unsafe-boundary.el) (`--selftest` `7/7`, full 751-file JSON parity `file_diffs=0`, `474` active files, `178` `forbid_unsafe_files`, `6,458/6,458` `SAFETY:`, `0` `static_mut_items`, `0` errors).
   - Switched `tools/testing/suites/suite-static.el` (`6/7` native `elisp` gates), `femacs-build/src/main.rs`, and all `8` remaining Python test harness callers; retired `tools/check-unsafe-boundary.py` in [`docs/retired-scaffolding.md`](../../../docs/retired-scaffolding.md) Section 十二 (`git show 4b700589:tools/check-unsafe-boundary.py`) and updated [`maintenance/tooling-inventory.json`](../../../maintenance/tooling-inventory.json) (`33/33`).

## Verification Evidence & Cross-Repo Benchmarks

- **FEmacs Crates & Packaging (0 warnings)**: `cargo test -p lisp-vm --lib --features isolate_vm` (`17/17`), `cargo test -p lisp-std -p lisp -p elisp` (all pass incl. `test_dogfood_v002_regressions`, `test_warm_bytecode_pdmp_and_runtime_defaults`, `test_upstream_backports`), `cargo test -p femacs-build` (`125/125`), `fe-test --suite self` (`9/9`, `7.79s`), `fe-test --suite static --no-cache` (`7/7`, `27.076s`, `1.47x` concurrency), and 5-crate `cargo package -p lisp-vm -p lisp-std -p femacs -p lisp -p elisp --no-verify --allow-dirty` (all `< 4 MiB`: `elisp` `53K`, `femacs` `17K`, `lisp` `1.2M`, `lisp-std` `58K`, `lisp-vm` `3.9M`).
- **Clean-Tree `Eliscript` (`7fd6c1ee`) Cross-Repo Benchmarks**:
  - Load `compiler/*.el`: **`84–87ms` (`gcs=0`)** vs prior `7,489ms` (**`~88x` speedup**).
  - Compile `bootstrap/compiler/emitter.eli`: **`2,295ms`** vs `11,597ms` (**`~5x` speedup**).
  - `make bootstrap-release` + `make verify-bootstrap`: **`233s`** (corrected full-log duration, partially overlapping ERT CPU) vs `397s` (**`1.7x` speedup**), `verification: identical` (`355` files, Stage 2/3 `productSha256` `b1f47937e1a15c46444a894ebcb2ca3cfac7167bf43396791cd38ed02444db24`, byte-identical to reference `32.0.50`).
  - `make byte-compile` (61 files): **`3s`** vs `41s` (**`13.6x` speedup**), **`58/61`** (**100% non-Org files pass with 0 warnings / 0 errors**; only the 3 expected `org` / `ox-html` files fail).
  - `19`-file combined core ERT (`291` cases): **`291/291` pass**, **`73.62s` (`74s` wall)** vs `196.08s` (`211s` wall) (**`2.85x` speedup**).
  - `tests/eliscript-repl-tests.el`: **`4/4` pass** (`0.70s`); `tests/eliscript-mode-tests.el`: **`20/22` pass** (`0.91s` vs `18.34s`).
  - `(require 'uuid)` + `35a` ReDoS: **`42ms`** (`uuid=loaded`, `redos_sec=0.0001`).

## Cleanup & Recovery Boundaries

- **Retired Transient Artifacts**: Removed `target/` (`4.1G`), `build/local-elisp/` (`24M`), `build/acceptance/` (`264K`), `build/test-framework/` (`12K`), `build/{android-tests,bundle-tests,manuals-review,package-contracts,probes-tests,tooling-tests}` (empty contract test dirs), and `tools/__pycache__`; kept `dist/lisp` and `dist/macos/Femacs.app`. Empty `build/`; absent `target/` and `tools/__pycache__/`.
- **Recovery Recipe**: Rebuild release/test artifacts locally via `cargo build --release -p elisp`, `cargo test -p elisp`, or `femacs-build`. Restore retired `tools/check-unsafe-boundary.py` if needed via `git show 4b700589:tools/check-unsafe-boundary.py`.
- **Release Boundary**: **No release performed** (versions remain `0.0.1`; zero `git push`, `git tag`, `cargo publish`, `npm publish`, `gh release`, or `liuchong/homebrew-tap` edits).
