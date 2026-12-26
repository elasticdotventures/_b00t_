//! Epidemic (gossip) membership — **salvaged** from
//! `b00t-lib-chat/src/gossip.rs` (`GossipTable`), re-targeted so the
//! advertisement carries the agent's **A2A AgentCard URL** instead of a NATS
//! mesh subject.
//!
//! The b00t extension to A2A discovery: the standard resolves a card from a
//! *known* URL; gossip distributes *pointers to cards* epidemically
//! (bounded hop budget, no heartbeat storms), and the agent remains the
//! source of truth for its own card. A "ghost" — an ad whose card fetch
//! fails — is therefore observable at discovery time, not baked into a
//! mutable registry.
//!
//! Port notes: `ufo_types::Stereotyped` impl dropped (cosmetic); the
//! transport-agnostic property is preserved — this module has zero
//! transport dependencies; frames are [`AdFrame`] (serde) for whatever
//! wire carries them (in-process now, NATS/iroh later).

use std::collections::HashMap;
use std::time::{Duration, SystemTime};

/// A membership advertisement: who the agent is and where its A2A
/// AgentCard lives.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MemberAd {
    pub agent_id: String,
    pub role: String,
    pub skills: Vec<String>,
    /// Base URL of the agent's A2A endpoint; the card is fetched from
    /// `{card_url}/.well-known/agent-card.json` per the A2A standard.
    pub card_url: String,
    pub last_seen: SystemTime,
    pub ttl: Duration,
}

impl MemberAd {
    /// Whether this ad has expired relative to `now`.
    pub fn is_stale(&self, now: SystemTime) -> bool {
        match now.duration_since(self.last_seen) {
            // `last_seen` in the future (clock rollback) ⇒ untrustworthy.
            Err(_) => true,
            Ok(elapsed) => elapsed > self.ttl,
        }
    }
}

/// A wire frame carrying one advertisement with its sequence + hop budget.
/// Transport-agnostic: whatever carries bytes (channel, NATS, iroh) carries
/// this JSON.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AdFrame {
    pub ad: MemberAd,
    pub seq: u64,
    pub hops: u8,
}

/// One stored membership entry: the ad plus the advertiser's sequence.
#[derive(Debug, Clone)]
struct GossipMember {
    ad: MemberAd,
    seq: u64,
}

/// Transport-agnostic epidemic membership table.
///
/// `ingest` is the core decision: accept a received advertisement only if it
/// is newer than what we hold, and return the remaining hop budget so the
/// caller can re-advertise (bounded epidemic). `hops == 0` means "accept but
/// do not forward" — this is what stops the gossip from looping forever.
#[derive(Debug, Clone)]
pub struct GossipTable {
    max_hops: u8,
    members: HashMap<String, GossipMember>,
}

impl GossipTable {
    pub fn new(max_hops: u8) -> Self {
        Self {
            max_hops,
            members: HashMap::new(),
        }
    }

    pub fn max_hops(&self) -> u8 {
        self.max_hops
    }

    /// Ingest an incoming advertisement. Returns `Some(remaining_hops)` when
    /// the member was accepted as newer and should be re-gossiped, or `None`
    /// when it is stale/duplicate (do not forward).
    pub fn ingest(&mut self, ad: MemberAd, seq: u64, hops: u8) -> Option<u8> {
        match self.members.get(&ad.agent_id) {
            Some(existing) if existing.seq >= seq => return None,
            _ => {}
        }
        self.members.insert(
            ad.agent_id.clone(),
            GossipMember { ad, seq },
        );
        if hops == 0 {
            None
        } else {
            Some(hops - 1)
        }
    }

    /// Record a local (self-originated or non-propagating) presence update.
    pub fn insert_local(&mut self, ad: MemberAd, seq: u64) {
        self.members
            .insert(ad.agent_id.clone(), GossipMember { ad, seq });
    }

    /// Next sequence number for `agent_id` (previous + 1, or 1 if unseen).
    pub fn next_seq(&self, agent_id: &str) -> u64 {
        self.members
            .get(agent_id)
            .map(|m| m.seq + 1)
            .unwrap_or(1)
    }

    /// All live members (excluding self, excluding stale by TTL).
    pub fn live_members(&self, self_id: &str) -> Vec<MemberAd> {
        let now = SystemTime::now();
        self.members
            .values()
            .filter(|m| m.ad.agent_id != self_id && !m.ad.is_stale(now))
            .map(|m| m.ad.clone())
            .collect()
    }

    /// Number of live peers (excluding self, excluding stale).
    pub fn peer_count(&self, self_id: &str) -> usize {
        let now = SystemTime::now();
        self.members
            .values()
            .filter(|m| m.ad.agent_id != self_id && !m.ad.is_stale(now))
            .count()
    }
}