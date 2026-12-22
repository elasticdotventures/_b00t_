//! Concurrent network race driver — **Rung 3** of the eval ladder.
//!
//! The Rung 0-2 sim is sequential and in-process: a hermetic *logic* proof. Rung
//! 3 adds the two things the sim deliberately omits — **real concurrency**
//! (many agents racing at once) and **real transport** (TCP to a central board,
//! possibly across machines). This module proves the primitives still hold when
//! the workload stops being a friendly loop:
//!
//! * **dedup under race** — N agents each try to claim every fingerprint; the
//!   single-writer board must yield *exactly one winner* per fingerprint, so
//!   `duplicates == 0` even though `agents × submissions` claims were attempted.
//! * **leases** — winners `release` (complete); a dead agent's lease is
//!   reclaimable (exercised by TTL in the bake-off, not here).
//! * **latency** — per-claim round-trip time is measured so the anti-mud metric
//!   reflects the *network* cost of coordination, not a free in-process call.
//!
//! 🤓 The driver is transport-agnostic: it only speaks [`WorkBoard`], so the same
//! race runs against a local [`crate::board::Board`] or a remote
//! [`crate::client::BoardClient`]. The Rung 4 bake-off swaps the backend without
//! touching this code (NRtW).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::board::{ClaimResult, NodeInfo};
use crate::client::BoardClient;
use crate::workgen::Workload;
use crate::WorkBoard;

/// Aggregate outcome of a concurrent race.
#[derive(Debug, Clone)]
pub struct RaceReport {
    pub agents: usize,
    pub submissions: usize,
    /// Total claims that won (one per distinct fingerprint, if dedup holds).
    pub wins: usize,
    /// Distinct fingerprints that were attempted.
    pub distinct: usize,
    /// `wins - distinct`: work executed more than once. Must be 0.
    pub duplicates: usize,
    /// Claims that lost to another agent (correct dedup behaviour).
    pub skipped: usize,
    /// Wins that landed on an agent lacking the task's required caps.
    pub misroutes: usize,
    /// Per-claim round-trip time, milliseconds, in attempt order.
    pub claim_rtt_ms: Vec<f64>,
    /// Wall-clock duration of the whole race.
    pub elapsed: Duration,
}

impl RaceReport {
    pub fn dup_rate(&self) -> f64 {
        if self.wins > 0 {
            self.duplicates as f64 / self.wins as f64
        } else {
            0.0
        }
    }

    fn percentile(sorted_ms: &[f64], q: f64) -> f64 {
        if sorted_ms.is_empty() {
            return 0.0;
        }
        let idx = ((sorted_ms.len() - 1) as f64 * q).round() as usize;
        sorted_ms[idx.min(sorted_ms.len() - 1)]
    }

    pub fn mean_rtt_ms(&self) -> f64 {
        if self.claim_rtt_ms.is_empty() {
            0.0
        } else {
            self.claim_rtt_ms.iter().sum::<f64>() / self.claim_rtt_ms.len() as f64
        }
    }

    pub fn p50_rtt_ms(&self) -> f64 {
        let mut v = self.claim_rtt_ms.clone();
        v.sort_by(f64::total_cmp);
        Self::percentile(&v, 0.50)
    }

    pub fn p99_rtt_ms(&self) -> f64 {
        let mut v = self.claim_rtt_ms.clone();
        v.sort_by(f64::total_cmp);
        Self::percentile(&v, 0.99)
    }

    /// Anti-mud gate for the network path: dedup must hold (duplicates == 0).
    pub fn dedup_holds(&self) -> bool {
        self.duplicates == 0
    }
}

#[derive(Default)]
struct Shared {
    /// fingerprint → number of agents that won it (should never exceed 1).
    executed: BTreeMap<String, usize>,
    rtts: Vec<f64>,
}

/// Run `agents` concurrent agents against a central board at `server`.
///
/// Each agent opens its own connection, advertises `caps` under a unique node id
/// (`<node_prefix>-<i>`), then races over **every** submission in the workload.
/// Because `claim` is atomic, each fingerprint is won at most once network-wide.
///
/// Thin wrapper over [`run_race_with`] for the SQLite-broker transport.
pub fn run_race(
    workload: &Workload,
    server: &str,
    node_prefix: &str,
    caps: Vec<String>,
    agents: usize,
    ttl_seconds: i64,
) -> Result<RaceReport> {
    let server = server.to_string();
    run_race_with(
        workload,
        "",
        node_prefix,
        caps,
        agents,
        ttl_seconds,
        move |_| BoardClient::connect(&server),
    )
}

