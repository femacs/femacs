# `lisp-vm` — No-GIL Execution Engine, Modern Generational GC & Tiered Cranelift JIT Architecture

## 1. System Positioning & Unified Kernel Invariant

Both the editor runtime (`femacs`) and the standalone general-purpose language runtime (`crates/lisp` and `crates/elisp`, built with `lisp-vm/isolate_vm`) execute on the same unified Rust VM kernel in `crates/lisp-vm`:

```text
  Editor Host (femacs)                     Standalone No-GIL Language Runtime (lisp / elisp)
  ┌──────────────────────────────────┐     ┌───────────────────────────────────────────────┐
  │ Single VM Instance (Main Thread) │     │ N Concurrent Isolated Engines across OS Cores │
  │ Thread-Owned Fast State          │     │ Each IsolateContext Owns Heap + GC + JIT     │
  └────────────────┬─────────────────┘     └───────────────────────┬───────────────────────┘
                   │                                               │
                   ▼                                               ▼
  ┌────────────────────────────────────────────────────────────────────────────────────────┐
  │                       Unified `crates/lisp-vm` Execution Kernel                        │
  │                                                                                        │
  │  1. No-GIL Isolate Ownership   : Per-isolate `IsolateGcState` + `IsolateJitState`      │
  │  2. Modern Generational GC     : Slot-tracked Nursery + FxPtrSet Tri-Color Incremental │
  │  3. Fast Evaluator & Bindings  : Inline lexenv/list + untrapped Fwd fast specbind      │
  │  4. Tiered Cranelift JIT & OSR : O(1) Dispatch + Mono IC + Zero-Frame Leaf + Loop OSR  │
  └────────────────────────────────────────────────────────────────────────────────────────┘
```

### Non-Negotiable Invariants

1. **100% Observable Lisp Semantics**: Lexical scoping (`lexical-binding`), dynamic `specpdl` unwinding, `debug-on-next-call` / `backtrace` frames, advice / `fset` redefinition invalidation, `max-lisp-eval-depth`, overflow-to-bignum promotion, `garbage-collect` / `gc-cons-threshold` / `gc-cons-percentage`, and `.pdmp` dump/restore behavior remain identical to the language specification.
2. **Strict Crate Isolation**: `crates/lisp-vm`, `crates/lisp-std`, `crates/lisp`, and `crates/elisp` remain free of C compilers, `cc`, `bindgen`, C `-sys` crates, or GUI/editor coupling.
3. **Preserve & Amplify Existing Advantages**:
   - Inline evaluator helpers (`assq_lexenv`, `memq_lexenv`, `fast_list_length`).
   - Fused bytecode integer-loop superinstructions (`Bstack_ref* + Blss + Bgotoifnil + Badd1 + Bgoto`).
   - Pure-Rust `RopeText` B-tree `SumTree` + NEON/AVX2 SIMD text engine.
   - Pure-Rust runtime backends and native GPU UI layers.
4. **Zero Global Hot-Path Mutexes & Zero SipHash on VM Fast Paths**: Neither mutator execution, nursery allocation, incremental marking, nor JIT cache/IC lookup may acquire process-global locks or invoke cryptographic `RandomState`/SipHash.

---

## 2. Pillar 1 — True No-GIL Per-Isolate Ownership (`GC + JIT`)

Previously, `isolate_vm` isolated `VmGlobal<T>`, roots, and nonlocal state inside `IsolateContext`, while `gc_engine.rs` and `jit/` still kept process-global `OnceLock<Mutex<...>>`, global atomic phase flags, and a single OS `thread_local!` bytecode call IC. When multiple `NoGil` `Engine` instances run concurrently on separate OS threads, or when multiple isolates share one thread, those process-global structures serialize execution, leak nursery/executable memory across `Drop`, or alias call caches.

### 2.1 Structural Ownership Model

