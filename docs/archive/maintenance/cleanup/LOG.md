## CLN328 — 2026-12-02: Replace Legacy Build Driver with `femacs-build` Under `cargo-x 0.4.2`

- Retired transient `target/` (`903M`), `build/*` (`1020M`), and `.x-cache/` (empty `build/`, absent `target/` and `.x-cache/`, kept `dist/lisp` `210M` and freshly built/signed `dist/macos/Femacs.app` `235M`) after migrating the build driver crate to `femacs-build/` and completing zero-trace cleanup:
  - **Build Driver & Task Runner Migration**: Relocated build driver crate to `femacs-build/`, updated `Cargo.toml`, `femacs-build/Cargo.toml`, `Cargo.lock` (`cargo metadata --locked --offline --no-deps`), `.github/workflows/ci.yml`, `x.toml` (`[driver]`, `[test-build]`, `check-all`), `crates/lisp/src/exec.rs`, `packaging/src/lib.rs`, `tools/**`, `AGENTS.md`, `README.md`, `packaging/**`, `docs/**`, `maintenance/**`, and refreshed `maintenance/tooling-inventory.json` (`26` file hashes/sizes refreshed) while preserving `%std-proc-run` deadlock & `tree-sitter 0.27.2` fixes verbatim.
  - **Verification (`controlled-run --profile build`, `exit_code=0`)**: `cargo x --version` (`cargo-x 0.4.2`), `cargo test --locked -p lisp-std` (`10/10`), `cargo x test-build` (`124/124`), `cargo x test-self` (`9/9`), `cargo x test-static` (`7/7`, `31.440s`), `cargo x build-terminal` + smoke (`299.803s`, `"42"`), and `cargo x build-macos` + `codesign --verify --deep --strict` + smoke (`305.725s`, `"42"`).
- [Report and recovery recipe](reports/2026-12-02-328-adopt-femacs-build.md).

## CLN327 — 2026-12-02: Pinned `cargo-x 0.4.2` Adoption, `std-proc-run` Pipe Deadlock & `tree-sitter 0.27.2` Fixes

- Retired transient `target/` (`2.2G`), `build/*` (`1011M`), `tools/__pycache__`, and `.x-cache/` (empty `build/`, absent `target/` and `.x-cache/`, kept `dist/lisp` `210M` and freshly built/signed `dist/macos/Femacs.app` `235M`) after migrating repo workflows to workspace-pinned `cargo-x = "=0.4.2"` and resolving both `build-terminal`/`build-macos` blockers:
  - **`std-proc-run` Deadlock & `bootstrap-resources.el`**: Fixed `crates/lisp-std/src/system.rs` to drain `stdout`/`stderr` on reader threads before feeding `stdin` on a writer thread (added `std_proc_run_large_stdin_does_not_deadlock` `256 KiB` test; `cargo test --locked -p lisp-std` `10/10`) and updated `tools/bootstrap-resources.el` (`bootstrap-resources--pipe-run`, strict compile `0` warnings, updated `maintenance/tooling-inventory.json`).
  - **`tree-sitter 0.27.2` SDK Compatibility**: Updated `femacs-build/src/treesit.rs` (`is_supported_sdk_version` accepting `0.27.1` & `0.27.2` with identical `api.h` SHA-256 & ABI `15`, added `supported_sdk_versions_accept_0271_and_0272_only`; `cargo x test-build` `124/124`) and `docs/repository-bootstrap.md`.
  - **`cargo-x 0.4.2` Workspace Runner**: Added `crates/femacs-x` (`#![forbid(unsafe_code)]`, `cargo_x::run_os`), `.cargo/config.toml`, `x.toml` (without spurious `"--"` before `"{{args}}"` on strict-arg `.el` gates), `.gitignore` (`/.x-cache/`), `tools/unsafe-boundary-manifest.json`, and `AGENTS.md`/`README.md` docs; verified `cargo x --version`, `--list`, `check-own-voice -- --selftest` (`20/20`), `check-own-voice`, `check-crate-boundaries`, `check-unsafe-boundary`, `test-static` (`7/7`), `test-self` (`9/9`), and full end-to-end `cargo x build-terminal` (`284.218s`, smoke `42`) + `cargo x build-macos` (`325.489s`, `codesign` & smoke `42`).
- [Report and recovery recipe](reports/2026-12-02-327-cargo-x-and-proc-treesit-fixes.md).

## CLN326 — 2026-11-30: `eliscript` Push, `install.sh` Smoke, `kill-emacs-hook` Implicit Exit Fix & Cleanup

- Retired transient `target/` (`1.7G`), `build/*`, and `packaging/npm/femacs/{node_modules,dist,.tmp,package-lock.json}` (empty `build/`, absent `target/` and `node_modules/`, kept `dist/lisp` `210M` and `dist/macos/Femacs.app` `235M`):
  - **Cross-Repo Push & Live `install.sh` Smoke**: Verified GPG signature and pushed `eliscript` commit `3e0350bc` to `origin/master` (clean tree); verified isolated real-network `curl -fsSL https://femacs.com/install.sh | ... sh -s -- --only elisp` (`run_id=5b085b9a547b44d686d16c8e5226137f`, `elisp 0.0.2`, `42`).
  - **npm `femacs@0.0.2` Interactive 2FA Boundary**: Verified `npm whoami` (`liuchong`), `npm test` (`9/9`), and `prepack` (`85.9 kB`); `npm publish --access public` paused at interactive browser CLI auth (`Authenticate your account at: https://www.npmjs.org/auth/cli/...`), cleanly halted and cleaned transient files pending user interactive publish.
  - **`elisp` `kill-emacs-hook` Implicit Normal Exit Fix**: Added `finish_normal_exit` in `crates/elisp/src/cli.rs` for normal completion of `Command::Eval`, `Command::Run`, and `Command::Batch` plus 4 regression checks (`test_kill_emacs_hook_implicit_and_explicit_exit`) in `crates/elisp/tests/cli_integration.rs`; `cargo test -p elisp` passed (`0` warnings, `4/4` unit + `cli_integration`, `run_id=7581e48da5834a3c9eb29bb87c27c5fe`) alongside `fe-test --suite static --no-cache` (`7/7`).
- [Report and recovery recipe](reports/2026-11-30-326-kill-emacs-hook-and-eliscript-push.md).

## CLN325 — 2026-11-29: Unified `v0.0.2` Multi-Channel Release & Post-Release Cleanup

- Retired transient `target/` (`5.3G`), `build/*` (`63M`, incl. release archive staging & temporary `homebrew-tap` clone), `tools/__pycache__`, and `packaging/npm/femacs/{node_modules,dist,.tmp,package-lock.json}` (empty `build/`, absent `target/` and `tools/__pycache__/`, kept `dist/lisp` `210M` and `dist/macos/Femacs.app` `235M`) after publishing unified `v0.0.2`:
  - **Version & Test Alignment Fixes**: Updated `crates/elisp/src/cli.rs` (`HELP_TEXT` uses `env!("CARGO_PKG_VERSION")`), `crates/elisp/tests/cli_integration.rs`, `crates/lisp/stdlib/core-prelude.el` (`lisp-core-version` `"0.0.2"`), and `packaging/npm/femacs/test/installer.test.eli`; rebuilt `--release` for 4 Unix targets (`x86_64-unknown-linux-gnu` linked via `tools/zig-linux-linker.el` with `ZIG_TARGET=x86_64-linux-gnu`), packed flat tarballs + `SHA256SUMS.txt`, synced dist manifests, refreshed READMEs & Pages (`docs/`), pushed GPG-signed `c927870a`, and passed `npm test` (`9/9`), `cli_integration`, `femacs-build` unit tests, and `femacs-build release check --version 0.0.2` (`5/5` `cargo package`, `check-own-voice.el`, `check-crate-boundaries.el`).
  - **Multi-Channel Publish**: Published & indexed `lisp-vm`, `lisp-std`, `femacs`, `lisp`, and `elisp` (`0.0.2`) on crates.io; pushed GPG-signed tag `v0.0.2` (`c927870a`) and created GitHub Release (`https://github.com/liuchong/femacs/releases/tag/v0.0.2`) with 4 Unix tarballs + `SHA256SUMS.txt` (Windows remains cross-compile architecture verified only); synced & pushed GPG-signed `b0e328f` to `liuchong/homebrew-tap`; verified `npm` tarball `prepack` (`85.9 kB`, 10 files) while `npm publish --access public` exited `E404` pending host npm auth/OTP.
  - **Live Homebrew `elisp 0.0.2` Verification**: Upgraded local Homebrew `liuchong/tap/elisp` (`0.0.1 -> 0.0.2`, `brew test liuchong/tap/elisp` OK, `elisp --version`, `--help`, `eval 'lisp-core-version'` -> `"0.0.2"`), fixed `(executable-find "elisp")` in `tools/test-tooling-modernization.el` + synced `maintenance/tooling-inventory.json`, and passed `fe-test --suite static --no-cache` (`7/7`, `26.636s`, `run_id=6e2c9cf4dad3429498e616a85f05e268`) and `fe-test --suite self --no-cache` (`9/9`, `6.87s`, `run_id=effcd662042145b9958ebbcd5e899e84`).
- [Report and recovery recipe](reports/2026-11-29-325-v0-0-2-release.md).

## CLN324 — 2026-11-29: Zero Python/Shell Auxiliary Glue (`100%` Pure FEmacs `elisp` Tooling & P-102 Retirement, NO PUBLISH)

- Retired transient `target/`, `build/*`, `tools/__pycache__`, and all `302` remaining non-external `.py`/`.sh` glue and historical C->Rust migration comparison scripts (recording exact `634fc6df` byte counts, SHA-256 hashes, replacements, and `git show 634fc6df:<path>` recovery commands in [`docs/retired-scaffolding.md`](../../docs/retired-scaffolding.md) Section 十三; keeping only external ecosystem-forced `docs/install.sh`, `packaging/homebrew/{elisp,femacs}.rb`, and static fixtures/verbatim trees; empty `build/`, absent `target/` and `tools/__pycache__/`, kept `dist/lisp` and `dist/macos/Femacs.app`):
  - **Runtime ZIP APIs & Caller Helper**: Added `std-zip-entries`, `std-zip-read-entry`, `std-zip-build` (`crates/lisp-std/src/archive.rs`, `crates/lisp/stdlib/std/archive.el`, `crates/lisp/tests/std_batteries_integration.rs`) and `femacs-build::tooling::{elisp_program,elisp_script_args}`.
  - **Pure Elisp Tooling Migration**: Replaced all build, resource, manual, npm, Zig, macOS acceptance, Android APK/layout/device/readiness, ERT/L5, `runtime-owner.el`, and G4 modernization contract scripts with strict zero-warning `elisp` equivalents (`52/52` `.el` files across `tools/`, `tools/testing/`, and `packaging/npm/femacs/scripts/`), switched `femacs-build/src/{main,runtime,macos,standalone,manuals,cargo_build,probes,android/*}.rs` and `tools/testing/suites/suite-static.el` (`0` `python3` references), updated `AGENTS.md` §7, `tools/test-repository-bootstrap.el`, and `maintenance/tooling-inventory.json` (`239` baseline `entries` + `121` `new_entries`).
  - **Full Local Verification (Hold Publish `0.0.1`)**: `lisp-vm --lib --features isolate_vm` (`17/17`), `lisp-std` (`9/9`), `lisp` (`23/23` + `engine_integration` `13` + `std_batteries_integration` `4`), `elisp` (`4/4` + `cli_integration`), `femacs-build` (`123/123`), 5-crate `cargo package --no-verify --allow-dirty`, `52/52` strict byte-compile, `test-tooling-modernization.el` (`6/6`), `test-ert-harness.el` (`12/12`), `test-macos-stability.el` (`3/3`), `check-own-voice.el` (`0` failures), `check-unsafe-boundary.el` (`0` errors, `178` forbid, `6,458/6,458` `SAFETY:`), `check-cli-options.el`, `check-crate-boundaries.el`, `check-ledger-ticks.el`, `fe-test --suite self` (`9/9`), and `fe-test --suite static --no-cache` (`7/7`, `26.575s`, `exit_code=0`).
- [Report and recovery recipe](reports/2026-11-29-324-zero-python-shell-elisp-tooling.md).

## CLN323 — 2026-11-29: Pre-`v0.0.2` Mega-Batch (`.elc`/`.pdmp` Warmup, 0 Warnings, Upstream 32 Backports, Batch 4 `check-unsafe-boundary.el`, `58/61` Clean)

- Retired transient `target/` (`4.1G`), `build/local-elisp/` (`24M`), `build/acceptance/` (`264K`), `build/test-framework/` (`12K`), empty `build/*-tests`/`manuals-review`/`package-contracts` dirs, `tools/__pycache__`, and legacy Python gate `tools/check-unsafe-boundary.py` (`40,111` B, sha256 `5ab5bfb8b50a32ac61c5f73b4400726b35dd48227a2974186806f4cb4624c8dc`, recoverable via `git show 4b700589:tools/check-unsafe-boundary.py`; empty `build/`, absent `target/` and `tools/__pycache__`, kept `dist/lisp` and `dist/macos/Femacs.app`) after completing Waves A–D without publishing:
  - **Wave A (Perf & 0 Warnings & Parity)**: Eliminated all `806` workspace warnings (`crates/lisp-vm/src/{lib.rs,nonlocal.rs,roots.rs,state.rs,ported/src/include/{frame,lisp}.rs}`); added 2-phase `.elc` + compact `4.3 MB` `.pdmp` `cache warm` & `Batch`/`RpcHttp` auto-warm (`crates/elisp/src/cli.rs`), tuned GC thresholds + `pcase`/`cl-macs` preload, added verbatim `crates/lisp/stdlib/thingatpt.el` & headless edit/compile definitions (`comment-end`, `thing-at-point`, `beginning-of-defun`, `end-of-defun`, `back-to-indentation`, `previous-error`, `compilation-start`) in `core-boot.el` / `core-prelude.el`, and verified via `cli_integration.rs` (`test_warm_bytecode_pdmp_and_runtime_defaults`). Warmed startup dropped `4.309s -> 0.040s` (`>107x`).
  - **Wave B (Upstream Mainline 32 Backports `fd7afced403..9aae50ef83d`)**: Ported linear-time regexp failure memoization (`regex-emacs.rs`), VM fixes in `process.rs`/`coding.rs`/`editfns.rs`/`alloc.rs`/`pdumper.rs`/`lread.rs`/`fns.rs`, upstream `emacs-lisp/{bindat,uuid}.el` + `files.el` & `bytecomp.el` improvements (`test_upstream_backports`), and macOS `platform/macos/nsterm.swift` `ns_displays_reconfigured` / `ns_safe_redisplay` fixes.
  - **Wave C (Batch 4 Migration)**: Rewrote `tools/check-unsafe-boundary.py` 1:1 to pure FEmacs [`tools/check-unsafe-boundary.el`](../../tools/check-unsafe-boundary.el) (`--selftest` `7/7`, `751` files `file_diffs=0`, `6,458/6,458` `SAFETY:`, `178` `forbid`), moved `suite-static.el` to `6/7` native `elisp` gates, and updated `femacs-build/src/main.rs`, 8 Python test callers, `docs/retired-scaffolding.md` (Section 十二), and `maintenance/tooling-inventory.json`.
  - **Wave D Verification**: `cargo build --release -p elisp` (`0` warnings), `lisp-vm` (`17/17`), `lisp-std`/`lisp`/`elisp`, `femacs-build` (`125/125`), `fe-test --suite self` (`9/9`, `7.79s`), `fe-test --suite static --no-cache` (`7/7`, `27.076s`), 5-crate `cargo package --no-verify --allow-dirty` (`17K..3.9M`), and clean-tree `Eliscript` (`7fd6c1ee`): load `84-87ms` (`~88x`), `make byte-compile` `3s` **`58/61`** (all `58` non-Org clean, `13.6x`), `make bootstrap-release` **`233s`** (`1.7x`) + `verify-bootstrap` `355/355` identical, 19-file ERT **`291/291`** (`73.62s`, `2.85x`), `eliscript-mode-tests` **`20/22`** (`0.91s`), `42ms` ReDoS+uuid. Held before push/tag/publish pending explicit user approval.
- [Report and recovery recipe](reports/2026-11-29-323-v002-mega-batch-perf-upstream-and-unsafe-boundary-el.md).

## CLN322 — 2026-11-29: Pre-`v0.0.2` `elisp` Fixes, Script Migration Batches 2–3, `Eliscript` 291/291 + Stage 0..3 Closure (NO PUBLISH)

- Retired transient `target/` (`3.4G`), `build/local-elisp/` (`23M`), `build/cargo/`, `build/test-framework/`, `tools/__pycache__`, and legacy Python gates (`tools/check-cli-options.py`, `tools/test-repository-bootstrap.py`, `tools/check-ledger-ticks.py`, `tools/check-own-voice.py`; absent `target/` and `tools/__pycache__`, kept `dist/lisp` and `dist/macos/Femacs.app`) after completing local cross-repo `elisp` dogfooding fixes and tooling migrations without publishing:
  - Fixed `isolate_vm` async child reaping in `crates/lisp-vm/src/ported/src/process.rs` (`poll_isolate_child_processes`), CLI `-f`/`--funcall` tail args + incremental unknown option forwarding + `"--"` + `--script` `command-line-args` (`crates/elisp/src/cli.rs`, `crates/lisp-vm/src/host_runtime.rs`), headless syntax tables / undo runtime (`atomic-change-group`, `undo-more`, `primitive-undo`) / `pp-to-string` & ERT multi-line continuation (`emacs-lisp/{lisp-mode,syntax,lisp}` autoloads, `indent-line-to`, `indent-region`, `indent-according-to-mode`, `delete-horizontal-space`) / `compile` vars (`compilation-error-regexp-alist-alist`, `next-error-last-buffer`) / `uniquify` / `process-file`, plus headless `time-date.el`, `url-parse.el`, `url-util.el`, `calendar.el`, `emacs-lisp/eldoc.el`, `imenu.el`, `flymake.el`, and `project.el` (`crates/lisp/stdlib/`), with end-to-end coverage in `crates/elisp/tests/cli_integration.rs` (`test_dogfood_v002_regressions`).
  - Migrated Batches 2–3 to native `elisp`: added [`tools/check-cli-options.el`](../../tools/check-cli-options.el), [`tools/test-repository-bootstrap.el`](../../tools/test-repository-bootstrap.el), [`tools/check-ledger-ticks.el`](../../tools/check-ledger-ticks.el), and [`tools/check-own-voice.el`](../../tools/check-own-voice.el) (`5/7` `suite-static` gates and `100%` of `femacs-build/src/release.rs` checks on `elisp`); registered retirements in `docs/retired-scaffolding.md` (Sections 十–十一) and `maintenance/tooling-inventory.json` (`entries=239`, `new_entries=206`).
  - Verified (`run_id=d8ffd8f4c34349fb89fc998bc07d9b16`, `b1fc87c4d29d440a99b9f91b668933e8`, `75de5d80285246b2a8a09523217fa603`): `lisp-vm --lib --features isolate_vm`, `lisp-std`/`lisp`/`elisp`, `femacs-build` (`125/125`), `fe-test --suite self` (`9/9`, `9.054s`), `fe-test --suite static --no-cache` (`7/7`, `38.239s`), 5-crate `cargo package --allow-dirty --no-verify` (`< 10 MiB` each: `51K`..`3.9M`), and aligned `Eliscript` (`7fd6c1ee` clean) full verification (`make bootstrap-release` `397s` exit `0`, `make verify-bootstrap` `355` files byte-identical `b1f47937…`, 19-file core ERT `291/291` exit `0`); post-cleanup all static/unsafe/modernization/hygiene checks passed (`0` failures, `6,448/6,448` `SAFETY:`, `178` `forbid`, `33/33`). Held before push/tag/publish pending explicit user approval.
- [Report and recovery recipe](reports/2026-11-29-322-elisp-dogfooding-v002-prep-and-script-migration.md).

## CLN321 — 2026-11-28: Split Homebrew Tap (`elisp`/`femacs`), Local `elisp 0.0.1` Dogfooding, Eliscript Dispatch & Script Migration Batch 1

- Retired transient `target/`, `build/*`, `tools/__pycache__`, and legacy Python script `tools/check-crate-boundaries.py` (`4,193` B, sha256 `b6f812e1802689fa187b717bf8e20b8e15b8c1f4b85007993c20d7b2f8e49694`, recoverable via `git show 07f77fb0:tools/check-crate-boundaries.py`; empty `build/`, absent `target/` and `tools/__pycache__`, kept `dist/lisp` and `dist/macos/Femacs.app`) after splitting Homebrew formulae and completing tooling migration Batch 1:
  - Split `packaging/homebrew/` into standalone [`elisp.rb`](../../packaging/homebrew/elisp.rb) (`bin.install "elisp"`) and editor-launcher [`femacs.rb`](../../packaging/homebrew/femacs.rb) (`bin.install "femacs", "fe"`), pushed GPG-signed `58239c1` to `https://github.com/liuchong/homebrew-tap` (`run_id=8e8fc4d30fa345c7907aed2ec8c286a5`), added `--only elisp|femacs|all` to `docs/install.sh` (`sh -n` OK), updated `femacs-build/src/release*.rs`, docs, GitHub Pages (`PAGES_CHROME_VERIFY_OK` 15 checks `run_id=f78c767a948043898e555653bfee18d4`), and `gh release edit v0.0.1` (`125` `femacs-build` unit tests + `release check v0.0.1: OK` `run_id=f334a9168b17435ba52567bf6b641af4`).
  - Installed published `elisp 0.0.1` locally via Homebrew (`run_id=4de8ce51ca5940ae9dc3dc4a4c2590f7`) with zero Homebrew paths committed inside project repositories; dispatched Stage-0 bootstrap migration to the `Eliscript` conversation; replaced `tools/check-crate-boundaries.py` with [`tools/check-crate-boundaries.el`](../../tools/check-crate-boundaries.el) (`ok (3/3)` + `standalone=8` `run_id=9e2403e82b504b6497170a0bb2a5869b`), updated `tools/testing/{fe-test,fe-test-dsl,suites/suite-static}.el`, verified strict byte-compile `BYTE_COMPILE_ALL_OK` on `elisp 0.0.1`, updated `docs/retired-scaffolding.md` (Section 九) & `maintenance/tooling-inventory.json`, and logged the `elisp 0.0.1` isolate async `make-process` zombie-reap bug as P0 #1 for `v0.0.2`.
- [Report and recovery recipe](reports/2026-11-28-321-homebrew-split-elisp-dogfood-batch1.md).

## CLN320 — 2026-11-28: Multi-platform `v0.0.1` archives, `femacs@0.0.1` npm (Eliscript), `liuchong/homebrew-tap` & `install.sh`

- Retired transient `target/`, `build/*` (`release-assets/`, `npm-verify/`, `install-sh-verify/`, `homebrew-tap/`), `tools/__pycache__`, and `packaging/npm/femacs/{node_modules,dist,.tmp,package-lock.json}` (empty `build/`, absent `target/`, `node_modules/`, `dist/`, `.tmp/`, and `tools/__pycache__`; kept `dist/lisp` and `dist/macos/Femacs.app`) after completing multi-channel `v0.0.1` binary distribution and integrating it into `femacs-build release`:
  - Fixed `NEAR_STACK_TOP!` in `crates/lisp-vm/src/ported/src/include/thread.rs` for non-`aarch64` architectures; built & uploaded 4 Unix release archives (`aarch64-apple-darwin`, `x86_64-apple-darwin`, `aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-gnu`, `run_id=b604239005fd49e2b763766be13cd3bf` & `6518a70043684b3cbe082d53739589b3`) + `SHA256SUMS.txt` onto existing GitHub Release `v0.0.1` (tag `v0.0.1` kept pinned at `874a28d0`; `x86_64-apple-darwin` verified via `--release` + `otool -L` without Rosetta/physical Intel Mac exec; Linux cross-compiled via Zig `glibc >= 2.31`; Windows unprebuilt in `v0.0.1`).
  - Added 100%-Eliscript (`.eli`) `packaging/npm/femacs/` (`0` runtime dependencies, Method 2 `prepack` `bun build`, dedicated `5.7 kB` `README.md`, `FEMACS_NPM_ELISCRIPT_TESTS_OK (9 cases)` `run_id=2b1c5556f4c64845ae1be49be3e0d41f`, `85.8 kB` tarball `femacs-0.0.1.tgz`, real-network smoke `run_id=f717875435e14dc28847f9abd229b801`), published `femacs@0.0.1` to npm (`run_id=cd7922157bed412eb228af71e3a33a8e`, live `latest: 0.0.1`, `bin: { elisp, femacs, fe }`), created GPG-signed public https://github.com/liuchong/homebrew-tap (`packaging/homebrew/femacs.rb`, `run_id=86ff709564c84e49b9b56b0b4d862328`), and added `docs/install.sh` (`https://femacs.com/install.sh`, `sh -n` + real-network install OK).
  - Unified all channels into `femacs-build/src/release.rs` + `release_tests.rs` (`sync-dist`, `bump`/`check`/`publish` extensions, `run_id=57b6bd9b619f49ef965d853424812ed3` & `d4946c4800574c04b548ea08f8150a4c`), refreshed `docs/release-process.md`, `README.md`, `docs/i18n/zh-CN/README.md`, `docs/support-matrix.md`, `docs/index.html`, `docs/pages/{lisp,start}.html` (headless Chrome `PAGES_CHROME_VERIFY_OK` `run_id=b4a10b7b531f467da1129edbe0427eaa`), updated `v0.0.1` release notes via `gh release edit`, and passed all 6 static gates + `git diff --check` + zero tracked `.js`/`.mjs` (`run_id=d952e3cec4254c77be3b743991d162d0`).
- [Report and recovery recipe](reports/2026-11-28-320-npm-homebrew-prebuilt-v0-0-1.md).

## CLN319 — 2026-11-28: Unified `v0.0.1` crates.io & GitHub Release, `eliscript@0.1.4` Pages upgrade & `femacs-build release`

- Retired transient `target/` build/package directories after completing the `v0.0.1` multi-crate release, refreshing all docs/Pages on `eliscript@0.1.4`, and implementing the programmatic 5-crate release driver (`build/` empty, `target/` and `tools/__pycache__` absent; kept `dist/lisp` and `dist/macos/Femacs.app` with empty `diff -rq` vs `/Applications/Fe.app`):
  - Added `#![forbid(unsafe_code)]` `femacs-build/src/release.rs` + `release_tests.rs` (`plan`, `bump`, `check`, `notes`, `publish`) and `docs/release-process.md` covering all 5 unified crates (`lisp-vm`, `lisp-std`, `femacs`, `lisp`, `elisp`, `123` `femacs-build` unit tests `run_id=bfa79959f00947b08108141238dbde3c`, 5-crate `release check` `run_id=3660a665087143abafbabf03994d768b`), registered in `tools/unsafe-boundary-manifest.json` (`178` `forbid_unsafe_files`) and `maintenance/tooling-inventory.json`.
  - Updated all 4 standalone `Cargo.toml`/`README.md`s (zero `../` links, `homepage = "https://femacs.com/"`), `README.md`, `docs/i18n/zh-CN/README.md`, `docs/support-matrix.md`, `docs/design/lisp-core.md`, and `docs/index.html` + `docs/pages/` (added `docs/pages/lisp.html`, `15`-card `docs-hub.html`, upgraded to `eliscript@0.1.4`, verified in headless Chrome across 5 routes × 3 viewports `1440`/`390`/`320` with `0` errors and `0` overflow `run_id=8f825a6666dc412fadb47c7ccc0ba1b2`).
  - Verified pre-release 6 static gates + `git diff --check` (`run_id=eadd1dd4c7a64d678345546388e54bec`, `474` active files, `178` `forbid_unsafe_files`, `6,446/6,446` `SAFETY:`), GPG-signed commit `874a28d0` (`origin/master`), ran `femacs-build release publish --version 0.0.1 --execute --skip-already-published` (`run_id=2875d24452f54ecd94c99144482ff1ea`: published & indexed `lisp-vm`, `lisp-std`, `lisp`, `elisp` at `0.0.1`, counted previously published `femacs 0.0.1`, pushed GPG-signed tag `v0.0.1` `5979d6d9`, and created GitHub Release `https://github.com/liuchong/femacs/releases/tag/v0.0.1` while explicitly disclosing Windows is cross-compile architecture verified ONLY).
- [Report and recovery recipe](reports/2026-11-28-319-v0-0-1-release-and-pages.md).

## CLN318 — 2026-11-27: Four-crate split (`lisp-vm`, `lisp-std`, `lisp`, `elisp`) & orthogonal feature design

- Retired transient local build, packaging, and cache artifacts (`target/` `6.7G`, `build/pkg-verify/` `880M`, `build/cln318_matrix.log` `4.9M`, `build/acceptance` `88K`, `build/test-framework` `24K`, plus remaining `build/*` and `tools/__pycache__`; empty `build/`, absent `target/` and `tools/__pycache__`) after consolidating into 4 publishable crates with orthogonal features:
  - Renamed `crates/lisp-core` -> `crates/lisp` (`[lib]` pure embedder library: `default = ["vm", "std"]`, orthogonal `vm` / `std` / `pkg`, `default-features = false` zero-VM reuse for `femacs-build`; exports `lisp::prelude::*`, `lisp::vm`, `lisp::stdlib`; unified env vars `LISP_CACHE_DIR`, `LISP_VERBOSE`, `LISP_NO_AUTO_WARM`, `LISP_CONCURRENCY` and cache subdir `lisp`).
  - Split the standalone binary into `crates/elisp` (`[[bin]] name = "elisp"`, `default = ["repl-tty", "std"]`, `elisp> ` prompt, CLI/REPL/subcommand integration tests, independent `README.md`, `LICENSE`), cleaned `crates/femacs-host/Cargo.toml` (dropped unused `lisp-core` dep), updated `femacs-build`, `tools/testing/`, `tools/check-crate-boundaries.py` (`standalone=8`), `tools/unsafe-boundary-manifest.json`, `maintenance/tooling-inventory.json`, all 4 crate `README.md`s, and `docs/design/lisp-core.md`.
  - Verified (`cargo publish` and `~/.cargo/bin` install NOT run; Windows is **cross-compile architecture verified ONLY** with no physical Windows host runtime verification): 14-target 0-warning matrix + Windows `msvc`/`gnu` cross-checks + `cargo doc` (`run_id=2909e11fc75f4b0b847fd2895e8e47f6`, `0` warnings across `crates/{lisp-std,lisp,elisp}`), unit/integration suites across all feature combinations (`run_id=0116da1196d24de38eb8f64324ada9d5` & `ee365805201b44abbfe9bc2d63f84ddb`: `lisp-vm` `12/12` + `17/17`, `lisp-std` `8/8`, `lisp` `23/23`/`22/22`/`20/20` + `engine_integration` + `std_batteries_integration`, `elisp` `4/4` + `cli_integration` on both default & `--no-default-features`, `femacs-build` `119/119`), `fe-test` (`--suite self` `9/9` `run_id=3087b8fbca3b4eb088616a1bd512d7a3`; `--suite all --no-cache` `39/39` `run_id=f4b1ce4c22044f0886783fc769918942`), leaf `cargo package --allow-dirty` + 4-crate `cargo package --allow-dirty --no-verify` (`lisp-vm` `3.84 MiB`/`398`, `lisp-std` `0.06 MiB`/`16`, `lisp` `1.09 MiB`/`128`, `elisp` `0.05 MiB`/`10`; `LICENSE` + `README.md` present, `0` escapes), and isolated `build/pkg-verify/` `release` rebuild (`elisp 0.0.1`, `42`, `std-json-stringify`, `otool -L` `/usr/lib/libiconv.2.dylib` & `/usr/lib/libSystem.B.dylib` only; `run_id=38a8048dfa8d4154ac5e00270008b704`).
- Kept: `dist/macos/Femacs.app` (`diff -rq` vs `/Applications/Fe.app` empty) and `dist/lisp`; re-verified post-cleanup (`run_id=b73d9d2be3bd456589bb7ebb55ba4a11`, `exit=0`, `21.84s`) via all `6` static gates + `git diff --check` (`check-own-voice.py` `0` failures, `check-ledger-ticks.py` `58` bound / `0` failures, `test-tooling-modernization.py` `33/33`, `check-unsafe-boundary.py` `472` active files, `176` `forbid_unsafe_files`, `6,446/6,446` `SAFETY:`, `0` `static_mut_items`, `0` errors, `check-crate-boundaries.py` `ok`, `test-repository-bootstrap.py` `4/4`).
- [Report and recovery recipe](reports/2026-11-27-318-four-crate-lisp-elisp-split.md).

## CLN317 — 2026-11-27: `lisp-core` Phase 6 release polish, multi-crate `cargo package`, docs & pre-publish checklist

- Retired local build, packaging, and Python bytecode artifacts (`target/`, `build/*`, `tools/__pycache__`; empty `build/`, absent `target/` and `tools/__pycache__`) after completing Phase 6 (final phase) of the standalone general-purpose Lisp runtime roadmap:
  - Added `crates/lisp-std/LICENSE` (`GPL-3.0-or-later`), marked `crates/lisp-core/Cargo.toml` `flate2` optional under `vm`, and moved `repl.rs` symbol-prefix helpers to `#[cfg(any(feature = "repl-tty", test))]`, achieving `0` errors and `0` warnings across `crates/lisp-core/` and `crates/lisp-std/` for all feature combinations (`--all-targets`, `--no-default-features --all-targets`, `vm`, `repl-tty`, `std-batteries`, Windows `msvc`/`gnu`, and `cargo doc --no-deps`; `run_id=5210ab5326cf488b8310b3ea78983c5e`).
  - Completed `crates/{lisp-core,lisp-vm,lisp-std}/README.md` user/embedder guides and added §6 Pre-Publish Crate Rename & Release Checklist to `docs/design/lisp-core.md` (explicitly documenting Windows as cross-compile architecture verified ONLY without physical Windows host runtime verification).
  - Verified full `cargo package --allow-dirty` on `lisp-vm` and `lisp-std` plus multi-crate `cargo package -p lisp-vm -p lisp-core -p lisp-std --allow-dirty --no-verify` (`lisp-vm-0.0.1.crate` `3.84 MiB` / `398` entries, `lisp-std-0.0.1.crate` `0.05 MiB` / `16` entries, `lisp-core-0.0.1.crate` `1.10 MiB` / `131` entries; `LICENSE` + `README.md` included, `0` escapes), isolated extraction `release` rebuild in `build/pkg-verify/` (`lisp-core 0.0.1`, `42`, `std-json-stringify`, `otool -L` OS libs only; `cargo publish` not run), and full macOS test/`fe-test` re-verification (`run_id=9f67a17c86184075b749a3258cd2db37` & `b3bc0990cecf44f4922c4f7826243cf2`: `lisp-vm` `12/12` + `17/17`, `lisp-std` `8/8`, `lisp-core` `27/27` + `--no-default-features --features vm` `27/27` + `engine_integration` + `std_batteries_integration` `5/5`, `fe-test` `--suite self` `9/9` & `--suite all --no-cache` `39/39`).
