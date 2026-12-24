<div align="center">
  <img src="../../../crates/fe-packaging/assets/fe-logo.png" width="160" alt="Fe — 铁质 F 与竖向 GNU 牛角">
  <h1>Fe</h1>
  <p><strong>用 Rust 重铸的编辑器与独立无 GIL Lisp 运行时。</strong></p>
  <p><a href="../../../README.md">English</a> · <strong>简体中文</strong></p>
  <p>
    <a href="https://crates.io/crates/femacs"><img src="https://img.shields.io/crates/v/femacs?logo=rust&amp;label=femacs" alt="crates.io femacs"></a>
    <a href="https://crates.io/crates/elisp"><img src="https://img.shields.io/crates/v/elisp?logo=rust&amp;label=elisp" alt="crates.io elisp"></a>
    <a href="https://crates.io/crates/lisp"><img src="https://img.shields.io/crates/v/lisp?logo=rust&amp;label=lisp" alt="crates.io lisp"></a>
    <a href="https://crates.io/crates/lisp-std"><img src="https://img.shields.io/crates/v/lisp-std?logo=rust&amp;label=lisp-std" alt="crates.io lisp-std"></a>
    <a href="https://crates.io/crates/lisp-vm"><img src="https://img.shields.io/crates/v/lisp-vm?logo=rust&amp;label=lisp-vm" alt="crates.io lisp-vm"></a>
    <a href="https://www.npmjs.com/package/femacs"><img src="https://img.shields.io/npm/v/femacs?logo=npm&amp;label=npm" alt="npm femacs"></a>
    <a href="https://github.com/femacs/homebrew-tap"><img src="https://img.shields.io/badge/homebrew-femacs%2Ftap-FBB040?logo=homebrew" alt="Homebrew tap femacs/tap"></a>
    <a href="https://femacs.com/"><img src="https://img.shields.io/badge/docs-femacs.com-blue" alt="项目文档"></a>
    <a href="../../../LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="许可证：GPL-3.0-or-later"></a>
  </p>
  <p>
    <a href="#安装">安装</a> ·
    <a href="#快速开始">快速开始</a> ·
    <a href="#项目组成">项目组成</a> ·
    <a href="#从源码构建-fe-编辑器">从源码构建</a> ·
    <a href="#文档">文档</a> ·
    <a href="#许可证">许可证</a>
  </p>
</div>

---

**Fe**（`femacs`）当前提供两块可以独立采用的能力：

- **独立通用 Lisp 运行时与命令行（`v0.0.4`）**：零 C 编译依赖、无 GIL 多核并行的 Elisp 兼容 CLI / REPL（[`elisp`](../../../crates/elisp/README.md)）以及可嵌入 Rust Crate（[`lisp`](../../../crates/lisp/README.md)、[`lisp-std`](../../../crates/lisp-std/README.md)、[`lisp-vm`](../../../crates/lisp-vm/README.md)）。
- **Fe 编辑器**：Rust 内核配合原生 Swift Cocoa macOS 应用（`Fe.app` / `Femacs.app`）与终端构建，通过 [`femacs` 与 `fe`](../../../crates/femacs/README.md) 命令行入口启动。

## 安装

### 先选你要装的东西

| 组件 | 命令 / Crate | 适用场景 | 需要 `Fe.app`？ |
| --- | --- | --- | --- |
| 独立 Lisp CLI 与 REPL | `elisp` | 运行脚本、交互式 TTY REPL、字节码编译、ERT 测试、`init`/`pkg` 项目 | 否 |
| macOS 编辑器启动器 | `femacs`、`fe` | 从终端启动已安装或本地构建的 `Fe.app` / `Femacs.app` | 是（macOS） |
| 可嵌入 Rust 库 | `lisp`（含 `lisp-std`、`lisp-vm`） | 在 Rust 应用中嵌入无 GIL Elisp 与纯 Rust `std/*` 标准库 | 否 |
| Fe 编辑器本体（GUI / 终端） | `Femacs.app` / `emacs -nw` | 使用编辑器本体（当前在 macOS 上从源码构建） | — |

按需安装、环境变量、缓存管理与排障详见[安装指南](../../install.md)。

### Homebrew（macOS 与 Linux）