| State Component | Under `feature = "isolate_vm"` (`NoGil` & `Gil`) | Under Non-`isolate_vm` Editor Builds |
| --- | --- | --- |
| `IsolateGcState` | Embedded directly in `IsolateContext.gc`; accessed lock-free via short-scoped `current_isolate_gc_ptr()` | Thread-safe VM-lock-owned `UnsafeCell<IsolateGcState>` |
| `IsolateJitState` | Embedded directly in `IsolateContext.jit`; holds `JitDispatchTable`, `JitCodeSlab`, the interpreter's closure metadata cache, `function_def_epoch`, OSR map, and JIT stats | VM-lock-owned `UnsafeCell<IsolateJitState>` |
| `JitCodeSlab` | Bump-allocated W^X (`MAP_JIT` per-thread write window on macOS; monotonic page-sealed `RW -> RX` pages on Unix/Windows, never flipping active RX pages back to RW) owned per isolate and freed deterministically on teardown/`Drop` | Process-scoped `JitCodeSlab` owned by single VM instance |
| Helper Telemetry & Atomics | Stored inside `IsolateGcState` / `IsolateJitState` with plain non-atomic counters; borrows never span Lisp/JIT/GC re-entry or isolate switches | Plain counters under VM lock |

### 2.2 Lifecycle & Cleanup Guarantees

- `teardown_isolate_heap()` and `IsolateContext::drop` converge on one idempotent cleanup path invoking `teardown_isolate_jit()` and `teardown_isolate_gc()` **before** `pdumper_release_isolate_mapping()` unmaps `.pdmp` memory:
  - Releases all nursery `cons_block` allocations (`1 MiB` arena) via C `free` (matching `posix_memalign`) and nulls nursery metadata.
  - Unmaps all executable `JitCodeSlab` regions (`munmap` / `VirtualFree`).
- Repeated `Engine::new()` -> eval -> `drop` cycles reclaim 100% of nursery and executable slab memory with zero mapping leaks.

---

## 3. Pillar 2 — Modern Generational Nursery + Tri-Color Incremental GC

### 3.1 Root Cause Resolved

Under default `lexical-binding = t`, every call to an interpreted lexical closure allocates two temporary cons cells in `funcall_lambda` for `(next . arg) :: lexenv` and binds `internal-interpreter-environment`. With value-based write barriers and fixed 800 KB major GC triggers:
1. Each temporary lexical binding was unconditionally pushed into `remembered_nursery`, falsely promoting ~95% dead ephemeral conses on every minor GC.
2. Minor GC reclaimed zero credit back to `consing_until_gc`, so every minor collection was immediately followed by a full incremental major GC cycle.
3. Incremental major GC spent significant CPU in `std::collections::HashSet<usize>` (`SipHash-1-3`) and per-32-step `Instant::elapsed()` clock syscalls, while leaving `Vgc_elapsed` un-updated.

### 3.2 Slot-Aware Remembered Sets & Fast Nursery Allocation

1. **Barrier Split by Storage Kind**:
   - `write_barrier_slot(container: Lisp_Object, val: Lisp_Object)`: records *old-generation heap containers* (`cons_block`, `Lisp_Vector` / `PVEC_CLOSURE` / `PVEC_RECORD` / `PVEC_HASH_TABLE`, non-pdumper `Lisp_Symbol`, including `Bunbind` writes to non-pdumper `SYMBOL_PLAINVAL`) holding a pointer into `NurseryArena`, plus active-marking `gray_stack` push when `major_phase` is `Marking` or `Remark`.
   - `write_barrier_root_only(val: Lisp_Object)`: used exclusively for verified registered `staticpro` global root slots (`Lisp_Fwd_Obj` registered in VM static roots, such as `Vinternal_interpreter_environment`, never inferred merely by exclusion from `buffer_defaults`) whose contents are scanned directly as GC roots during minor/remark root scans. When `major_phase == Idle`, this barrier is a single-branch no-op and **never** promotes ephemeral nursery conses into `remembered_nursery`.
