//! The single-writer SQLite work-board: the four primitives, dedup correct by
//! construction (a `PRIMARY KEY` on the fingerprint serialises claims).

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context, Result};
use rusqlite::{Connection, params, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A task as seen by the system. `fingerprint` is the dedup key: two identical
/// submissions (same kind, same required caps, same payload) collide.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskSpec {
    /// What kind of work this is (e.g. `summarize`, `compile`, `translate`).
    pub kind: String,
    /// Capabilities required to do it well (e.g. `["gguf"]`, `["gpu","ch0nky"]`).
    pub required_caps: Vec<String>,
    /// Distinguishes distinct tasks of the same kind (a content hash of the body).
    pub payload_hash: String,
}

impl TaskSpec {
    /// Stable dedup key. Caps are sorted so capability *order* never defeats dedup.
    pub fn fingerprint(&self) -> String {
        let mut caps = self.required_caps.clone();
        caps.sort();
        let mut h = Sha256::new();
        h.update(self.kind.as_bytes());
        h.update(b"\x1f");
        h.update(caps.join(",").as_bytes());
        h.update(b"\x1f");
        h.update(self.payload_hash.as_bytes());
        let digest = h.finalize();
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// A node that can do work, with the capabilities it advertises.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NodeInfo {
    pub id: String,
    pub caps: Vec<String>,
}

/// Outcome of an atomic `claim`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ClaimResult {
    /// We took the task — fresh, or reclaimed from an expired/released lease.
    Winner,
    /// Another node holds an in-flight lease → dedup says *skip*.
    AlreadyClaimed { node: String },
    /// The fingerprint was already completed → dedup says *skip*.
    AlreadyCompleted,
}

impl ClaimResult {
    pub fn is_winner(&self) -> bool {
        matches!(self, ClaimResult::Winner)
    }
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS nodes (
    id        TEXT PRIMARY KEY,
    caps      TEXT NOT NULL,          -- JSON array of capability strings
    last_seen INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS claims (
    fingerprint TEXT PRIMARY KEY,     -- 🤓 the dedup key: PK makes claims atomic
    node        TEXT NOT NULL,
    claimed_at  INTEGER NOT NULL,     -- unix seconds
    ttl_seconds INTEGER NOT NULL,
    status      TEXT NOT NULL         -- claimed | completed | released
);
CREATE INDEX IF NOT EXISTS idx_claims_status ON claims(status);
";

/// A single-writer work-board backed by one SQLite connection.
///
/// All writes go through a `Mutex`-serialised connection in `IMMEDIATE`
/// transactions, so concurrent claimants (threads, or separate processes on the
/// same file) observe exactly one winner per fingerprint.
pub struct Board {
    conn: Mutex<Connection>,
}

impl Board {
    /// Open (creating if needed) a board at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path.as_ref())
            .with_context(|| format!("open workboard db {}", path.as_ref().display()))?;
        Self::init(conn)
    }

    /// Open an in-memory board (for tests / single-process runs).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self> {
        // 🤓 Durability posture: dedup correctness comes from the PRIMARY KEY,
        // not from fsync — a claim lost to a power failure simply re-runs
        // (execution is idempotent), while an in-flight double-win can never
        // happen because the PK serialises it. So trade last-commits durability
        // for throughput:
        //   - WAL: readers never block the writer (and vice versa);
        //   - synchronous=NORMAL: fsync at checkpoints, not per commit — this
        //     was the difference between ~1ms and ~150ms claim RTT on a busy
        //     disk (Rung 3 three-node validation, 2026-12-22);
        //   - busy_timeout: concurrent processes wait on the write lock instead
        //     of erroring out.
        //
        // 🤓 Two load-bearing details for concurrent openers (grievance G-052,
        // diagnosed 2026-12-23 — the 32-thread race test failed both CI runs
        // of _b00t_#1387, then 2/20 locally after the first fix):
        //   1. Ordering: busy_timeout MUST be set before journal_mode = WAL,
        //      or the WAL switch races at the default timeout=0.
        //   2. Retry: the delete→WAL switch on a fresh DB upgrades locks, and
        //      N simultaneous openers deadlock — SQLite's deadlock avoidance
        //      returns SQLITE_BUSY *immediately*, bypassing busy_timeout
        //      entirely (reproduced: 32 racers, timeout=5000 set first, ~2%
        //      of trials fail in <10ms). A bounded backoff retry breaks the
        //      storm: once one opener wins the switch, WAL is persistent in
        //      the DB header and the pragma is a cheap no-op for everyone
        //      else.
        const PRAGMAS: &str = "PRAGMA busy_timeout = 5000;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;";
        let mut last_err = None;
        for attempt in 0..20u64 {
            match conn.execute_batch(PRAGMAS) {
                Ok(()) => {
                    last_err = None;
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(5 * (attempt + 1)));
                }
            }
        }
        if let Some(e) = last_err {
            return Err(e.into());
        }
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        // 🤓 Recover from poison instead of propagating: a panicked claimant
        // must not brick the board for everyone else (SQLite state is intact).
        self.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    // ── primitive: advertise ────────────────────────────────────────────────

