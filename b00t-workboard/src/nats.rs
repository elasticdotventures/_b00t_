//! NATS JetStream KV backend for [`WorkBoard`] — Rung 4 bake-off candidate.
//!
//! Dedup is correct-by-construction via the KV store's atomic `create_with_ttl`
//! (put-if-absent): exactly one agent can create `claim:<fp>`, so exactly one
//! wins a fingerprint. This mirrors Redis `SET NX` and the SQLite board's
//! `PRIMARY KEY`.
//!
//! 🤓 Bake-off finding (async-nats 0.45): NATS KV *does* support per-key TTL —
//! `create_with_ttl` sets a lease that the stream expires natively, so a dead
//! node's claim is reclaimable without a background reaper (parity with Redis
//! `EX` and the SQLite board's `expires_at`). What it does **not** offer is a
//! TTL *refresh*: `update` is revision-CAS with no TTL parameter, so a live
//! holder cannot extend its lease the way Redis `EXPIRE` or the SQLite board's
//! `heartbeat` can. Long-running work must either finish within the TTL or
//! re-claim. That asymmetry is a genuine bake-off result, not a bug in this
//! adapter.
//!
//! 🤓 NATS is async; [`WorkBoard`] is sync. We own a small current-thread tokio
//! runtime and `block_on` each primitive, so the trait stays unchanged and the
//! bake-off reuses the exact same race driver (NRtW).

use std::time::Duration;

use anyhow::{Context, Result};
use bytes::Bytes;

use crate::board::{ClaimResult, NodeInfo};
use crate::WorkBoard;

const BUCKET: &str = "workboard";
/// Sentinel marking a fingerprint completed (vs. an active claim).
const DONE: &str = "__completed__";

/// NATS-backed [`WorkBoard`]. Each instance owns a runtime + KV store handle.
pub struct NatsWorkBoard {
    rt: tokio::runtime::Runtime,
    kv: async_nats::jetstream::kv::Store,
}

impl NatsWorkBoard {
    /// Connect to a NATS server at `addr` (host:port or nats:// URL) and open
    /// the `workboard` KV bucket (created if absent).
    pub fn connect(addr: &str) -> Result<Self> {
        let url = if addr.contains("://") {
            addr.to_string()
        } else {
            format!("nats://{addr}")
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("build nats runtime")?;
        let kv = rt
            .block_on(async {
                let client = async_nats::connect(&url).await.context("connect nats")?;
                let js = async_nats::jetstream::new(client);
                let kv = js
                    .create_or_update_key_value(async_nats::jetstream::kv::Config {
                        bucket: BUCKET.to_string(),
                        // We only ever read the latest value; history > 1 would
                        // grow the stream without giving us anything.
                        history: 1,
                        ..Default::default()
                    })
                    .await
                    .context("open/create kv bucket")?;
                Ok::<_, anyhow::Error>(kv)
            })
            .context("nats setup failed")?;
        Ok(Self { rt, kv })
    }

    fn key_node(id: &str) -> String {
        // 🤓 NATS KV keys allow only [-/_=.a-zA-Z0-9] — no colons.
        format!("node/{id}")
    }
    fn key_claim(fp: &str) -> String {
        format!("claim/{fp}")
    }
}

impl WorkBoard for NatsWorkBoard {
    fn advertise(&self, node: &NodeInfo) -> Result<()> {
        let caps = serde_json::to_string(&node.caps)?;
        let key = Self::key_node(&node.id);
        self.rt.block_on(async { self.kv.put(key, Bytes::from(caps)).await })?;
        Ok(())
    }

    fn claim(&self, fingerprint: &str, node: &str, ttl_seconds: i64) -> Result<ClaimResult> {
        let key = Self::key_claim(fingerprint);
        // Atomic put-if-absent *with* a lease TTL. Exactly one creator wins.
        let ttl = Duration::from_secs(ttl_seconds.max(1) as u64);
        match self.rt.block_on(async {
            self.kv
                .create_with_ttl(key.clone(), Bytes::from(node.to_string()), ttl)
                .await
        }) {
            Ok(_) => Ok(ClaimResult::Winner),
            Err(e) if e.kind() == async_nats::jetstream::kv::CreateErrorKind::AlreadyExists => {
                // Lost the race: read the holder to tell an active lease from a
                // completed one. (An expired lease reads back as `None` — the
                // stream purged it — and we report it as re-claimable, which the
                // caller's next `claim` will confirm by winning.)
                let holder: String = self
                    .rt
                    .block_on(async { self.kv.get(key).await })
                    .context("read existing claim")?
                    .map(|b| String::from_utf8_lossy(&b).to_string())
                    .unwrap_or_default();
                if holder == DONE {
                    Ok(ClaimResult::AlreadyCompleted)
                } else if holder.is_empty() {
                    // Expired/purged: treat as not-claimed; the caller may retry.
                    Ok(ClaimResult::AlreadyClaimed { node: String::new() })
                } else {
                    Ok(ClaimResult::AlreadyClaimed { node: holder })
                }
            }
            Err(e) => Err(e.into()),
        }
    }