2. **1 MiB Post-Loadup Nursery + Lock-Free Exhaustion Bypass**:
   - Expand per-isolate `NurseryArena` from `16` blocks (`512 KiB`) to `32` aligned `32 KiB` `cons_block`s (`1 MiB`, `64,960` cons slots), keeping `is_nursery_ptr` as a two-instruction unsigned range subtraction.
   - Set `MINOR_TRIGGER_ALLOCS = 32_768` (`512 KiB` = ~50% of nursery capacity) so minor collection runs **before** the fast freelist drains.
   - Replace `try_alloc_nursery_cons_slow` global mutex trips: when `*NURSERY_FAST_FREE` is null during steady execution after initialization, `try_alloc_nursery_cons` immediately returns `None` (falling through to old-gen `cons_free_list`) unless initialization is still pending; `MINOR_PENDING` runs on the next safepoint and refills the nursery fast freelist.
3. **Combined `maybe_gc()` & Minor Reclaim Credit**:
   - Check `consing_until_gc < 0 || minor_pending` cleanly in `maybe_gc()` (with `femacs_gc_young_cadence` only compiled when explicitly configured).
   - Inside `maybe_garbage_collect()`, when `run_minor_gc()` runs:
     - Credit `reclaimed_bytes = reclaimed * sizeof(Lisp_Cons)` back into `consing_until_gc += reclaimed_bytes` (capped below current `gc_threshold`) when `reclaimed > 0`, ensuring loops allocating purely short-lived garbage stay in `< 0.25 ms` minor collections instead of triggering spurious major GCs.
     - Promote only genuinely surviving nursery conses reachable from roots, `remembered_slots`, and `dirty_old_conses`.
   - Seed and sweep the active nursery by bitmap word. Filter explicitly freed older conses before tracing, account for live and newly promoted conses from the marked bits, and rebuild the freelist in ascending slot traversal order. Mask the partial final word to the number of cons slots in a block.

### 3.3 Zero-SipHash Tri-Color Incremental Major GC

- **`FxPtrSet` replacing `HashSet<usize>`**: Implement an open-addressed power-of-2 pointer hash set using multiplicative mixing (`(addr >> 3).wrapping_mul(0x9e37_79b9_7f4a_7c15)`), retaining its backing buffer across incremental cycles (`clear()` without deallocating). Eliminates cryptographic SipHash hashing on every non-cons object mark.
- **Amortized Budget Check**: Check `t0.elapsed().as_nanos() >= SLICE_BUDGET_NS` every `1024` pops (`(steps & 1023) == 0`) rather than every `32` pops, removing `mach_absolute_time` / `clock_gettime` syscall overhead from tight mark loops while maintaining sub-millisecond P99 slice pauses.
- **Accurate Telemetry & Signed Counter Clamp**:
  - Accumulate measured minor GC and incremental major slice durations into `Vgc_elapsed`.
  - Clamp negative signed values of `hash_table_allocated_bytes` to `0` inside `total_bytes_of_live_objects()` so unsigned wrapping cannot distort `gc-cons-percentage` threshold growth.

---

## 4. Pillar 3 — Fast Evaluator & Untrapped `Lisp_Fwd_Obj` Binding Path

### 4.1 Direct `Lisp_Fwd_Obj` Fast Path in `specbind` & `unbind_to`

In the interpreter, `internal-interpreter-environment` is declared as a forwarded global (`SYMBOL_FORWARDED` with `Lisp_Fwd_Obj`), not a `SYMBOL_PLAINVAL`. Consequently:
- Every lexical closure call or `let` form took the `SYMBOL_FORWARDED` slow path in `specbind` (`eval.rs`), then triggered `unbind_to` slow fallback -> heap/TLS `ScopedLispRoot` construction -> `do_one_unbind` -> `store_symval_forwarding` -> `write_barrier_value`.

**Design Fix**:
- In `specbind` (`eval.rs`): add a fast branch when `redir == SYMBOL_FORWARDED` and `XFWDTYPE(fwd) == Lisp_Fwd_Obj` and `SYMBOL_TRAPPED_WRITE == SYMBOL_UNTRAPPED_WRITE` and `XOBJVAR(fwd)` is a verified registered static GC root slot (never in `buffer_defaults`):
  - Record `SPECPDL_LET` with `sym` and `old_value = *XOBJVAR(fwd)`, apply `write_barrier_root_only(value)`, store `*XOBJVAR(fwd) = value`, advance `specpdl_ptr`, and return directly.