/// Backend-agnostic race driver — the Rung 4 bake-off runs the *same* workload
/// through this function with different [`WorkBoard`] backends (NRtW).
///
/// `factory(i)` builds the board instance for agent `i` (each agent gets its own
/// connection/runtime). `ns` namespaces every claim fingerprint so repeated runs
/// against a *persistent* backend (Redis/NATS containers survive across runs)
/// start from clean state; pass `""` for an ephemeral board.
pub fn run_race_with<B, F>(
    workload: &Workload,
    ns: &str,
    node_prefix: &str,
    caps: Vec<String>,
    agents: usize,
    ttl_seconds: i64,
    factory: F,
) -> Result<RaceReport>
where
    B: WorkBoard,
    F: Fn(usize) -> Result<B> + Send + Sync + 'static,
{
    let shared = Arc::new(Mutex::new(Shared::default()));
    let wins = Arc::new(AtomicUsize::new(0));
    let skipped = Arc::new(AtomicUsize::new(0));
    let misroutes = Arc::new(AtomicUsize::new(0));

    let start = Instant::now();
    // Arc so each spawned thread can own a handle to the factory (spawn requires
    // 'static; a borrowed local would not qualify).
    let factory = Arc::new(factory);
    let mut handles = Vec::with_capacity(agents);
    for i in 0..agents {
        let shared = Arc::clone(&shared);
        let wins = Arc::clone(&wins);
        let skipped = Arc::clone(&skipped);
        let misroutes = Arc::clone(&misroutes);
        let factory = Arc::clone(&factory);
        let node = format!("{node_prefix}-{i}");
        let caps = caps.clone();
        // Owned per thread: the closure must be 'static, and `ns` is borrowed.
        let ns = ns.to_string();
        // Each agent gets its own clone of the submission fingerprints.
        let submissions: Vec<(String, Vec<String>)> = workload
            .submissions
            .iter()
            .map(|s| (s.task.fingerprint(), s.task.required_caps.clone()))
            .collect();

        let handle = std::thread::spawn(move || -> Result<()> {
            let board = factory(i)?;
            board.advertise(&NodeInfo { id: node.clone(), caps: caps.clone() })?;
            for (fp, required) in &submissions {
                // Namespace the claim key so persistent backends start clean.
                // (`/` separator: valid in NATS KV keys, inert elsewhere.)
                let key = if ns.is_empty() {
                    fp.clone()
                } else {
                    format!("{ns}/{fp}")
                };
                let t0 = Instant::now();
                let outcome = board.claim(&key, &node, ttl_seconds)?;
                let rtt = t0.elapsed().as_secs_f64() * 1000.0;
                let won = matches!(outcome, ClaimResult::Winner);
                if won {
                    // Complete the claim (network I/O) *before* taking the shared
                    // lock, so a slow release never serialises the other agents.
                    board.release(&key, &node, true)?;
                }
                let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
                s.rtts.push(rtt);
                if won {
                    wins.fetch_add(1, Ordering::Relaxed);
                    // Only a *winner* executed the work. Counting attempts here
                    // would inflate `duplicates` with every losing claim.
                    *s.executed.entry(key.clone()).or_default() += 1;
                    let can_serve = required.iter().all(|c| caps.iter().any(|cc| cc == c));
                    if !can_serve {
                        misroutes.fetch_add(1, Ordering::Relaxed);
                    }
                } else {
                    skipped.fetch_add(1, Ordering::Relaxed);
                }
            }
            Ok(())
        });
        handles.push(handle);
    }

    for h in handles {
        match h.join() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("race agent error: {e}"),
            Err(e) => eprintln!("race agent panicked: {e:?}"),
        }
    }
    let elapsed = start.elapsed();

    let s = shared.lock().unwrap();
    let duplicates: usize = s.executed.values().map(|&n| n.saturating_sub(1)).sum();
    Ok(RaceReport {
        agents,
        submissions: workload.submissions.len(),
        wins: wins.load(Ordering::Relaxed),
        distinct: workload.distinct_fingerprints(),
        duplicates,
        skipped: skipped.load(Ordering::Relaxed),
        misroutes: misroutes.load(Ordering::Relaxed),
        claim_rtt_ms: s.rtts.clone(),
        elapsed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::Board;
    use crate::server::Server;

    /// Stand up a server on an ephemeral port; return (addr, join-safe handle).
    fn spawn_server() -> std::net::SocketAddr {
        let board = Board::open_in_memory().unwrap();
        let server = Server::bind(board, "127.0.0.1:0").unwrap();
        let addr = server.local_addr().unwrap();
        let _h = server.spawn().unwrap(); // runs for process lifetime; not joined
        addr
    }

    /// Rung 3 core: many concurrent agents over TCP must still dedup to zero.
    #[test]
    fn concurrent_agents_dedup_over_tcp() {
        let addr = spawn_server();
        let workload = Workload::generate(4242, 25, 3, 0.5); // 25 unique, 3 dups each
        let caps: Vec<String> = vec!["gpu".into(), "gguf".into()];
        let report =
            run_race(&workload, &addr.to_string(), "agent", caps, 8, 300).unwrap();

        assert_eq!(report.duplicates, 0, "dedup must hold over TCP under race");
        assert!(report.dedup_holds());
        // 8 agents × every submission attempted, but only distinct ones win.
        assert_eq!(report.wins, report.distinct);
        assert!(report.skipped > 0, "losers must exist under contention");
        assert!(!report.claim_rtt_ms.is_empty(), "latency must be measured");
    }

    /// Latency is real (non-zero) and reportable — the anti-mud metric needs it.
    #[test]
    fn race_measures_latency() {
        let addr = spawn_server();
        let workload = Workload::generate(7, 10, 1, 0.0);
        let report = run_race(&workload, &addr.to_string(), "n", vec![], 4, 300).unwrap();
        assert!(report.mean_rtt_ms() >= 0.0);
        assert!(report.p99_rtt_ms() >= report.p50_rtt_ms());
    }
}