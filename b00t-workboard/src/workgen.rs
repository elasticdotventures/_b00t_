//! Deterministic, seeded workload generator — the hermetic benchmark the eval
//! ladder A/Bs against. No network, no LLM, no flake: the same seed always
//! yields the same task stream, so every rung is reproducible.

use serde::{Deserialize, Serialize};

/// One submission: an agent offering a task. Duplicate-prone workloads repeat
/// the same `TaskSpec` across several agents; hardware-specialised tasks demand
/// capabilities only some nodes advertise.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Submission {
    /// Which agent submitted this (e.g. `agent-0`).
    pub agent: String,
    /// The task being submitted.
    pub task: crate::board::TaskSpec,
}

/// A generated workload + the node fleet it will run against.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workload {
    pub seed: u64,
    pub submissions: Vec<Submission>,
    /// The agent that runs the stream (a single local worker for Rungs 0-2).
    pub local_agent: String,
    /// Capabilities the local agent advertises (used for misroute accounting).
    pub local_caps: Vec<String>,
    /// The node fleet (advertised onto the board before the run).
    pub fleet: Vec<crate::board::NodeInfo>,
}

/// A tiny deterministic PRNG (xorshift64) — avoids pulling in a rand dep and
/// keeps the workload byte-for-byte reproducible across platforms.
struct XorShift64(u64);

impl XorShift64 {
    fn new(seed: u64) -> Self {
        // Avoid a zero state.
        Self(seed | 1)
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Capability vocabulary used to build hardware-specialised tasks.
const KINDS: &[&str] = &["summarize", "compile", "translate", "embed", "chat"];

impl Workload {
    /// Generate a reproducible workload.
    ///
    /// - `n_unique` distinct tasks; each is submitted `1 + dup_extra` times by
    ///   different agents (duplicate-prone stream).
    /// - ~`specialised_frac` of tasks require a capability the *local* agent
    ///   does not have (so an uncoordinated run misroutes them).
    pub fn generate(seed: u64, n_unique: usize, dup_extra: usize, specialised_frac: f64) -> Self {
        let mut rng = XorShift64::new(seed.wrapping_mul(2_654_435_761) ^ 0x9E37_79B9_7F4A_7C15);

        // Fleet: specialised hardware mirrors the hive's real split.
        let fleet = vec![
            crate::board::NodeInfo { id: "sm3lly".into(), caps: vec!["gguf".into(), "sm0l".into(), "cpu".into()] },
            crate::board::NodeInfo { id: "shinydgx".into(), caps: vec!["gpu".into(), "ch0nky".into(), "sglang".into()] },
            crate::board::NodeInfo { id: "fung1".into(), caps: vec!["services".into(), "cpu".into()] },
        ];
        // The local agent is a generic CPU worker — it cannot do gguf or gpu work.
        let local_agent = "local-agent".to_string();
        let local_caps = vec!["cpu".into()];

        let specialised_cap = "gguf"; // only sm3lly has it
        let mut submissions = Vec::new();

        for i in 0..n_unique {
            let kind = KINDS[(rng.below(KINDS.len() as u64)) as usize].to_string();
            let payload_hash = format!("payload-{i}-{:016x}", rng.next());

            // Decide if this task is hardware-specialised (local agent can't do it).
            let specialised = (rng.next() as f64 / u64::MAX as f64) < specialised_frac;
            let required_caps = if specialised {
                vec![specialised_cap.to_string()]
            } else {
                // Generic task: needs only what the local agent has (cpu).
                vec!["cpu".to_string()]
            };

            let task = crate::board::TaskSpec {
                kind,
                required_caps,
                payload_hash,
            };

            // Duplicate-prone: the same task is submitted by several agents.
            for d in 0..=(dup_extra as u64) {
                submissions.push(Submission {
                    agent: format!("agent-{d}"),
                    task: task.clone(),
                });
            }
        }

        // Interleave deterministically so duplicates actually interleave across
        // agents (the scenario dedup must survive), rather than clustering.
        let mut idx: Vec<usize> = (0..submissions.len()).collect();
        // Deterministic shuffle (Fisher-Yates with our PRNG).
        let mut i = idx.len();
        while i > 1 {
            i -= 1;
            let j = rng.below(i as u64 + 1) as usize;
            idx.swap(i, j);
        }
        let submissions: Vec<_> = idx.into_iter().map(|k| submissions[k].clone()).collect();

        Self {
            seed,
            submissions,
            local_agent,
            local_caps,
            fleet,
        }
    }

    /// Number of *distinct* fingerprints in the workload (the dedup ceiling).
    pub fn distinct_fingerprints(&self) -> usize {
        let mut seen = std::collections::BTreeSet::new();
        for s in &self.submissions {
            seen.insert(s.task.fingerprint());
        }
        seen.len()
    }

    /// Count submissions whose task the local agent cannot serve (misroute
    /// candidates — an uncoordinated run would execute these on wrong hardware).
    pub fn misroute_candidates(&self) -> usize {
        self.submissions
            .iter()
            .filter(|s| {
                !s.task
                    .required_caps
                    .iter()
                    .all(|c| self.local_caps.iter().any(|lc| lc == c))
            })
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workload_is_deterministic_for_a_seed() {
        let a = Workload::generate(42, 20, 2, 0.4);
        let b = Workload::generate(42, 20, 2, 0.4);
        assert_eq!(a.submissions.len(), b.submissions.len());
        for (x, y) in a.submissions.iter().zip(b.submissions.iter()) {
            assert_eq!(x.task.fingerprint(), y.task.fingerprint());
            assert_eq!(x.agent, y.agent);
        }
    }

    #[test]
    fn different_seeds_differ() {
        let a = Workload::generate(1, 20, 2, 0.4);
        let b = Workload::generate(2, 20, 2, 0.4);
        let af: Vec<_> = a.submissions.iter().map(|s| s.task.fingerprint()).collect();
        let bf: Vec<_> = b.submissions.iter().map(|s| s.task.fingerprint()).collect();
        assert_ne!(af, bf);
    }

    #[test]
    fn duplicate_prone_stream_has_repeated_fingerprints() {
        let w = Workload::generate(7, 10, 3, 0.0);
        assert_eq!(w.submissions.len(), 10 * 4); // 10 unique × 4 submissions
        assert!(w.distinct_fingerprints() < w.submissions.len());
    }

    #[test]
    fn specialised_tasks_exceed_local_capability() {
        let w = Workload::generate(7, 50, 0, 1.0);
        // With specialised_frac=1.0 every task demands gguf the local agent lacks.
        assert_eq!(w.misroute_candidates(), w.submissions.len());
    }
}