- In `unbind_to` (`eval.rs`): mirror the symmetric fast path when restoring `SPECPDL_LET` for an untrapped verified static-root `Lisp_Fwd_Obj` symbol:
  - Apply `write_barrier_root_only(old)`, store `*XOBJVAR(fwd) = old`, and `continue` without allocating `ScopedLispRoot` or invoking `do_one_unbind` / `store_symval_forwarding`.

### 4.2 Fast Interpreted Closure Arity Paths

- Keep the existing 1-arg interpreted lexical closure fast path in `funcall_lambda` (`eval.rs`) and add analogous direct zero-list-loop fast paths for 0-arg and 2-arg simple fixed-arity interpreted lexical closures (guarded by `BARE_SYMBOL_P`, non-`&rest`, non-`&optional`, `CLOSUREP`, `CONSP(code)`), using `write_barrier_root_only` when rebinding `Vinternal_interpreter_environment`.
- Preserve full `specpdl` backtrace records, `debug-on-next-call`, `lisp_eval_depth`, and arbitrary rest/optional fallback handling unchanged.

---

## 5. Pillar 4 — Modern Tiered Cranelift JIT, Monomorphic ICs & Loop OSR

### 5.1 Root Cause Resolved

The initial Cranelift Tier-1 prototype suffered two architectural penalties on function calls:
1. Every bytecode `Bcall` routed through `try_execute_closure`, which recomputed an FNV hash over the bytecode bytes, acquired a global `JIT_CACHE` mutex, performed a SipHash `HashMap` lookup, allocated/zero-filled `sp_slots` inside `(*ct).bc`, and built a heap/stack `JitCallCtx` — costing ~18 ns overhead per call even for `(lambda (x) (+ x 3))`.
2. Functions entered once with a hot internal `while` loop never triggered method-entry compilation unless `hot_threshold()` calls occurred on the outer function itself.

### 5.2 Four-Tier Compiled Execution Architecture

```text
  Bytecode Entry / Back-Edge
     │
     ├──► Tier 0: Fast Bytecode Interpreter (`exec_byte_code`)
     │       • Per-isolate closure metadata cache for bytecode and constant slots
     │       • Preserves fused fixnum loop superinstructions
     │       • Backward branch `quitcounter` wrap ─► triggers OSR compilation of hot loops
     │
     ├──► Tier 1A: `FastLeafFn` Zero-Frame Compiled Entry (fixed arity <= 4, no calls/binds/loops)
     │       • Direct register ABI: `extern "C" fn(ctx_or_null, arg0, arg1, arg2, arg3, &mut fallback) -> u64`
     │       • Zero `bc_frame` push, zero `sp_slots` memset, zero `JitCallCtx` allocation
     │       • Deopts cleanly to standard bytecode/Tier-1B frame on non-fixnum overflow or exception
     │
     ├──► Tier 1B: Full Cranelift SSA Closure Entry + Per-Call-Site Monomorphic IC (`JitCallSiteIc`)
     │       • Lookup in lock-free O(1) per-isolate `JitDispatchTable` (pointer key mix, no bytecode re-hash)
     │       • Direct symbol calls cache `(expected_sym, expected_epoch, fn_ptr, leaf_fn_ptr)`
     │       • Variable closure calls (`(funcall f i)`) cache `(expected_closure_ptr, fn_ptr, leaf_fn_ptr)`
     │       • Tiny monomorphic `LEAF_PURE` callees inlined directly under fast guard
     │       • `Bvarref` / `Bvarset` / `Bvarbind` inline `SYMBOL_PLAINVAL` fast path (no helper C call)
     │
     └──► Tier 2: Relocatable AOT Object Emission (`compile_closure_aot_bytes` via `object`)
```

### 5.3 Detailed Mechanisms