- Kept: `dist/macos/Femacs.app` (`diff -rq` vs `/Applications/Fe.app` empty) and `dist/lisp`; re-verified post-cleanup (`run_id=4d541eb568e44b3cb4ab9619535ddc5f`, `exit=0`) via all `6` static gates + `git diff --check` (`check-own-voice.py` `0` failures, `check-ledger-ticks.py` `58` bound / `0` failures, `test-tooling-modernization.py` `33/33`, `check-unsafe-boundary.py` `471` active files, `175` `forbid_unsafe_files`, `6,446/6,446` `SAFETY:`, `0` `static_mut_items`, `0` errors, `check-crate-boundaries.py` `ok`, `test-repository-bootstrap.py` `4/4`).
- [Report and recovery recipe](reports/2026-11-27-317-lisp-core-phase6-release-polish-packaging.md).

## CLN316 — 2026-11-27: `lisp-core` Phase 5 Windows pure-Rust OS backend & cross-compile verification

- Retired local build, cache, and Python bytecode artifacts (`target/`, `build/*`, `tools/__pycache__`; empty `build/`, absent `target/` and `tools/__pycache__`) after delivering Phase 5 pure-Rust Windows OS support across `crates/lisp-core` and `crates/lisp-vm` (**cross-compile architecture verified ONLY; no physical Windows host runtime verification**):
  - Added `[target.'cfg(windows)'.dependencies] windows-sys = "0.61"` (`Cargo.toml`, `Cargo.lock`) and implemented Windows `windows-sys` OS bindings in `crates/lisp-core/src/os_ffi.rs` (`SetConsoleCtrlHandler`, `OpenProcess`/`TerminateProcess`, `CreateToolhelp32Snapshot`, RAII Job Object `CreateJobObjectW`/`AssignProcessToJobObject`/`TerminateJobObject`, `K32GetProcessMemoryInfo`/`GetProcessTimes`, registered in `tools/unsafe-boundary-manifest.json` and `maintenance/tooling-inventory.json`), Job-Object supervision in `#![forbid(unsafe_code)]` `exec.rs`, cross-platform `RpcTransport` + `--rpc-addr` TCP loopback in `rpc.rs`/`cli.rs`/`tests/engine_integration.rs`, and Windows `LOCALAPPDATA`/`USERPROFILE` cache root resolution in `stdlib_cache.rs`.
  - Updated Windows LLP64 layouts, UCRT `_errno`, `mini-gmp`/`bignum` limb widths, `#[repr(C, align(8))]` `sys_jmp_buf`, `struct face` padding (`xdisp.rs`, `term.rs`), and Unix-only module/shim gating across `crates/lisp-vm`.
  - Verified Windows cross-compile targets (`x86_64-pc-windows-msvc` & `x86_64-pc-windows-gnu`, default, `--no-default-features --features vm`, and `--tests`) with `0` errors and `0` warnings in `crates/lisp-core/` and `crates/lisp-std/` (no physical Windows host), plus macOS re-verification (`run_id=18b33918d71c4a898cc33d4367761fa2`, `c1c1a159f23d456eb0eb5b8337265e64`, `f0d5a1c44a12413097c757933fc15467`): `lisp-vm --lib` (`12/12`), `--features isolate_vm` (`17/17`), `lisp-std` (`8/8`), `lisp-core` (`27/27` + `14/14` `engine_integration` incl. `engine_rpc_tcp_loopback` + `5/5` `std_batteries_integration`), `--workspace`, `femacs-host --features tty_terminfo`, `--release` `otool -L` (`/usr/lib/libiconv.2.dylib` & `/usr/lib/libSystem.B.dylib` only), `fe-test --suite self` (`9/9`, `8.31s`), and `--suite all --no-cache` (`39/39`, `wall=17.248s`, `peakMem=206.23 MiB`).
- Kept: `dist/macos/Femacs.app` (`diff -rq` vs `/Applications/Fe.app` empty) and `dist/lisp`; re-verified post-cleanup (`run_id=75a4c1fa1e3545f3aa90a2b8e684a6d9`, `exit=0`) via all `6` static gates + `git diff --check` (`check-own-voice.py` `0` failures, `check-ledger-ticks.py` `58` bound / `0` failures, `test-tooling-modernization.py` `33/33`, `check-unsafe-boundary.py` `471` active files, `175` `forbid_unsafe_files`, `6,446/6,446` `SAFETY:`, `0` `static_mut`, `0` errors, `check-crate-boundaries.py` `ok`, `test-repository-bootstrap.py` `4/4`).
- [Report and recovery recipe](reports/2026-11-27-316-lisp-core-phase5-windows-cross-check.md).

## CLN315 — 2026-11-27: `lisp-core` Phase 4 Linux (`aarch64`/`x86_64`) OS layer & ephemeral `lima` real-VM verification

- Retired local build, cache, and Python bytecode artifacts (`target/`, `build/*`, `tools/__pycache__`; empty `build/`, absent `target/` and `tools/__pycache__`) plus tore down ephemeral Lima VM `femacs-linux-verify` (`limactl stop && limactl delete -f`, leaving `intent-backend` `Stopped` untouched) after delivering Phase 4 Linux support across `crates/lisp-vm` and `crates/lisp-core`:
  - Added Linux `aarch64` & `x86_64` glibc ABI layouts/constants/externs across `crates/lisp-vm/src/ported/lib/include/*.rs`, `lib/{boot-time,nproc}.rs`, `src/{callproc,dired,keyboard,pdumper,process,sysdep,timefns}.rs`, `src/include/{lisp,sfnt,systty,thread}.rs`, and `src/sys/client_os.rs`; added `/proc/{pid}/{status,stat}` `pid_rusage_info` (`crates/lisp-core/src/os_ffi.rs`), `script -qefc` PTY supervision (`crates/lisp-core/src/exec.rs`), and `--no-default-features --features vm` 0-warning `repl-tty` gating (`crates/lisp-core/src/repl.rs`).
  - Resolved five Linux-specific runtime issues uncovered on real Debian 12 `aarch64`: (1) ELF `.bss` zero-sized `VmGlobal<emacs_globals>` aliasing adjacent 8-byte slots in `IsolateContext` (`crates/lisp-vm/src/sys/isolate.rs` + unit test `zst_global_does_not_poison_adjacent_nonzero_slot`); (2) glibc `realloc(p, 0)` returning `NULL` (`rpl_realloc` enabled for `target_os = "linux"` in `stdlib.rs` & `scratch_buffer_grow_preserve.rs`); (3) gnulib `getrandom` / `copy_file_range` symbols shadowing native glibc syscalls for Rust `std::sys::random::linux` (`getrandom.rs`, `copy-file-range.rs`); (4) Darwin vs Linux bitflags/layouts (`SA_RESTART` colliding with Linux `SA_NOCLDWAIT`, plus `SA_ONSTACK`, `SA_SIGINFO`, `siginfo_t`, `stack_t`, `FASYNC`, `WCONTINUED`); and (5) multi-isolate `isolate_vm` `SIGCHLD` registration and `pthread_kill(0)` safety (`process.rs`, `sysdep.rs`).
  - Verified in ephemeral Lima VM (`Linux 6.1.0-54-cloud-arm64 #1 SMP Debian 6.1.190-1 aarch64 GNU/Linux`): `cargo check -p lisp-vm -p lisp-core -p lisp-std --target x86_64-unknown-linux-gnu` passed, `lisp-core --no-default-features --features vm` passed (`0` warnings in `crates/lisp-core/`), `lisp-std` (`8/8`), `lisp-vm --lib` (`12/12`), `lisp-vm --features isolate_vm --lib` (`17/17`), `lisp-core` (`27/27` unit + `13/13` `engine_integration` + `5/5` `std_batteries_integration`), `--release` `ldd` linked solely to system libraries (`linux-vdso.so.1`, `libgcc_s.so.1`, `libm.so.6`, `libc.so.6`, `/lib/ld-linux-aarch64.so.1`), and standalone release acceptance passed (`lisp-core 0.0.1`, silent cold boot + background `.pdmp` warm `13638.8ms -> 33.7ms`, PTY REPL + `history.txt`, 4-worker `NoGil` `2.59x` speedup, `init`/`pkg`/`run`/`test`).
  - Re-verified macOS host serially (`run_id=04ef0dd6cbfa402687df625a1a2cab1c` `exit=0`, `run_id=b011f16167314dda9d50af293b6a4870` `exit=0`, `run_id=c684b46830e54ff3aa854ab2acbd6933` `exit=0`): `lisp-vm --lib` (`12/12`), `--features isolate_vm` (`17/17`), `lisp-std` (`8/8`), `lisp-core` (`27/27` + `13/13` + `5/5`), `cargo check --workspace`, `cargo check -p femacs-host --features tty_terminfo`, `--release` `otool -L` (`/usr/lib/libiconv.2.dylib` & `/usr/lib/libSystem.B.dylib` only), `fe-test --suite self` (`9/9`, `7.37s`), and `--suite all --no-cache` (`39/39`, `wall=15.354s`, `peakMem=198.92 MiB`).
- Kept: `dist/macos/Femacs.app` (`diff -rq` vs `/Applications/Fe.app` empty) and `dist/lisp`; re-verified post-cleanup via all `6` static gates + `git diff --check` (`check-own-voice.py` `0` failures, `check-ledger-ticks.py` `58` bound / `0` failures, `test-tooling-modernization.py` `33/33`, `check-unsafe-boundary.py` `471` active files, `175` `forbid_unsafe_files`, `6,437/6,437` `SAFETY:`, `0` `static_mut`, `0` errors, `check-crate-boundaries.py` `ok`, `test-repository-bootstrap.py` `4/4`).
- [Report and recovery recipe](reports/2026-11-27-315-lisp-core-phase4-linux-lima-verify.md).

## CLN314 — 2026-11-27: `lisp-core` Phase 3 pure-Rust `crates/lisp-std` batteries & `init`/`pkg` workflow

- Retired `3` owned temporary build, packaging, and test-framework scopes (`20,582` files, `4,041` dirs, `2` symlinks, `7,939,996,649` logical bytes across `target/package` `4700af91…`, `target` `abf00f88…`, and `build/*` + `tools/__pycache__` `8f4ec491…`; empty `build/`, absent `target/` and `tools/__pycache__`) after delivering Phase 3 (`docs/design/lisp-core.md`): created 100% pure-Rust (`#![forbid(unsafe_code)]`, zero `cc`/C-sys deps) `crates/lisp-std` (`v0.0.1`) with HTTPS/HTTP client (`ureq` + `rustls` + `rustls-rustcrypto` + `webpki-roots`), embedded HTTP/1.1 `TcpListener` server, `redb` ACID KV store & pure-Rust transactional SQL engine, JSON/TOML/CSV/YAML/URL/Base64, tar/zip/gzip/zlib with traversal/symlink guards, `getrandom`/SHA/HMAC/UUID, `jiff` time/tz, `walkdir`/`globset`/fs/path, and `regex`/timeout-bounded `std/proc`/`.env`; wired shared `StdRuntime` into `Engine` and `NoGil` workers under `std-batteries` (keeping editor builds isolated via `default-features = false`), added 19 `stdlib/std/*.el` wrappers (incl. `std/cli` and `std/log`) + `core-prelude.el` autoloads, and implemented `lisp-core init` / `pkg` (`lisp.toml`, atomic `lisp.lock`, `.lisp-packages/`); verified `lisp-std` (`8/8`, `0` warnings), `lisp-core` (`27/27` unit, `0` warnings + `13/13` `engine_integration` + `5/5` `std_batteries_integration` suites), `--no-default-features --features vm` (`0` warnings), `lisp-vm --lib` (`12/12`), `lisp-vm --features isolate_vm --lib` (`16/16`), `femacs-build` (`119/119`), `http-host` (`9/9`), `fe-test` (`--suite self` `9/9`, `--suite all --no-cache` `39/39`), release `otool -L` (`/usr/lib/libiconv.2.dylib` & `/usr/lib/libSystem.B.dylib` only), and `cargo package` (`lisp-vm` `4,024,140` B / `398` entries, `lisp-core` `1,148,117` B / `131` entries, `lisp-std` `45,091` B / `15` entries, `0` escapes).
- Kept: `dist/macos/Femacs.app` (`diff -rq` vs `/Applications/Fe.app` empty) and `dist/lisp`; re-verified post-cleanup via all `6` static gates (`check-own-voice.py` `0` failures, `test-repository-bootstrap.py` `4/4`, `test-tooling-modernization.py` `33/33`, `check-ledger-ticks.py` `58` bound / `0` failures, `check-unsafe-boundary.py` `471` active files, `175` `forbid_unsafe_files`, `6,423/6,423` `SAFETY:`, `0` `static_mut`, `0` errors, `check-crate-boundaries.py` `ok` across `standalone=4` & editor isolation) and clean `git diff --check` (`run_id=9fc3c846e3d240fab10db603ab8580ba`, `23.030s`).
- [Report and recovery recipe](reports/2026-11-27-314-lisp-core-phase3-std-batteries-pkg.md).

## CLN313 — 2026-11-27: `lisp-core` Phase 2 `isolate_vm` No-GIL multi-core VM & concurrency stdlib (`std/task`, `std/chan`, `std/sync`)

- Retired `3` owned temporary build, packaging, and test scopes (`15,538` files, `1,700` dirs, `2` symlinks, `7,256,828,261` logical bytes across `build/cargo` `93f3643d…`, `build/pkg-check` `65ea592e…`, and `build/test-framework` + scratch `fa0db1b1…`; empty `build/` and `tools/__pycache__` absent) after delivering Phase 2 (`docs/design/lisp-core.md`): opt-in `lisp-vm/isolate_vm` (`default = []` preserved for editor builds; enabled by `lisp-core` `vm`), `IsolateContext` (`Send`) + `IsolateScopeGuard` + idempotent `resolve_fwd_ptr` + `pdumper` isolate relocations/bitset base cleanup + per-isolate `/dev/urandom` FD cleanup (`close_isolate_random_fds`) + process-once OS guards, `NoGil`/`Gil` `ConcurrencyMode` (`Engine: Send` in `NoGil`, `--concurrency=no-gil|gil`, `LISP_CONCURRENCY`), and `#![forbid(unsafe_code)]` concurrency bridge + `std/task`, `std/chan`, and `std/sync`; verified `lisp-vm --lib` (`12/12`), `lisp-vm --features isolate_vm --lib` (`16/16`), `lisp-core` (`26/26` unit + `13/13` `engine_integration` incl. warm-`.pdmp` `warm-gc-ok`), workspace checks (`femacs-build` `119/119`, `http-host` `9/9`, `femacs --lib` `0/0`), `fe-test` (`--suite self` `9/9`, `--suite all --no-cache` `39/39`), release `otool -L` (`/usr/lib/libiconv.2.dylib` & `/usr/lib/libSystem.B.dylib` only), `3.39x` parallel CPU speedup (`344.78 ms` vs `1168.30 ms` for `8`x `(bm-fib 32)` on `4` workers), and `cargo package` (`lisp-vm` `4,024,140` B / `398` entries, `lisp-core` `1,115,654` B / `110` entries, `0` escapes).
- Kept: `dist/macos/Femacs.app` (`diff -rq` vs `/Applications/Fe.app` empty) and `dist/lisp`; re-verified post-cleanup via all `6` static gates (`check-own-voice.py` `0` failures, `test-repository-bootstrap.py` `4/4`, `test-tooling-modernization.py` `33/33`, `check-ledger-ticks.py` `58` bound / `0` failures, `check-unsafe-boundary.py` `459` active files, `163` `forbid_unsafe_files`, `6,423/6,423` `SAFETY:`, `0` `static_mut`, `0` errors, `check-crate-boundaries.py` `ok`), empty `build/`, and absent `tools/__pycache__`.
- [Report and recovery recipe](reports/2026-11-27-313-lisp-core-phase2-nogil-concurrency.md).

## CLN312 — 2026-11-27: `lisp-core` Phase 1 host extension bridge, silent auto-warm `.pdmp`, pure-Rust TTY REPL & crate isolation

- Retired `3` owned temporary build, packaging, and test scopes (`652` files, `328` dirs, `0` symlinks, `271,163,633` logical bytes across `build/cargo` `94d8221f…`, `build/pkg-check` `da60de5a…`, and `build/test-framework` `2d814dc7…` + ephemeral `build/*`; empty `build/` and `tools/__pycache__` absent) after implementing Phase 1 (`docs/design/lisp-core.md`): `VmValue::Bytes` / `Value::Bytes` + `HostFnRegistry` (`Engine::register_fn` & `internal-host-call` safe across cold & `.pdmp` boots), centralized `brand.rs`, silent cold boot (`stderr=""` unless `--verbose`/`LISP_CORE_VERBOSE`), atomic `.warm.lock`/rename background `.pdmp` warm cache (`18.7 ms` warm eval), pure-Rust `rustyline` TTY REPL (`repl-tty` with multi-line validation, symbol completion, `Ctrl-C` `quit-flag` recovery, `Ctrl-D` exit `0`, persisted `history.txt`), `tools/check-crate-boundaries.py`, workspace `cargo test` (`lisp-vm --lib` `12/12`, `lisp-core` `26/26` unit + `8/8` `engine_integration`, `femacs-build` `119/119`, `http-host` `9/9`, `femacs --lib` `0/0`), `fe-test` (`--suite self` `9/9`, `--suite all --no-cache` `39/39`, `run_id=e4a21148eff841e484cc9dec190575bd`), and `cargo package` (`lisp-vm` `3.8MiB`, `lisp-core` `1.1MiB`, `0` escapes).
- Kept: `dist/macos/Femacs.app` (`diff -rq` vs `/Applications/Fe.app` empty) and `dist/lisp`; re-verified post-cleanup via all `6` static gates (`check-own-voice.py` `0` failures, `test-repository-bootstrap.py` `4/4`, `test-tooling-modernization.py` `33/33`, `check-ledger-ticks.py` `58` bound / `0` failures, `check-unsafe-boundary.py` `457` active files, `162` `forbid_unsafe_files`, `6,357/6,357` `SAFETY:`, `0` `static_mut`, `0` errors, `check-crate-boundaries.py` `ok`), empty `build/`, absent `tools/__pycache__`, and clean `git diff --check` (`run_id=3cdec2fa5c9e402fb49b9c5fd3702aa3`, `15.594s`, `exit=0`, `cleanup_complete=true`).
- [Report and recovery recipe](reports/2026-11-27-312-lisp-core-phase1-ext-silent-repl.md).

## CLN311 — 2026-11-27: Standalone general-purpose `lisp-core` v0.0.1 extraction & workspace cleanup

- Retired `3` owned temporary build, acceptance, packaging, and test-scratch scopes (`12,761` files, `1,950` dirs, `4` symlinks, `4,989,401,412` logical bytes across `build/cargo` `1c1423e8…`, `build/{acceptance,pkg-check,pkg-verify}` `1acc18f5…`, and `build/test-framework` `a4d0eb68…`; empty `build/` and `tools/__pycache__` absent) after extracting standalone general-purpose crates `crates/lisp-vm` (`0.0.1`) and `crates/lisp-core` (`0.0.1`, bundled gzip stdlib + `.pdmp` unpack cache, `Engine`/`Value`/`Error`, CLI `eval`/`run`/`repl`/`compile`/`test`/`cache`/`exec`, bounded JSON-RPC), migrating `femacs-host`, `femacs-tools`, `femacs-build`, and `fe-test` (`femacs-build` dependency eliminated for `fe-test`), verifying A1 (`otool -L` links only `/usr/lib/libSystem.B.dylib`), A2 (`lisp-vm-0.0.1.crate` `3.82 MiB`, `lisp-core-0.0.1.crate` `1.04 MiB`, `0` escapes, isolated cold & warm `42`), A3 CLI + corrupt `.pdmp` fallback + RPC matrix, A4 `fe-test` without `femacs-build` (`--suite self` `9/9`, `--suite all --no-cache` `38/38`, `run_id=1484d33a545d48f3a62c7c1295367591`), A5 workspace checks + isolated `cargo install`, and A6 `cargo test` (`femacs-build` `119/119`, `lisp-vm` `12/12`, `lisp-core` `23/23` unit + `7/7` `engine_integration`, `femacs` `5/5`, `http-host` `9/9`, `run_id=b0448bc458e24622b13fa88c604557aa`).
- Kept: `dist/macos/Femacs.app` (`diff -rq` vs `/Applications/Fe.app` empty) and `dist/lisp`; re-verified post-cleanup via all `5` static Python gates (`check-unsafe-boundary.py` `455` active files, `160` `forbid_unsafe_files`, `6,351/6,351` `SAFETY:`, `0` `static_mut`, `0` errors; `check-ledger-ticks.py` `58` bound / `0` failures; `check-own-voice.py` `0` failures; `test-repository-bootstrap.py` `4/4`; `test-tooling-modernization.py` `33/33`), empty `build/`, absent `tools/__pycache__`, and clean `git diff --check` (`run_id=270e31929eeb4d419dc769bf25407e30`, `18.672s`, `exit=0`, `cleanup_complete=true`).
- [Report and recovery recipe](reports/2026-11-27-311-standalone-lisp-core-v0-0-1.md).

## CLN310 — 2026-11-27: `fe-test` R3 narrow edge-case closure (stale `SIGKILL` prevention & unconfirmed `mem-tree` root omission)

- Retired `2` owned temporary build/scratch scopes (`1,346` files, `391` dirs, `2` symlinks, `231,711,905` logical bytes across `build/cargo` `c2548145…` and `8` ephemeral `femacs-build` unit-test dirs `5f90c439…`; empty `build/` and `tools/__pycache__` absent) after removing `last_survivors` carry-over across `SIGTERM`→`SIGKILL` phases in `reap_tracked_tree_with_ident`, calling `tree.drop_root_after_wait()` immediately on `child.try_wait()` `Ok(Some(_))` in `terminate_tracked_tree`, omitting unconfirmed `mem-tree` roots absent from `ps_rss_by_pid` in `sample_pid_memories` (`femacs-build/src/test_exec.rs`), and verifying `femacs-build` (`134/134`, `run_id=3c2de89af74b4915b4c5a160356e49f5`).
- Kept: `dist/macos/Femacs.app` (`235M`), `/Applications/Fe.app` (`235M`), and `dist/lisp` (`210M` bound to `9ef6e40f`); re-verified post-cleanup via empty `diff -rq`, strict `codesign`, `femacs-lisp 42`, `Fe.app` `(42 t t nil t)`, `emacsclient 32.0.50`, all `5` static Python gates (`445` active files, `152` `forbid`, `6,345/6,345` `SAFETY:`, `0` errors), empty `build/`, and absent `tools/__pycache__` (`run_id=26243c746b2b448181f99a9463aa3159`, `19.867s`, `exit=0`, `cleanup_complete=true`).
- [Report and recovery recipe](reports/2026-11-27-310-fe-test-r3-closure.md).

## CLN309 — 2026-11-27: `fe-test` R2 narrow edge-case closure (`test_exec` snapshot/PGID safety, mem-row guard, hermetic cache env)

- Retired `3` owned temporary build/test scopes (`1,901` files, `671` dirs, `2` symlinks, `296,224,827` logical bytes across `build/cargo` `42dd4f27…`, `build/test-framework` `93e85ac0…`, and `8` ephemeral `femacs-build` scratch dirs `42cea037…`; empty `build/` and `tools/__pycache__` absent) after propagating `snapshot_process_table()` errors (`compute_mem_tree` exits non-zero, `reap_tracked_tree_with` returns `false` on snapshot error), locking `root_retired` and deriving PGID signals solely from verified alive members in `femacs-build/src/test_exec.rs`, guarding `femacs-test-mem-v1` + per-PID row presence in `tools/testing/fe-test-scheduler.el`, scrubbing external `EMACSLOADPATH`/`EMACSDATA`/`EMACSDOC`/`EMACSPATH` on hermetic suites while disabling cache on active external overrides and distinguishing unset vs empty `:env` in `fe-test-cache.el`, and verifying `femacs-build` (`132/132` incl. `3` simulated process-table tests, `run_id=bcfad7672d344109ba315315b6417c3c`), `--suite self` (`9/9`, `6.515s`), and targeted hermetic cold/warm `smoke` (`7/7`), `host` (`5/5` cold & `5` cached), and `ert/eval-tests` (`1/1` cold & cached) (`run_id=7eb5a1b1affd43f6a02fb17c3948d898`).
- Kept: `dist/macos/Femacs.app` (`235M`), `/Applications/Fe.app` (`235M`), and `dist/lisp` (`210M` bound to `9ef6e40f`); re-verified post-cleanup via empty `diff -rq`, strict `codesign`, `femacs-lisp 42`, `Fe.app` `(42 t t nil t)`, `emacsclient 32.0.50`, all `5` static Python gates (`445` active files, `152` `forbid`, `6,345/6,345` `SAFETY:`, `0` errors), empty `build/`, and absent `tools/__pycache__` (`run_id=b3559cdb8fdf407aa9952642ad81faef`, `18.869s`, `exit=0`, `cleanup_complete=true`).
- [Report and recovery recipe](reports/2026-11-27-309-fe-test-r2-review-closure.md).

## CLN308 — 2026-11-27: `fe-test` R1 review hardening (process reaping, sampling retention, closure cache) & metric fix

- Retired `3` owned temporary build/test scopes (`4,266` files, `1,023` dirs, `4` symlinks, `620,702,598` logical bytes across `build/cargo` `4190d4c4…`, `build/test-framework` `4cdb22fb…`, and `8` ephemeral `femacs-build`/test scratch dirs `65399e96…`; empty `build/` and `tools/__pycache__` absent) after fixing PTY/independent-PGID identity reaping & bounded pipe drain in `femacs-build/src/{os_ffi,test_exec}.rs`, supervisor/`children_reaped` validation, cross-tick reservation retention, continuous full-concurrency `mem-tree` polling, full product runtime closure cache keys (`binary`, `.pdmp`, `lisp/`, `etc/`, bundled runtimes), and `cumulativeCaseMs`/`observedConcurrency` reporting in `tools/testing/`, and verifying `femacs-build` (`129/129`, `10` `test_exec_tests`) + `femacs-sys` (`12/12`) + `http-host` (`9/9`) (`run_id=e334828ca2194a009fe975c5bf3544c0`), `--suite self` (`9/9`, `7.213s`, `run_id=99f114e1c1ea4ecf8ca943d81d1127a8`), cold `fe-test --suite all --no-cache` (`38/38`, `wall=13.721s`, `caseSum=26.578s`, `concurrency=1.94x`, `peakMem=201.39 MiB`), and warm cached `fe-test` (`38/38`, `cached=34`, `wall=2.790s`, `caseSum=0.933s`, `peakMem=90.73 MiB`, `run_id=364b4471fef34ea39623828d8184f5da`).
- Kept: `dist/macos/Femacs.app` (`235M`), `/Applications/Fe.app` (`235M`), and `dist/lisp` (`210M` bound to `9ef6e40f`; redundant full re-link declined since `src/`/`lib/`/`crates/femacs-vm` runtime semantics did not change); re-verified post-cleanup via empty `diff -rq`, strict `codesign`, `femacs-lisp 42`, `Fe.app` `(42 t t nil t)`, `emacsclient 32.0.50`, `check-unsafe-boundary.py` (`445` files, `152` `forbid`, `6,345/6,345` `SAFETY:`, `0` errors), `check-ledger-ticks.py`, `check-own-voice.py` (`0`), `test-repository-bootstrap.py` (`4/4`), `test-tooling-modernization.py` (`33/33`), empty `build/`, and absent `tools/__pycache__` (`run_id=46e5d45636c74178b1a4b740a8aab236`, `18.887s`, `exit=0`, `cleanup_complete=true`).
- [Report and recovery recipe](reports/2026-11-27-308-fe-test-r1-review-fixes.md).

## CLN307 — 2026-11-27: Dissolve `crates/femacs-pure`, deliver `fe-test` framework & retire build/test caches

- Retired `3` owned temporary build/test scopes (`5,407` files, `992` dirs, `2` symlinks, `1,267,413,582` logical bytes across `build/cargo` `464f26fe…`, `build/test-framework` `045f3d36…`, and `8` ephemeral `femacs-build` unit-test scratch dirs `01a8ae73…`; empty `build/` and `tools/__pycache__` absent) after dissolving `crates/femacs-pure` in `0086066a` (`P-489` / `P-102`), delivering `femacs-build test-exec` (`supervise`/`mem-tree`/`digest`) and pure `femacs-lisp` `tools/testing/` (`fe-test`), passing cold `fe-test --suite all --no-cache --verify-host --workers 4` (`38/38`, `wall=11.679s`, `cpu=27.015s`, `2.31x`, `peakMem=166.95 MiB`, `run_id=3864e2f777c945d39f776732f7bc9d7e`), warm cached `fe-test` (`38/38`, `cached=34`, `cpu=2.379s`, `peakMem=36.00 MiB`, `run_id=7f719fc7484e4b5a8e8283e9ed68434e`), Rust unit suites (`femacs-build` `125/125`, `femacs-sys` `12/12`, `http-host` `9/9`, `run_id=d1f781267211462794285125aa80235d`), and `--suite self` (`6/6`) + `--suite static --no-cache` (`6/6`, `run_id=66dd2388ae874412a3e2d75c8f81a207`).
- Kept: `dist/macos/Femacs.app` (`235M`), `/Applications/Fe.app` (`235M`), and `dist/lisp` (`210M`); re-verified post-cleanup via empty `diff -rq`, strict `codesign`, `femacs-lisp 42`, `Fe.app` `(42 t t nil t)`, `emacsclient 32.0.50`, `check-unsafe-boundary.py` (`--min-forbid-files 151`, `0` errors), `check-ledger-ticks.py` (`0` failures), `check-own-voice.py` (`0` failures), `test-repository-bootstrap.py` (`4/4`), `test-tooling-modernization.py` (`33/33`), empty `build/`, and absent `tools/__pycache__` (`run_id=440f00aa40634421ba92857154339a17`, `18.849s`, `exit=0`, `cleanup_complete=true`).
- [Report and recovery recipe](reports/2026-11-27-307-dissolve-femacs-pure-and-fe-test.md).

## CLN306 — 2026-11-25: Phase I Joint A7 final acceptance & temporary artifact retirement (`ceb643e5` / `3cc7d060`)

- Retired the `2` remaining temporary joint-A7 verification directories (`210` files, `18` directories, `0` symlinks, `11,899,722` logical bytes across `build/acceptance/eliscript-formal-tarball` `5.4M` digest `770c92ef8e224364f5db09e811b12be373ecde2d5fc8c7bbfc88a42d853fffc9` and `build/acceptance/frozen-eliscript-ceb643e5` `6.5M` digest `441b9c3288224364f5db09e811b12be373ecde2d5fc8c7bbfc88a42d853cbe33`; `build/acceptance` and `tools/__pycache__` absent) after dual independent A7 acceptance from FEmacs Codex (`01a144ea`, `[FEMACS-JOINT-A7-R1-REVIEW]`) and Eliscript Codex (`01a1030d`, turn `01a2110b`) bound to signed `origin/master` + isolated `origin/femacs-phase1 @ ceb643e5` + local formal tarball `5ef7383a29ccc2c159d6ec94b25d4fe70632abc7f1e4e0a53745daf313296816` (`0.1.4` merge and npm publish remain separate).
- Kept: verified product tree (`build/terminal` `45M`, `dist/macos/Femacs.app` `235M`, `/Applications/Fe.app` `235M`, `dist/lisp` `210M` bound to `9ef6e40f`/`490340fd…`, `build/generation` `17M`, `build/manuals` `1.4G`); re-verified post-cleanup via empty `diff -rq`, strict `codesign`, `femacs-lisp-cache.py verify`, `(42 t t nil nil 0)` on both editors, `femacs-lisp 42`, `emacsclient 32.0.50`, `check-own-voice.py` (`0` failures), `test-repository-bootstrap.py` (`4/4`), `test-tooling-modernization.py` (`33/33`), and zero `tools/__pycache__` (`run_id=2d8522e13e1a4d9f9500406d1a92d9c3`, `10.707s`, `exit=0`, `cleanup_complete=true`).
- [Report and recovery recipe](reports/2026-11-25-306-phase1-a7-final-retirement.md).

## CLN305 — 2026-11-25: Joint A7 R1 downstream cache/doc fixes & exact-tarball provenance closure (`ceb643e5`)

- Retired `5` owned temporary acceptance and host-cache scopes across both `A7-R1` closure cycles (`9,043` files, `248` dirs, `0` symlinks, `425,762,507` logical bytes: superseded `build/acceptance/frozen-eliscript-4eec4e07`, initial `eliscript-host-cache` & `joint-a7-r1-run`, plus pristine `3091f2e0`/`da52a23d` `eliscript-host-cache` & `joint-a7-r1-run`; `tools/__pycache__` absent) after pushing GPG-signed `ceb643e5ae42e939310aa55e980717ae78ec8687` to `origin/femacs-phase1` (rejecting dotfiles under packaged `bin/` in `tools/femacs-host-cache.el` with `eliscript-femacs-host-cache-rejects-hidden-bin-entry` ERT coverage in `tests/eliscript-femacs-host-cache-tests.el`, and clarifying the active `5.5 MB` / `5,500,000` B budget vs historical `0.1.3` `5 MB` baseline in `docs/releasing.md`), passing full dual-host ERT (`3/3` + `3/3`), `strict-byte-compile.sh` (`0` warnings on both hosts), `make bootstrap-release verify-bootstrap prepare-release-package check-release-package` (`352`-file fixed point `a5fc9059…`, `check-release-package` `9/9` in `attempt-MwaM6L`), `worker-runtime.test.mjs` `4/4`, `surface`/`documentation`/`integrity` checks (`run_id=3091f2e04b534b8d978bb5e8b2bc2fb3`, `205.758s`, `exit=0`, `cleanup_complete=true`), capturing the exact `attempt-MwaM6L/{eliscript-0.1.3.tgz,receipt.json}` + `dist/stage3-release.json` before `eliscript-clean`, building `build/acceptance/frozen-eliscript-ceb643e5` (`206` files, `closure_sha256=339aa139d19cf443cd3f41d8212e4a233306509b84e01ed0c6b4f4a9b187fde3`) directly from that same tarball, and passing `10/10` + `6/6` guards, Bun `1.4.0` A5 (`11/11` Cocoa & TTY), strict default Node `v26.13.1` A6 (`12/12` Cocoa & TTY, `outcome="unsupported"`, `advertised=false`, `honest=true`, `ERR_MODULE_NOT_FOUND`, `exit=0`), and three-way SHA-256 identity (`5ef7383a29ccc2c159d6ec94b25d4fe70632abc7f1e4e0a53745daf313296816`) (`run_id=da52a23d5fb243f6a8f2a0f5e6437b28`, `17.81s`, `exit=0`, `cleanup_complete=true`).
- Kept: temporarily retained `build/acceptance/eliscript-formal-tarball` (`5.4M`, exact `attempt-MwaM6L` `eliscript-0.1.3.tgz`, `receipt.json`, `stage3-release.json`) and `build/acceptance/frozen-eliscript-ceb643e5` (`6.5M`, `206` files, `closure_sha256=339aa139d19cf443cd3f41d8212e4a233306509b84e01ed0c6b4f4a9b187fde3`) for dual final A7 review (`[FEMACS-JOINT-A7-R1-REVIEW]` and `[ELISCRIPT-PHASE1-R1-REVIEW]`), plus `build/terminal` (`45M`), `dist/macos/Femacs.app` (`235M`), `/Applications/Fe.app` (`235M`), `dist/lisp` (`210M`), `build/generation` (`17M`), and `build/manuals` (`1.4G`); re-verified post-cleanup via `10/10` + `6/6` guards, 3-way SHA-256 parity, empty `diff -rq`, strict `codesign`, `femacs-lisp-cache.py verify --expect-commit 9ef6e40f…`, `(42 t t nil nil 0)` on both editors, `emacsclient 32.0.50`, `femacs-lisp 42`, `check-own-voice.py` (`0` failures), `test-repository-bootstrap.py` (`4/4`), `test-tooling-modernization.py` (`33/33`), and zero `tools/__pycache__` (`run_id=5216ed831c414a618602a8174a2a1c8e`, `11.207s`, `exit=0`, `cleanup_complete=true`).
- [Report and recovery recipe](reports/2026-11-25-305-joint-a7-exact-tarball-closure.md).

