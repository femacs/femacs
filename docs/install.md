# Installation Guide

This guide covers every official way to install **Fe** (`femacs`, `fe`), the standalone **`elisp`** CLI/REPL, and the embeddable **`lisp`** Rust runtime (`v0.0.4`).

## Choose What to Install

| Component | Installed artifact | Typical use case | Requires `Fe.app`? |
| --- | --- | --- | --- |
| `elisp` | Standalone binary (`elisp`) | Running `.el` scripts, interactive TTY REPL, bytecode compile, ERT tests, `init`/`pkg` projects | No |
| `femacs` | CLI launchers (`femacs`, `fe`) | Opening files in a macOS `Fe.app` / `Femacs.app` bundle | Yes (macOS) |
| `lisp` | Rust crate (`lisp`, `lisp-std`, `lisp-vm`) | Embedding No-GIL Elisp + pure-Rust `std/*` modules in a Rust app | No |
| Fe editor | `Femacs.app` / `Fe.app` or terminal `emacs` | Running the editor UI itself (built from source on macOS) | — |

## Homebrew (`femacs/homebrew-tap`)

Official Homebrew formulae live in **[`femacs/homebrew-tap`](https://github.com/femacs/homebrew-tap)** (macOS & Linux, `x86_64` and `aarch64`):

- `Formula/elisp.rb` installs only `elisp`.
- `Formula/femacs.rb` installs only `femacs` and `fe`.

The two formulae are split so standalone Lisp users do not install macOS editor launchers, and editor users can install launchers independently.

```sh
# Install directly by fully-qualified name
brew install femacs/tap/elisp
brew install femacs/tap/femacs

# Or add the tap once, then install either formula
brew tap femacs/tap
brew install elisp
brew install femacs
```

Upgrade or uninstall later:

```sh
brew update
brew upgrade elisp femacs
brew uninstall elisp femacs
```

## Shell Installer (`femacs.com/install.sh`)

The installer at [`docs/install.sh`](install.sh) (`https://femacs.com/install.sh`) downloads the release tarball matching your OS and architecture from GitHub Releases, verifies its digest against `SHA256SUMS.txt`, and atomically installs into `~/.local/bin` by default.

```sh
# Install `elisp`, `femacs`, and `fe`
curl -fsSL https://femacs.com/install.sh | sh

# Install only the standalone Lisp CLI
curl -fsSL https://femacs.com/install.sh | sh -s -- --only elisp

# Install only the macOS editor launchers
curl -fsSL https://femacs.com/install.sh | sh -s -- --only femacs
```

### Supported Flags & Environment Variables

| Option / Variable | Default | Purpose |
| --- | --- | --- |
| `--only elisp\|femacs\|all` | `all` | Choose which binaries to install (`elisp`, `femacs fe`, or all three). |
| `FEMACS_INSTALL_DIR` | `$HOME/.local/bin` | Destination directory for installed executables. |
| `FEMACS_VERSION` | `0.0.4` | Release version tag to download (`v${FEMACS_VERSION}`). |
| `FEMACS_DOWNLOAD_BASE_URL` | `https://github.com/femacs/femacs/releases/download/v${FEMACS_VERSION}` | Custom download mirror base URL (must serve the archive and `SHA256SUMS.txt`). |

## npm (`femacs`)

The zero-dependency [`femacs`](../packaging/npm/femacs/README.md) npm package exposes `elisp`, `femacs`, and `fe` by downloading and SHA-256-verifying the platform release archive into a local cache (`~/Library/Caches/femacs-npm` on macOS, `${XDG_CACHE_HOME:-~/.cache}/femacs-npm` on Linux). It does **not** bundle `Fe.app`.

```sh
npm install -g femacs

# Or run without global installation
npx --package femacs elisp --version
```

Environment variables:

- `FEMACS_NPM_CACHE_DIR` — override the binary cache directory.
- `FEMACS_DOWNLOAD_BASE_URL` — mirror base URL for release archives.
- `FEMACS_SKIP_DOWNLOAD=1` — defer archive download from `postinstall` to first invocation.

## Cargo / crates.io

The Windows checks below used a source checkout. The `v0.0.4` release has no Windows archive.

### Windows x64 (MSVC)

Use the x64 MSVC Rust toolchain with Visual Studio C++ Build Tools and the Windows SDK installed. Run these commands in PowerShell from the repository root:

```powershell
cargo build --locked --target x86_64-pc-windows-msvc -p elisp
& .\target\x86_64-pc-windows-msvc\debug\elisp.exe --version
```

[Windows CI](https://github.com/femacs/femacs/actions/runs/51519561359) verified this debug build at `5aee8e28`. The registry commands below install published crates and may select a different revision.

### Standalone `elisp` CLI

```sh
# Default (`repl-tty` + `std`)
cargo install elisp

# Without rustyline TTY editing
cargo install elisp --no-default-features --features std

# Without std/* HTTP/TLS/redb batteries
cargo install elisp --no-default-features --features repl-tty
```

### macOS Launchers (`femacs`, `fe`)

```sh
cargo install femacs --locked

# Only the long command name
cargo install femacs --locked --bin femacs

# From a local repository checkout
cargo install --locked --path crates/femacs
```

### Embeddable Rust Library (`lisp`)

```toml
# Full runtime: Engine + Value + No-GIL VM + 22 pure-Rust std/* modules (default = ["vm", "std"])
[dependencies]
lisp = "0.0.4"

# Lightweight VM sandbox without HTTP/TLS/redb
# lisp = { version = "0.0.4", default-features = false, features = ["vm"] }

# Project/package manager helpers
# lisp = { version = "0.0.4", features = ["pkg"] }

# Zero-VM process supervisor and JSON-RPC utilities
# lisp = { version = "0.0.4", default-features = false }
```

## Building & Locating `Fe.app` (macOS)

The `femacs` and `fe` launchers require a built or installed `Fe.app` or `Femacs.app` bundle. To build from a checkout (requires Xcode CLT, Rust via `rust-toolchain.toml`, `elisp`, and `brew install gawk`):

```sh
cargo x build-macos
dist/macos/Femacs.app/Contents/MacOS/Femacs -Q
```

Optionally package a branded `Fe.app`, disk image, and SHA-256 manifest (ad-hoc signed, not notarized):

```sh
cargo run -p fe-packaging -- macos --app dist/macos/Femacs.app --out dist/releases/local
```

Launchers search `/Applications` then `~/Applications` for `Fe.app` and `Femacs.app`. Point to a bundle elsewhere with `FEMACS_APP`:

```sh
export FEMACS_APP="$PWD/dist/macos/Femacs.app"
femacs notes.org
```

## Runtime Verification and `v0.0.4` Archives

| Platform | Prebuilt archive | Runtime verification |
| --- | --- | --- |
| macOS Intel (`x86_64-apple-darwin`) | Yes | Verified on real Intel macOS host (`minos 11.0`, `posix_spawn_file_actions_addchdir_np`). |
| macOS Apple Silicon (`aarch64-apple-darwin`) | Yes | Cross-compiled + Mach-O / `otool -L` / `nm` / SDK audited (no physical ARM Mac on build host). |
| Linux (`x86_64`, `aarch64` GNU) | Yes | Verified remotely via GitHub Actions (`NoGil`, subprocesses, JIT, ARM64 I-cache flush); Zig ELF `max_GLIBC=2.30 <= 2.31`. |
| Windows x64 (MSVC) | **No** | [Standalone CLI verified from source](https://github.com/femacs/femacs/actions/runs/51519561359) after `v0.0.4`. |
| Windows x64 (GNU) | **No** | Cross-check only. |

Details: [support-matrix.md](support-matrix.md).

## Troubleshooting

### `command not found: elisp` after `install.sh`

Ensure `FEMACS_INSTALL_DIR` (default `~/.local/bin`) is on your `PATH`:

```sh
export PATH="$HOME/.local/bin:$PATH"
```

### `femacs:` / `fe:` reports missing `Fe.app` / `Femacs.app`

Install or build the macOS Cocoa app (`cargo x build-macos`) and copy it to `/Applications/Fe.app`, or set `FEMACS_APP` to its full bundle path.

### macOS Gatekeeper warning on locally packaged `Fe.app`

Local packages produced by `cargo run -p fe-packaging` are ad-hoc signed rather than notarized. See [crates/fe-packaging/README.md](../crates/fe-packaging/README.md).

### Inspecting or resetting the `elisp` warm cache

`elisp` boots cleanly and writes an atomic content-fingerprinted `.pdmp` warm cache in the background:

```sh
elisp cache path
elisp cache warm
elisp cache clean
```

Set `LISP_CACHE_DIR` to override the cache location, `LISP_NO_AUTO_WARM=1` to disable background warming, or `LISP_VERBOSE=1` to print bootstrap diagnostics.