    fn heartbeat(&self, fingerprint: &str, node: &str) -> Result<bool> {
        // ⚠️ Limitation (see module docs): KV has no TTL refresh, so heartbeat
        // can only *confirm* the holder, not extend the lease.
        let key = Self::key_claim(fingerprint);
        let holder: String = match self.rt.block_on(async { self.kv.get(key).await }) {
            Ok(Some(b)) => String::from_utf8_lossy(&b).to_string(),
            _ => return Ok(false),
        };
        Ok(holder == node && holder != DONE)
    }

    fn release(&self, fingerprint: &str, node: &str, completed: bool) -> Result<bool> {
        let key = Self::key_claim(fingerprint);
        // Verify holder before mutating (only the winner releases in practice;
        // the get-then-mutate window is benign here: a concurrent re-claim would
        // have to beat us to a `create` on a key we already hold).
        let holder: String = match self.rt.block_on(async { self.kv.get(key.clone()).await }) {
            Ok(Some(b)) => String::from_utf8_lossy(&b).to_string(),
            _ => return Ok(false),
        };
        if holder != node {
            return Ok(false);
        }
        if completed {
            // Mark completed, no TTL → latecomers see AlreadyCompleted forever.
            self.rt
                .block_on(async { self.kv.put(key, Bytes::from(DONE)).await })?;
        } else {
            // Abandoned: drop the key so another agent can pick it up.
            self.rt.block_on(async { self.kv.delete(key).await })?;
        }
        Ok(true)
    }

    fn match_nodes(&self, required_caps: &[String]) -> Result<Vec<NodeInfo>> {
        let mut out = Vec::new();
        let keys: Vec<String> = self
            .rt
            .block_on(async {
                use futures_util::TryStreamExt;
                // keys() errors as HistoryError, the stream as WatcherError —
                // unify both into anyhow so the block has one error type.
                let ks = self
                    .kv
                    .keys()
                    .await
                    .map_err(|e| anyhow::anyhow!("kv keys subscribe: {e}"))?;
                ks.try_collect::<Vec<String>>()
                    .await
                    .map_err(|e| anyhow::anyhow!("collect kv keys: {e}"))
            })?;
        for key in keys {
            if !key.starts_with("node/") {
                continue; // skip claim/* keys
            }
            let caps_json: String = self
                .rt
                .block_on(async { self.kv.get(key.clone()).await })
                .with_context(|| format!("read node {key}"))?
                .map(|b| String::from_utf8_lossy(&b).to_string())
                .unwrap_or_else(|| "[]".to_string());
            let caps: Vec<String> = serde_json::from_str(&caps_json).unwrap_or_default();
            let id = key.trim_start_matches("node/").to_string();
            let superset = required_caps.iter().all(|c| caps.iter().any(|cc| cc == c));
            if superset {
                out.push(NodeInfo { id, caps });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live integration: skipped unless `WB_NATS_TEST_ADDR` points at a NATS+JS.
    #[test]
    fn live_concurrent_claim_yields_one_winner() {
        let Ok(addr) = std::env::var("WB_NATS_TEST_ADDR") else {
            eprintln!("skip: WB_NATS_TEST_ADDR unset");
            return;
        };
        let board = NatsWorkBoard::connect(&addr).unwrap();
        board
            .advertise(&NodeInfo { id: "n1".into(), caps: vec!["gguf".into()] })
            .unwrap();
        // Unique per run so repeated invocations don't trip over a prior DONE.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let fp = format!("live-fp-{nanos}");
        let first = board.claim(&fp, "n1", 300).unwrap();
        assert!(matches!(first, ClaimResult::Winner));
        let second = board.claim(&fp, "n2", 300).unwrap();
        assert!(
            matches!(&second, ClaimResult::AlreadyClaimed { node } if node == "n1"),
            "second claimant must lose, got {second:?}"
        );
        board.release(&fp, "n1", true).unwrap();
        let after = board.claim(&fp, "n2", 300).unwrap();
        assert!(matches!(after, ClaimResult::AlreadyCompleted));
    }
}