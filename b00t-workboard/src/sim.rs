//! The eval driver: run a [`Workload`] against a [`Board`] under a given
//! [`Coordination`] configuration and measure the outcome.
//!
//! The simulation is **sequential and deterministic** (no threads, no sleeps) so
//! Rungs 0-2 are hermetic logic proofs. True concurrency + cross-machine
//! behaviour is Rung 3's job; the *atomicity* of `claim` under real races is
//! proved separately in `board::tests::concurrent_claim_yields_exactly_one_winner`.

use std::collections::BTreeMap;

use anyhow::Result;

use crate::board::{Board, ClaimResult};
use crate::metrics::{Coordination, RunMetrics};
use crate::workgen::Workload;

const LEASE_TTL: i64 = 300;

/// Does `task` require capabilities the local agent does not advertise?
fn needs_remote_caps(task_required: &[String], local_caps: &[String]) -> bool {
    !task_required
        .iter()
        .all(|c| local_caps.iter().any(|lc| lc == c))
}

/// Run `workload` under `coord` and return the measured [`RunMetrics`].
pub fn run(workload: &Workload, coord: Coordination) -> Result<RunMetrics> {
    // Stand up the board + fleet for coordinated runs.
    let board = match coord {
        Coordination::None => None,
        Coordination::Dedup | Coordination::DedupRoute => {
            let b = Board::open_in_memory()?;
            for node in &workload.fleet {
                b.advertise(node)?;
            }
            Some(b)
        }
    };

    let mut executed_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut executed = 0usize;
    let mut misroutes = 0usize;
    let mut skipped = 0usize;
    let mut coord_ops = 0usize;

    for submission in &workload.submissions {
        let task = &submission.task;
        let fingerprint = task.fingerprint();

        // ── decide the executor node (capability routing only in R2) ──
        let (executor, misrouted) = match coord {
            Coordination::None | Coordination::Dedup => {
                // Everyone executes on the local agent; misroute if it can't serve.
                (
                    workload.local_agent.clone(),
                    needs_remote_caps(&task.required_caps, &workload.local_caps),
                )
            }
            Coordination::DedupRoute => {
                coord_ops += 1; // a `match` call is coordination overhead
                let matches = board.as_ref().unwrap().match_nodes(&task.required_caps)?;
                if matches.is_empty() {
                    // No node can serve it → forced onto local = misroute.
                    (workload.local_agent.clone(), true)
                } else {
                    // Prefer local when capable, else route to the first match.
                    let node = if matches.iter().any(|m| m.id == workload.local_agent) {
                        workload.local_agent.clone()
                    } else {
                        matches[0].id.clone()
                    };
                    (node, false)
                }
            }
        };

        // ── execute, with or without coordination ──
        match &board {
            Some(b) => {
                coord_ops += 1; // the claim call
                match b.claim(&fingerprint, &executor, LEASE_TTL)? {
                    ClaimResult::Winner => {
                        executed += 1;
                        *executed_counts.entry(fingerprint.clone()).or_default() += 1;
                        if misrouted {
                            misroutes += 1;
                        }
                        coord_ops += 1; // release (completion)
                        b.release(&fingerprint, &executor, true)?;
                    }
                    ClaimResult::AlreadyClaimed { .. } | ClaimResult::AlreadyCompleted => {
                        skipped += 1;
                    }
                }
            }
            None => {
                // Rung 0 baseline: no dedup, execute every submission.
                executed += 1;
                *executed_counts.entry(fingerprint).or_default() += 1;
                if misrouted {
                    misroutes += 1;
                }
            }
        }
    }

    let distinct_executed = executed_counts.len();
    let duplicates = executed.saturating_sub(distinct_executed);
    let dup_rate = if executed > 0 {
        duplicates as f64 / executed as f64
    } else {
        0.0
    };
    let misroute_rate = if executed > 0 {
        misroutes as f64 / executed as f64
    } else {
        0.0
    };
    let coord_overhead_per_work = if executed > 0 {
        coord_ops as f64 / executed as f64
    } else {
        0.0
    };

    Ok(RunMetrics {
        rung: coord.label(),
        seed: workload.seed,
        submissions: workload.submissions.len(),
        distinct_fingerprints: workload.distinct_fingerprints(),
        executed,
        duplicates,
        misroutes,
        skipped_dedup: skipped,
        coord_ops,
        dup_rate,
        misroute_rate,
        wasted_work_units: duplicates as f64,
        coord_overhead_per_work,
        coord_cost_units: coord_ops as f64 * crate::metrics::COORD_COST_PER_OP,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workgen::Workload;

    #[test]
    fn baseline_reproduces_duplication_and_misroute() {
        // Rung 0 must show the problem: dup > 0 and misroute > 0.
        let w = Workload::generate(101, 30, 2, 0.5);
        let m = run(&w, Coordination::None).unwrap();
        assert!(m.duplicates > 0, "baseline must duplicate work, got {}", m.duplicates);
        assert!(m.misroutes > 0, "baseline must misroute, got {}", m.misroutes);
        assert_eq!(m.coord_ops, 0, "baseline issues no coordination");
    }

    #[test]
    fn dedup_collapses_duplicates() {
        // Rung 1: duplicates → ~0 vs baseline.
        let w = Workload::generate(101, 30, 2, 0.5);
        let base = run(&w, Coordination::None).unwrap();
        let dedup = run(&w, Coordination::Dedup).unwrap();
        assert_eq!(dedup.duplicates, 0, "dedup must eliminate duplicates");
        assert!(
            dedup.dup_rate < base.dup_rate,
            "dedup dup_rate {} must beat baseline {}",
            dedup.dup_rate,
            base.dup_rate
        );
        // Each distinct fingerprint executed exactly once.
        assert_eq!(dedup.executed, dedup.distinct_fingerprints);
    }

    #[test]
    fn routing_eliminates_misroutes() {
        // Rung 2: misroutes → ~0 (fleet can serve every specialised task).
        let w = Workload::generate(101, 30, 0, 1.0); // all tasks need gguf
        let base = run(&w, Coordination::None).unwrap();
        let routed = run(&w, Coordination::DedupRoute).unwrap();
        assert!(base.misroutes > 0, "baseline misroutes gguf tasks");
        assert_eq!(routed.misroutes, 0, "routing sends gguf work to sm3lly");
    }

    #[test]
    fn dedup_overhead_is_less_than_work_saved() {
        // Anti-mud (cost-weighted): a coordination op is ~1000× cheaper than a
        // task execution, so coordination cost must be < work it saves. We also
        // report the break-even so the margin is explicit, not hand-waved.
        use crate::metrics::{AntiMud, COORD_COST_PER_OP};
        let w = Workload::generate(202, 40, 3, 0.5);
        let base = run(&w, Coordination::None).unwrap();
        let dedup = run(&w, Coordination::Dedup).unwrap();

        let verdict = AntiMud::compare(&base, &dedup);
        assert!(
            verdict.passes,
            "anti-mud FAIL: coord cost {:.3} ≥ work saved {:.1}",
            verdict.coord_cost_units,
            verdict.work_saved_units
        );
        // Sanity: coordination is orders of magnitude under break-even.
        assert!(
            verdict.margin_x > 100.0,
            "expected ≥100× margin under break-even, got {:.1}×",
            verdict.margin_x
        );
        // The cost model is the only assumption — assert it is the documented one.
        assert!((COORD_COST_PER_OP - 1e-3).abs() < f64::EPSILON);
    }
}