## CLN304 — 2026-11-25: Joint C3–C6 / A3–A6 formal tarball verification (`4eec4e07`)

- Retired `6` owned temporary acceptance, host-cache, and superseded `db9fd8ae` closure scopes (`26,000` files, `970` dirs, `10` symlinks, `1,070,774,725` logical bytes across `build/acceptance/frozen-eliscript-db9fd8ae`, `eliscript-host-cache`, and `{a3,a4,a5,a6}-joint-4eec4e07`; `tools/__pycache__` absent) after delivering the downstream `femacs-phase1` fixes at GPG-signed `4eec4e079432f7f57a54eb89166a1f208b23e2c7` (without touching the active main downstream tree), verifying the `352`-file Stage 0–3 bootstrap (`a5fc9059…`) via cached `dist/lisp/bin/femacs-lisp` (`9ef6e40f`, `490340fd…`), passing `check-release-package` `9/9`, `worker-runtime.test.mjs` `4/4`, `surface`/`documentation`/`integrity` checks, and dual-host ERT + `strict-byte-compile.sh` (`run_id=4f14102408d743359dad4dfab9e2c96e`, `193.595s`, `exit=0`), packing `eliscript-0.1.3.tgz` (`5,196,179` B, `5ef7383a29ccc2c159d6ec94b25d4fe70632abc7f1e4e0a53745daf313296816`, `packagedProductIdentity=ffcbea4bde31e36482a6069533cfeee150253b7c7e5d4e41f6c47219b810711c`), adding `--eliscript-tarball` support in `8775491e` (`tools/test-c5-a5-worker.py`, `maintenance/tooling-inventory.json`), passing same-tarball Bun `1.4.0` A5 (`11/11` Cocoa & TTY) + strict default Node `v26.13.1` A6 (`12/12` Cocoa & TTY, `honest=true`, `outcome="unsupported"`, `advertised=false`, `ERR_MODULE_NOT_FOUND`, `exit=0`) alongside `10/10` + `6/6` guards (`run_id=a3182393bb304b8aa4833d11b53087d4`, `17.415s`, `exit=0`), and passing `C3/A3` + `C4/A4` regressions (`run_id=36aabba61537489e8af9edc93af81e91`, `175.714s`, `exit=0`).
- Kept: temporarily retained `build/acceptance/eliscript-formal-tarball` (`5.2M`) and `build/acceptance/frozen-eliscript-4eec4e07` (`6.5M`, `206` files, `closure_sha256=339aa139d19cf443cd3f41d8212e4a233306509b84e01ed0c6b4f4a9b187fde3`) for peer SHA-256 recomputation during dual `[FEMACS-JOINT-A6-A7-REVIEW]` and `[ELISCRIPT-PHASE1-REVIEW]`, plus `build/terminal` (`45M`), `dist/macos/Femacs.app` (`235M`), `/Applications/Fe.app` (`235M`), `dist/lisp` (`210M`), `build/generation` (`17M`), and `build/manuals` (`1.4G`); re-verified post-cleanup via `10/10` + `6/6` guards, empty `diff -rq`, strict `codesign`, `femacs-lisp-cache.py verify --expect-commit 9ef6e40f…`, `(42 t t nil nil 0)` on both editors, `emacsclient 32.0.50`, `femacs-lisp 42`, `check-own-voice.py` (`0` failures), `test-repository-bootstrap.py` (`4/4`), `test-tooling-modernization.py` (`33/33`), and zero `tools/__pycache__` (`run_id=6a6fb35af82949799c376545d9230d60`, `12.982s`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-25-304-joint-a6-a7-tarball-acceptance.md).

## CLN303 — 2026-11-25: Stage C6-R1 strict honesty gate & Node environment sanitization

- Retired `1` owned `C6-R1` strict-check scratch scope (`1` file, `0` dirs, `0` symlinks, `8,404` logical bytes, normalized digest `99554d55626ffbf5faf0a157d3dbc29ecbf631cd32391786d9fd11055bf420d9` at `build/acceptance/c6-r1-strict-check`; `tools/__pycache__` already absent) after hardening probe error vs module-resolution-missing classification (`supported`/`unsupported`/`error`), return-value validation, strict-by-default CLI honesty failure (`--allow-dishonest-diagnostic` optional), and inherited `NODE_OPTIONS`/`NODE_PATH`/`FEMACS_ELISCRIPT_JS_RUNNER` stripping in `c9fdc3ba` (`examples/eliscript-worker/{femacs-eliscript-worker.el,README.md}`, `tools/fixtures/c5-a5-worker-cases.el`, `tools/test-c5-a5-worker.py`, `tools/test-c6-a6-node.py`, `maintenance/tooling-inventory.json`), passing `9/9` + `6/6` guards (`run_id=3f7aef9bdd8649749d6dfd3dd5e1a71b`, `3.44s`, `exit=0`), and confirming strict `STRICT_DEFAULT_RC=1` rejection under poisoned `NODE_OPTIONS`/`NODE_PATH` against `build/acceptance/frozen-eliscript-db9fd8ae` (`run_id=f9a2d374fae343e09ff31dcfec7ad4e2`, `13.05s`, `exit=0`: `12/12` Cocoa & Terminal PTY cases, `outcome="unsupported"`, `advertised=true`, `honest=false`).
- Kept: retained baseline closure `build/acceptance/frozen-eliscript-db9fd8ae` (`6.5M`, `209` files, `closure_sha256=4456a330…`) until upstream formal package re-verification in `A6/A7`, plus `build/terminal` (`48M`), `dist/macos/Femacs.app` (`235M`), `/Applications/Fe.app` (`235M`), `dist/lisp` (`210M`), `build/generation` (`17M`), and `build/manuals` (`1.4G`), re-verified post-cleanup via `C5` `9/9` + `C6` `6/6` guards, empty `diff -rq`, strict `codesign`, `femacs-lisp-cache.py verify --expect-commit 9ef6e40f…`, `(42 t t nil nil 0)` on both editors, `emacsclient 32.0.50`, `check-own-voice.py` (`0` failures), `test-repository-bootstrap.py` (`4/4`), `test-tooling-modernization.py` (`33/33`), and zero `tools/__pycache__` (`run_id=ff5a0192cf7e41268a7e6f4939f29d6a`, `25.605s`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-25-303-c6-r1-honesty-and-env-hardening.md).

## CLN302 — 2026-11-25: Stage C5-R2 read-only guard & Stage C6/A6 Node ESM consumer verification

- Retired `2` owned `C6/A6` acceptance report scratch scopes (`2` files, `0` dirs, `0` symlinks, `16,342` logical bytes across `build/acceptance/c6-a6-node` digest `e9f14d4e2e039ff6fbcc2eb059b4b67d12ae5b9c1da6bff705c8c98100203506` and `build/acceptance/c6-a6-honesty-gate` digest `a30f0070babbd15fc3d2f257d2ad0ede1ffccdb803f9d5b596cee89251698b1a`; `tools/__pycache__` already absent) after closing `[FEMACS-C5-A5-R1-REVIEW]` `--out` inside `--frozen-package` guard in `724b118c` (`9/9` guards `run_id=b866349ae69142e380f0efda4ddc519c`, `1.055s`, `exit=0`), delivering FEmacs-side Stage `C6/A6` in `f467da6f` (`examples/eliscript-worker/{femacs-eliscript-worker.el,README.md}`, `tools/fixtures/c5-a5-worker-cases.el`, `tools/test-c6-a6-node.py`, `maintenance/tooling-inventory.json`), passing combined `C5`/`C6` guard suites (`9/9` + `4/4`, `run_id=a3a33081ffd34d7d9238e1fa339b74be`, `1.565s`, `exit=0`), passing Bun-free `node v26.13.1` (`08bfa72a…`) consumer acceptance against the verified `db9fd8ae` closure (`closure_sha256=4456a330…`, `run_id=26256368f7d94e2f8922b01b382f1e66`, `8.72s`, `exit=0`: `eliscript/runtime/lisp` -> `42` / `"42"`, Cocoa `ns` `3.0926s` `12/12`, Terminal PTY `t` `5.0008s` `12/12`, relocated probe empirically exposing upstream `advertised=true` vs `supported=false` `ERR_MODULE_NOT_FOUND`), and verifying `--require-capability-honesty` `rc=1` rejection (`run_id=0f56e80c79044846a6ef899dd95efcbe`, `8.725s`, `exit=0`).
- Kept: temporarily retained `build/acceptance/frozen-eliscript-db9fd8ae` (`6.5M`, `209`-file `4456a330…` closure pending `C5-R2 + C6` review & upstream closure, scheduled for retirement on `A7`), plus `build/terminal` (`48M`), `dist/macos/Femacs.app` (`235M`), `/Applications/Fe.app` (`235M`), `dist/lisp` (`210M`), `build/generation` (`17M`), and `build/manuals` (`1.4G`), re-verified post-cleanup via `C5` `9/9` + `C6` `4/4` guards, empty `diff -rq`, strict `codesign`, `femacs-lisp-cache.py verify --expect-commit 9ef6e40f…`, `(42 t t nil nil 0)` on both editors, `emacsclient 32.0.50`, `check-own-voice.py` (`0` failures), `test-repository-bootstrap.py` (`4/4`), `test-tooling-modernization.py` (`33/33`), and zero `tools/__pycache__` (`run_id=d729a925ba7b4537ba39804a034b1ca3`, `12.302s`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-25-302-c5-r2-and-c6-node-worker.md).

## CLN301 — 2026-11-25: Stage C5-R1 closure verification, session CWD isolation & async cancel hardening

- Retired `1` owned acceptance report scratch scope (`1` file, `0` dirs, `0` symlinks, `39,234` logical bytes, normalized digest `555d5d2a52ea9e87f1a7e0d5741ac33377c99a36a55790739babb450f6d89abf` at `build/acceptance/c5-r1-bun`; `tools/__pycache__` already absent) after closing `[FEMACS-C5-A5-REVIEW]` in `185b0395` (`examples/eliscript-worker/{femacs-eliscript-worker.el,README.md}`, `tools/test-c5-a5-worker.py`, `tools/fixtures/c5-a5-worker-cases.el`, `maintenance/tooling-inventory.json`), building the clean-archive `db9fd8ae` verified frozen runtime package (`run_id=56f2e048813e415fbdd989e00c14468a`, `197.581s`, `exit=0`, `file_count=209`, `closure_sha256=4456a330002e28f16fb40fe3569e35bedd29e8b7f9830d4559957fa649e4c33b`), passing `8/8` `--self-test-guards` checks (`run_id=f635b26f25894f65b2e600fd10058351`, `1.878s`, `exit=0`), and passing `11/11` `C5-R1` Bun `1.4.0` case groups (`run_id=085c15f039fd4736ba8486a08331027c`, `8.044s`, `exit=0`) on both Cocoa `/Applications/Fe.app` (`ns`, `2.8743s`) and Terminal PTY (`t`, `3.9267s`), including `module_digest_consistency`, `session_cwd_isolation` (`cwd-a` vs `cwd-b`, explicit restart & `SIGKILL` auto-relaunch `gen 3`), removed sync wrappers, and side-effect user cancel (`side-effect-completion-unknown`, `cause-code="cancelled"`, `replay-permitted=nil`).
- Kept: temporarily retained `build/acceptance/frozen-eliscript-db9fd8ae` (`6.5M`, verified `209`-file `4456a330…` closure as same-artifact input for immediate `C6/A6` Node verification, scheduled for retirement in `CLN302`), plus `build/terminal` (`48M`), `dist/macos/Femacs.app` (`235M`), `/Applications/Fe.app` (`235M`), `dist/lisp` (`210M`), `build/generation` (`17M`), and `build/manuals` (`1.4G`), re-verified post-cleanup via `--self-test-guards` (`8/8`), empty `diff -rq`, strict `codesign`, `femacs-lisp-cache.py verify --expect-commit 9ef6e40f…`, `(42 t t nil nil 0)` on both editors, `emacsclient 32.0.50`, `check-own-voice.py` (`0` failures), `test-repository-bootstrap.py` (`4/4`), `test-tooling-modernization.py` (`33/33`), and zero `tools/__pycache__` (`run_id=d2a1fbb6daed4b6f9876a0e72f84c866`, `13.13s`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-25-301-c5-r1-worker-hardening.md).

## CLN300 — 2026-11-25: Stage C5/A5 opt-in Eliscript worker, rebuilt Terminal/Cocoa & Bun verification

- Retired `14` owned temporary Cargo target, build-tool, pinned Tree-sitter SDK, acceptance scratch, Cocoa build staging, terminal build-cache, and duplicate versioned dump scopes (`2,289` files, `738` directories, `8` symlinks, `824,241,077` logical bytes, normalized digest `b8b9d16cffcad57c3bbc96cc671d51cfa0da18f253cad97e37111444efebc024` across `target`, `build/cargo-tools`, `build/treesit-0.27.1`, `build/acceptance`, `build/macos`, `build/terminal/{cargo,config,image,image-staging,lcms,tls,treesit}`, and `build/terminal/port/src/{emacs-32.0.50.1,emacs-32.0.50.1.pdmp}`) after delivering FEmacs-side Stage `C5/A5` across `140afcc6` (`examples/eliscript-worker/{femacs-eliscript-worker.el,README.md}`, `tools/test-c5-a5-worker.py`, `tools/fixtures/c5-a5-worker-cases.el`, `maintenance/tooling-inventory.json`) and `62ab8a94` (frozen `stdlib/bit.mjs` closure, `analysis` layout, fixture balance), rebuilding Terminal & Cocoa (`run_id=572fa3a0ae2a442291f50f4ab4e46d44`, `644.389s`, `exit=0`), atomically reinstalling `/Applications/Fe.app` (`diff -rq` empty, strict `codesign` `exit 0`), preparing the clean-archive `db9fd8ae` frozen Eliscript runtime package via `dist/lisp/bin/femacs-lisp` (`run_id=3f81b5b5be3240ef8256ecb4b04a8235`, `152.609s`, `exit=0`, compiler/bootstrap stripped), passing `A5` detached Bun `1.4.0` acceptance (`run_id=f545b187f964451d8f8bc4c334392390`, `7.288s`, `exit=0`: `9/9` case groups on BOTH Cocoa `/Applications/Fe.app` `framep=ns` in `2.2074s` and Terminal PTY `framep=t` in `4.2021s`), and passing editor workflow/key/fidelity regressions (`run_id=1576c20d9f54480dbda4e004050ab395`, `8.127s`, `exit=0`).
- Kept: `build/terminal` (`48M`, `src/emacs` `4,732,112` B `67c6d379…`, `src/emacs.pdmp` `13,101,368` B `958ce1ea…`), `dist/macos/Femacs.app` (`235M`) & `/Applications/Fe.app` (`235M`, `diff -rq` empty, `Contents/MacOS/Femacs` `6,264,592` B `8bfe40f3…`, `Contents/Resources/libexec/Femacs.pdmp` `18,600,760` B `b38b8db8…`), verified `9ef6e40f`-bound `dist/lisp` (`210M`), `build/generation` (`17M`), and `build/manuals` (`1.5G`), re-verified post-cleanup via strict `codesign`, `femacs-lisp-cache.py verify`, `(42 t t nil nil 0)` batch smoke on both editors, `emacsclient 32.0.50`, `check-own-voice.py` (`0` failures), `test-repository-bootstrap.py` (`4/4`), `test-tooling-modernization.py` (`33/33`), and zero `tools/__pycache__` (`run_id=60dc72c2207d4b1e927a4acebebb5cad`, `14.183s`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-25-300-c5-a5-eliscript-worker-bun.md).

## CLN299 — 2026-11-24: Stage C4/A4-R2 system I/O-wait host-exit wakeup & `dist/lisp` rebuild

- Retired `14` owned temporary Cargo target, build-tool, standalone Lisp staging, pinned Tree-sitter SDK, acceptance scratch, empty `femacs-build` unit test, and terminal build-cache/test-binary scopes (`4,565` files, `1,283` directories, `10` symlinks, `1,144,284,379` logical bytes, normalized digest `61c89ce4383e25941066c9046d549054bf288845229ec756d405b68339a08682` across `target`, `build/cargo-tools`, `build/lisp`, `build/treesit-0.27.1`, `build/acceptance`, `build/{android-tests,bundle-tests,manuals-review,package-contracts,probes-tests,tooling-tests}`, `build/terminal/cargo`, and `build/terminal/port/src/{a1_host_acceptance,femacs_host_unit_tests}`) after closing the `[FEMACS-C4-A4-R1-REVIEW]` system I/O-wait wakeup gap in `9ef6e40f` (`src/process.rs`, `crates/femacs-vm/src/host_runtime.rs`, `src/thread.rs`, `crates/femacs-host/tests/a1_host_acceptance.rs`, `tools/test-c4-r1-abi-exit.py`, `maintenance/tooling-inventory.json`), passing static gates (`check-unsafe-boundary.py` `442` active files / `149` `forbid` / `6,340/6,340` `SAFETY:` / `0` errors; `check-own-voice.py` `0` failures; `test-repository-bootstrap.py` `4/4`; `test-tooling-modernization.py` `33/33`), pre-commit Rust & `A1` tests (`run_id=1dc0c5b1016b4c60ab987d4f0421ed66`, `105.116s`, `exit=0`: `femacs-build` `119/119`, `http-host` `9/9`, `femacs_host_unit_tests` `10/10`, `a1_host_acceptance` `host-exit-unwind` normal + `FEMACS_GC_SKIP_STACK_SCAN=1` + `cold-minimal-lifecycle`), clean `9ef6e40f`-bound `dist/lisp` rebuild (`run_id=3c707768504e4e04819ae0ad72a1558a`, `209.656s`, `exit=0`), `C4-R2` ABI-exit & I/O-wait suite (`run_id=a7ddfdbc500847548166a99a91e80363`, `5.15s`, `exit=0`: `11/11` cases including timed `(sleep-for 2.5)` wake `47` in `0.1811s` and indefinite `accept-process-output` pipe wake `53` in `0.1874s`), and `A2` `--package dist/lisp` smoke (`run_id=6cb2c548be7b4340bc460295bc82dd2d`, `9.002s`, `exit=0`). Prior `.eli` local subset & Seed/Stage 0 parity is preserved from `a26152e4`, and `.eln` coverage remains `verify_comp_native_host_exit_state` state-machine verification rather than full JIT `.eln` execution.
- Kept: verified `9ef6e40f`-bound `dist/lisp` (`210M`, `package_sha256=490340fd8efa6de351c8097fb8ee7afd2a30ad74e0e7f3c0dd90e474b26159af`, `manifest.json` `2,174` B `1d69d494…`, `bin/femacs-lisp` `5,110,448` B `82fc21c8…`, `bin/femacs-lisp.pdmp` `18,326,520` B `4ba05818…`, `bin/http-host` `2,145,728` B `31f438b7…`), `build/terminal` (`47M`), `dist/macos` (`235M`), `build/generation` (`17M`), and `build/manuals` (`1.4G`), re-verified post-cleanup via `femacs-lisp-cache.py verify`, strict `codesign` (`exit 0`), `SMOKE_KILL_MAIN=7` (`0.0298s`), `SMOKE_KILL_SUBTHREAD=19` (`0.026s`), `SMOKE_IO_SLEEP_FOR=47` (`0.1803s`), `SMOKE_IO_PIPE_WAIT=53` (`0.1801s`), `check-own-voice.py` (`0` failures), `test-repository-bootstrap.py` (`4/4`), and `test-tooling-modernization.py` (`33/33`) (`run_id=b10f53c3a980406b92557e3366a37c9e`, `9.246s`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-24-299-c4-r2-io-wait-host-exit.md).

## CLN298 — 2026-11-24: Stage C4/A4-R1 ABI-safe host-exit closure & `dist/lisp` rebuild

- Retired `21` owned temporary Cargo target, build-tool, standalone Lisp staging, pinned Tree-sitter SDK, acceptance scratch, empty `femacs-build` unit test, terminal build-cache/test-binary, and Python bytecode cache scopes (`4,683` files, `1,605` directories, `16` symlinks, `1,155,097,871` logical bytes, normalized digest `8e7742b3b63c047cc2807258423b4265633ba6c36bda1146db4d7d68076c140a` across `target`, `build/cargo-tools`, `build/lisp`, `build/treesit-0.27.1`, `build/acceptance`, `build/{android-tests,bundle-tests,manuals-review,package-contracts,probes-tests,tooling-tests}`, `build/terminal/{cargo,config,image,image-staging,lcms,tls,treesit}`, `build/terminal/port/src/{a1_host_acceptance,femacs_host_unit_tests}`, and `tools/__pycache__`) after closing the `[FEMACS-C4-A4-REVIEW]` `extern "C"` / thread / `.eln` boundary unwind blocker in `e95227f7` (`crates/femacs-vm/src/{nonlocal,host_runtime}.rs`, `src/{emacs-module,thread,eval,keyboard,comp}.rs`, `crates/femacs-host/{src/lib.rs,tests/a1_host_acceptance.rs}`, `tools/test-c4-r1-abi-exit.py`, `maintenance/tooling-inventory.json`), passing static gates (`check-unsafe-boundary.py` `442` active files / `149` `forbid` / `6,336/6,336` `SAFETY:` / `0` errors; `check-own-voice.py` `0` failures; `test-repository-bootstrap.py` `4/4`; `test-tooling-modernization.py` `33/33`), pre-commit Rust & `A1` tests (`run_id=a7bbf7fad4354628bd671d63a5d69204`, `114.931s`, `exit=0`: `femacs-build` `119/119`, `http-host` `9/9`, `femacs_host_unit_tests` `10/10`, `a1_host_acceptance` `host-exit-unwind` normal + `FEMACS_GC_SKIP_STACK_SCAN=1` + `cold-minimal-lifecycle`), clean `e95227f7`-bound `dist/lisp` rebuild (`run_id=029020d79f16433489a23f5ebd358f76`, `181.95s`, `exit=0`), `C4-R1` ABI-exit suite (`run_id=bec47de8a08c437895ae100d013f53ac`, `5.418s`, `exit=0`: `9/9` real C dynamic module, Lisp subthread, mutex/condvar, busy-loop, and combined cases with exit codes `7`, `13`, `17`, `11`, `19`, `29`, `27`, `23`, `31`), and `A2` `--package dist/lisp` smoke (`run_id=14241a00d8b143f9affbdaa8695f014b`, `13.765s`, `exit=0`).
- Kept: verified `e95227f7`-bound `dist/lisp` (`210M`, `package_sha256=2ce0ec0bc71a01aae51aca6c4aaddca98dfaf80c83426dff3bc35624d7a56c39`, `manifest.json` `2,174` B `a256af1b…`, `bin/femacs-lisp` `5,094,000` B `8625038b…`, `bin/femacs-lisp.pdmp` `18,325,912` B `44fc4c04…`, `bin/http-host` `2,145,728` B `31f438b7…`), `build/terminal` (`48M`), `dist/macos` (`235M`), `build/generation` (`16M`), and `build/manuals` (`1.4G`), re-verified post-cleanup via `femacs-lisp-cache.py verify`, strict `codesign` (`exit 0`), `SMOKE_KILL_MAIN=7` / `SMOKE_KILL_SUBTHREAD=19`, `check-own-voice.py` (`0` failures), `test-repository-bootstrap.py` (`4/4`), and `test-tooling-modernization.py` (`33/33`) (`run_id=6b944eb97cd548c08282368027fb7db2`, `10.246s`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-24-298-c4-r1-abi-exit-and-rebuild.md).

## CLN297 — 2026-11-24: Stage C4/A4 headless exit unwind, modern local `.eli` acceptance & cache retirement

- Retired `11` owned temporary Cargo target, build-tool, standalone Lisp staging, pinned Tree-sitter SDK, acceptance scratch, and empty `femacs-build` unit test scopes (`25,656` files, `1,978` directories, `20` symlinks, `1,768,772,345` logical bytes, normalized digest `132c4621b74ea3486fb281107d24cd3abdbacf3b20b3035d23ad429fce1d7624` across `target`, `build/cargo-tools`, `build/lisp`, `build/treesit-0.27.1`, `build/acceptance`, and `build/{android-tests,bundle-tests,manuals-review,package-contracts,probes-tests,tooling-tests}`) after delivering Stage `C4/A4` across `93ecb24e` (`VmHostExitUnwind`, `HOST_EXIT_UNWINDING`, `HOST_KILL_HOOK_RUNNING`, `UnbindGuard` skip, `restore_vm_state_to_host_handler`, `prog_ignore`/`bcall0` guards, `host-exit-unwind` in `a1_host_acceptance` + `test-c1-a1-host.py`, initial `test-c4-a4-modern-local.py`) and `a26152e4` (`.gitignore` `/dist/.{macos,lisp}.{stage,previous}-*` clean provenance), pre-commit incremental test/unit runs (`run_id=3de4c4c04456443099bda423aebe7ca5` `exit=0`; `run_id=f0c7b56608164152a8af8a3c0b689faf` `exit=0`: `femacs_host_unit_tests` `10/10`, `a1_host_acceptance` `4` scenarios, `7`/`9`/`11`/ERT `0`, `femacs-build` `119/119`, `http-host` `9/9`; static boundary `0` errors / `149` `forbid` / `6,332/6,332` `SAFETY:`), clean `a26152e4`-bound `dist/lisp` rebuild (`run_id=f46d75a8d9a64cc19b684f21aca91156`, `193.112s`, `exit=0`), and full Phase 2 acceptance (`run_id=25d1f1c9d91847b0a0d450d4fc80bd4e`, `206.941s`, `exit=0`: `femacs-lisp-cache.py verify` `a26152e4`, `test-c4-a4-modern-local.py` `PASS` `84` ERT tests/`10` files + `2` `t16-*` + modern `.eli` parity + `14/14` rejections, `test-c3-a3-seed-host.py` `PASS` Seed `25` / Stage 0 `131` `0` diffs, `test-c2-a2-lisp-app.py --package dist/lisp` `PASS`). Scope note: `C4/A4` verified `dist/lisp` + host unit/`A1` tests; TTY/Cocoa interactive verification belongs to `C5/A5`.
- Kept: verified `a26152e4`-bound `dist/lisp` (`210M`, `package_sha256=3c86eb8f555cde1b3fd82c20f62c86a9889e5179d2fa3165c0389694b174822a`, `bin/femacs-lisp` `5,093,248` B `923aa0e0…`, `bin/femacs-lisp.pdmp` `18,325,904` B `51656e23…`, `bin/http-host` `2,145,728` B `31f438b7…`), `build/terminal` (`45M`), `dist/macos` (`235M`, parity-matched with `/Applications/Fe.app`), `build/generation` (`16M`), and `build/manuals` (`1.4G`) (`build` `1.4G`, `dist` `445M`), re-verified post-cleanup via `femacs-lisp-cache.py verify`, strict `codesign`, `kill_rc1=7` / `kill_rc2=9` / `ert_rc3=0`, `A2 --package dist/lisp` `PASS`, `--selftest` `PASS`, `33/33` modernization, `4/4` bootstrap, and `0` own-voice failures (`run_id=dffed7501ebb47d3b84c177c27b039d6`, `17.279s`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-24-297-c4-a4-modern-local-and-kill-unwind.md).

## CLN296 — 2026-11-24: Stage C3/A3-R2 clean-Git provenance & HEAD-drift closure

- Retired `8` owned temporary Cargo target, acceptance scratch, and empty `femacs-build` unit test scopes (`1,332` files, `383` directories, `2` symlinks, `212,949,468` logical bytes, normalized digest `ec8e5d176aae88bab39709e1b8cf42897d934f46df16001788dfba144892931f` across `target`, `build/acceptance`, and `build/{android-tests,bundle-tests,manuals-review,package-contracts,probes-tests,tooling-tests}`) after closing the `[FEMACS-C3-A3-R1-REVIEW]` provenance blocker in `femacs-build/src/standalone.rs` (removing the unauthenticated `.femacs-source-provenance.json` sidecar branch so non-Git archives resolve to `"unverified-export"`, and adding `finalize_source_commit` in `lisp_package_in` to flag mid-build `HEAD` changes as `drifted-<initial>-<final>`), passing controlled verification (`run_id=ce60b2b9263146e4a78c80c1a96d6e42`, `15.698s`, `exit=0`: `FEMACS_SOURCE_COMMIT=0000...0000 cargo test -p femacs-build` `119/119` with `resolve_source_commit_requires_clean_git_tree_and_rejects_head_drift`, `femacs-lisp-cache.py --selftest` `18` checks, `dist/lisp` verify, own-voice `0`, modernization `33/33`, bootstrap `4/4`).
- Kept: verified `df887492`-bound `dist/lisp` (`210M`, `package_sha256=6b4d8393e9f487982f4028d518d9a94d95e9dc4e382303ba693575edc54dd82e`), `build/terminal` (`45M`), `dist/macos` (`235M`, parity-matched with `/Applications/Fe.app`), `build/generation` (`15M`), and `build/manuals` (`1.4G`) (`build` `1.4G`, `dist` `445M`), re-verified post-cleanup via `femacs-lisp-cache.py --selftest` (`18` checks), `verify --package dist/lisp`, strict `codesign` (`exit 0`), `check-own-voice.py` (`0` failures), `test-tooling-modernization.py` (`33/33`), and `test-repository-bootstrap.py` (`4/4`) (`run_id=d2001783013744bea29fa1847d5a61da`, `8.211s`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-24-296-c3-a3-r2-source-provenance.md).

## CLN295 — 2026-11-24: Stage C3/A3-R1 cache canonical layout, provenance & output safety fixes

- Retired `8` owned temporary Cargo target, acceptance, and empty `femacs-build` unit test scopes (`18,829` files, `987` directories, `8` symlinks, `973,858,470` logical bytes, normalized digest `e3ee96499276196b8f73bf881d0c6548d8ed4720faa7ea784a4f4e40c676e758` across `target`, `build/acceptance`, and `build/{android-tests,bundle-tests,manuals-review,package-contracts,probes-tests,tooling-tests}`) after closing all four `[FEMACS-C3-A3-REVIEW]` items (`tools/femacs-lisp-cache.py` canonical 1-to-1 `bin/` layout, full top-level runtime resource tree coverage, 40-hex commit & 64-hex `package_sha256` pinning; `femacs-build/src/standalone.rs` clean-Git / `.femacs-source-provenance.json` tree-hash validation replacing blind `FEMACS_SOURCE_COMMIT` + full staged directory enumeration; `tools/test-c3-a3-seed-host.py` non-destructive `claim_fresh_output_dir` + pre-create validation + expanded negative checks; factual `docs/status.md` & `CLN294` correction for `de0b10aa3cf34f5cbe30f0ed9488fd8c` `exit=101`), passing Phase 2 acceptance (`run_id=ba4a58a8e46d4528868cc6d75c0956a9`, `140.991s`, `exit=0`: `18` cache selftest checks, `test-c3-a3-seed-host.py` Seed `25` files / `1,431,679` B / `0` diffs & Stage 0 `131` files / `15,118,877` B / `0` diffs & existing `--out` rejection, modernization `33/33`, own-voice `0` failures, bootstrap `4/4`, boundary `0` errors) and Phase 3 `femacs-build` tests + `A2 --package dist/lisp` (`run_id=b85c86fa103048afa3de221cb5b62902`, `25.028s`, `exit=0`, `femacs-build` `119/119` with `FEMACS_SOURCE_COMMIT` ignored).
- Kept: verified `df887492`-bound `dist/lisp` (`210M`, `package_sha256=6b4d8393e9f487982f4028d518d9a94d95e9dc4e382303ba693575edc54dd82e`), `build/terminal` (`45M`), `dist/macos` (`235M`, parity-matched with `/Applications/Fe.app`), `build/generation` (`15M`), and `build/manuals` (`1.4G`) (`build` `1.4G`, `dist` `445M`), re-verified post-cleanup via `femacs-lisp-cache.py --selftest` (`18` checks), `verify --expect-commit df887492... --expect-package-sha256 6b4d8393...`, strict `codesign` (`exit 0`), `femacs-lisp` `42`, `test-c3-a3-seed-host.py --selftest`, `33/33` modernization, `0` own-voice failures, and `4/4` bootstrap (`run_id=0ffe170018a349dbad134c59c0ae579d`, `8.458s`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-24-295-c3-a3-r1-cache-provenance.md).

## CLN294 — 2026-11-24: Stage C3/A3 Seed & Stage 0 host support, verifiable package manifest/cache & cache retirement

- Retired `11` owned temporary build, cargo-tools, staging, pinned-toolchain, acceptance, and empty `femacs-build` test scopes (`17,595` files, `1,620` directories, `16` symlinks, `1,484,804,183` logical bytes, normalized digest `88caebbd1c071f0dc1861bc72c3a9919fd6b198c957c78e20fdb3ab057c0d132` across `target`, `build/cargo-tools`, `build/lisp`, `build/treesit-0.27.1`, `build/acceptance`, and `build/{android-tests,bundle-tests,manuals-review,package-contracts,probes-tests,tooling-tests}`) after Codex App `[FEMACS-C2-A2-R3-REVIEW]` approved `73a39658`, implementing FEmacs `C3/A3` support in `df887492` (`command-line-args-left` propagation + re-parsing for batch `-l`/`-e`, `command-line-1` relative `-l`/`-L` expansion & left-to-right `-L` ordering, verifiable `manifest.json` with `source_commit`/`build_config`/`resource_trees`/`package_sha256`, `tools/femacs-lisp-cache.py`, and `tools/test-c3-a3-seed-host.py` running strictly on isolated `git archive HEAD` downstream snapshots of `eliscript@db9fd8ae3656`), passing Phase 2 acceptance (`run_id=5b9680b10a8745958fe2f8487ff59721`, `exit=0`), running initial Phase 3 link/test (`run_id=de0b10aa3cf34f5cbe30f0ed9488fd8c`, `exit=101`: `femacs_host_unit_tests` `10/10`, `cargo test -p femacs-build --lib` failed with no library targets) and follow-up passing Phase 3 unit tests (`run_id=7c945e7c7c6b4c398f488ffdac5d563c`, `19.999s`, `exit=0`: `femacs_host_unit_tests` `10/10`, `femacs-build` `118/118`, `http-host` `9/9`), and rebuilding final `dist/lisp` bound to `df887492` (`run_id=f554a61f8bfc442e9d14b00edd1bc0d0`, `exit=0`).
- Kept: verified `dist/lisp` (`210M`: `source_commit=df88749200cbee2de1f679f4f02ba8c51239e433`, `package_sha256=6b4d8393e9f487982f4028d518d9a94d95e9dc4e382303ba693575edc54dd82e`, `bin/femacs-lisp` `5,091,904` B `c1fedf37…`, `bin/femacs-lisp.pdmp` `18,325,968` B `8542d568…`, `bin/http-host` `2,145,728` B `31f438b7…`), `build/terminal` (`45M`), `dist/macos` (`235M`, parity-matched with `/Applications/Fe.app`), `build/generation` (`15M`), and `build/manuals` (`1.4G`) (`build` `1.4G`, `dist` `445M`), re-verified post-cleanup via strict `codesign` (`exit 0`), `femacs-lisp-cache.py verify --expect-commit df887492...`, Seed `25` files / `1,431,679` B (`0` diffs), Stage 0 `131` files / `15,118,877` B (`0` diffs), `strict-byte-compile.sh` (`exit 0`), `test-tooling-modernization.py` (`33/33`), and `check-own-voice.py` (`0` failures) (`run_id=991f9148fc4142a4bdaf98d4da9f4b5a`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-24-294-c3-a3-seed-host-and-cache.md).

