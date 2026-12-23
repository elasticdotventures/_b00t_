//! # b00t-a2a — A2A-compliant coordination: standard wire + b00t extensions
//!
//! The conversation layer is the **standard A2A v1 protocol** (official
//! `a2a-rs` SDK: `AgentCard` discovery, JSON-RPC/REST bindings, task
//! lifecycle, SSE streaming). Everything b00t-specific lives here as an
//! extension *on top* of the standard — see `docs/B00T-A2A-DESIGN.md`:
//!
//! - [`gossip`] — epidemic membership whose advertisements carry AgentCard
//!   URLs (salvaged from `b00t-lib-chat/src/gossip.rs`).
//! - [`lan_gossip`] — LAN gossip discovery over plain UDP (no Redis, no
//!   NATS): multicast announces + SWIM-style unicast anti-entropy, every
//!   card HMAC-signed with the shared hive key, expiring, generation-
//!   merged, SSRF-guarded card URLs.
//! - [`dedup`] — atomic claim gate over `b00t-workboard`'s `WorkBoard`
//!   (salvaged from Rungs 0-2): identical task ⇒ exactly one winner.
//!
//! Gates G1–G4 (and the G5 real-process leg) live in `tests/eval.rs`.

pub mod card;
pub mod dedup;
pub mod discover;
pub mod executor;
pub mod gossip;
pub mod lan_gossip;
pub mod server;

// Standard A2A surface, re-exported so consumers of this crate never import
// the wire types from anywhere else. (Modules `card`, `executor`, `server`
// land once the SDK surface is compile-verified — see design doc.)
pub use a2a;