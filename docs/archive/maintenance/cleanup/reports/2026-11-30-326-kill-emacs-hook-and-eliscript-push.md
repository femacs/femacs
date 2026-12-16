# CLN326 — `eliscript` Push, `install.sh` Live Smoke, `kill-emacs-hook` Implicit Exit Fix & Cleanup (2026-11-30)

## Summary

Completed cross-repository handoff and post-release polish following `v0.0.2`: pushed GPG-signed `eliscript` commit `3e0350bc` to `origin/master`, passed live-network `install.sh` smoke verification, diagnosed why `npm publish` paused (`https://www.npmjs.org/auth/cli/...` interactive browser 2FA prompt) and cleanly removed transient npm staging, fixed `kill-emacs-hook` on implicit normal exit in `crates/elisp/src/cli.rs` with 4 new integration tests in `crates/elisp/tests/cli_integration.rs`, verified `cargo test -p elisp` (`4` unit + `cli_integration`), retired `target/` (`1.7G`), and passed `fe-test --suite static --no-cache` (`7/7`).

## Key Actions & Verification Evidence

1. **`eliscript` `origin/master` Push**:
   - Verified GPG signature (`D161E2163701F2D87FB1EE8CF1BB4DC93F6AB1A9`) and pushed `3e0350bcd6df204e7ae8fe1c33067831a09a1e4f` (`chore(bootstrap,ci): adopt prebuilt FEmacs elisp v0.0.2 and split core/Org byte-compile`) to `github.com:liuchong/eliscript.git` `master`; working tree clean.
2. **Real-Network `install.sh` Smoke Verification**:
   - Executed isolated `/tmp` download (`https://femacs.com/install.sh --only elisp`, `run_id=5b085b9a547b44d686d16c8e5226137f`, `exit_code=0`): downloaded `femacs-v0.0.2-aarch64-apple-darwin.tar.gz`, verified SHA-256 checksum, confirmed `elisp --version` (`elisp 0.0.2`) and `elisp --no-auto-warm eval '(+ 20 22)'` (`42`), and cleaned temporary directory.
3. **npm `femacs@0.0.2` Status**:
   - Confirmed `npm whoami` (`liuchong`), `npm test` (`9/9` OK), and `prepack` (`femacs-0.0.2.tgz`, `85.9 kB`, 10 files); `npm publish --access public` requires interactive browser 2FA confirmation (`Press ENTER to open in the browser...` / `--otp`), so non-interactive publish stopped cleanly and transient `packaging/npm/femacs/{node_modules,dist,.tmp,package-lock.json}` were removed (awaiting user interactive publish in terminal).
4. **`kill-emacs-hook` Implicit Normal Exit Fix (`crates/elisp/src/cli.rs`)**:
   - Added `finish_normal_exit(&mut engine, 0)` invoking `(kill-emacs 0)` upon normal completion of `Command::Eval`, `Command::Run`, and `Command::Batch` (`Ok(0)`), while leaving `Command::Dump` and explicit `(kill-emacs ...)` (`Err(Error::Exit(_))`) untouched so `kill-emacs-hook` runs exactly once.
   - Added `test_kill_emacs_hook_implicit_and_explicit_exit` in `crates/elisp/tests/cli_integration.rs` covering `--batch -Q --script`, `--batch -Q --eval`, `elisp run`, and explicit `(kill-emacs 0)`.
   - `cargo test -p elisp` (`controlled-run --profile build`, `run_id=7581e48da5834a3c9eb29bb87c27c5fe`, `exit_code=0`): `0` warnings, `4/4` unit tests + full `cli_integration` passed.
5. **Cleanup & Final Static Gate**:
   - Removed `target/` (`1.7G`) and `build/*` (retaining `dist/lisp` `210M` and `dist/macos/Femacs.app` `235M`).
   - Passed `fe-test --suite static --no-cache` (`7/7`), `git diff --check`, and `git -C emacs status --short` clean.