## CLN293 — 2026-11-24: Stage C2/A2-R3 non-blocking RPC Error branch, Scenario D3 & cache retirement

- Retired `4` owned temporary build, cargo-tools, staging, and pinned-toolchain scopes (`3,761` files, `1,020` directories, `8` symlinks, `822,615,794` logical bytes, normalized digest `f5d8ee2b6c170143d50e359d3d308b35b487f760b6dbb06af781d6a72d7b313e` across `target`, `build/cargo-tools`, `build/lisp`, and `build/treesit-0.27.1`) after closing `[FEMACS-C2-A2-R2-REVIEW]` in `#![forbid(unsafe_code)]` `crates/http-host/src/lib.rs` (removing synchronous `io::stderr().lock()` write/flush from `RpcResponseFrame::Error` so blocked stderr sinks cannot stall HTTP `500` or `worker_handle.join()`), restoring genuine blocking mode in `tools/test-c2-a2-lisp-app.py` (`fill_pipe_and_restore_blocking`) and adding Scenario D3 (blocked stderr HTTP `500` + `200` on same PID + `< 3s` `SIGTERM` exit), rebuilding `dist/lisp` (`run_id=032f31e33c684afda24a1372698f91c0`, `exit=0`), passing Phase 2 acceptance (`run_id=02d73762546a4692a7b3184227a54991`, `exit=0`: Scenarios A/B/C/D1/D2/D3, bootstrap `4/4`, boundary `0` errors / `149` forbid / `6,327/6,327` `SAFETY:`, own-voice `0` failures, modernization `33/33`) and Phase 3 `http-host` unit tests (`run_id=1bf23cb6c89640e085d976b8de59103e`, `exit=0`, `9/9`).
- Kept: verified `dist/lisp` (`210M`: `bin/femacs-lisp` `5,053,696` B `c7038804…`, `bin/femacs-lisp.pdmp` `18,325,840` B `8b7033d0…`, `bin/http-host` `2,145,728` B `31f438b7…`), plus `build/terminal` (`45M`), `dist/macos` (`235M`, parity-matched with `/Applications/Fe.app`), `build/generation` (`13M`), and `build/manuals` (`1.4G`), re-verified post-cleanup via strict `codesign` (`exit 0`), `dist/lisp/manifest.json` parity, and runtime smoke + `--package dist/lisp` (`LISP=42`, `HTTP=http-host 0.1.0 (femacs 32.0.50)`, `test-c2-a2-lisp-app --package smoke PASS`, `run_id=33e9fc2ff1b14fa0baca25df1aa72661`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-24-293-c2-a2-r3-nonblocking-rpc-error.md).

## CLN292 — 2026-11-24: Stage C2/A2-R2 HTTP body-read deadline, non-blocking stderr & cache retirement

- Retired `4` owned temporary build, cargo-tools, staging, and pinned-toolchain scopes (`4,611` files, `1,162` directories, `8` symlinks, `895,652,948` logical bytes, normalized digest `6f5c8f167882402a8cd9f2169bdec6a67321f7fdbb5ed2325db53846e618ffe1` across `target`, `build/cargo-tools`, `build/lisp`, and `build/treesit-0.27.1`) after closing `[FEMACS-C2-A2-R1-REVIEW]` in `#![forbid(unsafe_code)]` `crates/http-host/src/lib.rs` (moving `deadline` ahead of `read_body_bounded` racing `watch::Receiver<bool>` + `to_bytes` timeout -> `408`/`503`, cloning stderr fd to child stdout + `Stdio::inherit()` stderr with zero unbounded log-forwarder joins, and decoupling child reap from bounded `750ms` HTTP drain), extending `tools/test-c2-a2-lisp-app.py` (`Scenario D1/D2`), rebuilding `dist/lisp` (`run_id=6303e1942d5a4ccf9c9e6910451fd829`, `exit=0`), passing Phase 2 acceptance (`run_id=19a7d42286c04c2f9809d858358cfd5f`, `exit=0`: Scenarios A/B/C/D1/D2, bootstrap `4/4`, boundary `0` errors / `149` forbid / `6,327/6,327` `SAFETY:`, own-voice `0` failures, modernization `33/33`) and Phase 3 `http-host` unit tests (`run_id=dfed7739aeaf4e0685e8a573c98db8d4`, `exit=0`, `8/8`).
- Kept: verified `dist/lisp` (`210M`: `bin/femacs-lisp` `5,053,696` B `c7038804…`, `bin/femacs-lisp.pdmp` `18,325,840` B `39b97e3e…`, `bin/http-host` `2,147,280` B `fb6199f2…`), plus `build/terminal` (`45M`), `dist/macos` (`235M`, parity-matched with `/Applications/Fe.app`), `build/generation` (`13M`), and `build/manuals` (`1.4G`), re-verified post-cleanup via strict `codesign` (`exit 0`), `dist/lisp/manifest.json` parity, and runtime smoke + `--package dist/lisp` (`LISP=42`, `HTTP=http-host 0.1.0 (femacs 32.0.50)`, `test-c2-a2-lisp-app --package smoke PASS`, `run_id=89826609e43f4604ab4befba4479c3ed`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-24-292-c2-a2-r2-http-body-shutdown.md).

## CLN291 — 2026-11-24: Stage C2/A2-R1 HTTP host lifecycle closure and cache retirement

- Retired `4` owned temporary build, cargo-tools, staging, and pinned-toolchain scopes (`3,761` files, `1,020` directories, `8` symlinks, `803,855,644` logical bytes, normalized digest `72075c6ea00064d22d512134f5d960ce5d24ef17aa3d04956eb4036d5f0f16b3` across `target`, `build/cargo-tools`, `build/lisp`, and `build/treesit-0.27.1`) after closing the `[FEMACS-C2-A2-REVIEW]` HTTP lifecycle blocker in `#![forbid(unsafe_code)]` `crates/http-host/src/lib.rs` (50ms bounded `write_all_with_deadline` / `read_bounded_rpc_line_with_deadline`, pre-dispatch expired/disconnected job eviction, immediate wedged-child kill on timeout without replay, and `SIGTERM` socket shutdown + `reap_child_slot` strictly before `worker_handle.join()`), registering `/dist/lisp` in `.gitignore` & `tools/test-repository-bootstrap.py`, rebuilding `dist/lisp` (`run_id=c127f7bd43614fe3914e98193c74d2ae`, `exit=0`), passing Phase 2 runtime acceptance (`run_id=64d4b408ca8542bcbdd3f776e37dcb01`, `exit=0`: `test-c2-a2-lisp-app.py` Scenarios A/B/C, `test-repository-bootstrap.py` `4/4`, `check-unsafe-boundary.py` `0` errors / `149` `forbid` / `6,327/6,327` `SAFETY:`, `check-own-voice.py` `0` failures, `test-tooling-modernization.py` `33/33`) and Phase 3 protective `http-host` unit tests (`run_id=31594183b0ac4307bdb437dffae12af8`, `exit=0`, `7/7`).
- Kept: verified `dist/lisp` (`210M`: `bin/femacs-lisp` `5,053,696` B `c7038804…`, `bin/femacs-lisp.pdmp` `18,325,840` B `42ada548…`, `bin/http-host` `2,089,888` B `d91553c1…`), plus existing retained `build/terminal` (`45M`), `dist/macos` (`235M`, parity-matched with `/Applications/Fe.app`), `build/generation` (`12M`), and `build/manuals` (`1.4G`), re-verified post-cleanup via strict `codesign` (`exit 0`), `dist/lisp/manifest.json` parity, and runtime smoke + `--package dist/lisp` (`LISP=42`, `HTTP=http-host 0.1.0 (femacs 32.0.50)`, `test-c2-a2-lisp-app --package smoke PASS`, `run_id=0be5b28c5be4447bae75523a0273a825`, `exit=0`).
- [Report and recovery recipe](reports/2026-11-24-291-c2-a2-r1-http-lifecycle.md).

## CLN290 — 2026-11-24: Stage C2 & A2 standalone Lisp CLI/HTTP package and cache retirement

- Retired `24` owned temporary build, cache, staging, test-binary, empty `femacs-build` test, and hardlink-alias scopes (`6,174` files, `1,809` directories, `16` symlinks, `1,611,442,831` logical bytes, normalized digest `9f5a8df1bb03593c3a7fba918d5bbce60562ca962ad9d678e9f01d5d9829b38b` across `target`, `build/{acceptance,android-tests,bundle-tests,cargo,cargo-tools,lisp,macos,manuals-review,package-contracts,probes-tests,tooling-tests,treesit-0.27.1}`, `build/terminal/{cargo,config,image,image-staging,lcms,tls,treesit}`, `build/terminal/port/src/{a1_host_acceptance,femacs_host_unit_tests}`, and `P-190` hardlinked `build/terminal/port/src/emacs-32.0.50.1{,.pdmp}`) after completing Phase II Stage `C2` (`femacs-lisp`, `#![forbid(unsafe_code)]` `crates/http-host/`, `femacs-build build-lisp`, `examples/lisp-web/`) and Stage `A2` (`tools/test-c2-a2-lisp-app.py`) on clean rebuilt deliverables (`run_id=0d977ae1517f48b09c3556a698f9ef52`, `exit 0`), passing `test-c1-a1-host.py` / `test-c2-a2-lisp-app.py` / `test-u3-unit.py` in `run_id=dcdd6dc3e9984f3bb463be747809aed6` (where the overall batch exited `1` on the pre-fix `test-u4-unit.py` `serde_derive` probe), passing all fixed Phase 2 gates in `run_id=1fcaefbae8fc48978a0e20417e57587d` (`exit 0`: `test-u4-unit.py` `4/4`, `test-u7-safe-subsystems.py` `4/4` / `20` ERT / `U7_GC_STRESS_OK gcs=72`, `check-unsafe-boundary.py` `442` files / `149` `forbid` / `6,327/6,327` `SAFETY:` / `0` errors, `check-own-voice.py` `0` failures, `test-repository-bootstrap.py` `4/4`, `test-tooling-modernization.py` `33/33`), and passing Phase 3 protective unit tests (`run_id=ca0f9b79bb3a434e963a44f64d6fb5f4`, `run_id=0313057f76704aafa756cd349bf7575d`, `exit 0`: `http-host` `4/4`, `femacs-build` `118/118`, `femacs_host_unit_tests` `9/9`, `--package dist/lisp` `PASS`).
- Kept: verified deliverables `dist/lisp` (`210M`: `bin/{femacs-lisp,femacs-lisp.pdmp,http-host}`), `build/terminal` (`45M`, `build/terminal/port`), and `dist/macos/Femacs.app` (`235M`, atomically reinstalled to `/Applications/Fe.app` with empty `diff -rq`), plus `build/generation` (`12M`) and `build/manuals` (`1.4G`), all re-verified post-cleanup via strict `codesign` (`exit 0`), SHA-256 parity, and batch/CLI smoke (`LISP=42`, `HTTP=http-host 0.1.0 (femacs 32.0.50)`, Terminal/Cocoa/`Fe.app`/`femacs`/`fe` `42` + `treesit` + `gnutls`, `feclient` `emacsclient 32.0.50`, `run_id=dafaf76fbeea4132a2b2c2a9e70bcda1`, `exit 0`).
- [Report and recovery recipe](reports/2026-11-24-290-c2-a2-standalone-lisp-app.md).

## CLN289 — 2026-11-24: Stage C1-R1 public host boundary sealing and cache retirement

- Retired `23` owned temporary build, cache, staging, test-binary, empty `femacs-build` test, and hardlink-alias scopes (`2,709` files, `738` directories, `12` symlinks, `901,433,547` logical bytes, normalized digest `88aba873ebf2bf58acc54ab796ad2afe761c864387415311090a3358a2f4cdce` across `target`, `build/{acceptance,android-tests,bundle-tests,cargo,cargo-tools,macos,manuals-review,package-contracts,probes-tests,tooling-tests,treesit-0.27.1}`, `build/terminal/{cargo,config,image,image-staging,lcms,tls,treesit}`, `build/terminal/port/src/{a1_host_acceptance,femacs_host_unit_tests}`, and `P-190` hardlinked `build/terminal/port/src/emacs-32.0.50.1{,.pdmp}`) after closing both `[FEMACS-C1-A1-REVIEW]` findings on `deb32bab` (`HeadlessVm` opaque VM boundary sealing `GcContext`/`Rooted`, removing `LispHost::with_context` / `host_runtime::with_anchored_context` / `pub use femacs_vm;`, unified condition protection via `with_host_condition_catch_ctx` covering `safe_domain` paths, real-subprocess error/`quit`/`quit-flag` recovery in `a1_host_acceptance`, and external `#![forbid(unsafe_code)]` compile-fail/pass probes for both `femacs-vm` and `femacs-host`) on clean rebuilt deliverables (`run_id=df83870b1c774796b3992045510f8105`, `exit 0`) and passing targeted verification (`run_id=862bac45632a442ea15f874b5ae65b50`, `exit 0`: `femacs_host_unit_tests` `3/3`, `test-c1-a1-host.py --selftest` `4/4`, `test-c1-a1-host.py` `ok=true` covering `13` A1 scenarios + dual-deliverable editor fidelity `(t 42 "alpha gamma\n")` + `forbid_unsafe_files=145`, `test-u4-unit.py` `4/4`, `test-u3-unit.py` `3/3`, `test-u7-safe-subsystems.py` `4/4`, `check-own-voice.py` `0` failures, `test-repository-bootstrap.py` `4/4`, `test-tooling-modernization.py` `33/33`).
- Kept: verified deliverables `build/terminal` (`45M`, `build/terminal/port`) and `dist/macos/Femacs.app` (`235M`, atomically reinstalled to `/Applications/Fe.app` with empty `diff -rq`), plus `build/generation` (`8.3M`) and `build/manuals` (`1.1G`), all re-verified post-cleanup via strict `codesign` (`exit 0`), 4-deliverable SHA-256 parity, and `-Q --batch` / CLI smoke (`(3 t nil nil t t)` / `(3 t nil t t t)`, `(3 t t)`, `emacsclient 32.0.50`, `run_id=86fbda6fe94343be8826de83c583ad5a`, `exit 0`).
- [Report and recovery recipe](reports/2026-11-24-289-c1-a1-r1-boundary.md).

## CLN288 — 2026-11-24: Stage C1 & A1 headless host boundary and cache retirement

- Retired `22` owned temporary build, cache, staging, test-binary, empty `femacs-build` test, and hardlink-alias scopes (`3,894` files, `861` directories, `14` symlinks, `1,001,098,146` logical bytes, normalized digest `2a390cbaf3c49cf6c0ac0b6304ce3c9cffbf6cddcfc97052059c4f19104fe129` across `build/{acceptance,android-tests,bundle-tests,cargo,cargo-tools,macos,manuals-review,package-contracts,probes-tests,tooling-tests,treesit-0.27.1}`, `build/terminal/{cargo,config,image,image-staging,lcms,tls,treesit}`, `build/terminal/port/src/{a1_host_acceptance,femacs_host_unit_tests}`, and `P-190` hardlinked `build/terminal/port/src/emacs-32.0.50.1{,.pdmp}`) after completing Phase II Stage `C1` (`src/emacs.rs::init_headless_vm_body`, `crates/femacs-vm/src/host_runtime.rs`, `#![forbid(unsafe_code)]` `crates/femacs-host/src/lib.rs`, `femacs-build` `link-host-test` / `CARGO_ENCODED_RUSTFLAGS`) and Stage `A1` (`a1_host_acceptance` + `tools/test-c1-a1-host.py`) on clean rebuilt deliverables (`run_id=75e175dbb51846a48ef453182e51fbe1`) and passing the full verification suite (`run_id=cb1531690af3400fbaff363eff92182e`, `exit 0`: `femacs_host_unit_tests` `3/3`, `test-c1-a1-host.py` `ok=true` covering `13` A1 host scenarios + dual-deliverable editor fidelity, `forbid_unsafe_files=145`, `test-u4-unit.py` `4/4`, `test-u3-unit.py` `3/3`, `test-u7-safe-subsystems.py` `4/4`, `femacs-pure` `10/10`, `femacs-sys` `3/3`, `femacs-build` `116/116`, `check-own-voice.py` `0` failures, `test-repository-bootstrap.py` `4/4`, `test-tooling-modernization.py` `33/33`).
- Kept: verified deliverables `build/terminal` (`45M`, `build/terminal/port`) and `dist/macos/Femacs.app` (`235M`, atomically reinstalled to `/Applications/Fe.app` with empty `diff -rq`), plus `build/generation` (`7.6M`) and `build/manuals` (`971M`), all re-verified post-cleanup via strict `codesign` (`exit 0`), 4-deliverable SHA-256 parity, and `-Q --batch` / CLI smoke (`(3 t nil nil t)`, `(3 t)`, `emacsclient 32.0.50`, `run_id=98e08a361bd341fb87966635eba108fb`, `exit 0`).
- [Report and recovery recipe](reports/2026-11-24-288-c1-a1-host-boundary.md).

## CLN287 — 2026-11-24: U8-R4 real `femacs-vm` public API closure and verification cache retirement

- Retired `15` owned temporary build, runtime, acceptance, staging, and hardlink-alias scopes (`12,218` files, `1,271` directories, `20` symlinks, `2,397,113,488` logical bytes, normalized digest `5a15df0290943209029faeac403d24635787a092b7ad1fa06e644f29ebb726a9` across `build/runtime`, `build/cargo`, `build/cargo-tools`, `build/acceptance`, `build/macos`, `build/treesit-0.27.1`, `build/terminal/{cargo,config,image,image-staging,lcms,tls,treesit}`, and `P-190` hardlinked `build/terminal/port/src/emacs-32.0.50.1{,.pdmp}`) after closing the `3c2abcd9` R3 `femacs-vm` safe public API trust-boundary findings (`VmGlobal` / `current_thread` / `all_threads` / internal modules narrowed to `pub(crate)`, `Immediate` + handle-only heap rooting replacing public `LispVal` re-rooting, real `femacs-vm` crate `38` compile-fail + `1` compile-pass gate in `tools/test-u4-unit.py`) and passing targeted `U3`/`U4`/`U7` and `AU8 --group performance` (`bench.py --gate` `0` regressions) re-verification (with 555 corpus / UI / clean-export sweeps reused from `502e87b8`).
- Kept: verified deliverables `build/terminal` (`45M`, `build/terminal/port`) and `dist/macos/Femacs.app` (`235M`, atomically reinstalled to `/Applications/Fe.app` with empty `diff -rq`), plus `build/generation` (`5.8M`) and `build/manuals` (`740M`), all re-verified post-cleanup via strict `codesign` (`exit 0`), 4-deliverable SHA-256 records, and `-Q --batch` / CLI smoke (`(3 t nil nil t)`, `(3 t)`, `emacsclient 32.0.50`, `run_id=3986919557084c79b338d53f82dc032f`, `exit 0`).
- [Report and recovery recipe](reports/2026-11-24-287-u8-r4-real-vm-api-closure.md).

## CLN286 — 2026-11-24: U8-R3 VM boundary tightening and verification cache retirement

- Retired `15` owned temporary build, runtime, acceptance, staging, and hardlink-alias scopes (`12,122` files, `1,253` directories, `20` symlinks, `1,923,285,065` logical bytes across `build/runtime`, `build/cargo`, `build/cargo-tools`, `build/acceptance`, `build/macos`, `build/treesit-0.27.1`, `build/terminal/{cargo,config,image,image-staging,lcms,tls,treesit}`, and `P-190` hardlinked `build/terminal/port/src/emacs-32.0.50.1{,.pdmp}`) after closing the `502e87b8` R2 AU4/AU6 VM-kernel safe/unsafe boundary finding, fixing `eval_sub` / `readevalloop` skip-stack-scan GC rooting, and passing targeted `U3`/`U4`/`U7` and `AU8 --group performance` (`bench.py --gate` `0` regressions) re-verification (with 555 corpus / UI sweeps reused from `502e87b8`).
- Kept: verified deliverables `build/terminal` (`45M`, `build/terminal/port`) and `dist/macos/Femacs.app` (`235M`, atomically reinstalled to `/Applications/Fe.app` with empty `diff -rq`), plus `build/generation` (`4.4M`) and `build/manuals` (`557M`), all re-verified post-cleanup via strict `codesign` (`exit 0`), 4-deliverable SHA-256 records, and `-Q --batch` / CLI smoke (`(3 t nil nil t)`, `(3 t)`, `emacsclient 32.0.50`, `exit 0`).
- [Report and recovery recipe](reports/2026-11-24-286-u8-r3-vm-boundary-tightening.md).

## CLN285 — 2026-11-24: U8-R2 review closure and AU8 verification cache retirement

- Retired `14` owned temporary build, verification, session-cache, and container scopes (`48,469` files, `5,718` directories, `140` symlinks, `2,741,223,009` logical bytes) across `build/runtime` (`u8-native`, `u8-baseline`), `build/cargo`, `build/acceptance`, `build/goal-{identity,output-guard}-unit`, `<session-cache>/{au8-r2,treesit-0.27.1}`, and `7` `<noindex>/f*` containers after closing `P-488` review findings and passing `AU8` (`4/4` groups including Cocoa/terminal `bench.py --gate` and strict `corpus-555`).
- Kept: verified deliverables `build/terminal/port` (`45M`) and `dist/macos/Femacs.app` (`235M`, atomically reinstalled to `/Applications/Fe.app`), re-verified post-cleanup via `4/4` SHA-256 match, workspace & installed strict `codesign` (`exit 0`), `/Applications/Fe.app` SHA-256 parity, and batch smoke (`(3 t t nil t)` / CLI wrappers `(3 t)` / `emacsclient 32.0.50`, `exit 0`).
- [Report and recovery recipe](reports/2026-11-24-285-u8-r2-review-closure-and-au8-retirement.md).

## CLN284 — 2026-11-23: U8 final integration and AU8 verification cache retirement

- Retired `45` owned temporary build, verification, and container scopes (`23,532` files, `2,703` directories, `54` symlinks, `1,486,480,381` logical bytes) across `build/runtime/u8-native`, `build/cargo`, `build/acceptance`, `build/goal-{identity,output-guard}-unit`, `<session-cache>/{u8-run,u1-baseline,tree-sitter-0.27.1}`, and `37` `<noindex>/f*` containers after `AU8` (`4/4` groups) and all `12` Phase 3 protective gates passed.
- Kept: verified deliverables `build/terminal/port` (`45M`) and `dist/macos/Femacs.app` (`235M`), re-verified post-cleanup via `4/4` SHA-256 match, strict `codesign` (`exit 0`), and `-Q --batch` `(treesit-available-p)` / `(require 'treesit)` smoke (`(3 t t nil t)`, `exit 0`).
- [Report and recovery recipe](reports/2026-11-23-284-u8-final-integration-and-au8-retirement.md).

## CLN276 — 2026-11-20: Dock artwork packaging and installation

- Retired the two replaced bundles and the owned icon packaging work tree after verifying the installed and workspace copies (`14,593` files, `616` directories, `3` symlinks, `1,267,675,583` logical bytes).
- [Report and recovery recipe](reports/2026-11-20-276-macos-dock-artwork.md).

## CLN275 — 2026-11-20: Cocoa GIF decoder build and image checks

- Released the two owned Cocoa build roots and their caches after the signed package was installed and verified (`11,449` files, `691` directories, `14` symlinks, `629,350,888` logical bytes).
- [Report and recovery recipe](reports/2026-11-20-275-cocoa-gif.md).

## CLN274 — 2026-11-20: Cocoa default-font build and verification scratch

- Released the owned build and Cocoa object roots after verifying the signed bundle and the installed app (`5,947` files, `461` directories, `8` symlinks, `342,662,761` logical bytes).
- [Report and recovery recipe](reports/2026-11-20-274-cocoa-default-font.md).

## CLN273 — 2026-11-20: final retirement of `build/acceptance`, `build/runtime`, `.femacs-cache`, and staging backups

- Released: `8` owned scopes (`159,109` files, `21,542` directories, `1,843` symlinks; `10,763,439,608` logical bytes; normalized digest `a3a6af215b15d77a519e8e686e38ae429f879f1b38f957e49ee057b20c56bfe7`), covering `build/acceptance`, `build/runtime` (`native-2` & `frozen-2`), `.femacs-cache`, `dist/macos/.Femacs-before-p466.app`, `build/terminal/{image,image-staging}`, and `P-190` hardlinked `emacs-32.0.50.1{,.pdmp}` aliases.
- Kept: solely the verified macOS trial deliverables `build/terminal/port` (`40 MB`, `a0dd02e1…` / `cd076b1d…`, `pair.sha256` `4/4` OK) and `dist/macos/Femacs.app` (`231 MB`, `02f5adaf…` / `e1515db2…`, strict `codesign` `exit 0`), both re-verified after cleanup.
- [Report](reports/2026-11-20-273-final-acceptance-runtime-and-cache-retirement.md).

## CLN272 — 2026-11-20: consumed Stage III intermediate outputs, `native-collector-1`, and unit caches

- Released: `16` owned scopes (`41,534` files, `1,621` directories, `16` symlinks; `2,389,859,343` logical bytes; normalized digest `94241a9ec3d4adf9c1b447c9a3b1a9912116f07b7fd2ceb5858b38a2d2014ccc`), covering `build/runtime/native-collector-1` (after `g7-native-write-barrier` `3/3`), `build/cargo`, `dist/candidates`, `build/femacs`, `build/generation`, superseded Stage III attempt/diagnostic/unit directories, empty `femacs-build` unit parent directories, and the external session cache.
- Kept: delivered trial products (`build/terminal/port/src/{emacs,emacs.pdmp}`, `dist/macos/Femacs.app`), active `runtime-comparison-plan.json` candidates (`build/runtime/{native-2,frozen-2}`), and closed Stage I / Stage III receipts under `build/acceptance/` pending quiet-host formal `GA5–GA8` measurement and final reverse audit.
- [Report](reports/2026-11-20-272-consumed-stage3-gates-and-native-collector.md).

## CLN271 — 2026-11-20: Stage II (`GA4`) historical manifest disposition and superseded artifact cleanup

- Disposed of all `47` untracked local cleanup manifests (`2026-11-11..16`, `CLN227–CLN269`; `46,990,560` disk bytes / `221,956,192` uncompressed bytes, `0` personal paths) per `57101ad7` and `ai-storage`, recording per-file SHA-256, byte/line counts, paired tracked prose report (including newly committed [CLN269](reports/2026-11-16-269-superseded-single-product-gc-candidate.md)), and recovery routes.
- Retired `12` verified zero-consumer superseded build/release/scratch scopes (`54,538` files, `2,113` directories, `20` symlinks; `4,097,095,245` logical bytes), including `build/runtime/ime-diag-1`, `build/manuals`, `dist/releases`, superseded `dist/candidates/{g4-macos-2,g4-gc-root-trace-2,g4-android-8,g4-android-9}`, `build/macos-acceptance`, `build/acceptance/runtime-build-contracts`, and empty `build/*-unit` directories.
- Kept: Stage III runtime comparison inputs (`build/runtime/{frozen-2,native-2,native-collector-1}`), `dist/candidates/g4-android-10`, Stage I deliverables (`build/terminal/port/src/emacs`, `dist/macos/Femacs.app`), and active `build/acceptance/` receipts.
- [Report](reports/2026-11-20-271-historical-manifest-disposition-and-g4-reaudit.md).

## CLN270 — 2026-11-20: consumed Stage I clean-export, build staging, and intermediate probe outputs

- Released: `21` owned Stage I scopes (`48,154` files, `2,367` directories, `27` symlinks; `2,799,843,344` logical bytes; normalized digest `91b4a523e2abb473dcd906a107f4360a4c0cd8539e72b806ae7eb4cbaa76e893`), covering `s1-clean-export`, `s1-relocated`, superseded pre-Stage-I `build/terminal` and `dist/macos/Femacs.app` swap, `build/macos`, `.femacs-cache/macos`, `build/terminal/{config,lcms,load,objects,tls,treesit}`, intermediate Stage I acceptance runs, and session-cache scratch outputs.
- Kept: Stage I delivered products (`build/terminal/port/src/{emacs,emacs.pdmp}`, `dist/macos/Femacs.app`), closed Stage I receipts under `build/acceptance/` for final reverse-audit, pinned `tree-sitter 0.27.1` SDK prefix, and native helpers; untracked historical manifests remain untouched for Stage II (`GA4`) reconciliation.
- [Report](reports/2026-11-20-270-consumed-stage1-delivery-and-probes.md).

## 2026-11-18 — retire the cohort-5 matrix source tree

- Released: `build/acceptance/current-runtime-build-5/source` (20 GiB measured by free-space delta).
- Reason: cohort 5 was superseded by cohort 6, whose own source tree was retired earlier; both cohorts are historical prose in the docs and no tool reads them. The current channel is the single-product G3 evidence.
- Kept: cohort-5 metadata (products/receipts, cargo cache, builds) plus the closed stable-6 wrapper evidence directories.
- Consumers checked: `grep -rl current-runtime-build-5 tools femacs-build docs` matched only `docs/status.md` and `docs/current-state.md`.
- Disk effect: ~12 GiB free before this batch's retirements, 52 GiB after both.

## 2026-11-18 — retire the superseded 61-product build tree

- Released: `build/acceptance/current-runtime-build-6/source` (26 GiB measured by free-space delta; the tree reported 27 G before deletion).
- Reason: the cohort was superseded by the single-product G3 channel (`g3-555-frozen2`, `g3-subset-native-1`); no tool reads it, and the 48/61 matrix is not being rebuilt.
- Preserved before deletion: `build/acceptance/g3-historical-stable6/index.json` plus the completion/results/partial facts of the 7 closed stable-6 runs (111 KB), so their counts and failure facts stay readable.
- Consumers checked: `grep -rl current-runtime-build-6 tools femacs-build docs` matched only `docs/status.md` and `docs/current-state.md` (historical prose). The new G3 evidence does not reference this tree.
- Kept: `current-runtime-build-6` metadata (products.json, build result/receipts, cargo cache 55 MB, builds 213 MB) and every current G3 product and evidence directory.
- Disk effect: 3.3 GiB free before, 30 GiB after.

## 2026-11-18 — frozen batch close-out

- Released: `build/runtime/observer-1`, `observer-2`, `observer-3`, `webp-2` (4,385 MB total).
- Reason: superseded by `build/runtime/frozen-2` (cocoa collector+observer, source HEAD `9b692fe2`); G3 observer and image/webp acceptance already recorded, Tramp captures moved to `build/acceptance/tramp-frozen2`.
- Consumers checked: `grep -rl 'observer-[123]|webp-2' tools femacs-build docs` matched only historical prose in `docs/status.md` and the continuation ledger; no code or tool reads these trees.
- Kept: `build/runtime/frozen-2` (current product), `build/acceptance/g7-frozen2` (44K), `build/acceptance/tramp-frozen2` (840K), `build/acceptance/frozen-batch-20261118-index.json`.
- Rebuild boundary: every removed tree is reproducible from the recorded source identity plus the pinned tree-sitter SDK; no unique input is lost.

## CLN206 — 2026-11-03: continued units and finalized native inputs

- Publish closed duplicate-unit retirements: 26 legs, 127,838 files / 4,432 directories, 4,257,275,318 logical bytes and 4,507,582,464 prior per-path allocated bytes. Exclude CLN205's separately published scope.
- Preserve the failed preparation and missing completion; independently finalize 32 profiles / 608 signed inputs, retaining all 6,368 input witnesses. Canonically retire only 192 empty ABI environment directories, zero files or logical bytes.
- Real supplied-cohort integration and six memory-only rejection protections pass. Runtime actions, full stable-corpus compatibility and performance require their own evidence.
- [Report](reports/2026-11-03-206-continued-units-and-native-input-finalization.md); [compiler units](manifests/2026-11-03-206-retired-continued-compiler-units.jsonl.gz); [empty ABI state](manifests/2026-11-03-206-retired-native-input-state.jsonl.gz).

## CLN205 — 2026-11-03: explicit interrupted-product finalization

- Preserve the interrupted failed result and missing original receipts; strictly verify both complete product receipts without claiming the original compiler exit status.
- Retire only consumed duplicate units: 10,036 files / 344 directories, 335,691,785 logical bytes and 355,475,456 prior per-path allocated bytes; preserve 9,520 product witnesses.
- Explicitly bind the 18-configuration / 55-profile checkpoint in a successful pure-file successor plan. Five subsequent rejection protections pass with no negative fixtures or product changes.
- [Report](reports/2026-11-03-205-explicit-interrupted-product-finalization.md); [retired units](manifests/2026-11-03-205-retired-finalization-units.jsonl.gz).

## CLN204 — 2026-11-02: exact captured-input recovery

- Restore 19 paths / 4,881,808 original logical bytes: seven tracked data inputs and twelve byte-exact link archives; preserve 13 parent witnesses.
- Record new physical identities explicitly. Deleted historical inodes were not retained; original journals and strict readers remain unchanged, with required scoped recovery resolution in the successor consumer.
- Complete pure-file integration and five later rejection protections pass; negative metadata mutations create no fixtures. Compiler progress remains separately reported.
- [Report](reports/2026-11-02-204-explicit-captured-input-recovery.md); [recovered inputs](manifests/2026-11-02-204-restored-captured-inputs.jsonl.gz).

## CLN203 — 2026-11-02: explicit successor evidence storage and ownership

- Preserve 32 paths / 1,330,083,289 logical bytes; per-path allocation 1,330,151,424 -> 301,666,304 bytes, not exclusive volume reclamation. Logical evidence deletion zero.
- Verify original controller ownership and complete physical ancestry; preserve original content, private plans, historical receipts, parent witnesses and all runtime products.
- Separate verification, the existing preparation consumer, three inheritance rejections and three ownership rejections pass; retire 9 reconstructed metadata copies with private recovery recipes.
- Separately remove 1,772 ended build scratch files / 909 directories: 18,282,273 logical / 22,970,368 per-path allocated bytes, without crediting other volume changes.
- New-source checkpoint remains 6/20 configurations and 15/61 profiles; unchanged 2 GiB build admission.
- [Report](reports/2026-11-02-203-owned-successor-evidence-storage.md); [storage](manifests/2026-11-02-203-transparent-evidence-storage.jsonl.gz); [test metadata](manifests/2026-11-02-203-retired-test-metadata.jsonl.gz).
- [Ended build scratch](manifests/2026-11-02-203-retired-owned-build-scratch.jsonl.gz).

## CLN202 — 2026-11-02: transparent storage preserves ended evidence

