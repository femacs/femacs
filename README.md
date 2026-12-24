<div align="center">
  <img src="crates/fe-packaging/assets/fe-logo.png" width="160" alt="Fe — iron F and vertical GNU-inspired horns">
  <h1>Fe</h1>
  <p><strong>An editor and standalone No-GIL Lisp runtime recast in Rust.</strong></p>
  <p><strong>English</strong> · <a href="docs/i18n/zh-CN/README.md">简体中文</a></p>
  <p>
    <a href="https://crates.io/crates/femacs"><img src="https://img.shields.io/crates/v/femacs?logo=rust&amp;label=femacs" alt="Launcher version on crates.io"></a>
    <a href="https://crates.io/crates/elisp"><img src="https://img.shields.io/crates/v/elisp?logo=rust&amp;label=elisp" alt="elisp CLI on crates.io"></a>
    <a href="https://crates.io/crates/lisp"><img src="https://img.shields.io/crates/v/lisp?logo=rust&amp;label=lisp" alt="lisp crate on crates.io"></a>
    <a href="https://crates.io/crates/lisp-std"><img src="https://img.shields.io/crates/v/lisp-std?logo=rust&amp;label=lisp-std" alt="lisp-std crate on crates.io"></a>
    <a href="https://crates.io/crates/lisp-vm"><img src="https://img.shields.io/crates/v/lisp-vm?logo=rust&amp;label=lisp-vm" alt="lisp-vm crate on crates.io"></a>
    <a href="https://www.npmjs.com/package/femacs"><img src="https://img.shields.io/npm/v/femacs?logo=npm&amp;label=npm" alt="femacs on npm"></a>
    <a href="https://github.com/femacs/homebrew-tap"><img src="https://img.shields.io/badge/homebrew-femacs%2Ftap-FBB040?logo=homebrew" alt="Homebrew tap femacs/tap"></a>
    <a href="https://femacs.com/"><img src="https://img.shields.io/badge/docs-femacs.com-blue" alt="Project documentation"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="License: GPL-3.0-or-later"></a>
  </p>
  <p>
    <a href="#installation">Installation</a> ·
    <a href="#quick-start">Quick Start</a> ·
    <a href="#whats-inside">What's Inside</a> ·
    <a href="#build-from-source-fe-editor">Build from Source</a> ·
    <a href="#documentation">Documentation</a> ·
    <a href="#license">License</a>
  </p>
</div>

---

**Fe** (`femacs`) ships two things you can adopt independently today:

- **Standalone Lisp runtime &amp; CLI (`v0.0.4`)**: a zero-C-dependency, No-GIL multi-core Elisp-compatible CLI/REPL ([`elisp`](crates/elisp/README.md)) and embeddable Rust crates ([`lisp`](crates/lisp/README.md), [`lisp-std`](crates/lisp-std/README.md), [`lisp-vm`](crates/lisp-vm/README.md)).
- **Fe editor**: a Rust core paired with a native Swift Cocoa macOS app (`Fe.app` / `Femacs.app`) and a terminal build, launched from the command line via [`femacs` and `fe`](crates/femacs/README.md).

## Installation

### Choose What to Install

| Component | Commands / Crate | Who it's for | Needs `Fe.app`? |
| --- | --- | --- | --- |
| Standalone Lisp CLI &amp; REPL | `elisp` | Scripting, TTY REPL, bytecode compilation, ERT tests, `init`/`pkg` projects | No |
| macOS editor launchers | `femacs`, `fe` | Opening files in an installed or locally built `Fe.app` / `Femacs.app` | Yes (macOS) |
| Embeddable Rust library | `lisp` (with `lisp-std`, `lisp-vm`) | Embedding No-GIL Elisp + pure-Rust `std/*` inside a Rust app | No |
| Fe editor (GUI / terminal) | `Femacs.app` / `emacs -nw` | Using the editor itself (currently built from source on macOS) | — |

See the full [Installation Guide](docs/install.md) for selective installs, environment variables, cache management, and troubleshooting.

### Homebrew (macOS &amp; Linux)

