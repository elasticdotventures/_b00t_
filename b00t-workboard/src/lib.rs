//! # b00t-workboard — minimal single-writer work-board (eval-gated seed)
//!
//! Implements the four transport-agnostic primitives from
//! `docs/COORDINATION-EVAL-PLAN.md` §1 on a **single-writer SQLite** board, so
//! dedup is *correct by construction* (a `PRIMARY KEY` on the task fingerprint
//! serialises claims — no consensus, no gossip, no lock-on-lock):
//!
//! | primitive | requirement it serves |
//! |---|---|
//! | `advertise(node, caps)`   | coordinate across specialised hardware |
//! | `claim(fingerprint, ttl)` | **avoid duplicated work** (atomic dedup) |
//! | `heartbeat` / `release`   | liveness — dead nodes' work is reclaimed |
//! | `match(caps)`             | route work to capable hardware |
//!
//! Everything here is a **spike candidate**, not gospel: the primitives are
//! implementation-agnostic, and the eval (`sim` + `tests/eval.rs`) decides what
//! earns its place. Rung 3 (cross-machine / real concurrency) and the Rung 4
//! transport bake-off live elsewhere; this crate proves the *logic* of Rungs 0-2.

pub mod board;
pub mod client;
pub mod metrics;
pub mod nats;
pub mod protocol;
pub mod race;
pub mod redis;
pub mod server;
pub mod sim;
pub mod workgen;

pub use board::{Board, ClaimResult, NodeInfo, TaskSpec};
pub use client::BoardClient;
pub use metrics::RunMetrics;
pub use nats::NatsWorkBoard;
pub use race::{RaceReport, run_race, run_race_with};
pub use redis::RedisWorkBoard;
pub use workgen::Workload;

/// The transport-agnostic primitive surface (COORDINATION-EVAL-PLAN.md §1).
///
/// 🤓 Both the local SQLite [`Board`] and a remote [`BoardClient`] implement
/// this, so the *same* eval logic runs in-process or across the network. The
/// Rung 4 bake-off swaps the backend behind this trait without touching the
/// workload, metrics, or agent logic (NRtW).
pub trait WorkBoard: Send + Sync {
    /// Register (or refresh) a node and the capabilities it can serve.
    fn advertise(&self, node: &NodeInfo) -> anyhow::Result<()>;
    /// Atomically try to take `fingerprint` for `node`. Exactly one winner.
    fn claim(&self, fingerprint: &str, node: &str, ttl_seconds: i64) -> anyhow::Result<ClaimResult>;
    /// Extend the lease on an in-flight claim (holder only).
    fn heartbeat(&self, fingerprint: &str, node: &str) -> anyhow::Result<bool>;
    /// Finish a claim: `completed` (done) or `released` (abandoned).
    fn release(&self, fingerprint: &str, node: &str, completed: bool) -> anyhow::Result<bool>;
    /// Nodes whose caps are a superset of `required_caps`.
    fn match_nodes(&self, required_caps: &[String]) -> anyhow::Result<Vec<NodeInfo>>;
}

impl WorkBoard for Board {
    fn advertise(&self, node: &NodeInfo) -> anyhow::Result<()> {
        board::Board::advertise(self, node)
    }
    fn claim(&self, fingerprint: &str, node: &str, ttl_seconds: i64) -> anyhow::Result<ClaimResult> {
        board::Board::claim(self, fingerprint, node, ttl_seconds)
    }
    fn heartbeat(&self, fingerprint: &str, node: &str) -> anyhow::Result<bool> {
        board::Board::heartbeat(self, fingerprint, node)
    }
    fn release(&self, fingerprint: &str, node: &str, completed: bool) -> anyhow::Result<bool> {
        board::Board::release(self, fingerprint, node, completed)
    }
    fn match_nodes(&self, required_caps: &[String]) -> anyhow::Result<Vec<NodeInfo>> {
        board::Board::match_nodes(self, required_caps)
    }
}