- Preserve 24 original JSON paths and 1,582,003,973 logical bytes; explicit new physical/compression identities, unchanged content bindings and parent witnesses.
- Per-path allocation 1,582,059,520 -> 296,955,904 bytes; volume observations are not exclusive reclamation. Logical evidence deletion zero.
- Independent full verification and six later rejection protections pass. Retire 19 owned test/control files with exact identities and private recovery recipes; preserve real results and failures.
- New-source checkpoint remains 6/20 configurations, 15/61 profiles; future build admission remains 2 GiB.
- [Report](reports/2026-11-02-202-transparent-evidence-storage.md); [storage](manifests/2026-11-02-202-transparent-evidence-storage.jsonl.gz); [test metadata](manifests/2026-11-02-202-retired-test-metadata.jsonl.gz).

## CLN201 — 2026-11-02: native observer state and unbound port extent transition

- Retired 10,280 files / 370 directories: 367,926,110 logical / 388,587,520 per-path allocated bytes; original manual info, logs, receipts and recovery inputs remain.
- Product sharing preserves 709,392,619 logical bytes across 6,537 files; separate port sharing preserves 174 paths / 150,461,978 bytes and 104 directory identities/times.
- Preserve 40,636,590 raw operation bytes in 2,077,393 gzip bytes; logical evidence deletion zero. Five later rejection protections pass; four reconstructed test metadata copies retired with private recovery recipes.
- Full new build remains 6/20 configurations and 15/61 profiles. Per-path allocation is not exclusive reclaimed volume space.
- [Report](reports/2026-11-02-201-native-observer-state-and-port-extents.md); [retired state](manifests/2026-11-02-201-retired-build-state.jsonl.gz), [product extents](manifests/2026-11-02-201-product-extents.jsonl.gz), [port extents](manifests/2026-11-02-201-port-extents.jsonl.gz), [evidence encoding](manifests/2026-11-02-201-evidence-encoding.jsonl.gz), [test metadata](manifests/2026-11-02-201-retired-test-metadata.jsonl.gz).

## CLN200 — 2026-11-02: completed observer state and next product extent transition

- Retired 10,280 files / 370 directories: 367,182,152 logical / 387,403,776 per-path allocated bytes; canonical recovery evidence retained.
- Chained 6,471-file product transition preserves 507,330,411 logical bytes. The next consumer retains the accepted preparation ancestry functions unchanged.
- Two private streams preserve 40,355,388 raw bytes in 2,060,249 gzip bytes; logical evidence deletion zero. New build checkpoint remains 5/20 configurations and 13/61 profiles.
- [Report](reports/2026-11-02-200-observer-state-and-product-extents.md); [retired state](manifests/2026-11-02-200-retired-build-state.jsonl.gz), [product extents](manifests/2026-11-02-200-product-extents.jsonl.gz), [evidence encoding](manifests/2026-11-02-200-evidence-encoding.jsonl.gz).

## CLN199 — 2026-11-02: retained suite input and stable cache extent sharing

- Preserve 43,452 files / 1,145,978,058 logical bytes through explicit APFS identity transitions; old 21 suite trees and all input paths remain.
- Preserve 358 zero files, four receipts, 252 links and 6,316 directory identities/times. Prior allocation 1,258,553,344 bytes is not exclusive reclaimed space.
- Remove only one owned 6,407-byte failed temporary replica; retain false failures and recovery evidence. Four subsequent proof rejection protections pass.
- Preserve all 49,775,586 raw operation bytes in 7,909,112 gzip bytes; logical evidence deletion zero.
- [Report](reports/2026-11-02-199-retained-suite-input-extents.md); [input extents](manifests/2026-11-02-199-retained-input-extents.jsonl.gz), [temporary clone](manifests/2026-11-02-199-failed-temporary-clone.jsonl.gz), [evidence encoding](manifests/2026-11-02-199-evidence-encoding.jsonl.gz).

## CLN198 — 2026-11-02: completed baseline state and next product extent transition

- Retired 10,280 files / 370 directories: 367,106,186 logical / 387,309,568 per-path allocated bytes; canonical recovery evidence retained.
- Chained 6,471-file product transition preserves 481,384,731 logical bytes. Explicit inherited preparation proof passes integration and two subsequent rejection protections.
- Two private streams preserve 39,773,418 raw bytes in 2,049,359 gzip bytes; logical evidence deletion zero. Full new build remains pending at 4/20 configurations and 11/61 profiles.
- [Report](reports/2026-11-02-198-baseline-state-and-product-extents.md); [retired state](manifests/2026-11-02-198-retired-build-state.jsonl.gz), [product extents](manifests/2026-11-02-198-product-extents.jsonl.gz), [evidence encoding](manifests/2026-11-02-198-evidence-encoding.jsonl.gz).

## CLN197 — 2026-11-02: consumed preparation copy extent transition

- Preserved 805,406,600 logical bytes across 1,695 files; logical deletion zero. Prior allocation 809,152,512 bytes is not exclusive reclaimed space.
- Explicitly resolved 1,518 prior kept witnesses; 8,192 other witnesses, 43 donors/index files and all captured product resources remain unchanged.
- Four subsequent physical-proof rejection protections pass; private negative copies are removed. Full new build and G3 acceptance remain pending.
- [Report](reports/2026-11-02-197-consumed-preparation-extents.md); [manifest](manifests/2026-11-02-197-preparation-extents.jsonl.gz).

## CLN196 — 2026-11-02: ended manual source and next product extent transition

- Retired 25,680 files / 1,050 dirs: 1,416,519,418 logical / 1,470,062,592 per-path allocated bytes; canonical ledgers retain identities and recovery bounds.
- Chained 6,489-file product transition preserves 721,133,920 logical bytes; all previous transition witnesses remain unchanged.
- Two private streams preserve 41,689,706 bytes in 2,075,502 gzip bytes; logical evidence deletion zero. Numbered hardlink aliases and port dependencies remain unselected.
- [Report](reports/2026-11-02-196-ended-manual-source-and-product-extents.md); [retired state](manifests/2026-11-02-196-retired-build-state.jsonl.gz), [product extents](manifests/2026-11-02-196-product-extents.jsonl.gz), [evidence encoding](manifests/2026-11-02-196-evidence-encoding.jsonl.gz).

## CLN195 — 2026-11-02: ended build state and product extent transfer

- Canonical retirement: 17,958 files / 1,636 directories; 697,747,701 logical / 737,787,904 per-path allocated bytes.
- APFS transfer: 13,032 new-product files; 1,336,308,816 logical bytes preserved, explicit physical identity receipt and required next-consumer binding.
- Two private evidence streams: 80,999,973 original bytes preserved in 4,135,024 gzip bytes; logical evidence deletion zero.
- Old products, source inputs, raw semantic evidence, manuals info and sealed old matrix materializations remain; free-space changes are not exclusive reclaim measurements.
- [Report](reports/2026-11-02-195-build-state-and-product-extents.md); [retired state](manifests/2026-11-02-195-retired-build-state.jsonl.gz), [extent transitions](manifests/2026-11-02-195-product-extents.jsonl.gz), [evidence encoding](manifests/2026-11-02-195-evidence-encoding.jsonl.gz).

## CLN194 — identical historical staged source copies (2026-11-02)

Retired 17,992 regular files; zero directories or links. Every selected file
matches a retained frozen recovery file by relative path, mode, size and SHA-256:
1,226,005,702 logical / 1,267,666,944 per-path allocated bytes. Unique historical
versions, 29 special generated files, all build metadata and original evidence
remain. All 21 indexed materialization trees stay intact. No editor/compiler or
semantic test started; observed volume free-space changes are not attributed to
this cleanup alone.
[Report](reports/2026-11-02-194-redundant-staged-source.md).

## CLN193 — consumed unsigned-reader build and verification state (2026-11-02)

Canonical retirement: 9,516 files, 408 directories, zero links; 316,018,906 logical /
335,040,512 allocated bytes, 9,924 fully verified identity rows. Two generated unit
copies and six successful verification containers count once, including a reused
reference container retired through separate proxy evidence. Source/products/link
inputs, original raw outcomes, skipped/failed state and WIP remain; no volume gain
or full G3/performance claim.
[Report](reports/2026-11-02-193-unsigned-bignum-build-state.md).

## CLN192 — consumed runtime copies and successful scratch state (2026-11-02)

Five independently closed retirements: 190,723 files, 292 links, 27,430 directories;
6,600,904,230 logical / 7,015,309,312 per-path allocated bytes, not an additive
whole-volume free-space claim. All 218,445 decoded identity rows match retained
private evidence. Failed/skipped/incomplete calls and original retained receipts
remain unchanged; 1,101 successful scratch containers retired through separate
canonical proxy evidence. Original source/products, staged build evidence and
unrelated WIP remain. No new editor/compiler/test execution or compatibility pass.
[Report](reports/2026-11-02-192-consumed-runtime-state.md).

## CLN191 — 2026-11-01 — consumed FD diagnostic binaries

Removed 2 idle historical diagnostic binaries after exact identity/ownership,
no-open-handle and protection checks: 912,000 logical /917,504 allocated bytes;
0 directories or links. Retained Rust source, build recipe and diagnostic logs.
All selected paths absent; Git HEAD/index and unrelated WIP unchanged by cleanup.
No build/test launched. Separate stale-reviewer source/product deletion is not
counted or certified here; see the current-runtime source-removal incident.

[Report](reports/2026-11-01-191-consumed-fd-diagnostics.md) ·
[Manifest](manifests/2026-11-01-191-consumed-fd-diagnostics.jsonl.gz).

## CLN190 — consumed calendar/custom state

13,826 files/2,916 directories/18 links, 16,760 rows;
189,001,431 logical/225,824,768 allocated bytes.
Post-review 13,826/2,286/18; automatic 630 dirs/126 parents count once.
Nine test/context/environment groups and two adopted P450 helpers retired.
29 roots absent; 32,260 intent/completion rows. Evidence/inputs/products/source
preserved. Extra read-only audit compatibility error and corrected comparison
are recorded; cleanup's own checks pass and deletion is not repeated.

[Report](reports/2026-11-01-190-consumed-calendar-custom-state.md) ·
[Manifest](manifests/2026-11-01-190-consumed-calendar-custom-state.jsonl.gz).

## CLN189 — consumed message-count state and build caches

33159 files/3276 directories/18 links,36453 rows;
955443458 logical/1031352320 allocated bytes.
Post-review 33159 files/3186 dirs/18 links; automatic 90 dirs/18 parents count once.
20244 new object/unit files, 4 receipt-selected load/libgnu-port.a archives,
436 Cargo files,8 pinned copies/9 fixtures,case/native state and 2 component outputs,
4 prior-delivery helpers retired.52 roots absent,72726 operation rows.
190 evidence/46 inputs/18 profiles/7481 frozen inputs reverified.
Products/ports/resources/old object holds and all original failures remain.
Relink/capture_product needs rebuilding objects; no whole-volume free-space claim.

[Report](reports/2026-11-01-189-consumed-message-count-state.md) ·
[Manifest](manifests/2026-11-01-189-consumed-message-count-state.jsonl.gz).

## CLN188 — consumed owned-terminal state

14904files/3694directories/87links,18685rows;
239143513logical/278228992allocated bytes.
Post-review14757files/3340dirs/87links,237159052/275931136B;
automatic147files/354dirs/60parents,1984461/2297856B counted once.
Nine actual pinned test copies; later links counted separately.
All raw failures/events/logs/undo traces/source snapshots/controller receipts
and first-failure timestamp/content anchor remain; no product/App/WIP change.
First plan scope collision stopped before deletion; failure retained.

[Report](reports/2026-11-01-188-consumed-owned-pty-state.md) ·
[Manifest](manifests/2026-11-01-188-consumed-owned-pty-state.jsonl.gz).

## CLN187 — consumed editing-operation copies

13848files/2943dirs/18links,16809rows,189664650logical/226545664allocatedB.
Postreview13830/2376/18;auto18files/567dirs/108parents,616544/663552B count once.
Nine pinned copies,nine confirmed-empty retained simple trees,18context links,
four adopted helpers/two exact native handoff duplicates retired after review.
Original container dev/inode and occupancy checked,all pre-delete identities
sealed,32448intent/outcome rows. Original retained receipts/raw/evidence stay.
545kept files/34inputs/9fullproducts/HEAD/index/WIP unchanged;no build paths selected.
Postseal7.532473s excludes preflight;no inode/identical-helper-byte/df claim.
Reconstruct from pinned/native/signed sources;retain unique replay/failures/products.
[Report](reports/2026-10-31-187-consumed-current-editing-operations-state.md) ·
[Manifest](manifests/2026-10-31-187-consumed-current-editing-operations-state.jsonl.gz).

## CLN186 — consumed current syntax/faceup/EIEIO copies

13830files/2736directories/18links,16584rows,188993126logical/225824768allocatedB.
Postreview13830/2286/18 includes9pinned copies,18context links and6adopted
helpers/handoff copies;automatic450dirs/90parents count once,never deleted again.
Exact consumer exclusions include all receipt files;27selected roots absent.
Original cleanup exits1 at post-removal zip(strict=True) verifier;not rewritten.
Separate file-only finalization checks all rows/32268intent-outcomes/410evidence/
30inputs/9products,6.114807208s,no deletion/editor/compiler/tests. Raw,original
failure,private plans,replay,products,App and unrelatedWIP retained.
Reconstruction from pinned/native/signed sources;no original inode/df claim.
[Report](reports/2026-10-31-186-consumed-current-eieio-faceup-state.md) ·
[Manifest](manifests/2026-10-31-186-consumed-current-eieio-faceup-state.jsonl.gz).

## CLN185 — reporting duplicate copies and adopted handoffs

16files/1directory/17rows,179869logical/217088allocated bytes.9adopted
handoff copies retain exact native originals;3delivery helpers and4duplicate
readers consumed;one emptytools directory retired. No automatic rows/products.
Complete pre-delete plan,occupancy,fsynced ledger and operation outcomes;
32evidence files/source/oldWIP/HEAD/index unchanged. Unique baseline and
pre-protection source remain. Original inode/helper-byte recovery not promised.
[Report](reports/2026-10-31-185-consumed-own-voice-state.md) ·
[Manifest](manifests/2026-10-31-185-consumed-own-voice-state.jsonl.gz).

## CLN184 — consumed combined runtime and P447 relocation state

113190files/19923directories/49links,133162rows;
6859645810logical/7102935040allocated file bytes.
Post-review 41105/16116/38;
automatic 72085/3807/11,counted once.
Eight old case-parent rows lack identities;16ancestor attempts lack success;
old package mtime unavailable.New P447 parents have fresh pre-delete identities.
Retained raw/failures/private plans,7,459inputs,actual products and old WIP;
only consumed owned state/build copies/test payloads/fourhelpers selected.
Two preflights stopped before deletion.Original cleanup postcheck exit1 retained:
20receipt files/12dirs recreated exact bytes,new inodes;245682448/245719040B
restored.Full receipts now pass;gross counts include recreated paths.No rewrite
of history/App/performance claim.Recovery byte copies retired separately;minimal evidence/recipes retained.
[Report](reports/2026-10-31-184-consumed-combined-runtime-state.md) ·
[Manifest](manifests/2026-10-31-184-consumed-combined-runtime-state.jsonl.gz).
Supplemental14files/2dirs/16rows,153343584/153391104B;combined gross
113204/19925/49,133178rows,7012989394/7256326144B.

## CLN183 - consumed original package-vc state (2026-10-31)

After324 observed normal cases (300 ordinary+24 skips), retire nine exact
fixture/state/context roots and four consumed adopted P446 helpers only.
5422rows: 4612files/792directories/18links;
63,025,336logical/75,309,056allocatedB. No automatic rows;
three original owner receipts stay retained, not rewritten. Full pre-delete
identities/public gzip fsynced; occupancy/identity checked, no duplicates.
Raw false/events/logs/replay/private plan/products/HEAD/index/WIP retained,
20 evidence files unchanged; selected roots/helpers absent.
1.334829s is post-sealing deletion/verification, not whole cleanup time.
No editor/compiler rerun, performance/fullG3/App acceptance.
[Report](reports/2026-10-31-183-consumed-package-vc-state.md) ·
[Manifest](manifests/2026-10-31-183-consumed-package-vc-state.jsonl.gz).

## CLN182 - consumed original-package and GPG state (2026-10-31)

After scoped123-pass normal P435 integration and10 component protections,
retire6401files/1125directories/24links;7550rows;
87,646,066logical/104,558,592allocatedB. Three automatic plans include240files/
92dirs/6parents once; postreview6161files/1033dirs/24links,84038218/100454400B.
Four test copies,contexts,interrupted state,diagnostic homes,empty protection
state and four adopted P445 helpers only. Full pre-delete identities/manifest
fsynced; exact occupancy/identity checks. Twelve roots/four helpers absent.
Preserve41 evidence files,timeout/diagnostic/success/events,private plans,
drivers,products/App,HEAD/index/WIP. Ordinary bounded file op exit0;
1.484s measured deletion/verification after sealing,not whole cleanup duration.
No editor/compiler rerun; no performance/fullG3/App acceptance.
[Report](reports/2026-10-31-182-consumed-package-state.md) ·
[Manifest](manifests/2026-10-31-182-consumed-package-state.jsonl.gz).

## CLN181 - consumed marking-proof state (2026-10-31)

After P445 source/integration/component/descriptive review: **10,290 files,
3,885 directories, no links**, **404,732,539 / 425,656,320** logical/allocated
bytes; 14,175 rows, 557 directory scopes plus six exact files. Retire own cargo,
objects/generated units, 554 process state groups, protection source/binary,
consumed owner archive and three CLN180 helpers. No shared cache deletion.
Retain 3,349 verified evidence files, 7,447 frozen inputs, current/prior products,
raw logs/observations and original P444 failures. HEAD/index/products/App stay.
Nine old WIP contents match frozen originals: six whole files and three document
bodies after excluding only this round's prefixes. Ordinary bounded file operation
exit0 in169.365s, no editor/compiler; no speedup/App/G5/G7 acceptance.
[Report](reports/2026-10-31-181-consumed-mark-block-state.md) ·
[Manifest](manifests/2026-10-31-181-consumed-mark-block-state.jsonl.gz).

## CLN-20261031-180 — consumed Lisp structures and motion state

Independent review accepts354 ordinary observations from18 unique normal P435
file processes:4 original/107 reused plus14 resumed/247 new, without replay.
Original count-assertion false and resume-preflight false remain unchanged.
Retire4,610 files/942 directories/18 links;63,002,646 logical/75,280,384 allocatedB.
Post-review4608/762/18; automatic0 files/180 directories including36 parents,
counted once; two consumed helpers11,790/16,384B. No generated/trampoline file.
All selected roots/helpers absent;5,570 manifest rows fully match private plans.
Original raw/preflight/resume/events/logs, products, inputs, HEAD/index and WIP
remain unchanged. No shared purge, whole-volume claim, production or App change.
[Report](reports/2026-10-31-180-consumed-lisp-structures-state.md) ·
[Manifest](manifests/2026-10-31-180-consumed-lisp-structures-state.jsonl.gz).

## CLN-20261029-126 — 已消费GIO诊断上下文

三轮已结束诊断的六个重复上下文根已回收：930文件/链接、34目录、83745810逻辑字节。原09失败、原输入、真实产品及全部原始记录保留；当前51项回归上下文独立，保留文件哈希不变。旧上下文重放须先再生。[逐项身份与恢复](reports/2026-10-29-126-consumed-gio-diagnostic-contexts.md)。

## CLN-20261029-125 — 已替代批处理事件候选

旧P417四候选已无消费者，回收两个生成产品/对象/资源根：19330文件/链接、716目录、1269578620逻辑字节。唯一冻结源码、原输入、失败/构建日志和24份产品元数据保留，14767个保留文件哈希不变；当前产品不受影响，旧程序需重建才能重放。[身份与恢复边界](reports/2026-10-29-125-superseded-batch-event-products.md)。

## CLN-20261029-124 — 已消费GIO分段修复编译副本

四产品构建与两个Cocoa严格签名完成后，仅回收五个Cargo/生成unit根：19910文件、903目录、703002744逻辑字节。真实源码、对象、程序/dump和失败证据保留且所选身份不变，正在运行的原通知验收不消费这些缓存；功能通过待返回。[逐项身份与恢复](reports/2026-10-29-124-consumed-gio-stream-compiler-copies.md)。

## CLN-20261029-123 — 已消费通知源码上下文副本

七轮验收/校准/诊断均退出并回收后，仅清14个重复上下文根：2216文件与链接、87目录、195406890逻辑字节。原脚本、输入、全部失败/跳过、捕获数据与真实源/产品/回执保留，当前P423构建不依赖这些旧副本；逐项身份及恢复见[报告](reports/2026-10-29-123-consumed-notification-context-copies.md)。

## CLN-20261029-122 — 已消费稳定通知编译副本

四产品/签名及有界功能完成后，回收五个Cargo/生成unit根：19910文件、903目录、703002744逻辑字节。冻结源、实际对象/产品、原始失败和复核输入保留；155例110通过45原跳过0失败不冒充全G3。[逐项清单与恢复](reports/2026-10-29-122-consumed-stable-notify-compiler-copies.md)。

## CLN-20261029-121 — 已消费Base64诊断上下文副本

两次有界诊断结束、制品不变且完整回收后，清理四个重复测试上下文根：616文件/链接、22目录、55830540逻辑字节。原失败、日志、输入和实际产品保留；不能把未复现当已修复。[逐项身份与恢复](reports/2026-10-29-121-consumed-base64-context-copies.md)。

## CLN-20261029-120 — 文件通知稳定组件成对对齐

完整库与配套root测试对齐固定stable31.1，仅一行注释规范，必需语料/断言不改。四产品及本地通知65例60通过5原跳过0失败，原八例已通过；独立复核接受限定本地交付。[退役身份与成对恢复](reports/2026-10-29-120-stable-filenotify-component.md)，远程/全G3仍待完成。

## CLN-20261029-119 — 第四轮已完成构建的编译副本

四产品和620例完成后，为补齐整组测试硬截止主动结束旧驱动，完整回收并核验26099捕获文件不变；仅清理用完的Cargo/生成单元19910文件、903目录、703116947逻辑字节，源、对象、四产品及原始结果保留。测试单独有界续接，无需重编。[逐项记录与恢复](reports/2026-10-29-119-completed-notify-compiler-copies.md)。

## CLN-20261029-118 — 第三轮通知整合已消费编译副本

第三轮终端两腿构建完成、Cocoa重复标志编译失败，控制器exit1/完整回收；清理19662文件、897目录、697483002逻辑字节。源核验通过、终端程序/dump和原始失败保留，第四轮独立构建继续。[逐项记录](reports/2026-10-29-118-failed-cocoa-notify-compiler-copies.md)。

## CLN-20261029-117 — 第一轮通知后端失败编译副本

找回并核对首轮控制器exit1/完整回收后，清理Cargo/两腿生成单元9794文件、555目录、368026198逻辑字节；源、对象和原始失败保留。[逐项清理与恢复](reports/2026-10-29-117-failed-notify-compiler-copies.md)。

## CLN-20261029-116 — 第二轮通知后端失败编译副本

仅回收已终止第二轮的Cargo/两腿生成单元：9794文件、555目录、368026934逻辑字节；冻结源、对象和原始失败保留，第三轮独立构建不受影响。[报告与恢复](reports/2026-10-29-116-failed-notify-compiler-copies.md)。

## CLN-20261029-115 — P417已消费编译缓存

回收五个已结束运行的Cargo/生成单元副本：19694文件、899目录、694904903逻辑字节；保留源码、实际对象、产品和原始失败，不把exit1冒充完整验收成功。[逐项清理与恢复](reports/2026-10-29-115-consumed-batch-event-compiler-copies.md)。

- CLN-20261029-114：ERT库与配套root测试原样对齐稳定31.1，必需验收原文不变；开发版diff UI及测试的Git身份和成对恢复见[报告](reports/2026-10-29-114-stable-ert-component.md)。620例及独立源核对接受限定组件交付；完整兼容仍未通过。

- CLN-20261028-113：kqueue旧局部事件号及三份重复open标志声明统一为共享定义，未删除文件；源码和恢复身份见[报告](reports/2026-10-28-113-event-kind-declaration.md)。新后端接线待实际验收。

- CLN-20261028-112：全量Lisp发行构建已消费Cargo/生成副本9802文件、364815946逻辑字节；冻结源、真实程序/资源、对象、日志和功能回执保留。[报告](reports/2026-10-28-112-consumed-release-bytecode-compiler-copies.md)。

- CLN-20261028-111：六轮已消费字节码诊断副本11908文件、672509897逻辑字节；原始失败、脚本、编译回执、源和正式构建保留。[报告](reports/2026-10-28-111-consumed-bytecode-diagnostics.md)。

- CLN-20261028-110：三轮语法表发行构建已消费的Cargo/生成副本39298文件、1424038924逻辑字节；源码、真实产品/对象、失败及测试证据保留。[报告](reports/2026-10-28-110-consumed-parser-compiler-copies.md)。

- CLN-20261028-109：首轮已消费失败构建的生成树与手册3936文件、290356335逻辑字节；独有源码、失败证据和后续在用版本保留。[报告](reports/2026-10-28-109-consumed-failed-client-build.md)。

- CLN-20261028-108：客户端修复复核后的已消费Cargo/四配置生成副本19694文件、694568260逻辑字节；新鲜完整产品、源/对象、失败及验收证据保留。[报告](reports/2026-10-28-108-consumed-client-compiler-copies.md)。

- CLN-20261028-107：第二轮客户端已消费Cargo与四配置生成副本19694文件、694568188逻辑字节；当前构建、原源码/产品/对象和失败证据保留。[报告](reports/2026-10-28-107-consumed-client-compiler-copies.md)。

- CLN-20261028-106：首轮客户端失败构建已消费的Cargo/生成副本5119文件、209942304逻辑字节；源码、程序和失败证据保留，第二轮独立构建继续。[报告](reports/2026-10-28-106-consumed-client-compiler-copies.md)。

# 清理台账

完整字段和记录方法见 [工程档案入口](README.md)，每行链接一份报告。本表不是产品更新日志；同批详细清单/恢复方案由报告维护。日期不含未经记录的精确时刻。前六条于2026-10-24补齐归档；后续批次逐条记录实际动作。

| 编号 | 操作日期 | 类别与结果 | 关联动作/既有证据提交 | 报告 |
| --- | --- | --- | --- | --- |
| CLN-20261016-01 | 2026-10-16 | tracked，九个旧构建脚手架删除 | `245fd341f81c86b6765133b7f333720fb5a52a65` | [依据/9项blob/恢复](reports/2026-10-16-01-autotools.md) |
| CLN-20261022-01 | 2026-10-22 | ignored产物，19个目标范围，10452项；仅有范围级汇总 | `e125bb725faad5737aff97f73366aff70dce147c`，不是Git删除提交 | [旧清单及删后证据](reports/2026-10-22-01-macos-artifacts.md) |
| CLN-20261024-01 | 2026-10-24 | tracked，六项旧工具/实验源码删除 | `2415a335836d0ad81de2564a82301bdceefb8145` | [6项身份/替代/恢复](reports/2026-10-24-01-obsolete-tools.md) |
| CLN-20261024-02 | 2026-10-24 | 零删除检查，0文件/0字节 | `c119748bfa6cb9d5ac39bde602c22702623fa44c`已有摘要 | [范围/未删除事实](reports/2026-10-24-02-export-cache-inspection.md) |
| CLN-20261024-03 | 2026-10-24 | 未提交实验撤回：三文件恢复，一文件删除 | `c119748bfa6cb9d5ac39bde602c22702623fa44c`保存最终状态，原实验无提交 | [4项身份/惰性补丁](reports/2026-10-24-03-dispatch-experiment.md) |
| CLN-20261024-04 | 2026-10-24 | ignored产物，685项；逻辑187264824字节 | `c119748bfa6cb9d5ac39bde602c22702623fa44c`已有摘要，不是Git删除提交 | [逐项清单/重建](reports/2026-10-24-04-generated-artifacts.md) |
| CLN-20261024-05 | 2026-10-24 | 未提交测试收敛：删除重复启动函数/调用，保留统一入口 | 本轮交付；无旧Git blob，前后内容哈希及惰性补丁绑定 | [范围/替代/恢复](reports/2026-10-24-05-startup-harness.md) |
| CLN-20261024-06 | 2026-10-24 | ignored产物，首次失败导出的剩余对象及Cargo缓存 | 本轮交付；逐项删前SHA-256、字节与删后状态见清单 | [范围/重建/未查明原因](reports/2026-10-24-06-build-artifacts.md) |
| CLN-20261025-01 | 2026-10-25 | 未提交诊断候选收敛及导出内生成包替换；保留原始构建证据 | 本轮交付；六份源文件前后身份、生成物身份及惰性恢复补丁 | [范围/替代/恢复](reports/2026-10-25-01-diagnostic-candidate.md) |
| CLN-20261025-02 | 2026-10-25 | 验收断言、TTY制品身份及参照输出保护候选收敛 | 本轮交付；两工具前后身份、独立恢复补丁与操作回执 | [范围/替代/恢复](reports/2026-10-25-02-acceptance-guards.md) |
| CLN-20261025-03 | 2026-10-25 | 探针/L5/linker/文档策略替换，实际D探针及修复后inline验收通过 | 源基线01bfbb7f；逐项隔离Git恢复通过，实现5118ed08已签名推送；非整产品回滚 | [身份/替代/恢复](reports/2026-10-25-03-probe-tooling.md) |
| CLN-20261025-04 | 2026-10-25 | Android构建/设备策略替换，实际正常/checking构建及API36设备验收通过 | 逐项隔离Git恢复通过，实现5118ed08已签名推送；具体范围见报告 | [身份/替代/恢复](reports/2026-10-25-04-android-tooling.md) |
| CLN-20261025-05 | 2026-10-25 | API21以下死分支及一旧类移除，保留现代路径/原始资源 | 隔离Git恢复、七值源码方法矩阵及API36验收通过；5118ed08已签名推送，不称API21设备验收 | [身份/替代/恢复](reports/2026-10-25-05-api21-floor.md) |
| CLN-20261025-06 | 2026-10-25 | 两份历史生成profile删除，源探针/结论保留 | 两份原Git内容隔离恢复/哈希通过，5118ed08已签名推送；不构成性能验收 | [身份/替代/恢复](reports/2026-10-25-06-raw-profiles.md) |
| CLN-20261025-07 | 2026-10-25 | 两份已关闭私有原始协作记录移至项目外持久归档，字节/哈希保留；无源码/记录删除、无同卷空间释放声明 | 两个内容身份及私有本机恢复台账；不入库原始对话/会话定位 | [身份/边界/恢复](reports/2026-10-25-07-private-log-archive.md) |
| CLN-20261025-08 | 2026-10-25 | 五个已停止失败设备尝试的114个可重建AVD文件；保留owner、回执与日志 | 逐项内容哈希/逻辑字节/私有精确路径台账；不声称原瞬态磁盘可逐字恢复或实际卷空间释放量 | [身份/边界/重建](reports/2026-10-25-08-owned-avd-disks.md) |
| CLN-20261025-09 | 2026-10-25 | 后续五个已停止设备尝试的61个可重建AVD文件；保留已通过的batch证据及全部失败日志 | 逐项内容哈希/逻辑字节/私有精确路径台账；仅重建新设备，不伪称恢复瞬态状态或卷空间释放量 | [身份/边界/重建](reports/2026-10-25-09-owned-avd-disks.md) |
| CLN-20261025-10 | 2026-10-25 | 两个已停止GUI失败尝试的可重建AVD文件；保留CheckJNI日志、截图、回执及产品身份 | 逐项内容哈希/字节/私有精确路径台账；只清本次设备，恢复方式为重新创建 | [身份/边界/重建](reports/2026-10-25-10-owned-avd-disks.md) |
| CLN-20261025-11 | 2026-10-25 | 5368个已退出自有构建的缓存/对象、中间APK及设备拉回副本；保留当前制品、旧通过batch所用APK、源码图和所有回执 | 逐项身份/字节/打开句柄检查；保护制品哈希不变；可重编不承诺缓存/旧签名字节复现或实际卷空间释放量 | [身份/边界/重建](reports/2026-10-25-11-idle-build-products.md) |
| CLN-20261025-12 | 2026-10-25 | 四份闲置旧构建图的20030个展开文件移入私有持久压缩归档；原项目源码、当前Android/Mac图和证据不变 | 所有归档成员逐项哈希复验，四份源码实际隔离恢复；保留精确路径/归档身份台账 | [身份/边界/恢复](reports/2026-10-25-12-generated-source-archives.md) |
| CLN-20261025-13 | 2026-10-25 | 后续两个已停止设备尝试的28个可重建设备文件；保留文件创建失败日志及全部回执 | 逐项哈希/字节/私有精确路径；已核对归属和退出，只能重建新设备、不伪称恢复瞬态状态 | [身份/边界/重建](reports/2026-10-25-13-owned-avd-disks.md) |
| CLN-20261025-14 | 2026-10-25 | 三个已停止旧Android源码导出/生成构建副本的44677个普通文件转私有持久归档；原项目源码、新候选与Mac产品保留 | 每成员内容校验及三份实际恢复；既有符号链接保留且不遍历；硬链接按内容校验，旧失败不改写 | [身份/边界/恢复](reports/2026-10-25-14-superseded-source-exports.md) |
| CLN-20261025-15 | 2026-10-25 | 四个旧隔离副本和两个旧生成图的70435个普通文件持久归档；当前源码、候选、G4产品及根试用包保留 | 每成员内容核对及六份实际恢复；保留符号链接及所有外层日志/回执，不承诺逻辑计数等于卷空间变化 | [身份/边界/恢复](reports/2026-10-25-15-prior-build-archives.md) |
| CLN-20261025-16 | 2026-10-25 | 11942个闲置编译缓存、旧展开资源副本与新包中间件；保护当前APK/SO及旧batch包身份不变 | 逐项哈希/字节和打开句柄检查；保留源/对象/日志，按归档配方及输入身份重建 | [身份/边界/重建](reports/2026-10-25-16-idle-build-products.md) |
| CLN-20261025-17 | 2026-10-25 | 四个闲置旧host工具/日志/生成图子树的4714个普通文件持久归档；当前产品与运行资源保留 | 全成员内容核对、四份实际恢复及符号链接保留；日志字节仍可恢复，不以逻辑量冒充卷空间释放 | [身份/边界/恢复](reports/2026-10-25-17-idle-host-archives.md) |
| CLN-20261025-18 | 2026-10-25 | 两份旧Mac工具树与两个旧app备份的7307个普通文件持久归档；当前试用包/G4产品不动 | 全成员核对、四份实际恢复；不把文件内容恢复当成扩展属性/签名或运行验收 | [身份/边界/恢复](reports/2026-10-25-18-old-product-archives.md) |
| CLN-20261025-19 | 2026-10-25 | 已完成新构建中21343个非产品/JSON/日志普通文件归档；APK、普通/checking库保持原路径和哈希 | 全成员核对、代表成员实际恢复、产品保护复验；原项目源码和实际设备输入均保留 | [身份/边界/恢复](reports/2026-10-25-19-current-build-graph.md) |
| CLN-20261025-20 | 2026-10-25 | 仅回收已退出device12的23个可重建AVD文件；保留CCL/JSON实际失败、截图、观察与安装身份 | 全部逐项哈希及归属/退出核对；原客体瞬态状态不承诺恢复 | [身份/边界/重建](reports/2026-10-25-20-owned-avd-disks.md) |
| CLN-20261025-21 | 2026-10-25 | 两个旧tracked-only缓存导出的41733个普通文件持久归档；主仓源码与当前Mac/终端/Android产品保持原路径和哈希 | 每成员核对、两份实际恢复、符号链接保留；原外部参照/SDK和其他任务不动 | [身份/边界/恢复](reports/2026-10-25-21-previous-cache-exports.md) |
| CLN-20261025-22 | 2026-10-25 | 四个旧工具/编译缓存根下16648个普通文件持久归档；主源码、当前产品和现用隔离构建树保留 | 全成员核对、四份实际恢复、保护产品哈希不变；精确恢复路径私有保留 | [身份/边界/恢复](reports/2026-10-25-22-legacy-tool-caches.md) |
| CLN-20261025-23 | 2026-10-25 | 两次已停止的设备13运行下46个AVD临时文件移除；逻辑1345161422字节，删除前分配量1222246400字节 | 保留产品、失败/成功回执、截图、日志及归属根；临时客户机状态仅能按配方重建，不宣称精确恢复或卷释放量 | [身份/边界/恢复](reports/2026-10-25-23-owned-avd-disks.md) |
| CLN-20261025-24 | 2026-10-25 | 四轮已停止的GC诊断设备15–18下92个AVD临时文件移除；逻辑2995327288字节，删除前分配量2780037120字节 | APK、原生库、完整/截断诊断记录、失败回执和截图保留；仅重建临时客体，不假称精确恢复或实际卷释放量 | [身份/边界/重建](reports/2026-10-25-24-owned-avd-disks.md) |
| CLN-20261025-25 | 2026-10-25 | 两个已停止诊断/生产验收设备的46个可重建AVD文件；保留失败回执、日志、截图与产品 | 逐项哈希及私有路径台账；逻辑1402439900字节，删前分配1281687552字节，不等于实际卷释放量 | [身份/边界/重建](reports/2026-10-25-25-owned-avd-disks.md) |
| CLN-20261025-26 | 2026-10-25 | 已停止通过验收设备的23个可重建AVD文件；保留安装身份、11项流程证据及全部截图/日志 | 逐项哈希及私有路径台账；逻辑670614670字节，删前分配611123200字节，不等于实际卷释放量 | [身份/边界/重建](reports/2026-10-25-26-owned-avd-disks.md) |
| CLN-20261025-27 | 2026-10-25 | 两个已停止运行时尝试D6/D8的44626个生成单元/对象/编译缓存成员持久归档，保留原冻结输入、全部日志/JSON与真实程序/dump；D9及当前试用包排除 | 全成员内容核对、每树代表性Rust/对象/归档实际恢复；1510092614逻辑字节、1601650688删前分配字节，归档388178063字节；2868项保护哈希不变，不冒充实际卷释放量 | [身份/边界/恢复](reports/2026-10-25-27-runtime-intermediates.md) |
| CLN-20261025-28 | 2026-10-25 | 已停止D9/D10中33725个生成单元/对象/缓存成员持久归档，保留原冻结输入、日志/JSON、程序/dump、资源及独立工具；另移除两份内容已被替代的准备归档 | 全成员校验与代表性实际恢复；1228855175逻辑字节、1297944576删前分配字节，最终归档321379789字节，2484项保护哈希不变；两份旧准备归档315858197字节均先验证全部内容有替代；不冒充卷空间/硬链接拓扑恢复 | [身份/边界/恢复](reports/2026-10-25-28-runtime-intermediates.md) |
| CLN-20261025-29 | 2026-10-25 | 已停止D11中9883个生成单元/对象/缓存成员持久归档；原冻结输入、两分支链接失败日志、JSON、程序/资源及独立工具保留，活动D12排除 | 全成员校验及代表性实际恢复；437888198逻辑字节、458297344删前分配字节，归档116517819字节，7433项保护哈希不变；不冒充独占卷空间释放或产品修复 | [身份/边界/恢复](reports/2026-10-25-29-runtime-intermediates.md) |
| CLN-20261026-30 | 2026-10-26 | 已停止D12的4717个生成源码副本、对象及编译缓存转持久归档；原始冻结输入、日志、配置、程序/dump、D13及试用包保留 | 全成员哈希、代表成员实际恢复、7295项保护内容复验；不承诺卷空间变化 | [身份/边界/恢复](reports/2026-10-26-30-runtime-intermediates.md) |
| CLN-20261026-31 | 2026-10-26 | 已停止D13的9433个生成单元副本、对象与编译缓存持久归档；原始冻结输入、日志、程序/dump和当前D14保留 | 全成员哈希、代表成员实际恢复、7596项保护内容复验；精确路径台账保留 | [身份/边界/恢复](reports/2026-10-26-31-runtime-intermediates.md) |
| CLN-20261026-32 | 2026-10-26 | 回收295267个旧编译物/重复副本，逻辑14364408836字节 | 逐项哈希/归属/句柄检查，8762份保护内容不变；D14/D18/D20和现用产品排除 | [身份/恢复/边界](reports/2026-10-26-32-unused-artifacts.md) |
| CLN-20261026-33 | 2026-10-26 | 回收48276个被取代的G4试验副本/编译物，逻辑1920342202字节 | 3382份保护内容不变；当前G4候选、恢复产品及运行时矩阵排除 | [身份/恢复/边界](reports/2026-10-26-33-old-g4-copies.md) |
| CLN-20261026-34 | 2026-10-26 | 回收7份D6/D8至D13旧编译缓存归档，逻辑947780933字节 | 原台账哈希不变；撤销这些包的精确恢复承诺，保留源/配置按需重建 | [身份/重建/更正](reports/2026-10-26-34-obsolete-cache-archives.md) |
| CLN-20261026-35 | 2026-10-26 | 回收6327个旧App/字节码/手册/打包残留，逻辑707190095字节 | 逐项哈希与空目录清单，原输入/日志/符号链接/现用候选排除 | [身份/重建/边界](reports/2026-10-26-35-retired-packages.md) |
| CLN-20261026-36 | 2026-10-26 | 回收已退出D14/D18/D20/D21矩阵411156个生成物/重复资源，逻辑23760244161字节 | 全部目标消失、67973项保留内容不变；冻结原输入/日志/现用候选保留，仓库现17G | [身份/恢复/边界](reports/2026-10-26-36-idle-matrices.md) |
| CLN-20261026-37 | 2026-10-26 | 回收停止D22的13379个生成物/重复资源，逻辑956847680字节 | 全部目标消失、14266项保留内容不变；新D23/当前试用包与原始源/记录排除 | [身份/恢复/边界](reports/2026-10-26-37-consumed-d22.md) |

