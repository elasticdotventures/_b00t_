//! Claim/dedup gate — **salvaged** from `b00t-workboard` (Rungs 0-2).
//!
//! The workboard's `WorkBoard` trait gives PK-atomic claims over a shared
//! SQLite ledger (exactly one winner per fingerprint, WAL +
//! `synchronous=NORMAL`). This module wraps it as an *executor gate* for the
//! A2A layer: before an agent runs an incoming task, it fingerprints the
//! task (salvaged `TaskSpec::fingerprint` semantics: kind + caps + payload
//! hash) and claims it. Two agents presented with the identical task ⇒
//! exactly one winner; the loser reports the standard A2A outcome instead of
//! duplicating work.
//!
//! The standard wire carries the outcome (task status / message) — no custom
//! frames. This is the A2A *extension* for workload dedup across
//! capability-routed fleets, which the base protocol does not address.

use std::sync::Arc;

use b00t_workboard::{ClaimResult, TaskSpec, WorkBoard};
use sha2::{Digest, Sha256};

/// SHA-256 hex of an arbitrary input string (the task payload hash).
pub fn payload_hash(input: &str) -> String {
    let mut h = Sha256::new();
    h.update(input.as_bytes());
    h.finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Fingerprint a task for dedup: skill kind + required caps + payload hash,
/// with the workboard's canonicalisation (caps sorted ⇒ order never defeats
/// dedup). Salvaged from `b00t_workboard::TaskSpec::fingerprint`.
pub fn task_fingerprint(skill: &str, required_caps: &[String], payload: &str) -> String {
    TaskSpec {
        kind: skill.to_string(),
        required_caps: required_caps.to_vec(),
        payload_hash: payload_hash(payload),
    }
    .fingerprint()
}

/// An agent-side gate: every task execution must pass `try_claim` first.
pub struct ClaimGate {
    board: Arc<dyn WorkBoard>,
    node: String,
}

impl ClaimGate {
    pub fn new(board: Arc<dyn WorkBoard>, node: impl Into<String>) -> Self {
        Self {
            board,
            node: node.into(),
        }
    }

    /// The node id this gate claims as.
    pub fn node(&self) -> &str {
        &self.node
    }

    /// Atomically try to claim `fingerprint` for this gate's node. Exactly
    /// one claimant across all gates sharing the board gets
    /// [`ClaimResult::Winner`].
    pub fn try_claim(&self, fingerprint: &str, ttl_seconds: i64) -> anyhow::Result<ClaimResult> {
        self.board.claim(fingerprint, &self.node, ttl_seconds)
    }

    /// Finish a claim: `completed` (work done) or released (abandoned).
    pub fn finish(&self, fingerprint: &str, completed: bool) -> anyhow::Result<bool> {
        self.board.release(fingerprint, &self.node, completed)
    }
}