1. **`JitDispatchTable` (`O(1)`, Zero Hash-Recompute, Lock-Free)**:
   - Key: `(bytestr_ptr: usize, vector_ptr: usize, args_template: isize)` (bytecode strings in this VM are pinned immovable and constants vectors live until swept; any Major/Full GC sweep invalidates/re-epochs cached entries to prevent address-reuse ABA).
   - Hash: multiply each key component independently, combine them with XOR, and mix the result before probing a power-of-two table inside `IsolateJitState`.
   - Slots hold the closure key and its current dispatch state. A successful compilation allocates the entry points, stack depth and call-site data separately. Existing-key probes only read the table. During insertion, the backing allocation grows or compacts only when a missing key needs an empty slot.
   - The compiled entry owns the call-site IC buffer. Rehashing moves the owner without relocating the buffer. Invalidation retires the buffer while a native frame may still use it.
2. **Per-Call-Site Monomorphic Inline Cache (`JitCallSiteIc`)**:
   - Each `BcOp::Call(n)` instruction receives a static `ic_index: usize` during IR lowering (`compile_bytecode`).
   - `JitCallCtx.call_ics` points to the compiled closure's own `[JitCallSiteIc; num_call_sites]`.
   - Inline machine code checks:
     - **Direct/symbol or variable `funcall`**: compare `callee_obj` against cached `ic.expected_callee` and verify the GC/redefinition epoch guard (`*epoch_ptr == ic.expected_epoch`, bumped on both `fset`/advice and Major/Full GC sweep so reclaimed closure addresses can never ABA-alias):
       - If `ic.leaf_entry != 0`, invoke zero-frame register ABI `leaf_entry` directly (or execute inlined fast body if statically known pure leaf) with fallback check.
       - Otherwise invoke `ic.full_entry` directly with fast `bc_frame` reuse without re-entering `Ffuncall` -> `funcall_general` -> `JIT_CACHE`.
     - **IC Miss**: `helper_call_ic_miss(ctx, ic_idx, fun_and_args, nargs)` resolves the target and reuses existing native code or a verified tiny leaf. Calls through `Ffuncall` preserve `specpdl` backtraces and `debug-on-next-call`, and eligible cold targets advance through normal bytecode entry. A rejected dispatch key can cache the generic call under the usual callee and epoch guards. Successful explicit compilation of a rejected key advances the epoch so the next call can use its native entry.
   - **Dynamic Bailout Guard**: If `*debug_on_next_call != 0` or pending signals/quit flags trip during safepoint, bypass cached leaf/direct calls cleanly back to full backtrace/debugger handling.
3. **`FastLeafFn` & Monomorphic Leaf Inlining**:
   - Static pass `classify_leaf_pure(&VerifiedBytecode, nargs)` verifies:
     - Fixed arity (`!has_rest && min_args == max_args && nargs <= 4`).
     - Zero backward branches, zero `BcOp::Call`, zero `VarBind`/`Unbind`/`VarSet`, zero GC-allocating ops (`Cons`, `ListN`, `ConcatN`, `Substring`).
     - All operations limited to `StackRef`/`StackSet`, `Constant` (fixnum/`nil`/`t`), `Dup`, `Discard`, `DiscardN`, arithmetic/comparison (`+`, `-`, `*`, `1+`, `1-`, `<`, `<=`, `>`, `>=`, `=`, `eq`), forward branches, and `Return`.
   - Emits a compact leaf entry `extern "C" fn(a0: u64, ..., fallback_out: *mut u8) -> u64` executing entirely in CPU registers; sets `*fallback_out = 1` on non-fixnum or overflow to bail cleanly to full `exec_byte_code` without corrupting state.
   - Inside JIT loops calling via `JitCallSiteIc`, if the cached callee's `leaf_entry` matches, calls go straight to native machine code in ~2 ns with zero `bc_frame` allocation, zero `sp_slots` zeroing, and zero `JitCallCtx` build.