| CLN-20261026-38 | 2026-10-26 | 回收55配置的164911个闲置搬移副本，逻辑10911717416字节 | 110925个原件内容不变；保留真实失败、现用包和6个不同文件，逐项清单可追溯 | [身份/恢复/边界](reports/2026-10-26-38-relocation-copies.md) |

| CLN-20261026-39 | 2026-10-26 | 回收40编译配置187700个已消费Rust生成副本，逻辑6256833936字节 | 136048个原始源/产品/链接输入及回执内容不变；保留仍有消费者的D23矩阵，补齐逐例/逐轮清理出口 | [身份/重建/边界](reports/2026-10-26-39-generated-rust.md) |

| CLN-20261026-40 | 2026-10-26 | 两个真实baseline搬移用例消费5979个包副本后逐例回收，逻辑323567463字节 | 原件/fixture身份不变、源码拒绝和签名通过，包外逐项清单与实际生命周期回执保留 | [身份/恢复/边界](reports/2026-10-26-40-per-case-relocation.md) |

| CLN-20261026-41 | 2026-10-26 | 两个真实native搬移用例消费6017成员后逐例回收，逻辑424945610字节 | 实际源码/后端拒绝、native编译加载与身份、签名通过，原件/fixture不变 | [身份/恢复/边界](reports/2026-10-26-41-native-relocation.md) |

| CLN-20261026-42 | 2026-10-26 | 退役已消费D23的160845个生成物/重复资源及冗余归档，逻辑17175176376字节 | 43947个保留内容不变，源码/原始回执/三个代表dump保留，明确CLN38/40/41原包恢复改经已验证内容归档 | [身份/恢复/边界](reports/2026-10-26-42-consumed-d23.md) |

| CLN-20261027-44 | 2026-10-27 | 在全量构建继续期间回收12个已完成配置的110532个生成Rust副本，逻辑3672661468字节 | 原配置均已退出并交接；84853个保留内容不变，当前配置和在用出口不动；精确清单先持久化后删除，公开逐项ID与本机精确路径台账对应 | [身份/重建/边界](reports/2026-10-27-44-consumed-d24-compiler-copies.md) |

| CLN-20261026-43 | 2026-10-27 | 新D24全量构建成功退出后自动回收其余77168个生成Rust副本，逻辑2582280788字节；编号前日预留 | 136061个保留内容不变，原包装器核对源/产品/清单身份；与CLN44无重复，公开逐项ID映射至本机精确台账 | [身份/重建/边界](reports/2026-10-26-43-generated-rust.md) |

| CLN-20261027-45 | 2026-10-27 | 退役9个旧快照中的62316份逐字节重复源副本，逻辑3190145253字节 | 6835份恢复源哈希不变，517份独有源及原日志保留；旧快照改为差量、须按原清单补齐后运行，当前D24及试用包不动 | [身份/恢复/边界](reports/2026-10-27-45-duplicate-snapshots.md) |

| CLN-20261027-46 | 2026-10-27 | 回收被后继准备归档完整覆盖的旧D24内容归档，逻辑590461454字节 | 旧10770个成员均在保留14015成员包内，所有成员流式验证；原回执不变，恢复路径明确转交后继包 | [身份/恢复/边界](reports/2026-10-27-46-superseded-archive.md) |

| CLN-20261027-47 | 2026-10-27 | 回收41216份成功进程临时文件及一份完整被覆盖的中途快照，逻辑1479334370字节 | 6110个case内容逐项比较，6120份保留结果/输入身份不变，4个失败现场保留；没有重跑产品 | [身份/恢复/边界](reports/2026-10-27-47-consumed-runtime-state.md) |

| CLN-20261027-48 | 2026-10-27 | 回收40次已消费手册导出的15240份重复源文件，逻辑999739600字节 | 对应381份冻结原输入，8744份保留内容哈希不变；Info、回执、日志及产品资源均保留 | [身份/恢复/边界](reports/2026-10-27-48-manual-input-copies.md) |

| CLN-20261027-49 | 2026-10-27 | Reclaimed3072 consumed pilot input copies and1 generated cache;42028000 logical bytes | Original1536 inputs and69 raw evidence files unchanged; live full followup untouched | [Identity/recovery/scope](reports/2026-10-27-49-consumed-pilot-inputs.md) |

| CLN-20261027-50 | 2026-10-27 | Retired179958 consumed relocation members over60 profiles,11962942294 logical bytes | Every work copy absent, raw ledger SHA verified; originals retained. Executed old fsync gap disclosed; later P385 repair separate | [Identity/recovery/scope](reports/2026-10-27-50-d25-relocation.md) |

| CLN-20261027-51 | 2026-10-27 | P385 filesystem integration removes3 owned fixture members,648 logical bytes | External sentinel unchanged; real sync-error/open-FD controls retained. Four integration and2 subsequent unit cases pass | [Identity/recovery/scope](reports/2026-10-27-51-p385-fixture.md) |

| CLN-20261027-52 | 2026-10-27 | Retired6 superseded Android APK/library files,263789634 logical bytes | Current version10 and Mac programs/old identity receipts unchanged; no new product test | [Identity/recovery/scope](reports/2026-10-27-52-superseded-android.md) |

| CLN-20261027-53 | 2026-10-27 | Retired11963 consumed diagnostic/relocation App files,615402920 logical bytes | Original logs/receipts and current trial/release Apps preserved; explicit rebuild/copy restoration | [Identity/recovery/scope](reports/2026-10-27-53-consumed-app-copies.md) |

| CLN-20261027-54 | 2026-10-27 | 回收11632份已消费dump/native镜像与负面夹具副本，1230580584逻辑字节 | 7144项保留内容哈希不变，原始准备夹具和当前候选不动；恢复须先生成独占工作制品 | [身份/恢复/边界](reports/2026-10-27-54-consumed-case-artifacts.md) |

| CLN-20261027-55 | 2026-10-27 | 回收127070份已被新源码取代的旧候选产品/资源/链接展开文件，11435235140逻辑字节 | 14015成员恢复包逐内容核对，20011项保留内容不变；旧D24路径退役，新G3须重建 | [身份/恢复/边界](reports/2026-10-27-55-superseded-runtime-expansion.md) |

| CLN-20261027-56 | 2026-10-27 | 回收340份同恢复包内容相等的旧暂存库/dump/程序，2024827592逻辑字节 | 独立记录原保护清单未列出的暂存路径/mode；试用包和原证据保留 | [身份/恢复/边界](reports/2026-10-27-56-duplicate-runtime-expansion.md) |

| CLN-20261027-57 | 2026-10-27 | 回收2800份已消费的手册输出中间副本，841532040逻辑字节 | 所选内容与保留包成员逐项相等，文档原输入/配方和结果保留 | [身份/恢复/边界](reports/2026-10-27-57-consumed-manual-outputs.md) |

每份报告本次归档提交通过 `git log --follow -- maintenance/cleanup/reports/文件名.md` 定位；这是报告的Git溯源，不把较早的源码/摘要提交误写为本次归档提交。未来新增批次先取得新编号并追加本表，不复用或覆盖旧编号。

非计划删除另记[2026-10-25 G4产物丢失事件](../incidents/2026-10-25-g4-build-artifact-loss.md)：删除者未知，不算作已授权清理批次，也不虚构恢复或仍保有产物。


| CLN-20261027-58 | 2026-10-27 | 两次失败Cocoa构建后回收19880份编译缓存，722231668逻辑字节 | 原源码、失败和回执14056项哈希不变；当前构建/试用包保留 | [范围与恢复](reports/2026-10-27-58-failed-cocoa-compiler-caches.md) |

| CLN-20261027-59 | 2026-10-27 | UI修复完成后回收10639份编译缓存，436824308逻辑字节 | 26979项源/证据及当前、回退App哈希不变；第5轮真实运行崩溃保留 | [范围与恢复](reports/2026-10-27-59-consumed-ui-compiler-caches.md) |

| CLN-20261027-60 | 2026-10-27 | 回收已消费UI标志组件程序1份，511576逻辑字节 | 8项源码/结果/当前程序身份不变，在用窗口不动；额外直接字访问静态核对16项一致 | [范围与恢复](reports/2026-10-27-60-ui-flag-probe.md) |

| CLN-20261027-61 | 2026-10-27 | 缩放修复交付后回收14955份编译副本，527335335逻辑字节 | 27063项源/失败/新证据/当前与回退App身份不变；冻结链接/诊断输入保留 | [范围与恢复](reports/2026-10-27-61-live-resize-compiler-caches.md) |

| CLN-20261027-62 | 2026-10-27 | 回收5177份已消费多窗口编译副本，202100121逻辑字节 | 13066项冻结源/程序/原失败/新诊断身份不变；真实输入缺口保留 | [范围与恢复](reports/2026-10-27-62-consumed-multiframe-build-caches.md) |

| CLN-20261027-63 | 2026-10-27 | Retired8153 consumed receiver-build/cache and failed-copy files,357814435 logical bytes | All16015 retained input/product/evidence identities unchanged; current native/release apps preserved | [Identity/recovery/scope](reports/2026-10-27-63-consumed-multiframe-build-caches.md) |

| CLN-20261027-64 | 2026-10-27 | Retired2 rejected uncommitted SVG masters plus23363 consumed generated/cache/intermediate files,1584540183 cache logical bytes | Exact backups and per-file manifest; fsync gap on initial SVG retirement disclosed; all16013 retained identities unchanged | [Identity/recovery/scope](reports/2026-10-27-64-artwork-and-consumed-release-caches.md) |

| CLN-20261027-65 | 2026-10-27 | Retired6812 consumed packaging/test/cache/superseded release files, 508068131 logical bytes | Durable identity manifest; all5980 retained identities unchanged; current F/epsilon delivery preserved | [Scope and recovery](reports/2026-10-27-65-consumed-f-artwork-outputs.md) |

| CLN-20261027-66 | 2026-10-27 | Retired6885 consumed output files, 486132014 logical bytes | Durable identity manifest; all5982 retained identities unchanged at cleanup; current products/evidence retained | [Scope and recovery](reports/2026-10-27-66-selected-horn-artwork-outputs.md) |

| CLN-20261027-67 | 2026-10-27 | Retired4058 consumed output files, 289754448 logical bytes | Durable identity manifest; all9002 retained identities unchanged at cleanup; current products/evidence retained | [Scope and recovery](reports/2026-10-27-67-consumed-contour-preview-cache.md) |

| CLN-20261027-69 | 2026-10-27 | 净回收55470份旧布局构建展开副本，3712209331逻辑字节 | 七份既有归档逐内容验证，20874项保留身份不变；34份build配置/文字额外恢复，错误与恢复如实记录 | [范围与恢复](reports/2026-10-27-69-layout-expansions.md) |

| CLN-20261027-70 | 2026-10-27 | 12个已完成配置回收112116份生成Rust副本，3737290194逻辑字节 | 88190项冻结源/产品/资源/链接证据身份不变；其他配置继续构建 | [范围与恢复](reports/2026-10-27-70-consumed-d26-compiler-copies.md) |

| CLN-20261027-71 | 2026-10-27 | 后续5个已完成配置回收48890份Rust副本，1640451148逻辑字节 | 120230项保护内容不变；在跑配置与当前产品不动，旧批不重复计数 | [范围与恢复](reports/2026-10-27-71-consumed-d26-compiler-copies.md) |

| CLN-20261027-68 | 2026-10-27 | D26结束后29770份编译副本/缓存，1039083114逻辑字节 | 实际晚于70/71；136269项删前后不变；后续缺失驱动按原归档恢复，原因未知 | [范围与恢复](reports/2026-10-27-68-consumed-d26-compiler-copies.md) |

| CLN-20261027-72 | 2026-10-27 | TLS的25项共享声明归位，并撤回3份错误/重复原型，无文件/缓存删除 | P401施工中，未作TLS验收；逐项旧片段与原文件blob可溯源 | [范围与恢复](reports/2026-10-27-72-tls-declaration-consolidation.md) |

| CLN-20261027-73 | 2026-10-27 | 首轮TLS编译失败后回收9686份生成副本/缓存、364128325逻辑字节 | 8260项保留内容哈希不变，原失败/冻结源/接口证据保留 | [范围与恢复](reports/2026-10-27-73-failed-d27-compiler-copies.md) |

| CLN-20261027-74 | 2026-10-27 | 回收656份已结束诊断副本/失败链接输入、42832592逻辑字节 | 16份最小编译根/配置身份不变；计划误写副本已精确恢复并记录；D28不动 | [范围与恢复](reports/2026-10-27-74-consumed-diagnostics.md) |

| CLN-20261027-75 | 2026-10-27 | D28首个完成配置回收9302份Rust副本、310060430逻辑字节 | 13723项保留内容不变；中断后独立核实退出并释放原保护再继续同一账本 | [范围与恢复](reports/2026-10-27-75-completed-d28-compiler-copies.md) |

| CLN-20261027-76 | 2026-10-27 | 退役旧D26的126950份无消费者制品、11457749357逻辑字节 | 45381项保留内容不变；冻结源、原始日志与回执保留，无新全量缓存归档 | [范围与恢复](reports/2026-10-27-76-superseded-d26-runtime-artifacts.md) |

| CLN-20261027-77 | 2026-10-27 | 恢复后的baseline两腿回收9302份副本、309409362逻辑字节 | 完整退出回执；产品与链接输入保留；2/20配置 | [范围与恢复](reports/2026-10-27-77-recovered-baseline-copies.md) |

| CLN-20261027-78 | 2026-10-27 | 旧D26生成手册与冗余保全包23761份、2540186628逻辑字节 | 无消费者；全部冻结源与原始回执不变，旧archive路径退役 | [范围与恢复](reports/2026-10-27-78-superseded-d26-manuals.md) |

| CLN-20261027-79 | 2026-10-27 | 旧D26残余编译制品3900份、2097411420逻辑字节 | 无消费者；全部冻结源及原始回执不变；当前D28不动 | [范围与恢复](reports/2026-10-27-79-superseded-d26-residual-products.md) |

| CLN-20261028-80 | 2026-10-28 | 旧D24/D27残余编译缓存9581份、475034633逻辑字节 | 两棵冻结源/元数据不变；四棵无法完整验证的旧树整棵排除；当前D28不动 | [范围与恢复](reports/2026-10-28-80-obsolete-matrix-caches.md) |

| CLN-20261028-81 | 2026-10-28 | 166份旧验收JSON完整保留为154内容成员，退役原路径；1份无效压缩试样清理 | 解压SHA/字节全核验；约1.73GiB分配量回收；冻结源及原始文本日志保留，P403拒绝/P404采用 | [范围与恢复](reports/2026-10-28-81-retained-evidence-storage.md) |

| CLN-20261028-82 | 2026-10-28 | 8个恢复终端配置两腿74416份生成副本、2478845236逻辑字节 | 原逐项fsynced操作账本汇总；首配置/基线已75/77不重计；后续Cocoa配置失败不冒充验收通过 | [范围与恢复](reports/2026-10-28-82-recovered-terminal-copies.md) |

| CLN-20261028-83 | 2026-10-28 | 退役配置绑定失效的D28旧制品/生成手册22985份、5864944479逻辑字节 | 冻结源及原有元数据逐项不变；原失败和日志保留；新D29、根App不动 | [范围与恢复](reports/2026-10-28-83-superseded-d28-runtime-products.md) |

| CLN-20261028-84 | 2026-10-28 | D29首对代表四腿已消费副本19130份、640352977逻辑字节 | 原逐项操作账本核验，制品/源/配置保留；未运行功能验收 | [范围与恢复](reports/2026-10-28-84-new-representative-copies.md) |

| CLN-20261028-85 | 2026-10-28 | Retire59172 superseded D28 package resource copies,2641604359 logical bytes | Released ownership and original hashes verified; frozen inputs/logs/current D29 retained; no exclusive-space claim | [Scope and recovery](reports/2026-10-28-85-superseded-d28-resource-copies.md) |

| CLN-20261028-86 | 2026-10-28 | Retire3 redundant old UI source archives,606773535 logical bytes | All21132 original source/metadata identities retained; incomplete old scopes skipped; current D29 untouched | [Scope and recovery](reports/2026-10-28-86-redundant-ui-source-archives.md) |

| CLN-20261028-87 | 2026-10-28 | Retire208 committed manifest export copies/712090173 logical bytes, plus36 consumed restoration probes | Real Git restoration verified; business inputs preserved; old exports require metadata restoration before full source verification | [Scope and recovery](reports/2026-10-28-87-committed-manifest-export-copies.md) |

| CLN-20261028-88 | 2026-10-28 | Compact10 old source containers/2822825012 bytes into reachable Git plus77045704-byte unique-content and24089514-byte mapping stores | All13337 contents actually restored;70104 source mappings checked; identified compiler caches omitted; raw journals/results retained | [Scope and recovery](reports/2026-10-28-88-compacted-source-containers.md) |

| CLN-20261028-89 | 2026-10-28 | D29后续13配置26腿已消费副本124082份、4143469900逻辑字节 | 原操作账本逐项核验；不重计CLN84，当前产品及源保留，发布器无新删除 | [范围与恢复](reports/2026-10-28-89-continuation-generated-copies.md) |

| CLN-20261028-90 | 2026-10-28 | D29完成配置30腿手册暂存12530份、1081451056逻辑字节 | 实际包内Info同字节核验；终端直接引用Info、原回执/日志和当前候选保留 | [范围与恢复](reports/2026-10-28-90-consumed-manual-staging.md) |

| CLN-20261028-91 | 2026-10-28 | 旧成功构建138份原日志734439595字节无损保留为62032435字节gzip | 每份实际解压恢复核SHA，原元数据与失败/当前日志保留；旧路径须按映射恢复 | [范围与恢复](reports/2026-10-28-91-retained-build-logs.md) |

| CLN-20261028-92 | 2026-10-28 | 两个中断Cocoa case已无消费者的编译缓存14277份、1181584740逻辑字节 | 原冻结源前后完整验证；17完成配置、配置/失败日志/元数据保留，旧半成品需重建 | [范围与恢复](reports/2026-10-28-92-interrupted-cocoa-caches.md) |

| CLN-20261028-93 | 2026-10-28 | 五个旧运行时导出已提交数据副本22970份、758888595逻辑字节 | 4524不同Git blob实际恢复，固定232f1651及原mode映射；旧完整源须结合87恢复，新D29/UI试用源不动 | [范围与恢复](reports/2026-10-28-93-committed-data-export-copies.md) |

| CLN-20261028-94 | 2026-10-28 | 首个续成Cocoa两腿已消费手册暂存910份、94583952逻辑字节 | 68/68、真程序/冻结输入及包内Info完整身份已核；原回执/日志保留，终端Info不动 | [范围与恢复](reports/2026-10-28-94-consumed-cocoa-manual-staging.md) |

| CLN-20261028-95 | 2026-10-28 | 两个旧中断Cocoa半成品重复资源5056份、179943122逻辑字节 | 每份与当前冻结源实际同字节；2494不同替代内容已核，原配置/失败/元数据保留 | [范围与恢复](reports/2026-10-28-95-interrupted-resource-copies.md) |

| CLN-20261028-96 | 2026-10-28 | 第二个续成Cocoa两腿已消费手册暂存910份、94583952逻辑字节 | 程序/68手册/包内Info完整身份核验，原回执/日志/产品保留，终端Info不动 | [范围与恢复](reports/2026-10-28-96-consumed-cocoa-manual-staging.md) |

| CLN-20261028-97 | 2026-10-28 | 最后续成Cocoa配置两腿已消费手册暂存910份、94583952逻辑字节 | 程序、68手册及包内Info身份已核；原日志、回执及产品保留 | [范围与恢复](reports/2026-10-28-97-consumed-cocoa-manual-staging.md) |

| CLN-20261028-98 | 2026-10-28 | 最终化中断后未完成保全归档671187835字节 | 全部138291原文件实际核验后才退役重复输出；原native最终回执缺失，不虚构通过或指标 | [范围与恢复](reports/2026-10-28-98-incomplete-preservation-archive.md) |

| CLN-20261028-99 | 2026-10-28 | 两份已消费host Cargo缓存及一份重复工具输入，873文件、113848544逻辑字节 | 原host与保全包逐份实际核验，当前138291文件账本未引用所选项，7099冻结源前后完整验证 | [范围与恢复](reports/2026-10-28-99-consumed-host-caches.md) |

| CLN-20261028-100 | 2026-10-28 | 已取消TLS轮次中7份冗余成功断言历史、1864480748逻辑字节 | 全量JSON解析后保留除大diagnostic外全部字段、原始SHA及真实取消回执；原超限拒绝与取消状态不改写为通过 | [范围与恢复边界](reports/2026-10-28-100-verbose-passed-responses.md) |

| CLN-20261028-101 | 2026-10-28 | 211个已消费成功用例隔离状态、23302份/591932223逻辑字节 | 逐例进程/句柄/删前身份核对，原结果哈希不变，失败与原始夹具保留；缓存可重建 | [范围与恢复](reports/2026-10-28-101-consumed-case-state.md) |

| CLN-20261028-102 | 2026-10-28 | dump48/48完成后80份试验图像/836810968逻辑字节 | 原结果SHA匹配、输出无句柄，原产品/夹具及所有回执保留；再生不承诺随机图像字节一致 | [范围与恢复](reports/2026-10-28-102-consumed-dump-images.md) |

| CLN-20261028-103 | 2026-10-28 | 4份已消费搬移副本/968654987逻辑字节 | Spotlight自然释放后全树比对及无句柄核验；独立延后回执绑定原失败SHA，修复收尾字段错误但未重复删除 | [范围与恢复](reports/2026-10-28-103-deferred-relocation-copies.md) |

| CLN-20261028-104 | 2026-10-28 | 独立复核消费后的9份小型夹具/26文件与链接/258逻辑字节 | 原结果与证明保留；逐项身份、无句柄及持久意图后回收，不计额外测量缓存释放 | [范围与恢复](reports/2026-10-28-104-consumed-p411-fixtures.md) |

| CLN-20261028-105 | 2026-10-28 | 完整ERT后的自动缓存回收41216文件/1043534381逻辑字节；negative零选中 | 10943份逐例回执与清单/私有路径映射逐项核对；无重复删除，原结果和产品保留 | [身份与恢复](reports/2026-10-28-105-runtime-functional-state.md) |

| CLN-20261029-127 | 2026-10-29 | 已消费P424 Cargo/四生成unit根，19910文件、903目录、703007544逻辑字节 | 20813条完整字段审阅、双次无句柄/逐项身份核对；744保留文件及四实际程序/dump/资源身份不变，冻结源与原失败保留 | [范围与恢复](reports/2026-10-29-127-consumed-shorthand-compiler-copies.md) |

| CLN-20261029-128 | 2026-10-29 | 已消费P425 Cargo/四生成unit根，19910文件、903目录、703037940逻辑字节 | 20813条完整字段及39820操作记录逐项对应；746保留文件和四实际程序/dump/资源不变，源/原失败/配方保留 | [范围与恢复](reports/2026-10-29-128-consumed-zlib-compiler-copies.md) |
| CLN-20261029-129 | 2026-10-29 | Consumed3Cargo/4unit/4context roots;20612 files,120links,1373dirs,699637607logical bytes | 22105full-field manifest rows and41464paired operations;source/4products/raw failures retained | [report](reports/2026-10-29-129-consumed-lcms-compiler-context-copies.md) |

## CLN130 · 2026-10-29 · consumed module compiler copies

P429 signed/pushed `ccb38ee4`; retired five ended-run Cargo/generated-unit roots: 19,910 regular files, 903 directories, 703,344,044 logical bytes. Also withdrew one unused AI-cache proposal (692 bytes), never applied. The 20,814-row manifest fully matches the private plan after machine-path aliasing; 41,628 durable operations pair. Frozen source, actual objects/four programs/dumps/resources, compiled C module and all failures/recipes remain; no new build/test for cleanup. See [report](reports/2026-10-29-130-consumed-module-compiler-copies.md) and [manifest](manifests/2026-10-29-130-consumed-module-compiler-copies.jsonl.gz). Goal remains active1/7.

## CLN131 · 2026-10-29 · consumed native compiler copies

Retired five ended-run Cargo/generated-unit roots: 19,910 regular files, 903 directories, 705,203,373 logical bytes. All 20,813 public rows match the private plan after machine-path aliasing; 41,626 durable operations pair. Frozen source, actual objects/four native products/all selected resources, original ELNs and raw five shared metadata failures remain unchanged. No build/test rerun for cleanup. See [report](reports/2026-10-29-131-consumed-native-compiler-copies.md) and [manifest](manifests/2026-10-29-131-consumed-native-compiler-copies.jsonl.gz). Goal remains active1/7.

## CLN132 · 2026-10-29 · Tree-sitter source rebase/consolidation (in progress)

P430 restores the stable feature, including loader configuration observability and shared object ownership. Removed the inactive development-only language cache with exact block/call-site hashes and Git restoration bound; shared-declaration consolidation follows in the same batch. Source/build/integration/review/delivery remain pending. See [report](reports/2026-10-29-132-treesit-declaration-rebase.md) and [manifest](manifests/2026-10-29-132-treesit-declaration-rebase.json).

## CLN133 · 2026-10-29 · consumed Tree-sitter compiler copies

Retired eleven ended-run Cargo/generated-unit roots: 30,706 files, 1,690 directories and 1,144,859,531 logical bytes. All 32,396 decoded manifest rows match the private plan; 64,792 operations pair. Frozen source, actual objects, four current products and complete resources, raw failures and two minimal old-driver source-binding records remain. No new build/test for cleanup. See [report](reports/2026-10-29-133-consumed-treesit-compiler-copies.md) and [manifest](manifests/2026-10-29-133-consumed-treesit-compiler-copies.jsonl.gz). Coherent implementation dependency delivery remains pending; Goal active1/7.


## Source consolidation delivery update · CLN72 / CLN113 / CLN132

The complete experimental foundation source group includes the TLS shared-declaration move (CLN72), notification event/open-flag consolidation (CLN113), and stable Tree-sitter loader/shared-layout rebase (CLN132). These are source changes with exact original blocks and restoration identities, not physical file/cache deletions. Historical construction checkpoints remain historical; current limited build/integration evidence and remaining Goal boundaries are in the [foundation report](../releases/2026-10-29-runtime-foundation.md). Reports: [CLN72](reports/2026-10-27-72-tls-declaration-consolidation.md), [CLN113](reports/2026-10-28-113-event-kind-declaration.md), [CLN132](reports/2026-10-29-132-treesit-declaration-rebase.md).


## CLN134 · 2026-10-29 · consumed foundation compiler copies and fixtures

After signed source delivery `d9a41b0a`, retired nine ended-run compiler/synthetic-fixture roots: 20,021 regular files, two links, 1,032 directories and 706,887,372 logical bytes. All 21,055 decoded manifest rows match the private plan; 42,110 intent/result operations pair. The frozen source, 739 retained hashes, five selected product identities and full resource groups, actual objects and original failures remain unchanged. No build/test rerun for cleanup. See [report](reports/2026-10-29-134-consumed-foundation-compiler-fixtures.md) and [manifest](manifests/2026-10-29-134-consumed-foundation-compiler-fixtures.jsonl.gz). Goal active, only G4 delivered.


## CLN135 · 2026-10-29 · consumed foundation relocation copies

Retired four temporary source-denied relocation packages: 17,936 files, 442 directories and 931,372,817 logical bytes. All 17,936 manifest rows and 36,756 paired operations verified. Original source/products/resources remain unchanged. Spotlight initially held the ordinary terminal copy; raw failure retained, exact copy retired after zero occupancy without rerunning tests. See [report](reports/2026-10-29-135-consumed-foundation-relocation.md), [manifest](manifests/2026-10-29-135-consumed-foundation-relocation.jsonl.gz) and [limited relocation evidence](../releases/2026-10-29-foundation-relocation.md). Goal remains active, only G4 delivered.


## CLN136 · 2026-10-29 · consumed standard compiler and App copies

Retired six ended-use roots: 20,977 regular files, two links, 1,054 directories and 1,194,535,878 logical bytes. All 22,033 decoded manifest rows and 44,066 paired operations verified. One requested Cocoa unit root was already absent and is not counted. Clean clone/Git, actual objects, current App/DMG, clone/root terminal pairs, previous App needed for G1 rollback, resources, failures and WIP remain unchanged. No test rerun for cleanup. See [report](reports/2026-10-29-136-consumed-standard-compiler-app-copies.md), [manifest](manifests/2026-10-29-136-consumed-standard-compiler-app-copies.jsonl.gz) and [G2 delivery](../releases/2026-10-29-standard-checkout-delivery.md). Goal active; G2 and G4 delivered, 2/7.


## CLN137 · 2026-10-29 · consumed background-repair copies

