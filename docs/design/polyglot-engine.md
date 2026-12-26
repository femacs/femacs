# Unified Multi-Language Runtime (`lisp-vm::poly`)

This document describes the architecture and ABI invariants of the pure-Rust multi-language engine hosted inside `crates/lisp-vm/src/poly/`.

## 1. Value & Tag ABI

- **Internal immediates (`ImmKind`)**: Reuses the `0b001` (`Lisp_Type_Unused0`) low 3-bit tag slot with discriminants `1..=7` in bits `3..6`:
  - `1`: `JsFalse`
  - `2`: `JsTrue`
  - `3`: `JsNull`
  - `4`: `JsUndefined`
  - `5`: `TheHole`
  - `6`: `DeletedEntry`
  - `7`: `SmallChar` (Unicode scalar in bits `8..32`)
- **Contiguous pseudovectors (`36..=51`, `PVEC_TAG_MAX = PVEC_WEAK_REF`)**:
  - `36`: `PVEC_POLY_OBJECT`
  - `37`: `PVEC_PERSISTENT_VEC`
  - `38`: `PVEC_PERSISTENT_HAMT`
  - `39`: `PVEC_PERSISTENT_LIST`
  - `40`: `PVEC_PERSISTENT_QUEUE`
  - `41`: `PVEC_TRANSIENT`
  - `42`: `PVEC_ARRAY_BUFFER`
  - `43`: `PVEC_TYPED_ARRAY`
  - `44`: `PVEC_PROMISE`
  - `45`: `PVEC_ASYNC_SCOPE`
  - `46`: `PVEC_MICROTASK_CONT`
  - `47`: `PVEC_MODULE_NS`
  - `48`: `PVEC_PROTO_TABLE`
  - `49`: `PVEC_REGEXP`
  - `50`: `PVEC_JS_ARRAY`
  - `51`: `PVEC_WEAK_REF`
- **`Lisp_Poly_Handle`**: Every polyglot pseudovector allocates 3 words with `lisplen = 1` traced by the host GC and `handle_id` indexing the per-isolate arena inside `IsolateContext.poly`.
- **`sxhash_obj` ordering**: Tags `36..=51` are intercepted before the legacy `PVEC_NORMAL_VECTOR < pvec_type < PVEC_CLOSURE` range test.

## 2. Three-Tier Execution Pipeline

1. **Tier 0 (`poly/interp.rs`)**: Register-machine bytecode interpreter over `BytecodeProto` with inline-cache feedback (`FeedbackVector`) and `WatchpointSet` invalidation tracking.
2. **Tier 1 (`poly/sparkplug/`)**: Linear template machine-code emitters for `x86_64` and `aarch64` reusing `crate::jit::mem::JitCodeSlab` with safepoint metadata.
3. **Tier 2 (`poly/maglev/`)**: CFG/SSA mid-tier graph builder, constant folding / redundant guard elimination / DCE passes, Cranelift `0.128.4` backend lowering, and exact frame reconstruction deoptimization back to Tier 0.

### Entry points and limits

The editor attempts unified dispatch for fixed-arity bytecode closures with small
integer arguments and constants. It checks the live code, constants and mutation
epoch on a cache hit. On compilation it propagates absolute bounds through every
move and arithmetic operation. If an intermediate could overflow a signed machine
integer, the host evaluates the original closure. Active host JIT frames and
already compiled host closures retain their existing dispatch path.

For one or two arguments, the translator also tries to express the result as
`a*x + b*y + c`. It combines coefficients with checked arithmetic only after
the original instruction sequence has passed every intermediate range check.
A product of two input-dependent terms keeps the ordinary tiered path.
With the host JIT enabled, bytecode up to 32 bytes first goes through the
host's short-function counter. A successful compilation takes precedence.
Returning early on every call would prevent the host from ever promoting it.
For a cached affine closure in `poly_full`, the automatic counter keeps
counting until the unified optimization threshold (64 calls) before it
requests native code. This avoids compiling a short-lived callback that
already has a direct evaluator. An explicit host threshold takes precedence.
Calls from an active native frame keep the host policy.
While the host is warming up or defers compilation, and for longer functions
without a host entry, `poly_full` can evaluate the cached coefficients
directly. It still reads the live constants and validates the
code, epoch, arity and argument ranges. Boxing takes place after the isolate
borrow ends. The `elc_affine_runs` counter in `poly-stats` is a subset of
`elc_poly_runs`. Compare these counters with `femacs-jit-status` to distinguish
host compilation from unified dispatch. For paired measurements select the
mode inside the batch script and verify the mode before timing.

Each isolate keeps up to 16 recently evaluated JS/TS scripts, keyed by language,
name and exact source. A cache entry holds immutable bytecode. Every evaluation
creates a fresh execution frame or invokes native code. The cache accepts at most
32 KiB of source, 1 KiB of name and 4096 operations per script. Scripts defining
nested functions compile separately because function properties use prototype
IDs. Eviction drops the entry's feedback and native lookup records. Executable
slab storage has a separate lifetime.

Only proven straight-line integer scripts can tier up through repeated source
evaluation. Other scripts execute in the interpreter so that return types,
side effects and step limits survive warm-up. TS parsing erases types without
checking them. The local conformance runner needs an external suite for actual
language coverage. Its default self-tests exercise the runner and selected cases.

Literal string subscripts use the same named property instructions as dot
access. Computed keys share ordinary getter and setter lookup after specialized
collection access. A cached own slot must match both the shape and the name.
The store shortcut also checks writability, excludes dictionary and frozen
objects, and retains the write barrier. An accessor or a non-writable override
on that property requires full lookup. Proxy traps run before slot lookup.

## 3. Exact Moving GC & Shared Immutable Space

- `HandleArena` + `StackMapTable` provide exact root tracking across safepoints.
- `PolyGcState` runs semi-space Cheney scavenging in the nursery, promotes survivors to old space after `TENURE_AGE`, clears dead `WeakRef` targets, and enforces a 512-byte `CardTable` write barrier for old-to-young references.
- Incremental major mark-sweep slices default to a `400 µs` pause budget.
- `SharedImmutableSpace` (`Arc`) stores immutable bytecode prototypes, interned strings, and snapshots shared zero-copy across isolates.

## 4. Platform Layer & Crate Boundaries

- `crates/lisp-vm`: pure Rust with default-enabled optional feature `poly_js` and the Rust `oxc_parser` dependency.
- `crates/lisp-std`: unchanged (`#![forbid(unsafe_code)]`).
- `crates/lisp`: `platform_bridge` (`#![forbid(unsafe_code)]`, process-wide default bridge fallback, loopback HTTP server/`http_fetch_local`, `flate2` gzip/gunzip), `module_loader` (ESM/CJS live bindings), `wintercg` Web API core, and `node_compat` (16 pure-Rust `node:*` modules; explicitly rejects `.node` binary addons with `ERR_DLOPEN_UNSUPPORTED`).
- `crates/elisp`: unified CLI branding (`brand.rs`) preserving `elisp` and `eliscript` aliases alongside `--engine` and `--lang` flags.
