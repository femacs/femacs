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

## 3. Exact Moving GC & Shared Immutable Space

- `HandleArena` + `StackMapTable` provide exact root tracking across safepoints.
- `PolyGcState` runs semi-space Cheney scavenging in the nursery, promotes survivors to old space after `TENURE_AGE`, clears dead `WeakRef` targets, and enforces a 512-byte `CardTable` write barrier for old-to-young references.
- Incremental major mark-sweep slices default to a `400 µs` pause budget.
- `SharedImmutableSpace` (`Arc`) stores immutable bytecode prototypes, interned strings, and snapshots shared zero-copy across isolates.

## 4. Platform Layer & Crate Boundaries

- `crates/lisp-vm`: pure Rust with optional feature `poly_js` (zero C or external parser dependencies).
- `crates/lisp-std`: unchanged (`#![forbid(unsafe_code)]`).
- `crates/lisp`: `platform_bridge` (`#![forbid(unsafe_code)]`, process-wide default bridge fallback, loopback HTTP server/`http_fetch_local`, `flate2` gzip/gunzip), `module_loader` (ESM/CJS live bindings), `wintercg` Web API core, and `node_compat` (16 pure-Rust `node:*` modules; explicitly rejects `.node` binary addons with `ERR_DLOPEN_UNSUPPORTED`).
- `crates/elisp`: unified CLI branding (`brand.rs`) preserving `elisp` and `eliscript` aliases alongside `--engine` and `--lang` flags.