Prebuilt binaries are distributed through the official **[`femacs/homebrew-tap`](https://github.com/femacs/homebrew-tap)** repository as two separate formulae so standalone Lisp users do not need to install editor launchers, and vice versa:

```sh
# Install directly
brew install femacs/tap/elisp    # Standalone Lisp CLI & REPL (`elisp`)
brew install femacs/tap/femacs   # macOS Fe editor launchers (`femacs`, `fe`)

# Or tap once, then install either formula
brew tap femacs/tap
brew install elisp
brew install femacs
```

### Shell Installer (macOS &amp; Linux)

Installs SHA-256-verified release archives (checked against `SHA256SUMS.txt`) into `~/.local/bin` by default:

```sh
# Install `elisp`, `femacs`, and `fe`
curl -fsSL https://femacs.com/install.sh | sh

# Or install only one component
curl -fsSL https://femacs.com/install.sh | sh -s -- --only elisp
curl -fsSL https://femacs.com/install.sh | sh -s -- --only femacs
```

Override defaults with `FEMACS_INSTALL_DIR` (target directory, default `$HOME/.local/bin`), `FEMACS_VERSION` (default `0.0.4`), or `FEMACS_DOWNLOAD_BASE_URL` (custom mirror).

### npm (macOS &amp; Linux)

Installs `elisp`, `femacs`, and `fe` with zero runtime npm dependencies by downloading and SHA-256-verifying the release archive for your platform (does **not** bundle `Fe.app`):

```sh
npm install -g femacs

# Or run once without installing globally
npx --package femacs elisp --version
```

### Cargo / From Source

```sh
# Standalone CLI & REPL
cargo install elisp

# macOS editor launchers (`femacs`, `fe`)
cargo install femacs --locked

# Embeddable Rust library (in a Rust project)
cargo add lisp
```

For feature flags (`default-features = false`, minimal VM, excluding `rustyline` or `std/*`), see [crates/elisp/README.md](crates/elisp/README.md), [crates/lisp/README.md](crates/lisp/README.md), and [docs/install.md](docs/install.md).

### Platform Support and `v0.0.4` Downloads

| Target | Status | Scope &amp; Prebuilt Availability |
| --- | --- | --- |
| macOS Intel (`x86_64-apple-darwin`) | Verified (real host) | Real host runtime verified (`elisp`, `femacs`, `fe`, `/Applications/Fe.app`, `minos 11.0`, `posix_spawn_file_actions_addchdir_np`). Prebuilt archives available. |
| macOS Apple Silicon (`aarch64-apple-darwin`) | Cross-compile + Mach-O audited | Clean `--release` cross-compile, `otool -L` / `nm` / SDK symbol audit (`minos 11.0`, zero macOS &gt;= 12.0 SDK symbols, Cranelift `aarch64` ISA); no physical ARM Mac on build host. Prebuilt archives available. |
| Linux (`x86_64`, `aarch64` GNU) | GitHub Actions + Zig ELF verified | Remote CI runtime verified (`NoGil`, subprocesses, JIT, ARM64 I-cache flush); Zig release ELFs (`max_GLIBC=2.30 <= 2.31`). Prebuilt archives available. |
| Windows x64 (MSVC) | **Standalone CLI passed** | [Windows CI](https://github.com/femacs/femacs/actions/runs/51519561359) built and ran `elisp.exe` from source. No prebuilt Windows archive in `v0.0.4`. |
| Windows x64 (GNU) | Cross-check only | `cargo check` passed. Runtime verification is pending. |

To reproduce the Windows result, [build the standalone CLI from source](docs/install.md#windows-x64-msvc). Desktop GUI and IME validation is pending.

Full boundaries: [docs/support-matrix.md](docs/support-matrix.md).

## Quick Start

### Standalone `elisp` CLI &amp; REPL

```sh
elisp eval '(+ 20 22)'
elisp repl
elisp --concurrency=no-gil eval '(progn (require (quote std/task)) (std-task-parallel-map (lambda (x) (* x x)) (quote (1 2 3 4)) 4))'
elisp init my-app && cd my-app && elisp run
```

### Embed `lisp` in Rust

```rust
use lisp::prelude::*;

let mut engine = Engine::init(EngineConfig::cold_stdlib())?;
let val = engine.eval(r#"(progn (require 'std/json) (std-json-stringify (list (cons "ok" t))))"#)?;
assert_eq!(val.as_str(), Some("[[\"ok\",true]]"));
```

### macOS Fe Editor Launchers

Requires a built or installed `Fe.app` / `Femacs.app` in `/Applications`, `~/Applications`, or pointed to by `FEMACS_APP`:

```sh
femacs notes.org          # Forward all arguments directly to Fe
femacs -nw notes.org      # Native terminal startup
fe notes.org              # Clean terminal preset (`-Q -nw`)
fe -1 a.txt b.txt         # Open files one session at a time
fe -R -nw notes.org       # Discard preset and use native terminal startup
```

See [crates/femacs/README.md](crates/femacs/README.md) for launcher flags, `FEMACS_TTY_INIT`, and `FEMACS_TTY_LOCALE`.

## What's Inside

### Published Crates (`v0.0.4`)

| Crate | Kind | Role |
| --- | --- | --- |
| [`elisp`](crates/elisp/README.md) | `[[bin]]` | Standalone CLI, script/shebang runner, TTY REPL (`elisp> `), `init`/`pkg` manager, bytecode compiler, ERT runner, and JSON-RPC worker. |
| [`lisp`](crates/lisp/README.md) | `[lib]` | High-level embeddable runtime (`default = ["vm", "std"]`, orthogonal `vm` / `std` / `pkg`, `default-features = false` zero-VM utilities). |
| [`lisp-std`](crates/lisp-std/README.md) | `[lib]` | 100% pure-Rust (`#![forbid(unsafe_code)]`, zero `cc`/C `-sys`) standard library (`22` `std/*` modules: HTTP/TLS, `redb` KV &amp; SQL, JSON/TOML/CSV/YAML, archives, crypto, time, FS/glob, regex, proc, CLI, log). |
| [`lisp-vm`](crates/lisp-vm/README.md) | `[lib]` | Low-level headless VM, GC, bytecode engine, `HostExtFn` callbacks, `.pdmp` dump/restore, and opt-in `isolate_vm` isolation. |
| [`femacs`](crates/femacs/README.md) | `[[bin]]` | macOS command-line launchers (`femacs` and `fe`) for `Fe.app` / `Femacs.app`. |

### Repository Layout

| Directory | Contents |
| --- | --- |
| `crates/` | Workspace Rust crates: the five published crates above plus `femacs-build`, `fe-packaging`, `femacs-host`, `femacs-tools`, `femacs-runtime-backends`, `femacs-render-abi`, `femacs-tty`, `femacs-x`, and `http-host`. |
| `platform/` | Native platform shells (macOS Swift Cocoa, Linux, Windows, Android). |
| `editor/` | 1:1 raw Lisp, data, input-method, manual, generator, and test trees (`lisp/`, `etc/`, `leim/`, `doc/`, `admin/`, `test/`). |
| `packaging/` | Distribution recipes for Homebrew (`packaging/homebrew/`) and npm (`packaging/npm/femacs/`). |
| `build-support/` | Maintained target and build-recipe descriptions. |
| `tools/` | Build, verification, boundary, and benchmark scripts (`.el`). |
| `docs/` | Project documentation ([index](docs/README.md)), installation guide, design specs, and [femacs.com](https://femacs.com/) website source. |

Generated directories (`build/`, `target/`, `.femacs-cache/`, `dist/macos/`) are ignored by Git.

## Build from Source (Fe Editor)

Prerequisites on macOS: Xcode command-line tools, Rust via rustup (`rust-toolchain.toml` selects the compiler), `elisp` (for repo task gates), and GNU awk (`brew install gawk`). `x.toml` and `crates/femacs-x` pin `cargo-x = "=0.4.2"` (`cargo x --list`).

From the repository root:

```sh
# Terminal editor
cargo x build-terminal
build/terminal/port/src/emacs -Q -nw

# Native Rust/Swift Cocoa app
cargo x build-macos
dist/macos/Femacs.app/Contents/MacOS/Femacs -Q
```

Both commands bootstrap resources directly from committed repository inputs — no installed editor, `emacs/` checkout, `configure`, or prior build cache is required. Terminal and GUI outputs stay separate.

Common follow-up tasks:

```sh
# Regenerate resources after a source/data change (`--family bytecode --all-bytecode` compiles optional Lisp libraries)
cargo x driver -- generate-resources --program build/terminal/port/src/emacs

# Install `femacs` and `fe` launchers from this checkout
cargo install --locked --path crates/femacs

# Package a built macOS app into a branded `Fe.app`, DMG, and SHA-256 manifest (ad-hoc signed, not notarized)
cargo run -p fe-packaging -- macos --app dist/macos/Femacs.app --out dist/releases/local
```

<details>
<summary>Local acceptance, benchmarks, and unit checks</summary>

Build terminal and Cocoa products first, and run compiler/runtime workloads under your resource controller. Every output directory must be new:

```sh
# Local runtime acceptance (no remote CI calls)
elisp --batch -Q --script tools/local-acceptance.el -- --out build/acceptance/local-run

# Optional native key/file and IME checks (missing helpers fail rather than skip)
elisp --batch -Q --script tools/local-acceptance.el -- --out build/acceptance/gui-run \
  --gui --ime --sender <event-helper> --sources <input-source-helper>

# Runtime measurements (records median/MAD/IQR and hashes; regression check, not a cross-implementation claim)
elisp --batch -Q --script tools/bench-vs-reference-vm.el -- --jit-only
elisp --batch -Q --script tools/bench-phase3-3axis.el

# Optional strict ERT audit (`--collect-only` records known debt without claiming a pass)
elisp --batch -Q --script tools/check-ert.el -- --collect-only

# Check explicit translation-unit lists
cargo x driver -- check-units [list]
```

`FEMACS_INPUT_TRACE` opts one process into a bounded private input trace (up to 1 MiB); keep traces in ignored local evidence. See [bootstrap design](docs/repository-bootstrap.md), [modernization scope](docs/modernization.md), [runtime report](docs/runtime-modernization.md), and [retired scaffolding](docs/retired-scaffolding.md).

</details>

## Documentation

| What you want to do | Where to go |
| --- | --- |
| Install `elisp`, `femacs`, `fe`, or `lisp` (Homebrew, shell, npm, Cargo) | [Installation Guide](docs/install.md) · [`femacs/homebrew-tap`](https://github.com/femacs/homebrew-tap) |
| Browse all repository documentation | [Documentation Index](docs/README.md) · [femacs.com](https://femacs.com/) |
| Understand the 4-crate standalone Lisp &amp; No-GIL design | [docs/design/lisp-core.md](docs/design/lisp-core.md) · [femacs.com/pages/lisp.html](https://femacs.com/pages/lisp.html) |
| Use the `elisp` CLI, `lisp` Rust API, or `femacs`/`fe` launchers | [elisp](crates/elisp/README.md) · [lisp](crates/lisp/README.md) · [lisp-std](crates/lisp-std/README.md) · [lisp-vm](crates/lisp-vm/README.md) · [femacs](crates/femacs/README.md) |
| Build and bootstrap the Fe editor from source | [docs/repository-bootstrap.md](docs/repository-bootstrap.md) · [crates/fe-packaging/README.md](crates/fe-packaging/README.md) |
| Check testing strategy, current status, and platform limits | [docs/testing-strategy.md](docs/testing-strategy.md) · [docs/support-matrix.md](docs/support-matrix.md) · [docs/current-state.md](docs/current-state.md) |
| Run multi-channel releases (`femacs-build release`) | [docs/release-process.md](docs/release-process.md) · [npm package README](packaging/npm/femacs/README.md) |
| Read translated documentation | [docs/i18n/README.md](docs/i18n/README.md) · [简体中文 README](docs/i18n/zh-CN/README.md) |

## Goals &amp; Status

- Rewrite the editor core in Rust while preserving Lisp extensibility, the package ecosystem, and familiar Emacs habits.
- Treat text editing as a systems problem: incremental parsing, asynchronous I/O, native rendering, and real multi-core threads.
- Keep standalone Lisp builds free of C compiler toolchains and keep editor binaries isolated from HTTP, TLS, and DB dependencies.

Today, the translated Rust core and native Swift Cocoa frontend run on Apple Silicon macOS (functional acceptance is tracked separately from performance targets; no speedup is claimed). The standalone No-GIL Lisp runtime and CLI (`v0.0.4`) are published across crates.io, npm, GitHub Releases, `femacs.com/install.sh`, and [`femacs/homebrew-tap`](https://github.com/femacs/homebrew-tap). Windows and Linux desktop packaging remain planned.

## The Name

`Fe` is the chemical symbol for iron, and `Rust` is what iron becomes — two faces of the same metal. Forging a trusted editor again in Rust is what this project is about.

## License

femacs is distributed under the **GNU General Public License, version 3 or later** (`GPL-3.0-or-later`). The full text is in [LICENSE](LICENSE).
