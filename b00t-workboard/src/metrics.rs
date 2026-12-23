//! Metrics for an eval run — the §3 table from `docs/COORDINATION-EVAL-PLAN.md`,
//! serialised to JSON so every rung is a machine-comparable artifact.

use serde::Serialize;

/// Which coordination configuration a run used (the thing each rung adds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coordination {
    /// Rung 0 — no coordination. Agents execute every submission on themselves.
    None,
    /// Rung 1 — atomic claim/heartbeat/release (dedup), no capability routing.
    Dedup,
    /// Rung 2 — dedup + capability routing (`match` → capable hardware).
    DedupRoute,
}

impl Coordination {
    pub fn label(&self) -> &'static str {
        match self {
            Coordination::None => "R0-baseline",
            Coordination::Dedup => "R1-dedup",
            Coordination::DedupRoute => "R2-routing",
        }
    }
}

/// 🤓 Cost model for the anti-mud gate. A coordination op (a SQLite claim/
/// release) is ~3 orders of magnitude cheaper than a task execution (an LLM
/// call). Expressed in "work-unit equivalents": one coordination op costs
/// `COORD_COST_PER_OP` of one unit of task work. This is the *only* assumption
/// the anti-mud gate makes, and the break-even analysis shows how much margin we
/// have before coordination stops paying for itself.
pub const COORD_COST_PER_OP: f64 = 1e-3;

/// Measured outcome of one workload run.
#[derive(Debug, Clone, Serialize)]
pub struct RunMetrics {
    pub rung: &'static str,
    pub seed: u64,

    // ── raw counters ──
    /// Total task submissions presented.
    pub submissions: usize,
    /// Distinct task fingerprints in the workload (the dedup ceiling).
    pub distinct_fingerprints: usize,
    /// Tasks actually executed (each execution of each fingerprint).
    pub executed: usize,
    /// Executions beyond the first per fingerprint (the waste dedup removes).
    pub duplicates: usize,
    /// Executions on a node lacking the task's required capabilities.
    pub misroutes: usize,
    /// Submissions skipped because dedup said "already done / in flight".
    pub skipped_dedup: usize,
    /// Coordination operations issued (claim + release [+ match] calls).
    pub coord_ops: usize,

    // ── derived rates ──
    /// duplicates / executed — fraction of work that was redundant.
    pub dup_rate: f64,
    /// misroutes / executed — fraction of work sent to wrong hardware.
    pub misroute_rate: f64,
    /// Compute spent on duplicate executions (the anti-mud saving).
    pub wasted_work_units: f64,
    /// coord_ops per unit of work executed (the anti-mud overhead).
    pub coord_overhead_per_work: f64,
    /// Coordination cost in work-unit equivalents (`coord_ops * COORD_COST_PER_OP`).
    pub coord_cost_units: f64,
}

/// The anti-mud verdict: does coordination cost less than the work it saves?
///
/// Computed by comparing a coordinated run against its R0 baseline. The honest
/// comparison is **cost-weighted** (a SQLite claim ≠ an LLM call), and we report
/// the **break-even** coordination cost so the margin is explicit, not hand-waved.
#[derive(Debug, Clone, Serialize)]
pub struct AntiMud {
    /// Duplicates avoided vs baseline (work units saved).
    pub work_saved_units: f64,
    /// Coordination cost of the coordinated run (work-unit equivalents).
    pub coord_cost_units: f64,
    /// Per-op coordination cost at which overhead would exactly equal savings.
    /// Coordination is "worth it" iff its true per-op cost is below this.
    pub break_even_cost_per_op: f64,
    /// How many× the saved work is worth the coordination cost
    /// (`work_saved / coord_cost`); >1 means coordination paid for itself.
    pub margin_x: f64,
    /// `coord_cost_units < work_saved_units`.
    pub passes: bool,
}

impl AntiMud {
    /// Compare a coordinated run (`coord`) against its baseline (`base`).
    pub fn compare(base: &RunMetrics, coord: &RunMetrics) -> Self {
        let work_saved = (base.duplicates as f64) - (coord.duplicates as f64);
        let coord_cost = coord.coord_cost_units;
        // Per-op cost at which coordination cost would exactly equal savings.
        let break_even = if coord.coord_ops > 0 {
            work_saved / (coord.coord_ops as f64)
        } else {
            f64::INFINITY
        };
        // Margin = how many× the saved work outweighs the coordination cost.
        let margin_x = if coord_cost > 0.0 {
            work_saved / coord_cost
        } else {
            f64::INFINITY
        };
        Self {
            work_saved_units: work_saved,
            coord_cost_units: coord_cost,
            break_even_cost_per_op: break_even,
            margin_x,
            passes: coord_cost < work_saved,
        }
    }
}

impl RunMetrics {
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string_pretty(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_stable() {
        assert_eq!(Coordination::None.label(), "R0-baseline");
        assert_eq!(Coordination::Dedup.label(), "R1-dedup");
        assert_eq!(Coordination::DedupRoute.label(), "R2-routing");
    }
}