4. **Loop Back-Edge OSR (`compile_bytecode_osr`)**:
   - In `exec_byte_code`, when backward branches trigger periodic checks (and `allow_osr` threshold e.g. 2 `quitcounter` wraps = 512 iterations on a loop header PC), `try_execute_osr(fun, target_pc, frame_base, top)` looks up or compiles a loop-entry OSR JIT stub parameterized by active stack depth `sp_depth`.
   - Inside `exec_byte_code`, stack slots stay directly in `frame_base[0..max_stack]`; on OSR return, `top`, `pc`, and return value synchronize cleanly back to `exec_byte_code` (handling normal loop exit or early `Breturn` cleanly via an OSR exit status tag).
   - Tier 1 (on explicit request) and OSR verify the instruction boundary and stack depth of every candidate bytecode switch destination. A native switch queries the live table and dispatches only to verified destinations. An unsupported lookup or an unknown destination resumes at the switch with both operands intact. Backward destinations use the same safepoint as other backward branches. Automatic Tier-1 promotion declines switch functions because one such compile cost 184 ms and 205 KiB for an 826-byte byte-compiler function, and its compile-budget charge stalled later promotions; loop OSR and explicit compilation still lower them. The shared interpreter/JIT lookup keeps the C leading-slot scan only while the table capacity equals its live entry count; tables that were mutated, reduced, or cleared go through the hash index.
   - A headless VM that bootstraps from Lisp uses separate automatic compilation budgets for startup and host execution. This includes startup after a stale portable dump. The call and loop budgets are cleared when cold initialization hands the VM to its host. Compilation counters and installed native entries carry through the boundary.
5. **Bytecode Interpreter (`Bcall`) Zero-JIT Parity**:
   - Cache resolved closure layout and leaf classification by closure identity and the isolate's current function-definition epoch.
   - Register cached bytecode strings by identity so ordinary string updates avoid scanning native dispatch and OSR tables. GC rebuilds the index from live native entries after clearing interpreter metadata.
   - Resolve native code through the JIT dispatch table when JIT is enabled. Native call-site caches reuse compiled targets. A verified single-argument lexical leaf can use the existing inline operation and live constant slot before it compiles independently. Other cold lexical targets enter the interpreter and follow the usual promotion threshold.
   - Tier 1 and dynamic leaf compilation share a per-isolate call budget.
     OSR has a separate per-isolate budget and requires two probes for the
     same bytecode, constant vector, loop header and stack depth. The call
     budget starts with 10 ms and earns 1/40 of elapsed time. OSR
     starts with 4 ms and earns 1/128 of elapsed time. Failed
     attempts consume the applicable budget. Deferred sites keep their
     hotness. That budget skips the next 63 clock probes after rejection.
     A positive `FEMACS_JIT_THRESHOLD` explicitly selects fixed-threshold
     behavior for diagnostics. Eager compilation and AOT are independent of
     automatic admission.
   - Native loops keep the periodic check counter in a register and publish it
     before native nested calls. When the interpreter has a fused fixnum sum
     for the exact bytecode shape, native code transfers control to the loop
     header with the original stack values. Overflow and non-fixnum operands
     continue through the normal arithmetic fallback.
     The interpreter's zero-frame leaf paths also remain available with JIT
     enabled.
   - Native call sites record built-in targets that need generic invocation.
     The callee and epoch guards allow reuse without repeating native target
     resolution, while invocation still goes through the normal generic path.

---

## 6. Compatibility, Telemetry & Quality Gates

Standalone portable dumps match the VM source fingerprint and the linked
executable image because relocations address native code and data. A different
image causes automatic cache startup to cold-boot before applying relocations.

`tools/bench-vs-reference-vm.el --jit-only` compares the default and disabled
JIT modes on the same standalone binary. It checks exact results, child CPU
time for a single compilation process with many short-lived closures, and
steady-state elapsed time for an explicitly compiled fixnum sum.

- All changes must preserve 100% pass rates on:
  - Bytecode, `eval`, closure, undo, GC, bignum, `debug-on-next-call`, `backtrace`, advice, and thread ERT suites.
  - Standalone `crates/lisp` & `crates/elisp` integration tests (`engine_integration`, `std_batteries_integration`, `NoGil` multi-core workers, warm `.pdmp` caching).
  - Repository static hygiene gates (`check-crate-boundaries`, `check-unsafe-boundary`, `check-own-voice`, `check-ledger-ticks`) and macOS Metal 4 GUI acceptance.
