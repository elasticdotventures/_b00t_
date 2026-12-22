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
pub mod metrics;
pub mod sim;
pub mod workgen;

pub use board::{Board, ClaimResult, NodeInfo, TaskSpec};
pub use metrics::RunMetrics;
pub use workgen::Workload;