    /// Register (or refresh) a node and the capabilities it can serve.
    pub fn advertise(&self, node: &NodeInfo) -> Result<()> {
        let caps = serde_json::to_string(&node.caps)?;
        let now = now_unix();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO nodes(id, caps, last_seen) VALUES(?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET caps=excluded.caps, last_seen=excluded.last_seen",
            params![node.id, caps, now],
        )?;
        Ok(())
    }

    /// List all advertised nodes.
    pub fn nodes(&self) -> Result<Vec<NodeInfo>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT id, caps FROM nodes ORDER BY id")?;
        let rows = stmt
            .query_map([], |r| {
                let id: String = r.get(0)?;
                let caps: String = r.get(1)?;
                Ok(NodeInfo {
                    id,
                    caps: serde_json::from_str(&caps).unwrap_or_default(),
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // ── primitive: match (capability routing) ───────────────────────────────

    /// Nodes whose advertised caps are a superset of `required_caps`.
    pub fn match_nodes(&self, required_caps: &[String]) -> Result<Vec<NodeInfo>> {
        let all = self.nodes()?;
        Ok(all
            .into_iter()
            .filter(|n| required_caps.iter().all(|c| n.caps.iter().any(|hc| hc == c)))
            .collect())
    }

    // ── primitive: claim (atomic dedup) ─────────────────────────────────────

    /// Atomically try to take `fingerprint` for `node`. Correct under
    /// concurrency: exactly one claimant returns [`ClaimResult::Winner`].
    pub fn claim(&self, fingerprint: &str, node: &str, ttl_seconds: i64) -> Result<ClaimResult> {
        self.claim_at(fingerprint, node, ttl_seconds, now_unix())
    }

    /// Time-injectable [`Board::claim`] (tests control `now` to exercise expiry).
    pub fn claim_at(
        &self,
        fingerprint: &str,
        node: &str,
        ttl_seconds: i64,
        now: i64,
    ) -> Result<ClaimResult> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        // Fast path: no existing row → we win atomically.
        let inserted = tx.execute(
            "INSERT INTO claims(fingerprint, node, claimed_at, ttl_seconds, status)
             VALUES(?1, ?2, ?3, ?4, 'claimed')
             ON CONFLICT(fingerprint) DO NOTHING",
            params![fingerprint, node, now, ttl_seconds],
        )?;
        if inserted > 0 {
            tx.commit()?;
            return Ok(ClaimResult::Winner);
        }

        // Conflict: inspect the existing lease and decide.
        let (holder, claimed_at, row_ttl, status): (String, i64, i64, String) = tx.query_row(
            "SELECT node, claimed_at, ttl_seconds, status FROM claims WHERE fingerprint=?1",
            params![fingerprint],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;

        let outcome = match status.as_str() {
            "completed" => ClaimResult::AlreadyCompleted,
            "released" => {
                // Abandoned lease → reclaim.
                tx.execute(
                    "UPDATE claims SET node=?2, claimed_at=?3, ttl_seconds=?4, status='claimed'
                     WHERE fingerprint=?1",
                    params![fingerprint, node, now, ttl_seconds],
                )?;
                ClaimResult::Winner
            }
            _ => {
                // status == 'claimed': in-flight unless expired.
                let expired = now.saturating_sub(claimed_at) > row_ttl;
                if expired {
                    tx.execute(
                        "UPDATE claims SET node=?2, claimed_at=?3, ttl_seconds=?4, status='claimed'
                         WHERE fingerprint=?1",
                        params![fingerprint, node, now, ttl_seconds],
                    )?;
                    ClaimResult::Winner
                } else {
                    ClaimResult::AlreadyClaimed { node: holder }
                }
            }
        };
        tx.commit()?;
        Ok(outcome)
    }

    // ── primitive: heartbeat / release (liveness) ───────────────────────────

    /// Extend the lease on an in-flight claim (only the holder may heartbeat).
    pub fn heartbeat(&self, fingerprint: &str, node: &str) -> Result<bool> {
        let conn = self.lock();
        let n = conn.execute(
            "UPDATE claims SET claimed_at=?3 WHERE fingerprint=?1 AND node=?2 AND status='claimed'",
            params![fingerprint, node, now_unix()],
        )?;
        Ok(n > 0)
    }

    /// Finish a claim: mark `completed` (done) or `released` (abandoned).
    pub fn release(&self, fingerprint: &str, node: &str, completed: bool) -> Result<bool> {
        let conn = self.lock();
        let status = if completed { "completed" } else { "released" };
        let n = conn.execute(
            "UPDATE claims SET status=?3 WHERE fingerprint=?1 AND node=?2 AND status='claimed'",
            params![fingerprint, node, status],
        )?;
        Ok(n > 0)
    }

    /// Fingerprints whose in-flight lease has expired (dead-node reclamation).
    pub fn reclaim_expired(&self) -> Result<Vec<String>> {
        let now = now_unix();
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT fingerprint FROM claims
             WHERE status='claimed' AND (?1 - claimed_at) > ttl_seconds",
        )?;
        let rows = stmt
            .query_map(params![now], |r| r.get(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?;
        Ok(rows)
    }

    /// How many claims sit in each status (for metrics / observability).
    pub fn claim_counts(&self) -> Result<std::collections::BTreeMap<String, i64>> {
        let conn = self.lock();
        let mut stmt =
            conn.prepare("SELECT status, COUNT(*) FROM claims GROUP BY status")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().collect())
    }
}

fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_is_stable_and_order_insensitive() {
        let a = TaskSpec {
            kind: "summarize".into(),
            required_caps: vec!["gguf".into(), "cpu".into()],
            payload_hash: "abc".into(),
        };
        let b = TaskSpec {
            kind: "summarize".into(),
            required_caps: vec!["cpu".into(), "gguf".into()], // swapped order
            payload_hash: "abc".into(),
        };
        assert_eq!(a.fingerprint(), b.fingerprint(), "cap order must not defeat dedup");
        let c = TaskSpec {
            payload_hash: "xyz".into(),
            ..a.clone()
        };
        assert_ne!(a.fingerprint(), c.fingerprint(), "distinct payload must differ");
    }

    #[test]
    fn advertise_and_match_routes_to_capable_nodes() {
        let board = Board::open_in_memory().unwrap();
        board
            .advertise(&NodeInfo { id: "sm3lly".into(), caps: vec!["gguf".into(), "cpu".into()] })
            .unwrap();
        board
            .advertise(&NodeInfo { id: "shinydgx".into(), caps: vec!["gpu".into(), "ch0nky".into()] })
            .unwrap();

        let gguf = board.match_nodes(&["gguf".into()]).unwrap();
        assert_eq!(gguf.len(), 1);
        assert_eq!(gguf[0].id, "sm3lly");

        let gpu = board.match_nodes(&["gpu".into(), "ch0nky".into()]).unwrap();
        assert_eq!(gpu.len(), 1);
        assert_eq!(gpu[0].id, "shinydgx");

        let nowhere = board.match_nodes(&["tpu".into()]).unwrap();
        assert!(nowhere.is_empty());
    }

    #[test]
    fn claim_winner_then_dedup() {
        let board = Board::open_in_memory().unwrap();
        let fp = "fp-1";
        assert!(board.claim(fp, "agent-a", 300).unwrap().is_winner());
        // Second claimant sees the in-flight lease → dedup.
        assert_eq!(
            board.claim(fp, "agent-b", 300).unwrap(),
            ClaimResult::AlreadyClaimed { node: "agent-a".into() }
        );
    }

    #[test]
    fn completed_claim_dedups() {
        let board = Board::open_in_memory().unwrap();
        let fp = "fp-done";
        board.claim(fp, "agent-a", 300).unwrap();
        board.release(fp, "agent-a", true).unwrap(); // completed
        assert_eq!(board.claim(fp, "agent-b", 300).unwrap(), ClaimResult::AlreadyCompleted);
    }

    #[test]
    fn expired_lease_is_reclaimed() {
        let board = Board::open_in_memory().unwrap();
        let fp = "fp-exp";
        // agent-a claimed at t=0 with a 10s TTL.
        board.claim_at(fp, "agent-a", 10, 0).unwrap();
        // At t=100 the lease is long expired → agent-b reclaims.
        assert!(board.claim_at(fp, "agent-b", 10, 100).unwrap().is_winner());
        // And the reclamation is visible: agent-c now sees agent-b's fresh lease.
        assert_eq!(
            board.claim_at(fp, "agent-c", 10, 100).unwrap(),
            ClaimResult::AlreadyClaimed { node: "agent-b".into() }
        );
    }

    #[test]
    fn released_lease_is_reclaimable() {
        let board = Board::open_in_memory().unwrap();
        let fp = "fp-rel";
        board.claim(fp, "agent-a", 300).unwrap();
        board.release(fp, "agent-a", false).unwrap(); // released (abandoned)
        assert!(board.claim(fp, "agent-b", 300).unwrap().is_winner());
    }

    /// 🤓 The load-bearing test: N *separate processes* (independent Board
    /// handles on the same file) racing to claim one fingerprint must produce
    /// exactly ONE winner. This is "dedup correct by construction" made real.
    #[test]
    fn concurrent_claim_yields_exactly_one_winner() {
        let dir = std::env::temp_dir().join(format!("workboard-race-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("race.sqlite");
        let path = db.to_str().unwrap().to_string();

        const N: usize = 32;
        let mut handles = Vec::new();
        for i in 0..N {
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                let board = Board::open(&path).unwrap();
                board.claim("contested-fp", &format!("node-{i}"), 300).unwrap()
            }));
        }
        let winners: Vec<_> = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|r| r.is_winner())
            .collect();
        assert_eq!(winners.len(), 1, "exactly one winner under a {N}-way race");
        let _ = std::fs::remove_dir_all(&dir);
    }
}