Retired six ended-use roots: repair Cargo/units, identical new App copy, consumed broken App and two component executables. 15,077 files, two links, 625 directories, 811,763,529 logical bytes; all 15,704 decoded manifest rows and 31,408 paired operations verified. Source/Git/actual objects/current App/terminal/original rollback/old DMG/user packages/raw failures and successful normal-startup evidence remain unchanged. See [report](reports/2026-10-29-137-consumed-background-repair-copies.md), [manifest](manifests/2026-10-29-137-consumed-background-repair-copies.jsonl.gz) and [P432](../incidents/2026-10-29-cocoa-background-receiver.md). No test rerun for cleanup; Goal active2/7.

## CLN138 · 2026-10-30 · consumed original compiler-test copies

After five-file original compatibility execution and independent review, retired only three isolated mutable test trees and three context links:4,785 files,753 directories,63,052,690 logical bytes,76,001,280 allocated bytes. All5,541 public identity rows verified; pinned corpus, raw false/skip evidence, logs/events/owner receipts, Git/WIP and current products unchanged. Existing retirement helper reused; no tests rerun. See [report](reports/2026-10-30-138-consumed-compiler-test-copies.md), [manifest](manifests/2026-10-30-138-consumed-compiler-test-copies.jsonl.gz) and [limited comparison](../releases/2026-10-30-original-core-libraries.md). Replay needs rematerialized test trees; G3/fullGoal remain open.

## CLN139 · 2026-10-30 · consumed runtime-support test copies

After normal runtime-support and native-cache original cases plus independent review, retired7isolatedtesttrees/7contextlinks:10,752files1,757directories146,978,664logical/175,616,000allocatedbytes. All12,516decodedpublicidentityrows verified; result/log/event/owner records, original skips/false outcomes, pinned corpus, normal/native products/resources/buildreceipts and Git/WIP unchanged. Existing retirement helper reused, no tests rerun. See [report](reports/2026-10-30-139-consumed-runtime-support-test-copies.md), [manifest](manifests/2026-10-30-139-consumed-runtime-support-test-copies.jsonl.gz), [scope](../releases/2026-10-30-original-runtime-support.md). Rematerialize before replay; fullG3/Goal remain open.

## CLN140 · 2026-10-30 · consumed evaluator-mode test copies

After 558 original source/bytecode passes and independent review, retired only three test trees, three compilation environments and three context links:4,617 files,780 directories,3 links,63,467,856 logical/75,767,808 allocated bytes. All5,400 manifest rows are verified; mode/compilation/result/log/event/owner records, bytecode fingerprints, source cache, observer, Git/WIP and products remain. Existing retirement is reused without rerunning tests. See [report](reports/2026-10-30-140-consumed-evaluator-mode-test-copies.md), [manifest](manifests/2026-10-30-140-consumed-evaluator-mode-test-copies.jsonl.gz), [scope](../releases/2026-10-30-original-evaluator-modes.md). Rematerialize and compile before replay; G3/full Goal remain open.

## CLN141 · 2026-10-30 · consumed primitive test copies

After six-file original comparison and independent review, retired only three isolated test trees and three context/test links:4,608files753directories3links62,990,856logical/75,264,000allocatedbytes. All5,364decodedidentityrows match privateplans in every field. All18individualprocesses are completed/reaped; aggregatefalse/ownerexit1 from9originalskips is preserved. Rawresults/events/controller/sourcecorpus/currentproducts/Git/WIP remain, no test rerun. See [report](reports/2026-10-30-141-consumed-primitive-test-copies.md), [manifest](manifests/2026-10-30-141-consumed-primitive-test-copies.jsonl.gz), [comparison](../releases/2026-10-30-original-primitives.md). Rematerialize before replay; fullGoal remains active.

## CLN142 · 2026-10-30 · consumed editor-primitive test copies

After168originalpasses and independentreview, retired only three isolated testtrees/threecontext/testlinks:4,608files753directories3links62,990,856logical/75,264,000allocatedbytes. All5,364decodedidentityrows match privateplans in everyfield; all12fileprocesses andownerexit0/reaped. Rawresults/events/fingerprints/corpus/currentproducts/Git/WIP remain, no tests rerun. See [report](reports/2026-10-30-142-consumed-editor-primitive-test-copies.md), [manifest](manifests/2026-10-30-142-consumed-editor-primitive-test-copies.jsonl.gz), [comparison](../releases/2026-10-30-original-editor-primitives.md). Rematerialize before replay; fullGoal remains active.

## CLN143 · 2026-10-30 · consumed editing tests and environments

Review found five omitted environments; corrected cleanup retires only3testtrees/5environments/3contextlinks:4,612files812directories3links63,024,972logical/75,313,152allocatedbytes. All5,427decodedfields match privateplans. Includes3fourbyteautosaves/one34,104byte reference nativecache; no actualproduct/userdata removed. Allrawbatch/graphicalresults/events/initialretaineddecisions/controllers/corpus/products/Git/WIP preserved; no tests rerun. See [report](reports/2026-10-30-143-consumed-editing-test-copies.md), [manifest](manifests/2026-10-30-143-consumed-editing-test-copies.jsonl.gz), [comparison](../releases/2026-10-30-original-editing.md). Rematerialize/recreateenvironments forreplay; fullGoal active.

## CLN144 · 2026-10-30 · consumed measurement output and readiness directories

Removed only 180 completed-case out directories plus seven empty environment roots for each of five readiness processes: 215 directories, zero files/file bytes and zero measured allocated blocks. Every captured identity matches the P434 production plan and every selected path is absent. All 1,419 pre-existing evidence files are unchanged. Earlier automatic directory removals lacked directory identities; this later operation does not reconstruct them. See [report](reports/2026-10-30-144-consumed-measurement-directories.md), [manifest](manifests/2026-10-30-144-consumed-measurement-directories.jsonl.gz), [measurement](../releases/2026-10-30-native-measurement-entry.md) and [ownership repair](../incidents/2026-10-30-retirement-directory-identities.md). Recreate owned empty directories through the recorded setup before replay; full Goal remains active.

## CLN145 · 2026-10-30 · consumed display/service test copies

Retired only three complete test copies/five environments/three context links after original batch and actual NS follow-up: 4,608 files, 809 directories, three links, 62,990,856 logical/75,264,000 allocated file bytes. The 5,420 decoded identities match captured plans; P434 also checks actual directory ownership. Batch raw false/skips, separate graphical passes, all prior evidence/corpus/products and HEAD/index remain. Partner source work is outside this cleanup. See [report](reports/2026-10-30-145-consumed-display-service-test-copies.md), [manifest](manifests/2026-10-30-145-consumed-display-service-test-copies.jsonl.gz) and [comparison](../releases/2026-10-30-original-display-services.md). Restore owned copies/environments/links before replay; full Goal active.

## CLN146 · 2026-10-30 · consumed GC Cargo and generated-unit copies

After actual build/functional/selected measurement completion, retired only five ignored untracked compiler/generated roots:19,456files895directories684,712,192logical/723,292,160allocatedfilebytes;20,351hash-onlyrows match durable predelete plans. Program/dump/fullresource identities, actualobjects/archives, source/export/driver, rawresults and HEAD/index unchanged. No product/userdata/peer core selection or test replay; regenerate removed compiler/generated inputs before reuse. See [report](reports/2026-10-30-146-consumed-gc-build-copies.md), [manifest](manifests/2026-10-30-146-consumed-gc-build-copies.jsonl.gz) and [attribution](../releases/2026-10-30-current-gc-attribution.md). FullGoal active.

## CLN147 · 2026-10-30 · consumed core build copies and isolated environments

Two consumed fns/process generated-unit directories and fourteen successful process environments: 138 files/100 directories, 4,868,938 logical/5,144,576 allocated bytes; 238 hash-only rows, SHA 821ee7af8425f3f1405f67a52bb775c46c0582681bbd2d568a44d9ebfe2d1994. Durable production identities and all decoded fields match; program/dump/full resources and HEAD/index remain unchanged. Objects, raw records and failures remain. [Report](reports/2026-10-30-147-consumed-core-build-copies.md).

## CLN148 · 2026-10-30 · consumed GC owner-batch build and case copies

Six consumed Cargo/generated-unit scopes plus the integration runner's 640 successful process-state scopes: 19,892 files and 4,958 directories, 739,702,832 logical / 779,845,632 allocated bytes. All 24,850 decoded ledger rows match durable pre-delete plans. Program/dump/full resources and HEAD/index remain unchanged; actual objects, archives, frozen source and raw results remain for the remaining consumers. No workload replay. [Report](reports/2026-10-30-148-consumed-owner-batch-copies.md) and [manifest](manifests/2026-10-30-148-consumed-owner-batch-copies.jsonl.gz). Optimization acceptance and the full Goal remain open.

## CLN149 · 2026-10-30 · consumed GC owner-batch case state

Retired 4,248 empty directories across 24 successful protection and 684 successful performance scopes, zero files/bytes; all decoded hash-only rows match original pre-delete plans. Program/dump/resources and HEAD/index remain unchanged, raw measurements and native-control output remain. No workload replay or space-recovery claim. [Report](reports/2026-10-30-149-consumed-owner-batch-case-state.md) and [manifest](manifests/2026-10-30-149-consumed-owner-batch-case-state.jsonl.gz).

## CLN150 · 2026-10-30 · unaccepted remembered-owner batch withdrawal

Restored only the P436 production change to the exact prior source (SHA 0f18ba7d761d3fcf4e99bacd8bd188289e816cdca933d4c22b83d37393a1b74e); no reliable eligible performance comparison supported adoption. The never-committed candidate is recoverable from an inert 1,123-byte patch, verified by exact isolated reconstruction. Useful protection cases and raw measurements remain; no new compilation, workload replay or space-recovery claim. [Report](reports/2026-10-30-150-owner-batch-withdrawal.md) and [patch](patches/2026-10-30-150-owner-batch.patch).

## CLN151 · 2026-10-30 · retired unaccepted owner-batch expansion

Removed only the completed batch/source expansion: 20,697 files, 943 directories and12 links;1,500,543,266logical/1,546,506,240allocated regular bytes. All7298 exact source identities remain recoverable via7296 retained-prior mappings plus2 unique copies, verified again after removal;24 metadata files retained. Prior products/raw results/HEAD/index unchanged; historical batch paths now require source restore and rebuild, not direct replay. [Report](reports/2026-10-30-151-retired-batch-expansion.md) and [manifest](manifests/2026-10-30-151-retired-batch-expansion.jsonl.gz).

## CLN152 — consumed current-core remote09 state (2026-10-30)

[Report](reports/2026-10-30-152-current-remote09.md) and
[manifest](manifests/2026-10-30-152-current-remote09.jsonl.gz): removed only 1,841
regular files, 298 directories and 19 context links after three reaped diagnostic
processes; 48,912,321 logical / 53,641,216 allocated regular bytes. Raw failure,
results, real products and canonical pinned caches remain. Source copies can be
regenerated from pinned manifests; temporary names are not guaranteed. No repair
claim or test replay.

## CLN153 — consumed current Cocoa compiler state (2026-10-30)

[Report](reports/2026-10-30-153-consumed-cocoa-core-state.md) and
[manifest](manifests/2026-10-30-153-consumed-cocoa-core-state.jsonl.gz): 16 owned
Cargo/generated-unit/core/checking-startup groups removed 10,472 regular files
and 659 directories; 390,090,877 logical / 410,865,664 allocated regular bytes.
Exact source, actual objects/configuration/receipts, current/previous/candidate
Apps, native-key event environment and raw results remain unchanged. Generated
copies are rebuilt from retained inputs; no workload replay or physical-volume
reclaim claim.

## CLN154 — consumed failed fallback build state (2026-10-30)

[Report](reports/2026-10-30-154-consumed-fallback-build-state.md) and
[manifest](manifests/2026-10-30-154-consumed-fallback-build-state.jsonl.gz):
9,139 regular files and954 directories retired;678,892,963logical /699,428,864allocated regularbytes.
All7,318failed-build source inputs recoverable (7,291prior mappings+27unique copies),229generated raw diagnostic/config files and all original failures retained. Prior products/resources and trialApp unchanged. Original failed source is retired, not a usable candidate; no physical-volume reclaim or GC speedup claim.

## CLN155 — consumed fallback-candidate compiler and case state (2026-10-30)

[Report](reports/2026-10-30-155-consumed-fallback-candidate-state.md) and
[manifest](manifests/2026-10-30-155-consumed-fallback-candidate-state.jsonl.gz):
505 successful owned groups retired 9,946 regular files and 3,571 directories;
370,202,575 logical / 390,307,840 allocated regular-file bytes. Frozen source,
actual objects/configuration/products, prior controls, original results and
observations and trial App are unchanged. No physical-volume reclaim claim.

## CLN156 — consumed permanent-fallback workloads (2026-10-30)

[Report](reports/2026-10-30-156-consumed-permanent-fallback-workloads.md) and
[manifest](manifests/2026-10-30-156-consumed-permanent-fallback-workloads.jsonl.gz):
90successfulgroups retired540emptydirectories,0regularfiles and0logical/allocated
regularbytes.550retainedfiles, actualproducts/resources, originalmeasurements and
trialApp unchanged; not a disk-space recovery or physical-volume reclaim claim.

## CLN157 — consumed empty-index compiler and case state (2026-10-30)

[Report](reports/2026-10-30-157-consumed-empty-index-state.md) and
[manifest](manifests/2026-10-30-157-consumed-empty-index-state.jsonl.gz):
941successfulgroups retired9,946regularfiles and6,187directories;
369,937,618logical /389,951,488allocated regularbytes. 5,611retainedfiles,
7,348frozeninputs, candidate/priorproducts and trialApp unchanged. Raw false and
passing aggregates retained. Two pre-deletion reader-bound failures preserved;
final bounded per-process cleanup complete. No physical-volume recovery claim.


## CLN158 — consumed final remote diagnostic state (2026-10-30)

[Report](reports/2026-10-30-158-consumed-final-remote-diagnostic-state.md) and
[manifest](manifests/2026-10-30-158-consumed-final-remote-diagnostic-state.jsonl.gz):
2 regular files and 15 directories retired after the final-source actual case
passed; 72,046 logical /77,824 allocated regular bytes. Original results/process
logs and product/source identities retained. No intermittent-fix or disk-volume
reclaim claim.


## CLN159 — consumed known-cons build/case state (2026-10-30)

[Report](reports/2026-10-30-159-consumed-known-cons-state.md) and
[manifest](manifests/2026-10-30-159-consumed-known-cons-state.jsonl.gz):
502selectedgroups,9,948regularfiles/3,547directories;370,962,164logical and
391,000,064allocated regularbytes. Candidate/prior products,7,355frozeninputs,
original results/observations and trialApp preserved. The first controller
measurement failure occurred before deletion; one checked retry completed.
Generated protection source/executable retired after independent review.

## CLN160 — consumed collector-root-phase state (2026-10-30)

P442: retire only consumed compiler/generated-unit copies,530 fresh integration
and12 attribution case environments, plus two reviewed protection files.
9,948files/3,811dirs;377,516,592logical/397,533,184allocated bytes;13,759 decoded
identity rows. Frozen7,360 inputs, raw receipts, prior/current products and trial
App retained and verified. Original build controller failure preserved, separate
file-only finalization verified; no source deletion or performance adoption.
[Report](reports/2026-10-30-160-consumed-root-phase-state.md).


## CLN161 — consumed original text-processing test copies (2026-10-30)

After339/339 original observations and independent review, retire three test
roots/three testlinks only:4,608files/753dirs,62,990,856logical and75,264,000
allocated regularbytes,5,364identity rows. Actual products/resources, raw
results/events, source corpus and eleven restored live terminal libraries
retained. Two failed preflights preserved; no cause assigned to missing libraries.
[Report](reports/2026-10-30-161-consumed-text-processing-test-copies.md) and
[manifest](manifests/2026-10-30-161-consumed-text-processing-test-copies.jsonl.gz).


## CLN162 — consumed undo and file-workflow state (2026-10-30)

Original123pass18platformskips/aggregatefalse retained after independent review.
Runner earlier5files/51dirs plus post-review4,608files/819dirs/3links:
combined4,613files/870dirs,63,161,320logical/75,448,320allocated bytes,
5,486identity rows. Retained raw outcomes, original automatic ledgers, corpus,
actual products and live libraries; no product or acceptance-policy change.
[Report](reports/2026-10-30-162-consumed-file-workflow-state.md) and
[manifest](manifests/2026-10-30-162-consumed-file-workflow-state.jsonl.gz).


## CLN163 — consumed original time and resource state (2026-10-30)

Original105passes3sharedSQLiteextensionfunction skips, aggregatefalse retained.
Runner earlier0files/72dirs plus post-review4,608files/789dirs/3links:
combined4,608files/861dirs/3links,62,990,856logical/75,264,000allocated bytes,
5,472identity rows. Raw skips/results/automatic ledgers/corpus/live products
retained; no compiler/product executed for cleanup or acceptance-policy change.
[Report](reports/2026-10-30-163-consumed-time-resource-state.md) and
[manifest](manifests/2026-10-30-163-consumed-time-resource-state.jsonl.gz).


## CLN164 — consumed original JSON state (2026-10-30)

After 75 original passes and independent review, account for runner retirement
of 24 directories plus post-review 4,608 files/759 directories/three links:
combined 4,608 files/783 directories/three links, 62,990,856 logical and
75,264,000 allocated regular-file bytes, 5,394 identity rows. Raw outcomes,
automatic ledgers, corpus and live products retained; no product execution for
cleanup or acceptance-policy change.
[Report](reports/2026-10-30-164-consumed-json-state.md) and
[manifest](manifests/2026-10-30-164-consumed-json-state.jsonl.gz).


## CLN165 — consumed original process state (2026-10-30)

After complete execution and independent review: 4,608 regular files,
783 directories, three links, 62,990,856 logical / 75,264,000 allocated bytes,
5,394 identity rows. Includes three exact owned short socket environments,
30 empty directories; external paths are hashed. Original false aggregate,
111 passes/six platform skips, raw records, products and corpus retained.
No auto-retired state counted again and no broader cache root selected.
[Report](reports/2026-10-30-165-consumed-process-state.md) and
[manifest](manifests/2026-10-30-165-consumed-process-state.jsonl.gz).


## CLN166 — consumed original buffer and marker state (2026-10-30)

4,612files/852directories/3links;63,024,972logical/75,313,152allocated bytes,
5,467rows. Postreview4,612files/792dirs/3links plus48ledgered automatic childdirs
and12receipt-recorded emptyparents withoutfull predelete identities.840dirs
fully listed; missing metadata explicitly marked. Original1323passes/3skips,
false aggregate, raw records/corpus/products retained. CLN164 likewise has six
extra emptyparents beyond its original783ledgered directory total; manifest
unchanged. Next fix records existing runner parent identities before deletion.
[Report](reports/2026-10-30-166-consumed-buffer-marker-state.md) and
[manifest](manifests/2026-10-30-166-consumed-buffer-marker-state.jsonl.gz).


## CLN167 — consumed parent-ledger integration state (2026-10-30)

3,072 files/528 directories/twelve links; 41,993,904 logical/50,176,000
allocated bytes, 3,612 rows. Includes twenty already-retired directories under
schema 3, including all four parents with complete private pre-delete identities.
Post-review deletion removes the two consumed test copies, empty label trees
and context links. Original receipts, inputs, products and unrelated WIP remain.
Former unledgered parent removal moves into existing ledger-bound cleanup; old
manifests and disclosed historical metadata gaps remain unchanged.
[Report](reports/2026-10-30-167-consumed-parent-ledger-state.md) and
[manifest](manifests/2026-10-30-167-consumed-parent-ledger-state.jsonl.gz).

## CLN168 — consumed original thread/image coverage state (2026-10-30)

- Scope: three consumed full test copies and owned contexts/environments after
  twelve completed processes and independent raw/source review; original
  131 passes/thirteen skips, false aggregate and unequal status maps retained.
- Combined 4,608 files, 882 directories, eighteen links; 62,990,856 logical /
  75,264,000 allocated bytes, 5,508 rows. Sixty schema-3 automatic directories
  include twelve parents and are counted once; post-review directories 822.
- Full private pre-delete identities retained; public context targets hashed.
  Original evidence, source corpus, live products and trial App unchanged.
- [Report](reports/2026-10-30-168-consumed-thread-image-state.md) ·
  [manifest](manifests/2026-10-30-168-consumed-thread-image-state.jsonl.gz)
  (`ebebfe9e3069cc00cf2d307348d9aa4d7d9d96afb333863d37701e33592de7df`).

## CLN169 — consumed startup/regex coverage state (2026-10-30)

- Three consumed test copies/contexts/environments after nine completed
  processes and independent review; original 126 passes/117 skips, equal maps,
  aggregate false and owner exit 1 retained. No grammar acceptance claim.
- 4,608 files, 852 directories, eighteen links; 62,990,856 logical /
  75,264,000 allocated bytes, 5,478 rows. Thirty automatic schema-3 directories
  include six parents counted once; post-review directories 822.
- Full pre-delete private identities retained, public context targets hashed;
  raw evidence, pinned sources, live products and trial App unchanged.
- [Report](reports/2026-10-30-169-consumed-startup-regex-state.md) ·
  [manifest](manifests/2026-10-30-169-consumed-startup-regex-state.jsonl.gz)
  (`dcf32add98b2ba954c12d008e6c9fd2bbe49dad07757ac4985c73ac17cf1c31b`).

## CLN170 - consumed current grammar coverage state (2026-10-30)

- Three consumed full test copies/contexts/environments after original 120 passes
  and independent review. Previous skips/first preflight failure remain unchanged.
- 4,608 files, 792 directories, eighteen links; 62,990,856 logical / 75,264,000 allocated
  bytes, 5,418 rows. Thirty automatic schema 3 directories include six parents;
  post-review 762 directories. Count each once.
- Public manifest matches private pre-delete plans; link targets hashed. Raw
  evidence, new grammar inputs/libraries, live products and App retained unchanged.
- [Report](reports/2026-10-30-170-consumed-grammar-state.md) /
  [manifest](manifests/2026-10-30-170-consumed-grammar-state.jsonl.gz)
  (`49526b3c1bc07b45d541f8f78ebfa5d199f19b02a4ac450f575b5c21d1a48460`).

## CLN171 — 2026-10-31 consumed local-child state

P444 consumed cargo, objects/units, 554 new-process state groups, generated
component files and build-owner archive: 10,288 verified files, 3,885 directories,
405,732,494 logical / 426,631,168 allocated bytes. Three partner notes previously
removed: 13,089 reported bytes, content identities and allocated sizes unavailable;
absence/path hashes checked, no invented recovery. Combined manifest 14,176 rows;
verified and limited peer totals remain separate. Initial monitor exit125 before
deletion retained. Current/prior products, App, raw results and required inputs
unchanged. [Report](reports/2026-10-31-171-consumed-local-child-state.md),
[manifest](manifests/2026-10-31-171-consumed-local-child-state.jsonl.gz).

## CLN172 - Consumed original Lisp boundary state (2026-10-31)

After four-file independent raw review, retire 4,609 files, 885 directories and
eighteen links: 63,024,952 logical / 75,300,864 allocated bytes. This includes
one already-retired reference native trampoline and 93 automatic directories
(eighteen parents), counted once. Three test copies and empty timer state gone.
First cleanup assertion failure and partial-operation resume preserved; actual
pre-delete plans replace the invalid empty-environment assumption. Products,
inputs, raw evidence and tracked working changes unchanged. No test rerun.
[Report](reports/2026-10-31-172-consumed-lisp-boundary-state.md),
[manifest](manifests/2026-10-31-172-consumed-lisp-boundary-state.jsonl.gz).

## CLN173 — 2026-10-31 — Consumed ERT diagnostic state

- Remove one reviewed reference test copy, isolated state and six context links:
  1,537 files, 267 directories, six links, 1,810 rows;
  21,031,048 logical / 25,124,864 allocated bytes.
- Includes the 34,096-byte automatic native message trampoline, counted once;
  no earlier automatic removal. Raw results/logs, private plans, pinned inputs,
  live products, index and unrelated WIP remain unchanged.
- Single-ID attribution only; no whole-file, compatibility or speedup acceptance.
- [Report](reports/2026-10-31-173-consumed-ert-diagnostic-state.md),
  [manifest](manifests/2026-10-31-173-consumed-ert-diagnostic-state.jsonl.gz)
  SHA-256 `0b140a9a0fe6f446a51742c9f40909626212fd1c126c23ec90ac325b85d4460a`.

## CLN174 — 2026-10-31 — Consumed generator/advice/closure state

- Reviewed three-file normal coverage; retire 4,609 files, 855 directories and
  eighteen links, 5,482 rows; 63,024,984 logical / 75,300,864 allocated bytes.
- Includes one automatic native trampoline and 93 earlier runner directories
  (eighteen parents), counted once. Post-review 4,608 files/762 dirs/18 links.
- Three consumed test/environment/context scopes gone; original evidence,
  product/input identities, HEAD/index and unrelated WIP preserved. No rerun.
- [Report](reports/2026-10-31-174-consumed-generator-advice-state.md),
  [manifest](manifests/2026-10-31-174-consumed-generator-advice-state.jsonl.gz)
  SHA-256 `afee269c89aeb96d37fde3fe715ba42c39b3001dcf6b6a4360d094ab086ff5c6`.

## CLN175 — consumed macro expansion and variable test state (2026-10-31)

- Retired 4,618 files, 885 directories and eighteen links; 5,521 identity rows,
  63,086,871 logical / 75,390,976 allocated bytes. Three test trees include
  4,608 pinned inputs plus six generated bytecodes. Eighteen context links and
  empty environment labels are recorded. One automatic native trampoline and
  123 automatic directories (24 parents) count once; three consumed operational
  helpers are separately identified, with no live replay driver removed.
- All selected roots/helpers absent; original results/logs, private plans,
  inputs, products, HEAD/index and unrelated WIP unchanged. No whole-volume
  free-space, compiler-artifact equality, product or performance claim.
- [Report](reports/2026-10-31-175-consumed-macroexp-variable-state.md) and
  [manifest](manifests/2026-10-31-175-consumed-macroexp-variable-state.jsonl.gz).

## CLN176 - consumed small Lisp utility state (2026-10-31)

- After independent 102-case review, retire three pinned test copies, empty
  environment labels, eighteen context links and two consumed operational helpers.
- 4,611 files, 885 directories, eighteen links; 63,036,399 logical /
  75,317,248 allocated bytes; 5,514 manifest rows. Includes automatic reference
  trampoline and 123 directories (24 parents) exactly once; no automatic replay.
- Original evidence/private plans/replay driver/inputs/products and unrelated WIP
  remain unchanged. Selected roots and consumed helpers are absent.
- [Report](reports/2026-10-31-176-consumed-small-utility-state.md),
  [manifest](manifests/2026-10-31-176-consumed-small-utility-state.jsonl.gz),
  [coverage](../releases/2026-10-31-original-small-utilities.md).

## CLN177 - consumed editor helper state (2026-10-31)

- After independent 96-case review, retire three pinned test copies, empty
  environment labels, eighteen context links and two consumed operational helpers.
- 4,614 files, 1,011 directories, eighteen links; 63,138,697 logical /
  75,427,840 allocated bytes; 5,643 manifest rows. Includes four automatic reference
  trampolines and 249 directories (48 parents) once, without deletion replay.
- Original evidence/private plans/replay driver/inputs/products and unrelated WIP
  remain unchanged. Selected roots and consumed helpers are absent.
- [Report](reports/2026-10-31-177-consumed-editor-helper-state.md),
  [manifest](manifests/2026-10-31-177-consumed-editor-helper-state.jsonl.gz),
  [coverage](../releases/2026-10-31-original-editor-helpers.md).

### CLN178 — consumed Lisp inspection state (2026-10-31)

Retired 4,610 files, 1,002 directories and eighteen links, 63,002,214 logical /
75,280,384 allocated bytes. Post-review scope: 4,608 pinned files, 792 directories,
eighteen links; automatic scope: zero files, 210 directories including 42 parents,
counted once; two consumed helpers: 11,358 / 16,384 bytes. All selected roots and
helpers are absent. Original raw false/path error/empty seed map, separate file
finalization, skipped-case retained receipts, products, inputs and WIP remain.
Manifest has 5,630 rows; identity plans and targeted handle checks precede removal.
No source or App replacement; no aggregate/editor/compatibility/performance pass.
[Report](reports/2026-10-31-178-consumed-lisp-inspection-state.md) ·
[Manifest](manifests/2026-10-31-178-consumed-lisp-inspection-state.jsonl.gz).

### CLN179 — consumed Lisp debugging and storage state (2026-10-31)

Retired 4,615 files, 855 directories and eighteen links; 63,173,350 logical /
75,464,704 allocated bytes. Post-review: 4,608 pinned files, 762 directories,
eighteen links; automatic: five native trampolines, 93 directories including
eighteen parents, counted once; two consumed helpers: 12,006 / 16,384 bytes.
All selected roots/helpers are absent. Original results/events/logs, sealed
private plans, inputs, live products, HEAD/index and unrelated WIP are preserved.
The complete 5,488-row public manifest matches every private identity.
No production/protection/App change; no whole ERT/checking/full G3/performance pass.
[Report](reports/2026-10-31-179-consumed-lisp-debug-storage-state.md) ·
[Manifest](manifests/2026-10-31-179-consumed-lisp-debug-storage-state.jsonl.gz).

## CLN207 — 2026-11-03: sealed runtime state

- Canonically retire consumed state from 7,171 sealed successful leaves: 30,016 files / 43,629 directories, 761,576,592 logical bytes and 812,306,432 prior per-path allocated bytes; preserve raw observations and fixed inputs.
- Preserve the failed monitor attempt. A read-only census verifies 1,680 completed and 5,491 untouched scopes; the successor completes only the pending work, and independent receipt verification passes.
- Exclude the unsealed group and its incomplete case; preserve the original action's failure and missing completion. No editor, compiler or semantic case is started and no runtime or full compatibility acceptance is claimed.
- [Report](reports/2026-11-03-207-sealed-runtime-state.md); [manifest](manifests/2026-11-03-207-retired-sealed-ert-state.jsonl.gz).


## CLN208 — 2026-11-03: continued runtime state

- Publish the closed retirement of new runtime state: 11,200 files / 19,209 directories, 287,967,599 logical bytes and 306,872,320 prior per-path allocated bytes. Exclude CLN207's inherited scope.
- The explicit runtime union completes 903 groups / 61 profiles, with 7,171 inherited + 3,164 new processes. Preserve the original failed wrapper, absent completion and unsealed suffix; retain post_hoc provenance.
- Preserve raw observations, fixed inputs and product identities. Remaining actions, stable-file compatibility and performance have separate acceptance requirements.
- [Report](reports/2026-11-03-208-continued-runtime-state.md); [manifest](manifests/2026-11-03-208-retired-continued-ert-state.jsonl.gz).


## CLN210 — 2026-11-03: native format consumed state

- Project canonical consumed-state retirement for 608 sealed format cases: 0 files / 3,648 directories, 0 logical bytes and 0 prior per-path allocated bytes.
- Preserve 323 inherited + 285 fresh observations, original failed evidence, 15 excluded completed observations and the incomplete original case. Keep separate per-window budgets and explicit post_hoc provenance.
- Retain raw observations and signed fixed inputs; format controls do not imply complete compatibility, native lowering, performance or Goal acceptance.
- [Report](reports/2026-11-03-210-native-format-state.md); [manifest](manifests/2026-11-03-210-retired-native-format-state.jsonl.gz).


## CLN211 — 2026-11-03: consumed source-denied relocation copies

- Preserve a typed union of 60 fresh profiles in two bounded windows; do not claim a single whole-action invocation.
- Project canonical package retirement: 269,758 files / 30 links / 6,950 dirs, 16,199,717,574 logical and 16,816,988,160 prior per-path allocated bytes.
- Project 0 files / 1,104 case-state dirs; retain original packages, raw observations, owner records and receipts. No new deletion or whole compatibility/performance/Goal acceptance.
- [Report](reports/2026-11-03-211-source-denied-relocation-state.md); [packages](manifests/2026-11-03-211-retired-relocation-packages.jsonl.gz); [state](manifests/2026-11-03-211-retired-relocation-case-state.jsonl.gz).


## CLN212 — 2026-11-03: empty relocation work parents

- Retire exactly 63 closed, identity-bound empty work directories; select and remove no files.
- Preserve the unselected source-owner parent timestamp, original products, source, raw evidence and typed union. Do not count these parents again as package-copy retirement or claim exclusive physical reclamation.
- [Report](reports/2026-11-03-212-empty-relocation-work-parents.md); [manifest](manifests/2026-11-03-212-retired-empty-relocation-parents.jsonl.gz).



## 2026-11-03-213: private archive file controls

- Preserved the interrupted matrix; explicit dead-owner recovery and independent file verification passed.
- Retired 827 owned files / 140 directories and 12 control links; 10,045,093 logical / 11,784,192 per-path allocated bytes, with link allocation unknown.
- Four file-only sandbox controls passed; source/products and original failed observations remain.
- Original Lisp/full compatibility, performance and Goal acceptance remain open.


## CLN214 — 2026-11-04: redundant matrix copies

- Retired 74,850 exact duplicate files and 48 directories; retained their same-pair originals and all original failed observations.
- Recorded 1,292,812,683 logical and 1,458,839,552 prior per-path allocated bytes; no causal volume-reclamation or compatibility claim.
- [Report](reports/2026-11-04-214-matrix-duplicate-copies.md); [manifest](manifests/2026-11-04-214-retired-matrix-duplicate-copies.jsonl.gz).

## CLN215 — 2026-11-04: same-pair observation storage

- Shared extents for 128,218 inherited observation copies while preserving 4,737,742,271 logical bytes, independent inodes and every original outcome.
- File metadata and explicit inode transitions are bound; zero logical bytes deleted and no semantic cases replayed.
- [Report](reports/2026-11-04-215-same-pair-physical-storage.md); [manifest](manifests/2026-11-04-215-shared-same-pair-observations.jsonl.gz).

## CLN216 — 2026-11-04: immutable fixture storage

- Shared extents for 127,540 fixture copies while preserving 3,423,407,050 logical bytes and separate inodes; README, directories and context links remain unchanged.
- Real file integration, full transition verification and 11 subsequent scope protections passed. Original tests and failures remain; whole compatibility and performance acceptance are open.
- [Report](reports/2026-11-04-216-fixture-physical-storage.md); [manifest](manifests/2026-11-04-216-shared-stable-fixtures.jsonl.gz).
- CLN217: retired 429 consumed private native-tool cache files and 219 directories; retained frozen inputs and executable.

## CLN218 — 2026-11-05: retained test input storage

Recorded exact COW sharing of retained test inputs with explicit inode transitions and all original failures preserved. See [report](reports/2026-11-05-218-retained-test-input-storage.md).


## CLN219 — 2026-11-10: superseded build trees and App backups

Retired exactly 13,460 regular files,13 links and500 directories from three
superseded build/preparation roots and two historical App backups.13,973 public
identity rows match private identities and retirement ordinals;684,553,921
logical/715,595,776 prior per-path allocated bytes. New sources/products/package
and the active installed App remain unchanged. No causal volume-reclamation or
Goal completion claim. [Scope and recovery](reports/2026-11-10-219-superseded-build-app-backups.md).

## CLN220 — 2026-11-10: consumed runtime compiler copies

