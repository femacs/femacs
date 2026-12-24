# Support obligations and validation layers

G4 construction scope is defined in [tooling-modernization.md](tooling-modernization.md). The editor table records checks through `6065cf1b`. See [Windows CLI acceptance](#windows-cli-acceptance) for the newer standalone results.

| Surface | Retained obligation | Evidence boundary / present gap |
| --- | --- | --- |
| macOS arm64 terminal | Independent source generation, build/dump, classic editing keys, files, Info and abnormal TTY paths | Verified from clean `git archive` export and workspace rebuild (`6065cf1b`): `terminal-keys` (`26/26`), `terminal-files`, `terminal-user-init`, Info manuals, and `6`-case no-controlling-TTY (`test-goal-stability.py` `16/16`). Terminal binary remains checkout-local (not bundle-relocated). |
| macOS arm64 Cocoa | Rust/Swift native app, signed complete resources, relocatable package, classic input, multi-window IME and external Finder drag | Verified at `6065cf1b` ([Stage I closure](archive/maintenance/releases/2026-11-20-stage1-ga1-ga2-ga3-closure.md)): hidden-export relocated `--batch` + `NSWorkspace` GUI startup (`17` `@rpath` dylibs), strict ad-hoc `codesign` (`spctl --assess` `exit 3` recorded as unnotarized local-trial boundary), `gui-keys` (`26/26`), `gui-files`, `gui-background-gc` (`8/8`), `steady`/`switch`/`multi` IME (`s1-ime-multi`), and external Finder icon-view drag (`s1-finder-drag`). |
| Android arm64 | Owned Rust/Kotlin/config/source inputs, normal/checking native links, signed package and current owned emulator acceptance | Existing manifest min API21 and target37 remain. Host SDK and selected emulator API36 are distinct facts. Signed `5118ed08` (`D21`/`device22`) verified normal/checking links, export/import ratchets, signed APK (`g4-android-10`), and owned API36 ARM device launch, four-direction movement, Chinese clipboard, glyph render, rotation and survival (`72.294s`); Android config regeneration still uses optional reference `configure` when refreshed. |
| Android API21/22 compatibility | Keep the existing minimum; use only floor-or-newer branches | Source floor proof, three extracted-method JVM fixtures across21/22/23/24/26/30/36 and actual Kotlin/dex compile are separate from real API21 device certification. That device certification is not claimed. |
| Android Java/Kotlin | Current latest LTS JDK25 at this dated stage; complete owned Kotlin closure and stdlib in dex | `--release17` is target bytecode, not permission to install an old JDK. Missing current tools fail visibly. No ambient/JBR downgrade. |
| Android other ABIs; Linux; Windows; other retained targets | retained/deferred source and applicable raw inputs | Legacy X11/GTK/GDI/DOS/Haiku backends are formally retired into Git history (`docs/retired-scaffolding.md`); modern Linux (`Wayland+Vulkan`), Windows (`WinUI3+D3D12`), and Android retain source and applicable raw inputs without inferring unexecuted hardware verification. |
| Raw Lisp/data/manuals/resources | Preserve owned originals and generation inputs | Generated files are rebuilt from those inputs. Required Python/AWK generators, Swift/Kotlin platform code and compiler audit fixtures stay. |
| Performance/native/collector candidates | G5 measurements precede G6/G7 source-bound designs and real VM candidates | G4 does not introduce a VM, dispatch, JIT or collector algorithm change. Old negative experiments remain evidence. |

Android device modes create a fresh run-owned AVD, adb server and explicit serial. Inspection/dump requires an explicit receiver and is read-only. No user AVD replacement, global server reset, root, uninstall or shared diagnostic deletion is part of the new lifecycle. A structurally valid signed APK is not device acceptance; a diagnostic or old image is not readiness.

## Standalone Lisp runtime & CLI (`elisp`, `lisp`, `lisp-std`, `lisp-vm`)

The standalone general-purpose Lisp crates ([design spec](design/lisp-core.md)) are built without `cc`, CMake, or external C `-sys` libraries and have the following verification results. Windows MSVC results apply to the source revision linked below. Release archive availability is recorded in [the installation guide](install.md).

| Surface | Status | Evidence boundary |
| --- | --- | --- |
| macOS (`x86_64-apple-darwin`) | Verified (real host) | Real Intel macOS `26.7.3` host runtime: `--lib --tests --bins` suites (`elisp`, `femacs`, `lisp`, `lisp-std`, `lisp-vm`), subprocess spawning (`call-process` with custom `default-directory`, `make-process`, `std-proc-run`) under `FEMACS_JIT=1/0`, `/Applications/Fe.app` & `femacs`/`fe` end-to-end checks, `otool -L` OS dylibs only, `nm` (`_posix_spawn_file_actions_addchdir_np`, zero macOS 26-only `_posix_spawn_file_actions_addchdir`), `minos 11.0`, and `cargo package`. |
| macOS (`aarch64-apple-darwin`) | Cross-compile + Mach-O audited | Clean `--release` cross-compile + Mach-O (`arm64`, `minos 11.0`), `otool -L` (`/usr/lib/libiconv.2.dylib` & `/usr/lib/libSystem.B.dylib` only), `nm`/`dyld_info` (`_posix_spawn_file_actions_addchdir_np` present, zero macOS >= 12.0 SDK symbols, zero `$INODE64`/`$1050` leaks, Cranelift `aarch64` ISA present); no physical Apple Silicon host on build machine. |
| Linux (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`) | GitHub Actions + Zig ELF verified | Zig-linked `--release` ELF archives (`max_GLIBC=2.30 <= 2.31`, `malloc_trim(0)` teardown relief, ARM64 JIT I-cache flush after `mprotect(RX)`) and remote GitHub Actions `verify-linux.yml` [Run 49329075027](https://github.com/femacs/femacs/actions/runs/49329075027) (`ubuntu-latest` + `ubuntu-24.04-arm`) unit/integration/A01–A03/phase4 suites + release runtime (subprocesses under `FEMACS_JIT=1/0`, JIT loop, 4-worker `NoGil`). |
| Windows (`x86_64-pc-windows-msvc`) | **Standalone CLI passed** | [Windows Server 2025, 5aee8e28](https://github.com/femacs/femacs/actions/runs/51519561359) built and ran `elisp.exe` with MSVC. See the [Windows checklist](#windows-cli-acceptance). |
| Windows (`x86_64-pc-windows-gnu`) | Cross-check only | Earlier `cargo check` coverage. Native execution remains unverified. |

### Windows CLI acceptance

[Verify Windows](../.github/workflows/verify-windows.yml) runs on demand on the standard `windows-2025` runner. [The passing run](https://github.com/femacs/femacs/actions/runs/51519561359) covers the following checks.

- [x] Check that `femacs` and `fe` each report the macOS requirement with their own command prefix and exit with status 1.
- [x] Link the standalone MSVC debug binary, run `--version` and warm the cache.
- [x] Run [the smoke script](../tools/testing/windows-smoke.el) with `FEMACS_JIT=0` and `1`. Check the compiled loop result, drive prefixes, long filename lookup, Unicode directory enumeration and UTF-8 file contents.
- [x] Check the child working directory and output with `call-process` and `std-proc-run`.
- [x] Await four NoGil tasks and verify `(4 9 16 25)`.
- [x] Check that subprocess supervision times out, drains output and reaps children.

Still open:

- [ ] Run the Windows GNU build on a Windows host.
- [ ] Exercise the desktop editor and IME on physical Windows hardware.
- [ ] Build, package and install a Windows release archive.

The CLI uses pipes for child processes. POSIX PTYs, fork-based background daemons and `ITIMER_PROF` remain unsupported.
