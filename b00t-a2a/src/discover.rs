//! Gossip ad board + the discovery loop — completes b00t Extension 1
//! (membership). [`crate::gossip::GossipTable`] decides *what* is live;
//! the board carries advertisements between processes; discovery verifies
//! every card (the agent is the source of truth) and classifies ghosts.
//!
//! Transport seam: [`AdBoard`] is the only thing that touches a wire.
//! v1 = [`FileBoard`] (zero-dep, atomic write+rename, hermetic, real
//! multi-process on one host). valkey (`HSET`/`HGETALL` on a single hash)
//! and NATS are drop-in replacements — no consumer changes. (No redis
//! client crate exists in this workspace, so v1 ships zero-dep by
//! evidence, not by omission.)

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};

use crate::gossip::{AdFrame, GossipTable, MemberAd};

/// Transport for membership advertisements.
pub trait AdBoard: Send + Sync {
    /// Publish (overwrite) one advertisement frame.
    fn publish(&self, frame: &AdFrame) -> Result<()>;
    /// All frames currently on the board (malformed entries skipped).
    fn poll(&self) -> Result<Vec<AdFrame>>;
}

/// Zero-dep file board: one `<agent_id>.json` per agent, atomic
/// write-then-rename. The directory is the namespace; any transport that
/// can move bytes can replace it.
#[derive(Debug, Clone)]
pub struct FileBoard {
    dir: PathBuf,
}

impl FileBoard {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The directory backing this board (for logs / diagnostics).
    pub fn dir(&self) -> &Path {
        self.dir.as_path()
    }
}

impl AdBoard for FileBoard {
    fn publish(&self, frame: &AdFrame) -> Result<()> {
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("create board dir {}", self.dir.display()))?;
        let json = serde_json::to_string(frame).context("serialize ad frame")?;
        // Atomic: write-then-rename (POSIX rename is atomic within a fs),
        // so pollers never observe a half-written ad.
        let final_path = self.dir.join(format!("{}.json", frame.ad.agent_id));
        let tmp_path = self.dir.join(format!("{}.json.tmp", frame.ad.agent_id));
        std::fs::write(&tmp_path, json).context("write ad frame")?;
        std::fs::rename(&tmp_path, &final_path).context("rename ad frame into place")?;
        Ok(())
    }

    fn poll(&self) -> Result<Vec<AdFrame>> {
        let mut frames = Vec::new();
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            // No board yet ≠ error: an empty view.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(frames),
            Err(e) => return Err(e).with_context(|| format!("read board dir {}", self.dir.display())),
        };
        for entry in entries.flatten() {
            let path = entry.path();
            // Only *.json frames (skips in-flight *.json.tmp and junk).
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let parsed = std::fs::read_to_string(&path)
                .with_context(|| format!("read {}", path.display()))
                .and_then(|s| {
                    serde_json::from_str::<AdFrame>(&s)
                        .with_context(|| format!("parse {}", path.display()))
                });
            match parsed {
                Ok(frame) => frames.push(frame),
                // Malformed entries are skipped, never fatal: one corrupt
                // file must not blind the whole board.
                Err(e) => {
                    eprintln!("board: skipping malformed ad at {e}");
                }
            }
        }
        Ok(frames)
    }
}

/// Publish this node's own advertisement, bumping seq on re-publish
/// (monotonic per agent, so consumers' seq dedup stays meaningful).
/// Board frames carry `hops: 0` — the board *is* the distribution;
/// there is nothing to re-gossip.
pub fn publish_self(
    board: &dyn AdBoard,
    agent_id: &str,
    role: &str,
    skill_ids: &[String],
    card_url: &str,
    ttl: Duration,
) -> Result<()> {
    let seq = board
        .poll()?
        .into_iter()
        .find(|f| f.ad.agent_id == agent_id)
        .map(|f| f.seq + 1)
        .unwrap_or(1);
    let ad = MemberAd {
        agent_id: agent_id.to_string(),
        role: role.to_string(),
        skills: skill_ids.to_vec(),
        card_url: card_url.to_string(),
        last_seen: SystemTime::now(),
        ttl,
    };
    board.publish(&AdFrame { ad, seq, hops: 0 })
}

/// One peer as seen by discovery: the ad, plus the verification result.
pub struct DiscoveredPeer {
    pub ad: MemberAd,
    /// `Some(_)` = live (card fetched through the standard resolver).
    pub card: Option<a2a::AgentCard>,
    /// Ghost reason (card fetch failed) — ghosts are observable, not silent.
    pub error: Option<String>,
}

impl DiscoveredPeer {
    pub fn is_live(&self) -> bool {
        self.card.is_some()
    }
}

/// The discovery loop: poll the board → fold ads through the salvaged
/// [`GossipTable`] (seq dedup + TTL staleness) → fetch each live ad's
/// AgentCard through the STANDARD `AgentCardResolver` (the agent is the
/// source of truth) → classify live vs ghost.
pub async fn discover(board: &dyn AdBoard, max_hops: u8) -> Result<Vec<DiscoveredPeer>> {
    use a2a_client::agent_card::AgentCardResolver;

    let frames = board.poll()?;
    let mut table = GossipTable::new(max_hops);
    for frame in frames {
        table.ingest(frame.ad, frame.seq, frame.hops);
    }
    // No self to exclude ("" matches no agent id); TTL staleness is
    // filtered here — expired ads never reach verification.
    let members = table.live_members("");

    let mut peers = Vec::with_capacity(members.len());
    for ad in members {
        // The anti-ghost property, enforced: a failed card fetch is an
        // observable GHOST with its reason, never a silent drop and never
        // a trusted registry row.
        let (card, error) = match AgentCardResolver::new(None).resolve(&ad.card_url).await {
            Ok(card) => (Some(card), None),
            Err(e) => (None, Some(e.to_string())),
        };
        peers.push(DiscoveredPeer { ad, card, error });
    }
    Ok(peers)
}