The completed current-source matrix retired compiler copies after all 40 build
legs:195460 files/6800 directories,6503836334 logical/6888628224 prior per-path
allocated bytes.202260 public identity rows bind all40 canonical ledgers.
Publication adds zero deletions; frozen inputs, finished products and original
runtime observations remain. [Scope and restoration](reports/2026-11-10-220-consumed-runtime-compiler-copies.md).

After review, a separate 41-row supplemental manifest records retirement of40
consumed audit mirrors and their empty directory:12350535 logical/12451840
per-path allocated bytes. All40 original ledgers remain unchanged; these counts
are additional to, and separate from, the compiler-copy projection above.

## CLN221 — 2026-11-10: consumed runtime semantic state

385596 public identity rows bind310964 regular files,30 links and74602
directories:17254112173 logical payload/17940475904 per-path allocated bytes.
This includes consumed case state, all60 copied packages and62 empty parents;
14 packages completed through separately bound late retirement after actual
indexer holders exited. Original source/products/observations and the failed
original phase remain unchanged. The main projection adds zero deletions.
After independent reconstruction of all11248 scopes,394 consumed audit mirrors
and their empty directory were canonically retired:158178794 logical/159260672
per-path allocated bytes, recorded separately in395 auxiliary public rows.
All11316 source pins and the main public manifest remain unchanged.
[Scope and reconstruction](reports/2026-11-10-221-consumed-runtime-semantic-state.md).

## CLN222 — superseded P453 build and App backups (2026-11-10)

After P458 functional/protective/local acceptance and independent review,
retired exactly3 owned backups:9,760 files,13 links and373 directories,
548,866,166 logical bytes and569,982,976 prior per-path allocated bytes.
All10,146 public rows match the bound plan and actual operations; all selected
roots are absent and8 protected source/product/release paths are unchanged.
The running installed App and frozen runtime matrix remain outside selection.
No whole-volume causal reclamation claim.
[Scope and recovery](reports/2026-11-10-222-superseded-p453-build-app-backups.md).

## CLN223 — consumed stable context copies (2026-11-10)

After P460's full original help-file functional acceptance and post-functional
protections, retired its three owned materialized corpus/context children:
1838 files,30 links and266 directories,48,913,383 logical bytes and53,628,928
prior per-path allocated bytes. All2134 public/plan/operation rows agree;
selected roots are absent and60 protected source/product/evidence files stayed
unchanged. Original receipts, current frozen products and the installed App
remain retained. No whole-volume causal reclamation claim.
[Scope and reconstruction](reports/2026-11-10-223-consumed-stable-context-copies.md).

## CLN224 — current runtime compiler copies (2026-11-10)

Published40 canonical ledgers from the clean9e257276 build:195,460 files and
6,800 directories,6,503,533,814 logical bytes,202,260 public rows. Independent
stream reconstruction agrees in every scope; publishing adds no original
deletion. Subsequently retired41 temporary metadata files and2 owned directories,
25,227,474 logical bytes, under separate41-row and2-row auxiliary manifests.
Original source/products/observations/ledgers and the public original are retained;
all selected temporary copies are absent. No causal whole-volume reclaim claim.
[Scope and reconstruction](reports/2026-11-10-224-consumed-runtime-compiler-copies.md).


## CLN225 — consumed official reference build inputs and transition state (2026-11-10)

- Scope: scoped native cleanup of the newly fetched reference Git cache and
  three patch links; two empty owned build roots; reviewed first-probe case
  state, accepted P461 draft and redundant working publication copies.
- Actual:5,664 files,3 links,446 directories;1,909,455,588 logical bytes and
  1,923,178,496 prior per-path allocated bytes. Main6098 and auxiliary15 public
  identity rows match private operation/absence evidence. Selected roots are
  absent; protected installed programs/dump/configuration/source/results are
  unchanged. No original failed result is promoted or original ledger deleted.
- Replacement/recovery: the official pinned installed reference and its bound
  recipe/install/probe evidence remain; reacquire the same recipe/source to
  rebuild. Shared caches/dependencies are preserved, no duplicate source archive
  retained, and no whole-volume causal reclamation is claimed.
- [Report and ledgers](reports/2026-11-10-225-consumed-reference-build-inputs.md).
  Independent final review accepted with zero confirmed defects; Goal remains open.

## CLN226 — consumed stable product-library corpus copies (2026-11-10)

After P464 functional acceptance and post-functional protections, retired four
owned generated corpus/context roots:3374 files,30 links,517 directories,
69,910,355 logical bytes and78,716,928 prior per-path allocated bytes. All3921
public/plan/operation rows agree through EOF; selected roots are absent and210
protected source/product/evidence paths are unchanged. A verifier child then
precedes canonical retirement of one redundant publication file and its owned
parent:319,929 logical bytes,323,584 prior allocated bytes, two auxiliary rows.
Full61-product/source/reference postflight passes; original failures and raw
observations remain unchanged. No whole-volume causal reclamation claim.
[Scope and recovery](reports/2026-11-10-226-consumed-stable-library-copies.md).
Independent final review accepted with zero confirmed defects.

## CLN227 — 已消费 ERC 诊断副本（2026-11-11）

诊断观测收集自然闭合后清退 2,942 普通文件、12 链接、594 目录，共 74,595,544 逻辑字节、81,768,448 先前逐路径分配字节。3,548 项公开身份绑定三处生成输入和四个自有短用例容器；46 项受保护输入/原始证据未变。原四份超时不完整回执、日志、事件及源和产品保持，独立核收待完成；不作整卷因果回收声明。

[范围、恢复与两份清单](reports/2026-11-11-227-consumed-erc-diagnostic-copies.md)。

## 2026-11-11 — CLN228: consumed unified G3 diagnostics

Retired six corpus/context copies and 14 closure-verified case containers: 5,503 nodes (4,723 files, 28 links, 752 directories), 119,294,423 logical / 131,117,056 prior allocated bytes. Private/public/operation streams align; all selected roots are absent and 199 protected files unchanged. Four bounded native images remain for independent forensic review. Raw failures and current products are retained; public streams were transferred without duplicate copies. [Report](reports/2026-11-11-228-consumed-unified-g3-diagnostics.md).


## CLN229 — 统一矩阵编译复制输入账本发布（2026-11-11）

已发布40份既有canonical退场账本的202,260行公开投影：195,460文件、6,800目录，6,504,468,694逻辑字节、6,888,607,744先前逐路径分配字节；全部scope计数与规范化SHA流式对账一致。本次新增删除0，原账本、源、产品和观测保留；发布流直接转移，40份有界审计镜像仅保留到整批独立终审后退场。实际编译源为未提交工作树，绑定b6eaf19f源清单；不把63b1e531 Git基线当作已提交的当前实现，不作整卷因果回收或Goal完成声明。[报告与清单](reports/2026-11-11-229-consumed-unified-compiler-copies.md)。

2026-11-13已消费镜像实际退场：40文件、1目录，12,280,223逻辑字节、12,369,920先前分配字节。真实verifier子进程闭合后canonical删除；41行辅助公开流逐行对齐私有流，目标物理缺席，82份原pin和主公开清单不变。本轮为主开发机械核验，未作新的独立搭档终审；在用原账本、产品和源码仍有验收消费者。

## CLN230 — 已消费的第二次 authored 输出（2026-11-13）

已清退两棵闭合失败运行输出及隔离容器：23,514文件、4,290目录、27,804节点，2,032,800,513逻辑字节、2,086,072,320先前分配字节。共享父目录占用导致首次保留；确认目标自身无占用并精确隔离后canonical完成，未终止外部进程。公开流与私有流逐行一致，目标缺席、4项构建/产品/源/参照输入未变；新完整语义运行继续。失败原因和聚合读数保留，原失败不升格。[报告与清单](reports/2026-11-13-230-consumed-authored-attempt.md)。

- CLN231 (2026-11-13): consumed interrupted authored output and isolated source integration retired:112712 files,81332 directories,3021261416 logical/3235766272 prior allocated bytes.194044 public/private rows align to EOF;5 protected inputs unchanged, selected scopes absent. First preflight locator failure caused no deletion; successor completed. See [report](reports/2026-11-13-231-consumed-interrupted-and-clean-source.md).

- CLN232 (2026-11-13): consumed native container images/diagnostic code and outputs retired:11 files,5 directories,4046572 logical/4075520 prior allocated bytes.16 public/private rows align, four protected inputs unchanged. See [report](reports/2026-11-13-232-consumed-bootstrap-analysis.md).


## CLN233 — consumed unified working set (2026-11-13)

Retired143,786 files,28,900 directories and14 link nodes:172,700 public/private rows,4,608,005,859 logical bytes and4,938,006,528 prior allocated bytes. All selected paths absent,13 protected identities unchanged. The first occupancy-protected attempt retained regular files/directories; a fresh clear query after controller exit allowed canonical completion. No original failure promotion or volume-level causal reclamation claim. [Report](reports/2026-11-13-233-consumed-unified-working-set.md).


## CLN234 — 已消费的源码门禁工作集（2026-11-13）

干净工具/获取副本、旧规则展开与功能回执以及实际绑定检查中间产物共12范围已canonical清退：1,959文件+313目录=2,272节点，67,316,734逻辑字节、72,286,208先前逐路径分配字节。公开/私有流至EOF对账，全部选中项物理缺席，13项当前矩阵、参照、最小回执、维护输入、标准产品及原index身份未变。目录入口准备拒绝与清退后投影失败均保留；修正后仅重发投影，不重复删除。当前首对原事件仍供后续消费，未接受完整稳定语料或Goal。[报告](reports/2026-11-13-234-consumed-source-gate-work.md)。

## CLN235 — 已消费的版本控制工作集（2026-11-13）

版本控制1..3、短路径定位1、23个闭合保留容器、已消费规则获取/旧展开/中间装配共41个范围，清退11,966文件、29链接、2,475目录，525,515,112逻辑字节/554,741,760先前分配字节。14,470行公开/私有/操作流至EOF一致、全部缺席、11项保护身份未变；控制器12.021秒、峰值43,171,840字节、退出0并完整回收。不宣称整卷因果回收或Goal完成。[报告](reports/2026-11-13-235-consumed-version-controls.md) · [清单](manifests/2026-11-13-235-consumed-version-controls.jsonl.gz)。


### CLN236 — 2026-11-13 已消费前置门禁工具工作集

干净31项集成、564-to27,072条源码展开与30项保护完成后，16范围清退3,552文件/587目录，共4,139节点、140,849,418逻辑字节及149,999,616先前分配字节。canonical公共/私有计划、公开投影和物理缺席核对通过，21保护身份未变；在途种子、Source及61产品不在选区。耗时4.266938秒，未运行编辑器，不作整卷因果回收或Goal完成宣称。[报告](reports/2026-11-13-236-consumed-prerequisite-work.md) · [公开清单](manifests/2026-11-13-236-consumed-prerequisite-work.jsonl.gz)。


### CLN237 — 2026-11-13 已消费短路径功能控制

P471功能及四项保护通过后，10范围清退1,958文件/14链接/317目录，2,289节点，128,923,878逻辑字节、133,894,144先前分配字节。两份原闭合保留状态先复验，再按精确无跟随计划删除；公开/私有/操作流全部对账，19项保护未变，2.374085秒。当前种子及产品未动。[报告](reports/2026-11-13-237-consumed-short-path-controls.md) · [公开清单](manifests/2026-11-13-237-consumed-short-path-controls.jsonl.gz)。


### CLN238 — 2026-11-13 已被替代首对工作集

旧首对的绑定消费者结束、harness身份已被P471替代，195范围退场（含191保留容器）：26,991文件/14链接/4 FIFO/4,201目录，共31,210节点、700,630,273逻辑字节及757,010,432先前分配字节。187原闭合证明复验；四棵无证明状态未用于复用。首次占用因两个000目录拒绝，删除0；按设备/inode恢复自有目录owner0700后重新准入，特殊FIFO单列处理。198,351条当前捕获路径无选区引用，26保护身份未变，三流与缺席完整对账，154.280228秒。历史8990/476及未接受状态保持，当前种子未动。[报告](reports/2026-11-13-238-replaced-first-stable-seed.md) · [公开清单](manifests/2026-11-13-238-replaced-first-stable-seed.jsonl.gz)。

- **CLN239 (2026-11-13)**：11文件版本控制的输出、五棵保留状态及两份日志共8范围退场；2,128文件、5链接、403目录，105,823,913逻辑/111,157,248先前分配字节。五闭合证明、19保护、2,536行三流与物理缺席核验通过；历史55目标通过不改标为新harness接受。见[报告](reports/2026-11-13-239-consumed-version-controls.md)。

- **CLN240 (2026-11-13)**：567规则干净展开后，候选、私有index、获取缓存、旧展开和已消费失败/日志共9范围退场；1,992文件、316目录，78,491,884逻辑/83,517,440先前分配字节。20保护及2,308行三流/缺席复验通过。当前27,216条定义仍供实际分类消费。见[报告](reports/2026-11-13-240-consumed-source-preparation.md)。

- 2026-11-13 CLN241：清退消费后的旧第二稳定种子、5组ERC对照、3组窗口诊断、207棵闭合状态及4处编译缓存，随后清退用完的审计工作副本；61,184节点、2,106,253,796逻辑字节，主操作86项保护身份未变，公开/私有流完整对账。当前制品、源码、SDK与WIP保留。[报告](reports/2026-11-13-241-consumed-stable-and-diagnostic-workset.md)。

- 2026-11-14 CLN242: user-authorized complete build/cache removal; 1,284,922 nodes, 73,148,183,830 logical bytes, 84 protected contents unchanged. Consumed raw audit copies also retired. [Report](reports/2026-11-14-242-cleared-build-workset.md).

- CLN243: consumed minimum bootstrap build and generator tools,7,566 nodes/599,010,894 logical bytes;86 protected contents and index unchanged. build/cache absent. [Report](reports/2026-11-14-243-consumed-bootstrap-workset.md).

- CLN244: removed the entire consumed minimum build and project cache again after scoped acceptance:38,504 files/2,661 directories/32 links,2,550,815,374 logical bytes. No occupied handles;89 source/WIP contents and index unchanged. build/cache absent, repository5.6GiB; no rebuild triggered by cleanup. [Report](reports/2026-11-14-244-consumed-minimum-workset.md).

- CLN245: removed consumed private diagnostic logs, review packages, drivers and retirement metadata: 1,218 files/86 directories, 412,750,738 logical bytes. Active final matrix, declared SDKs, current provenance and two minimal unresolved-case records preserved;91 existing source/WIP identities and main index unchanged. [Report](reports/2026-11-14-245-consumed-diagnostic-workset.md).

## CLN246 — 2026-11-14: consumed semantic case state

- Complete final authored semantics passed before cleanup; owner released and original process identities absent.
- Removed418 files/11,847 directories,831,059,469 logical bytes; all targets absent, no archive.94 source/WIP files and index unchanged;16 formal metadata and12,135 indexed evidence files unchanged.
- Current products/native fixtures/reference inputs retained for actual following consumers. [Report](reports/2026-11-14-246-consumed-semantic-state.md) · [compact scope](manifests/2026-11-14-246-consumed-semantic-state.json).

## CLN247 — 2026-11-14: consumed non-reusable case state

- Four Eglot/Ispell case containers had no valid closure-time reuse proof. Their original failed/skip observations and owner records remain unchanged; future execution is fresh.
- Removed139 files/81 directories/4 FIFOs,5,202,873 logical bytes. Two owned mode000 directories were made accessible only for no-holder verification and deletion. All roots absent;96 source/WIP files,12 original evidence files and index unchanged.
- [Report](reports/2026-11-14-247-consumed-nonreusable-case-state.md) · [compact scope](manifests/2026-11-14-247-consumed-nonreusable-case-state.json).


## CLN248 — consumed runtime-control attempts (2026-11-14)

Removed15 files/3 directories,76,478,435 logical bytes from obsolete failed controls and two logs. All selected paths absent;101 source/WIP files,7 formal results and index unchanged. Corrected controls retain actual consumer inputs only. [Report](reports/2026-11-14-248-consumed-runtime-control-attempts.md) · [scope](manifests/2026-11-14-248-consumed-runtime-control-attempts.json).


## CLN249 — explicit entire-build cleanup (2026-11-14)

Stopped/reaped the owned consumer, then removed the whole22GiB build tree and182 owned external test containers:396,554 files,32,198 directories,274 links;23,673,405,779 logical bytes. Build absent, repository5.6GiB;106 existing WIP identities and index unchanged before the documentation update. No archive or rebuild. Removed raw results/seed are unavailable for further acceptance or reuse. [Report](reports/2026-11-14-249-explicit-build-cleanup.md) · [scope](manifests/2026-11-14-249-explicit-build-cleanup.json).


## CLN250 — consumed retention fixtures (2026-11-14)

Removed three owned file/process test outputs and six consumed logs after P476 functional11/11 and protection2/2 acceptance. Build absent; no archive or relocation. [Report](reports/2026-11-14-250-consumed-retention-fixtures.md) · [scope](manifests/2026-11-14-250-consumed-retention-fixtures.json).


## CLN251 — consumed shell diagnostics (2026-11-14)

Removed seven P477 worksets and consumed current/prior closed raw logs after source/PTY/reference/protection consumers ended. Build absent; source/SDK/provenance/installation preserved. [Report](reports/2026-11-14-251-consumed-shell-diagnostics.md) · [scope](manifests/2026-11-14-251-consumed-shell-diagnostics.json).


## CLN252 — consumed build acquisition (2026-11-14)

Fresh7701-file export is complete; consumed corpus cache and duplicate pkg-config wrapper immediately retired. Active current source/builder and all WIP/index preserved. [Report](reports/2026-11-14-252-consumed-build-acquisition.md) · [scope](manifests/2026-11-14-252-consumed-build-acquisition.json).


## CLN253 — consumed matrix bootstrap cache (2026-11-14)

Canonical exact-cache retirement removed 439 files and223 directories (55543312 logical bytes), including the consumed private publication metadata. The active independent build driver, current frozen source/products and119 existing WIP contents/index remain unchanged. Two rejected preliminary scopes deleted no paths. [Report](reports/2026-11-14-253-consumed-matrix-bootstrap.md).


## CLN254 — consumed failed recovery metadata (2026-11-14)

Removed3 files/1 directory,70,412,631logical bytes after recording the SDK metadata failure; no new compiler product had been started. The failed functional result and original source/products remain. [Report](reports/2026-11-14-254-consumed-recovery-attempt.md).


## CLN255 — explicit build cleanup (2026-11-14)

Removed the entire ignored build tree:233,035 files/8,443 directories/252 symlinks,19,846,511,578 logical bytes. Build absent; repository5.6GiB. Existing126 WIP contents and HEAD/index preserved before documentation updates; no replacement build started. [Report](reports/2026-11-14-255-explicit-build-cleanup.md) · [scope](manifests/2026-11-14-255-explicit-build-cleanup.json).


## CLN256 — consumed recovery work (2026-11-14)

Removed13 files/4 directories,3646337 logical bytes: unused independent builder and consumed recovery/admission outputs. Build/cache absent; source/index unchanged. [Report](reports/2026-11-14-256-consumed-recovery-work.md).


## CLN257 — consumed process-owner tests (2026-11-14)

Removed4 consumed result files/4 directories,14615 logical bytes after final-source integration5/5 and protection2/2. Build/cache absent; maintained sources/index preserved. [Report](reports/2026-11-14-257-consumed-process-owner-tests.md).


## CLN258 — consumed current bootstrap inputs (2026-11-14)

Removed1976 files/476 directories,76539942 logical bytes after export and actual release builder completion. Active independent builder/source/index unchanged; no duplicate archive. [Report](reports/2026-11-14-258-consumed-current-bootstrap.md).


## CLN259 — consumed current matrix build driver

Fresh20/61 build naturally passed and its owner released. Removed2 files/3 directories,3,635,536 logical bytes; exact driver hash and clear scoped occupancy verified, source/build receipt/index unchanged. Current products remain for real runtime consumers; no archive or physical whole-volume claim. [Report](reports/2026-11-14-259-consumed-matrix-builder.md).


## CLN260 — consumed current Python helper work

Removed136 files/107 directories/2 links,245 nodes and4,074,354 logical bytes after compact build/reference/native/helper closure was recorded. Scoped occupancy clear and all selected paths absent; production/test source, frozen inventory, current gate receipts and index unchanged. Current products/native fixtures retained for actual consumers; no archive or physical reclamation claim. [Report](reports/2026-11-14-260-consumed-current-helper-work.md).


## CLN261 — consumed current semantic case state (2026-11-14)

Current `current-runtime-semantics-4` naturally passed and its owner released. Removed 418 files/11,847 directories, 830,520,493 logical bytes; scoped occupancy clear and all selected paths absent. 144 source/WIP files, Git index, 20 formal action metadata/results files and 12,135 indexed case evidence files reverified unchanged. Current products and reference/native fixtures remain for stable, performance and components consumers; no archive or whole-volume claim. [Report](reports/2026-11-14-261-consumed-semantic-state.md).


## CLN262 — superseded incomplete stable seed 4 (2026-11-15)

Superseded `current-runtime-stable-seed-4` (`542/555` files, runner mock-shell mismatch) retired after producer/consumer alignment. Removed 26,352 files/3,901 directories/12 links, 687,414,406 logical bytes across outer stage, inner source output, 200 retained case containers and 2 closed controller logs; scoped occupancy clear and all selected paths absent. 147 source/WIP files, Git index and all 5 Cohort-4 build/reference/prepare/semantics receipts reverified unchanged. [Report](reports/2026-11-15-262-superseded-stable-seed-4.md).


## CLN263 — consumed ERC graphical diagnostics (2026-11-15)

Stopped `current-runtime-cocoa-erc-all-controls-4` and consumed `diag-erc-graphical-check` retired after `unpopulated-graphical-snapshot-wrapper` and five Cocoa `--erc-graphical` scenario controls were wired. Removed 7,265 files/1,635 directories/156 links, 307,002,494 logical bytes across both diagnostic roots, 14 device/inode-verified retained case containers and 4 closed controller logs; scoped occupancy clear and all selected paths absent. 149 source/WIP files, Git index and all 8 Cohort-4 build/reference/prepare/semantics/library/tramp/cperl receipts reverified unchanged. [Report](reports/2026-11-15-263-consumed-erc-graphical-diagnostics.md) · [scope](manifests/2026-11-15-263-consumed-erc-graphical-diagnostics.json).


## CLN264 — consumed Cohort-4 diagnostics (2026-11-15)

Retired eight closed Cohort-4 diagnostic runs (`current-runtime-cocoa-controls-4`, `diag-cocoa-erc-4`, `diag-terminal-controls-4`, `diag-version-controls-4`, `diag-version-fast4-4`, `diag-version-fast4b-4`, `diag-cocoa-misc-4`, `diag-cocoa-image-curr-4`) after recording exact raw outcomes (preserving candidate `failed` SVG states, setuid `ps` `monitor_error/125`, and Cocoa persistent-state `timeout/124`). Removed 25,614 files/3,723 directories/213 links, 999,582,248 logical bytes across the 8 diagnostic roots, 100 retained case containers and 14 closed controller logs; scoped occupancy clear and all selected paths absent. 151 source/WIP files, Git index and remaining Cohort-4 receipts reverified unchanged. [Report](reports/2026-11-15-264-consumed-cohort4-diagnostics.md) · [scope](manifests/2026-11-15-264-consumed-cohort4-diagnostics.json).


## CLN265 — superseded Cohort-4 matrix and smoke workset (2026-11-15)

Retired the superseded pre-implementation Cohort-4 build/selection/prepare/semantics/control directories and Tramp `ps` smoke worksets across the entire `build` tree, 9 ended owned case containers and 10 closed controller logs after completing the consolidated 12-file implementation batch. Removed 370,986 files/28,006 directories/559 symlinks (198,442 immutable flags cleared), 22,805,642,941 logical bytes and 23,615,508,480 prior allocated bytes; `build` and all selected paths absent, zero open handles, no archive or whole-volume causal claim. 156 protected source/WIP files, HEAD and Git index verified unchanged before documentation updates; Cohort-5 rebuilds cleanly from maintained sources and pinned SDK inputs. [Report](reports/2026-11-15-265-superseded-cohort4-matrix-and-smoke.md) · [scope](manifests/2026-11-15-265-superseded-cohort4-matrix-and-smoke.json).


## CLN266 — consumed standalone build caches and smoke workset (2026-11-15)

Retired consumed standalone Cargo/unit/generation/manual build caches, transient Darwin saved-state directory, and verified `smoke-5` scripts/logs while retaining `build/terminal/port` and `dist/macos/Femacs.app`. Removed 18,716 files/1,065 directories/6 symlinks, 826,938,981 logical bytes and 872,280,064 prior allocated bytes; zero open handles and all selected paths absent, no archive or whole-volume causal claim. 160 protected source/WIP files, HEAD, Git index and all 6 retained standalone product binaries/dumps/clients verified unchanged. [Report](reports/2026-11-15-266-consumed-standalone-build-and-smoke.md) · [scope](manifests/2026-11-15-266-consumed-standalone-build-and-smoke.json).


## CLN267 — consumed Cohort-5 bootstrap and builder caches (2026-11-15)

After `current-runtime-build-5` naturally passed (`20/20` configs, `61` profiles, `41` physical products; `40` canonical compiler-copy retirements already reclaimed `195,460` files/`6,800` directories/`6,504,860,614` logical bytes) and released its artifact owner, removed the consumed Cargo bootstrap target tree, pinned corpus acquisition cache, and independent release build-driver cache. Removed 1,975 files/479 directories, 79,917,664 logical bytes and 85,430,272 prior allocated bytes; zero open handles and all selected paths absent, no archive or whole-volume causal claim. 162 protected source/WIP files, HEAD, Git index and all 4 Cohort-5 build receipts verified unchanged. [Report](reports/2026-11-15-267-consumed-cohort5-bootstrap-and-builder.md) · [scope](manifests/2026-11-15-267-consumed-cohort5-bootstrap-and-builder.json).


## CLN268 — consumed Cohort-5 semantic case state (2026-11-15)

After `current-runtime-semantics-5` naturally passed (`ert` 10,335/10,335, `negative` 608/608, `dump` 48/48, `relocation` 60/60) and released its artifact owner, removed only indexed case-parent `out` directories and the 48 dump-test profiles' generated `runtime-image.pdmp`, 32 `dump-native.eln` units and isolated environment directories. Removed 418 files/11,847 directories, 830,558,077 logical bytes and 831,426,560 prior allocated bytes; zero open handles and all selected paths absent, no archive or whole-volume causal claim. 164 protected source/WIP files, Git index, `current-runtime-semantics-5/results.json`, all 20 formal action metadata files and all 12,135 indexed case evidence files verified unchanged. [Report](reports/2026-11-15-268-consumed-cohort5-semantic-state.md) · [scope](manifests/2026-11-15-268-consumed-cohort5-semantic-state.json).


## CLN269 — superseded single-product GC candidate and rule checks (2026-11-16)

Retired the superseded single-product `build/runtime/p466-gc-1` candidate and two throwaway source-rule expansion checks after the complete same-source candidate matrix `current-runtime-build-6` naturally passed. Measured `du -sh` allocations at deletion: 977M, 41M, 41M; candidate receipt identities `b77c10ea…`/program `a3b69143…` were retained in the continuation record before deletion, and every active evidence directory (candidate cohort, reference binding, ERC/default/terminal/driver/classification/toolchain evidence) was kept. [scope](manifests/2026-11-16-269-superseded-single-product-gc-candidate.json).


## CLN277 — U1 unified Cargo workspace graph & consumed AU1 verification trees (2026-11-22)

Retired per-unit `rustc --emit=obj` (`build-tu` / `build-units` / `LINK_DRIVER` / `libgnu-port.a`) in favor of the unified Cargo workspace (`crates/femacs-{pure,sys,vm,host,tools}` + `femacs-build/src/cargo_build.rs`), and reclaimed 20 consumed AU1 export/build/verification scopes totaling 29,739 files, 1,921 directories, and 26 symlinks (`3,249,751,743` logical bytes). Retained `build/terminal/port` (`43 MB`), `dist/macos/Femacs.app` (`234 MB`), and active `U2–U5` incremental/toolchain caches (`build/cargo`, pinned Tree-sitter 0.27.1 SDK, and `u1-baseline` metrics) until `AU5`. [Report](reports/2026-11-22-277-u1-cargo-graph-and-au1-retirement.md).


## CLN278 — U2 pure leaf migration, Safe Rust companion tools, and consumed AU2 build trees (2026-11-22)

Retired 8 verified zero-consumer `lib-src`/`lib` sources (`19,048` lines; recovery commit `4ad0d5f3`) in `docs/retired-scaffolding.md` and reclaimed 13 consumed AU2 build/manual/staging scopes totaling 2,908 files, 743 directories, and 8 symlinks (`599,876,910` logical bytes). Retained verified `build/terminal/port` (`44 MB`), `dist/macos/Femacs.app` (`234 MB`), and active `U3–U5` incremental/toolchain caches (`build/cargo`, pinned Tree-sitter 0.27.1 SDK, and `u1-baseline` metrics) until `AU5`. [Report](reports/2026-11-22-278-u2-pure-leaves-and-retired-lib-src.md).


## CLN279 — U3 explicit non-local exits, native status protocol, and consumed AU3 runtime/build trees (2026-11-22)

Completed U3/AU3 (`P-482`) across interpreter, bytecode, native `.eln` (`normal` + `ENABLE_CHECKING`), and C dynamic modules, then reclaimed 15 consumed build, `u3-native` runtime, manual, staging, acceptance, and `P-190` dump-alias scopes totaling 18,666 files, 921 directories, and 18 symlinks (`1,948,903,162` logical bytes). Retained verified `build/terminal/port` (`44 MB`), `dist/macos/Femacs.app` (`235 MB`), and active `U4–U5` incremental/toolchain caches (`build/cargo`, pinned Tree-sitter 0.27.1 SDK, and `u1-baseline` metrics) until `AU5`. [Report](reports/2026-11-22-279-u3-nonlocal-exit-and-au3-retirement.md).


## CLN280 — U4 GC roots, VM state, safe boundary closure, and consumed AU4 build staging (2026-11-22)

Completed U4/AU4 (`P-483`) across explicit GC roots (`Rooted`, `ScopedRawSpan`, `PersistentRoot`, `NoGcToken`), `#![forbid(unsafe_code)]` high-level domains, `0` active `allow(static_mut_refs)`/`allow(unsafe_op_in_unsafe_fn)` files, `7,162/7,162` `SAFETY:` block contracts, and `tools/unsafe-boundary-manifest.json`, then reclaimed 14 consumed Cocoa/Terminal staging, manual, generation, acceptance, tool-cache, and `P-190` dump-alias scopes (~`648 MB` measured via pre-delete `du -sh`). Retained verified `build/terminal/port` (`44 MB`), `dist/macos/Femacs.app` (`235 MB`), `build/runtime/u4-native` (`999 MB`), and `build/cargo` (`1.6 GB`) for immediate `U5`/`AU5` consumption and retirement at `AU5`. [Report](reports/2026-11-22-280-u4-gc-roots-and-au4-retirement.md).

## CLN281 — U5 zero-unsafe module lock-in, pure `lib/` Safe Rust migration, and consumed AU5 staging (2026-11-22)

Completed U5/AU5 (`P-484`), expanding active `#![forbid(unsafe_code)]` files from `32` to `122` (`crates/femacs-pure/src/{mini_gmp,signal_names,memmem}.rs`, `stdbit.in.rs`, `gettext.rs`, `stddef.in.rs`, `verify.rs`, `stat-time.rs`, `rawmemchr.rs`, `29` `femacs-build` modules, and `30` pure headers) and narrowing isolated boundaries `293 -> 285` (`6,933/6,933` `SAFETY:` blocks). Retired superseded `U4` `build/runtime/u4-native` (`999 MB`) and `build/terminal` (`243,611,752` logical bytes), then swept `19` post-build staging, manual, tool-cache, test-scratch, and `P-190` dump-alias scopes (`3,291` files, `2` symlinks, `302` directories, `356,220,914` logical bytes). Retained verified `build/terminal/port` (`45 MB`, `POST_CLN281_SMOKE_OK`), `dist/macos/Femacs.app` (`235 MB`), `build/cargo` (`1.7 GB`), and pinned Tree-sitter 0.27.1 SDK (`604 KB`) for `U6–U8` (retire at `AU8`). [Report](reports/2026-11-22-281-u5-pure-lib-forbid-and-au5-retirement.md).

## CLN282 — U6 `VmGlobal` zero-`static mut` migration, safe `DEFVAR_*`/`DEFUN!` & kernel primitives, and consumed AU6 staging (2026-11-22)

Completed U6/AU6 (`P-485`), eliminating `100.0%` (`2,507 -> 0`) of active-product `static mut` items via `#[repr(transparent)] VmGlobal<T>`, upgrading `femacs-build gen-globals`, `SyncLispFwd` `DEFVAR_*`, safe fixed-arity/`UNEVALLED` `DEFUN!`, checked kernel primitives, and `#![forbid(unsafe_code)]` `safe_cmds.rs` (`122 -> 123` forbid files; `8,649/8,649` `SAFETY:` blocks). Retired superseded `U5` `build/terminal` (`46,188,640` logical bytes), then swept `16` consumed `u6-native`, terminal staging, manual, tool-cache, generation, acceptance, `P-190` dump-alias, and temporary session-cache scopes (`12,703` files, `12` symlinks, `640` directories, `1,332,722,980` logical bytes). Retained verified `build/terminal/port` (`45 MB`, `POST_CLN282_SMOKE_OK`), `dist/macos/Femacs.app` (`235 MB`), `build/cargo` (`1.8 GB`), and `<session-cache>/{tree-sitter-0.27.1,u1-baseline}` for `U7–U8` (retire at `AU8`). [Report](reports/2026-11-22-282-u6-vmglobal-and-au6-retirement.md).

## CLN283 — U7 `#![forbid(unsafe_code)]` high-level subsystems, `RootedVec` & narrowed stack scan, and consumed AU7 staging (2026-11-22)

Completed U7/AU7 (`P-486`), migrating 19 editor and core-primitive subsystems plus `buildobj.rs` into `#![forbid(unsafe_code)]` (`123 -> 143` active forbid files, `21` in `crates/femacs-vm/src/`), adding `RootedVec` and `NarrowedStackScanGuard` / `with_narrowed_stack_bottom` in `roots.rs`, upgrading `gen-globals` (`pub safe static`) and `DEFUN!(..., safe { ... })`, and driving active `unsafe` blocks `8,650 -> 6,242` (`-27.8%`, `-920` below `U4`) and `unsafe fn` `4,912 -> 4,333` (`-592` below `U4`, `100.0%` `SAFETY:` docs, `0` `static mut`). Retired superseded `U6` `build/terminal` (`45 MB`), then swept `13` consumed terminal staging, manual, tool-cache, generation, acceptance, and `P-190` dump-alias scopes (`2,484` files, `0` symlinks, `170` directories, `322,811,672` logical bytes). Retained verified `build/terminal/port` (`45 MB`, `POST_CLN283_SMOKE_OK`), `dist/macos/Femacs.app` (`235 MB`), `build/cargo` (`2.4 GB`), and `<session-cache>/{tree-sitter-0.27.1,u1-baseline}` for `U8`/`AU8` (retire at `AU8`). [Report](reports/2026-11-22-283-u7-safe-subsystems-and-au7-retirement.md).
