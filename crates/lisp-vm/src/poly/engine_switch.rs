#![forbid(unsafe_code)]
//! Unified execution engine switch (`Legacy` / `PolyTier0` / `PolySparkplug` / `PolyFull`).

use std::sync::Arc;

use super::bytecode::BytecodeProto;
use super::feedback::{MAGLEV_THRESHOLD, SPARKPLUG_THRESHOLD};
use super::interp::{PolyHeap, PolyValue, execute_proto};
use super::maglev::deopt::{DeoptFrameState, DeoptReason};
use super::maglev::ir::build_maglev_graph;
use super::maglev::lower_cranelift::{MaglevCache, MaglevRunOutcome};
use super::maglev::optimize::optimize_graph;
use super::sparkplug::SparkplugCache;
use super::watchpoint::WatchpointId;

/// Active execution tier policy selectable via `FEMACS_ENGINE` or `--engine`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EngineMode {
    /// Original ported Elisp VM interpreter + legacy Cranelift JIT.
    Legacy,
    /// Unified `BytecodeProto` Tier 0 interpreter with IC feedback only.
    PolyTier0,
    /// Tier 0 interpreter + Tier 1 Sparkplug template compiler.
    PolySparkplug,
    /// Full tiered pipeline: Tier 0 → Tier 1 Sparkplug → Tier 2 Maglev + Cranelift.
    PolyFull,
}

impl EngineMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "legacy" => Some(Self::Legacy),
            "poly_tier0" | "tier0" => Some(Self::PolyTier0),
            "poly_sparkplug" | "sparkplug" => Some(Self::PolySparkplug),
            "poly_full" | "full" | "default" => Some(Self::PolyFull),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::PolyTier0 => "poly_tier0",
            Self::PolySparkplug => "poly_sparkplug",
            Self::PolyFull => "poly_full",
        }
    }
}

/// Resolve the default [`EngineMode`] from `FEMACS_ENGINE` (cached lock-free via `OnceLock`).
pub fn engine_mode_from_env() -> EngineMode {
    static CACHED: std::sync::OnceLock<EngineMode> = std::sync::OnceLock::new();
    *CACHED.get_or_init(|| {
        std::env::var("FEMACS_ENGINE")
            .ok()
            .and_then(|v| EngineMode::parse(&v))
            .unwrap_or(EngineMode::PolyFull)
    })
}

/// Per-isolate runtime execution counters across tiers.
#[derive(Clone, Debug, Default)]
pub struct EngineStats {
    pub tier0_runs: u64,
    pub sparkplug_runs: u64,
    pub maglev_runs: u64,
    pub deopts: u64,
    pub legacy_fallbacks: u64,
    pub elc_poly_runs: u64,
    pub elc_poly_compiles: u64,
    pub elc_watchpoint_invalidations: u64,
}

/// Dispatch a [`BytecodeProto`] through the configured tiered pipeline.
pub fn dispatch_proto(
    mode: EngineMode,
    heap: &mut PolyHeap,
    sparkplug: &mut SparkplugCache,
    maglev: &mut MaglevCache,
    stats: &mut EngineStats,
    proto: Arc<BytecodeProto>,
    args: &[PolyValue],
    watchpoints: &[WatchpointId],
) -> Result<PolyValue, String> {
    if mode == EngineMode::Legacy {
        stats.legacy_fallbacks += 1;
        return execute_proto(heap, proto, args);
    }

    // The interpreter creates feedback on the first invocation. Keep the
    // same borrowed vector through a native hit to avoid a second lookup.
    if mode == EngineMode::PolyTier0 {
        stats.tier0_runs += 1;
        return execute_proto(heap, proto, args);
    }
    let Some(feedback) = heap.feedback.get_mut(&proto.id) else {
        stats.tier0_runs += 1;
        return execute_proto(heap, proto, args);
    };
    let invocations = feedback.invocations;

    // Tier 2: Maglev + Cranelift when hot, enabled, and not pinned by deopt-storm breaker.
    if mode == EngineMode::PolyFull
        && invocations >= MAGLEV_THRESHOLD
        && !maglev.circuit_breaker.is_pinned_sparkplug(proto.id)
    {
        // Check watchpoint validity before entering Tier 2.
        let wp_broken = watchpoints
            .iter()
            .any(|&wp| heap.watchpoints.get(wp).is_some_and(|s| !s.is_valid()));
        if wp_broken {
            maglev.invalidate(proto.id);
            maglev.circuit_breaker.record_deopt(proto.id);
            stats.deopts += 1;
            let deopt = DeoptFrameState {
                proto: Arc::clone(&proto),
                resume_pc: 0,
                saved_regs: args.to_vec(),
                saved_upvalues: Vec::new(),
                reason: DeoptReason::WatchpointFired("watchpoint invalidated".to_string()),
            };
            return deopt.execute_fallback(heap);
        }

        let fresh;
        let compiled = if let Some(hit) = maglev.get(proto.id) {
            Some(hit)
        } else {
            let mut graph = build_maglev_graph(&proto, Some(feedback), watchpoints);
            let _ = optimize_graph(&mut graph);
            fresh = if graph.fully_lowerable { maglev.compile(&graph) } else { None };
            fresh.as_ref()
        };
        if let Some(compiled) = compiled {
            match maglev.execute_int_with_deopt(compiled, args) {
                MaglevRunOutcome::Value(res) => {
                    stats.maglev_runs += 1;
                    feedback.record_invocation();
                    return Ok(res);
                }
                MaglevRunOutcome::Deopt { bc_pc } => {
                    maglev.invalidate(proto.id);
                    maglev.circuit_breaker.record_deopt(proto.id);
                    stats.deopts += 1;
                    let deopt = DeoptFrameState {
                        proto: Arc::clone(&proto),
                        resume_pc: bc_pc as usize,
                        saved_regs: args.to_vec(),
                        saved_upvalues: Vec::new(),
                        reason: DeoptReason::Overflow,
                    };
                    return deopt.execute_fallback(heap);
                }
                MaglevRunOutcome::Unsupported => {}
            }
        }
    }

    // Tier 1: Sparkplug when warm and enabled (covers both NativeInt64 AND PolyglotAssisted).
    if matches!(mode, EngineMode::PolySparkplug | EngineMode::PolyFull)
        && invocations >= SPARKPLUG_THRESHOLD
    {
        let fresh;
        let compiled = if let Some(hit) = sparkplug.get(proto.id) {
            Some(hit)
        } else {
            fresh = sparkplug.compile(&proto);
            fresh.as_ref()
        };
        if let Some(c) = compiled {
            if let Some(res) = sparkplug.execute_int(c, args) {
                stats.sparkplug_runs += 1;
                feedback.record_invocation();
                return Ok(res);
            }
            if c.code_ptr != 0 {
                stats.sparkplug_runs += 1;
                feedback.record_invocation();
                return sparkplug.execute_polyglot(heap, proto, args, None);
            }
        }
    }

    // Tier 0: Register bytecode interpreter + IC feedback collection.
    stats.tier0_runs += 1;
    execute_proto(heap, proto, args)
}
