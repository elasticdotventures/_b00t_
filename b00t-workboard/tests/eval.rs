//! Acceptance eval for Rungs 0-2 — the gate every addition must pass.
//!
//! These are the *contract* tests: Rung 0 must reproduce the failure, Rung 1
//! must collapse duplication, Rung 2 must eliminate misroutes, the anti-mud
//! budget must hold, and (per the RRSI lesson) the gains must **generalise to a
//! held-out workload** — otherwise the change is memorisation and gets killed.

use b00t_workboard::metrics::Coordination;
use b00t_workboard::sim;
use b00t_workboard::workgen::Workload;

/// Rung 0 — the problem is real and measurable (establishes the "before").
#[test]
fn rung0_baseline_reproduces_the_failure() {
    let w = Workload::generate(11, 40, 3, 0.5);
    let m = sim::run(&w, Coordination::None).unwrap();

    assert!(m.duplicates > 0, "R0 must duplicate work (dup={})", m.duplicates);
    assert!(m.misroutes > 0, "R0 must misroute (misroute={})", m.misroutes);
    assert_eq!(m.coord_ops, 0, "R0 issues no coordination");
    assert!(m.dup_rate > 0.5, "R0 dup_rate should be high, got {}", m.dup_rate);
}

/// Rung 1 — atomic claim collapses duplication by ≥90% vs baseline, with no
/// false contention (every *distinct* task still executes exactly once).
#[test]
fn rung1_dedup_meets_threshold() {
    let w = Workload::generate(11, 40, 3, 0.5);
    let base = sim::run(&w, Coordination::None).unwrap();
    let dedup = sim::run(&w, Coordination::Dedup).unwrap();

    // ≥90% reduction in duplication rate.
    let reduction = 1.0 - dedup.dup_rate / base.dup_rate;
    assert!(
        reduction >= 0.90,
        "dedup must cut dup_rate ≥90% (got {:.1}%)",
        reduction * 100.0
    );
    // No false contention: distinct tasks are not over-deduped.
    assert_eq!(
        dedup.executed, dedup.distinct_fingerprints,
        "every distinct task must execute exactly once (no false contention)"
    );
    assert_eq!(dedup.skipped_dedup, base.duplicates, "skips == duplicates avoided");
}

/// Rung 2 — capability routing eliminates misroutes by ≥90% vs baseline.
#[test]
fn rung2_routing_meets_threshold() {
    let w = Workload::generate(11, 40, 0, 1.0); // every task needs remote hardware
    let base = sim::run(&w, Coordination::None).unwrap();
    let routed = sim::run(&w, Coordination::DedupRoute).unwrap();

    let reduction = 1.0 - routed.misroute_rate / base.misroute_rate;
    assert!(
        reduction >= 0.90,
        "routing must cut misroute_rate ≥90% (got {:.1}%)",
        reduction * 100.0
    );
    // No throughput regression: routing still executes every distinct task.
    assert_eq!(routed.executed, routed.distinct_fingerprints);
}

/// Anti-mud — coordination cost must be LESS than the work it saves (cost-
/// weighted: a SQLite claim ≠ an LLM call; see `metrics::COORD_COST_PER_OP`).
#[test]
fn coordination_overhead_is_less_than_work_saved() {
    use b00t_workboard::metrics::AntiMud;
    let w = Workload::generate(22, 50, 3, 0.5);
    let base = sim::run(&w, Coordination::None).unwrap();
    let dedup = sim::run(&w, Coordination::Dedup).unwrap();

    let verdict = AntiMud::compare(&base, &dedup);
    assert!(
        verdict.passes,
        "anti-mud FAIL: coord cost {:.3} ≥ work saved {:.1} — it's mud",
        verdict.coord_cost_units,
        verdict.work_saved_units
    );
    assert!(
        verdict.margin_x > 100.0,
        "coordination should be ≥100× under break-even, got {:.1}×",
        verdict.margin_x
    );
}

/// 🤓 The RRSI gate — gains must GENERALISE to a held-out workload with a
/// different task mix. A change that only helps the workload it was tuned on is
/// memorisation, not improvement, and is killed.
#[test]
fn gains_generalise_to_held_out_workload() {
    // Tuning workload: dense duplicates, half specialised.
    let tuning = Workload::generate(33, 40, 3, 0.5);
    // Held-out workload: DIFFERENT seed AND different mix (sparse dups, mostly
    // generic) — the change was not tuned against this.
    let held_out = Workload::generate(33 + 999, 25, 1, 0.2);

    let tuned_dedup = sim::run(&tuning, Coordination::Dedup).unwrap();
    let tuned_route = sim::run(&tuning, Coordination::DedupRoute).unwrap();
    let held_dedup = sim::run(&held_out, Coordination::Dedup).unwrap();
    let held_route = sim::run(&held_out, Coordination::DedupRoute).unwrap();

    // Dedup gain holds OOD: dup_rate stays ~0 on the held-out mix.
    assert!(
        held_dedup.dup_rate < 0.05,
        "dedup must hold OOD (held dup_rate={})",
        held_dedup.dup_rate
    );
    // Routing gain holds OOD: misroute stays ~0 on both tuning and held-out.
    assert!(
        tuned_route.misroute_rate < 0.05,
        "routing must hold on tuning (misroute_rate={})",
        tuned_route.misroute_rate
    );
    assert!(
        held_route.misroute_rate < 0.05,
        "routing must hold OOD (held misroute_rate={})",
        held_route.misroute_rate
    );
    // Generalisation gap on dup_rate is small (no overfit to the tuning mix).
    let gap = (held_dedup.dup_rate - tuned_dedup.dup_rate).abs();
    assert!(
        gap < 0.05,
        "generalisation gap too large ({gap:.4}) — gain is workload-specific"
    );
}

/// The full ladder composes: R2 (dedup + routing) beats R0 on BOTH metrics
/// simultaneously, which is the actual requirement (avoid dup AND coord across
/// specialised hardware).
#[test]
fn rung2_beats_baseline_on_both_requirements() {
    let w = Workload::generate(44, 40, 3, 0.6);
    let base = sim::run(&w, Coordination::None).unwrap();
    let full = sim::run(&w, Coordination::DedupRoute).unwrap();

    assert!(full.duplicates < base.duplicates, "R2 must cut duplicates");
    assert!(full.misroutes < base.misroutes, "R2 must cut misroutes");
    assert_eq!(full.duplicates, 0, "R2 duplicates → 0");
    assert_eq!(full.misroutes, 0, "R2 misroutes → 0");
}