预编译二进制通过官方 **[`femacs/homebrew-tap`](https://github.com/femacs/homebrew-tap)** 仓库分发，并拆分为两个独立 Formula，方便只装独立 Lisp 运行时或只装编辑器启动器：

```sh
# 直接按全名安装
brew install femacs/tap/elisp    # 仅安装独立 Lisp CLI 与 REPL (`elisp`)
brew install femacs/tap/femacs   # 仅安装 macOS 编辑器命令行启动器 (`femacs`, `fe`)

# 或者先添加 tap，再按需安装
brew tap femacs/tap
brew install elisp
brew install femacs
```

### Shell 安装脚本（macOS 与 Linux）

下载官方发布包并校验 `SHA256SUMS.txt` 后，默认安装到 `~/.local/bin`：

```sh
# 同时安装 `elisp`、`femacs`、`fe`
curl -fsSL https://femacs.com/install.sh | sh

# 或仅安装其中一个组件
curl -fsSL https://femacs.com/install.sh | sh -s -- --only elisp
curl -fsSL https://femacs.com/install.sh | sh -s -- --only femacs
```

支持通过环境变量覆盖默认值：`FEMACS_INSTALL_DIR`（安装目录，默认 `$HOME/.local/bin`）、`FEMACS_VERSION`（默认 `0.0.4`）、`FEMACS_DOWNLOAD_BASE_URL`（镜像地址）。

### npm（macOS 与 Linux）

零运行时 npm 依赖，安装时按当前平台下载并校验对应发布包 SHA-256，提供 `elisp`、`femacs` 与 `fe`（**不包含** `Fe.app`）：

```sh
npm install -g femacs

# 或免全局安装直接执行
npx --package femacs elisp --version
```

### Cargo / 从源码安装

```sh
# 独立 CLI 与 REPL
cargo install elisp

# macOS 编辑器启动器（`femacs`, `fe`）
cargo install femacs --locked

# 在 Rust 项目中嵌入 Lisp 运行时
cargo add lisp
```

精简 feature 组合（`default-features = false`、仅 VM、去除 `rustyline` 或 `std/*`）见 [crates/elisp/README.md](../../../crates/elisp/README.md)、[crates/lisp/README.md](../../../crates/lisp/README.md) 与[安装指南](../../install.md)。

### 平台支持和 `v0.0.4` 下载

| 目标平台 | 状态 | 验证范围与预编译包 |
| --- | --- | --- |
| macOS Intel（`x86_64-apple-darwin`） | 已验证（实机） | 真机运行态验证通过（`elisp`、`femacs`、`fe`、`/Applications/Fe.app`、`minos 11.0`、`posix_spawn_file_actions_addchdir_np`）。提供预编译包。 |
| macOS Apple Silicon（`aarch64-apple-darwin`） | 交叉编译 + Mach-O 审计 | 完成 `--release` 交叉编译及 `otool -L` / `nm` / SDK 符号审计（`minos 11.0`、零 macOS &gt;= 12.0 SDK 符号、Cranelift `aarch64` ISA；本机无物理 ARM Mac）。提供预编译包。 |
| Linux（`x86_64`、`aarch64` GNU） | GitHub Actions + Zig ELF 验证 | 远程 CI 运行态验证通过（`NoGil`、子进程、JIT、ARM64 I-cache 刷新）；Zig 发布包 `max_GLIBC=2.30 <= 2.31`。提供预编译包。 |
| Windows x64（MSVC） | **独立命令行验证通过** | [Windows 原生测试](https://github.com/femacs/femacs/actions/runs/51519561359)已从源码构建并运行 `elisp.exe`。`v0.0.4` 没有 Windows 预编译包。 |
| Windows x64（GNU） | 仅交叉检查 | `cargo check` 通过，尚未验证运行时。 |

Windows x64 的源码构建步骤见[安装指南](../../install.md#windows-x64-msvc)。编辑器图形界面和输入法仍待真机验收。

完整边界见[平台支持矩阵](../../support-matrix.md)。

## 快速开始

### 独立 `elisp` CLI 与 REPL

```sh
elisp eval '(+ 20 22)'
elisp repl
elisp --concurrency=no-gil eval '(progn (require (quote std/task)) (std-task-parallel-map (lambda (x) (* x x)) (quote (1 2 3 4)) 4))'
elisp init my-app && cd my-app && elisp run
```

### 在 Rust 中嵌入 `lisp`

```rust
use lisp::prelude::*;

let mut engine = Engine::init(EngineConfig::cold_stdlib())?;
let val = engine.eval(r#"(progn (require 'std/json) (std-json-stringify (list (cons "ok" t))))"#)?;
assert_eq!(val.as_str(), Some("[[\"ok\",true]]"));
```

### macOS Fe 编辑器命令行入口

需在 `/Applications`、`~/Applications` 中已安装 `Fe.app` / `Femacs.app`，或通过 `FEMACS_APP` 指定应用包路径：

```sh
femacs notes.org          # 将参数原样交给 Fe
femacs -nw notes.org      # 进入原生终端模式
fe notes.org              # 使用快捷终端预设（`-Q -nw`）
fe -1 a.txt b.txt         # 逐个打开文件（每次一个会话）
fe -R -nw notes.org       # 清除预设并按原生终端参数启动
```

参数细节、`FEMACS_TTY_INIT` 与 `FEMACS_TTY_LOCALE` 见 [crates/femacs/README.md](../../../crates/femacs/README.md)。

## 项目组成

### 已发布 Crate（`v0.0.4`）

| Crate | 类型 | 职责 |
| --- | --- | --- |
| [`elisp`](../../../crates/elisp/README.md) | `[[bin]]` | 独立 CLI、脚本 / shebang 运行器、TTY REPL（`elisp> `）、`init`/`pkg` 包管理、字节码编译、ERT 运行器与 JSON-RPC worker。 |
| [`lisp`](../../../crates/lisp/README.md) | `[lib]` | 面向 Rust 的高层可嵌入运行时（`default = ["vm", "std"]`，正交 feature `vm` / `std` / `pkg`，支持 `default-features = false` 零 VM 复用）。 |
| [`lisp-std`](../../../crates/lisp-std/README.md) | `[lib]` | 100% 纯 Rust（`#![forbid(unsafe_code)]`，零 `cc` / C `-sys`）标准库（22 个 `std/*` 模块：HTTP/TLS、`redb` KV 与 SQL、JSON/TOML/CSV/YAML、压缩归档、密码学、时间、FS/glob、正则、子进程、CLI、日志）。 |
| [`lisp-vm`](../../../crates/lisp-vm/README.md) | `[lib]` | 底层无头虚拟机、GC、字节码引擎、`HostExtFn` 宿主回调、`.pdmp` 热启动镜像与可选 `isolate_vm` 隔离。 |
| [`femacs`](../../../crates/femacs/README.md) | `[[bin]]` | macOS 命令行启动器（`femacs` 与 `fe`），用于启动 `Fe.app` / `Femacs.app`。 |

### 仓库目录布局

| 目录 | 说明 |
| --- | --- |
| `crates/` | 工作区 Rust Crate：上述 5 个发布 Crate，以及 `femacs-build`、`fe-packaging`、`femacs-host`、`femacs-tools`、`femacs-runtime-backends`、`femacs-render-abi`、`femacs-tty`、`femacs-x`、`http-host`。 |
| `platform/` | 原生平台壳（macOS Swift Cocoa、Linux、Windows、Android）。 |
| `editor/` | 1:1 保留的原始 Lisp、数据、输入法、手册、生成器与测试树（`lisp/`、`etc/`、`leim/`、`doc/`、`admin/`、`test/`）。 |
| `packaging/` | Homebrew（`packaging/homebrew/`）与 npm（`packaging/npm/femacs/`）发行配方。 |
| `build-support/` | 目标与构建配方描述。 |
| `tools/` | 构建、验收、边界与基准脚本（`.el`）。 |
| `docs/` | 项目文档（[总索引](../../README.md)）、安装指南、设计文档与 [femacs.com](https://femacs.com/) 网站源码。 |

`build/`、`target/`、`.femacs-cache/`、`dist/macos/` 为生成目录，不提交进 Git。

## 从源码构建 Fe 编辑器

macOS 前置依赖：Xcode 命令行工具、通过 rustup 安装的 Rust（`rust-toolchain.toml` 自动选定版本）、`elisp`（用于仓库任务门禁）与 GNU awk（`brew install gawk`）。`x.toml` 与 `crates/femacs-x` 锁定 `cargo-x = "=0.4.2"`（`cargo x --list`）。

在仓库根目录执行：

```sh
# 终端版编辑器
cargo x build-terminal
build/terminal/port/src/emacs -Q -nw

# 原生 Rust/Swift Cocoa 应用
cargo x build-macos
dist/macos/Femacs.app/Contents/MacOS/Femacs -Q
```

两条入口均从已提交的仓库输入自举资源，不依赖已安装编辑器、`emacs/` 检出、`configure` 或旧缓存；终端与 GUI 产物互相独立。

常用后续操作：

```sh
# 源码或数据变更后重新生成资源（`--family bytecode --all-bytecode` 同时编译可选 Lisp 库）
cargo x driver -- generate-resources --program build/terminal/port/src/emacs

# 从当前检出安装 `femacs` 与 `fe` 启动器
cargo install --locked --path crates/femacs

# 将已构建的 macOS 应用打包为 `Fe.app`、DMG 与 SHA-256 清单（ad-hoc 签名，未公证）
cargo run -p fe-packaging -- macos --app dist/macos/Femacs.app --out dist/releases/local
```

<details>
<summary>本地验收、性能基准与单元检查</summary>

先构建终端与 Cocoa 产物，并在资源控制器下运行以下命令；每次输出目录必须为新建目录：

```sh
# 本地运行时验收（不调用远端 CI）
elisp --batch -Q --script tools/local-acceptance.el -- --out build/acceptance/local-run

# 可选原生按键/文件与 IME 检查（缺少依赖会显式报错，不静默跳过）
elisp --batch -Q --script tools/local-acceptance.el -- --out build/acceptance/gui-run \
  --gui --ime --sender <event-helper> --sources <input-source-helper>

# 运行时基准（记录中位数 / MAD / IQR 与哈希，用于自身回归对比）
elisp --batch -Q --script tools/bench-vs-reference-vm.el -- --jit-only
elisp --batch -Q --script tools/bench-phase3-3axis.el

# 可选严格 ERT 审计（`--collect-only` 显式记录已知债务，不冒充通过）
elisp --batch -Q --script tools/check-ert.el -- --collect-only

# 检查指定编译单元列表
cargo x driver -- check-units [list]
```

`FEMACS_INPUT_TRACE` 可为单次进程开启有界私有输入追踪（上限 1 MiB），请仅保存在被忽略的本地目录中。详情见[独立构建与验收](../../repository-bootstrap.md)、[现代化改造范围](../../modernization.md)、[运行时报告](../../runtime-modernization.md)与[退役脚手架台账](../../retired-scaffolding.md)。

</details>

## 文档

| 我想做什么 | 去哪里 |
| --- | --- |
| 安装 `elisp`、`femacs`、`fe` 或 `lisp`（Homebrew、脚本、npm、Cargo） | [安装指南](../../install.md) · [`femacs/homebrew-tap`](https://github.com/femacs/homebrew-tap) |
| 浏览仓库全部文档 | [文档总索引](../../README.md) · [femacs.com](https://femacs.com/) |
| 了解独立 Lisp 四件套与无 GIL 架构 | [docs/design/lisp-core.md](../../design/lisp-core.md) · [femacs.com/pages/lisp.html](https://femacs.com/pages/lisp.html) |
| 查 `elisp` CLI、`lisp` API 与 `femacs`/`fe` 启动器用法 | [elisp](../../../crates/elisp/README.md) · [lisp](../../../crates/lisp/README.md) · [lisp-std](../../../crates/lisp-std/README.md) · [lisp-vm](../../../crates/lisp-vm/README.md) · [femacs](../../../crates/femacs/README.md) |
| 从源码构建、自举和打包 Fe 编辑器 | [docs/repository-bootstrap.md](../../repository-bootstrap.md) · [crates/fe-packaging/README.md](../../../crates/fe-packaging/README.md) |
| 查看测试策略、当前状态与平台边界 | [docs/testing-strategy.md](../../testing-strategy.md) · [docs/support-matrix.md](../../support-matrix.md) · [docs/current-state.md](../../current-state.md) |
| 执行多渠道发布（`femacs-build release`） | [docs/release-process.md](../../release-process.md) · [npm 包说明](../../../packaging/npm/femacs/README.md) |
| 查看多语言译文 | [docs/i18n/README.md](../../i18n/README.md) · [English README](../../../README.md) |

## 目标与现状

- 用 Rust 重写编辑器内核，逐步替掉 Emacs 里历史包袱最重的部分，同时保留 Lisp 扩展能力、包生态与既有配置习惯。
- 把文本编辑当成系统问题来做：增量解析、异步 I/O、原生渲染与真正的多核线程。
- 独立 Lisp 构建不依赖 C 工具链，编辑器产物不引入 HTTP、TLS 或数据库依赖。

当前，Rust 内核及原生 Swift Cocoa 前端已在 Apple Silicon macOS 上可运行（功能验收与性能目标分开记录，不声称性能已达标）。独立无 GIL Lisp 运行时与 CLI（`v0.0.4`）已同步发布至 crates.io、npm、GitHub Releases、`femacs.com/install.sh` 与 [`femacs/homebrew-tap`](https://github.com/femacs/homebrew-tap)。Windows 与 Linux 桌面打包仍在规划中。

## 名字的来历

`Fe` 是铁的元素符号，而 `Rust` 本义就是铁锈——铁锈由铁而生，两者互为表里。把一把用惯了的编辑器回炉用 Rust 再锻打一遍，正是这个项目想做的事。

## 许可证

femacs 采用 **GNU General Public License 第 3 版或更新版本**（`GPL-3.0-or-later`）。完整条款见 [LICENSE](../../../LICENSE)。
