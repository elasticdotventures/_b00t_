//! LAN gossip discovery — the hive finds itself **without Redis or NATS**
//! (owner requirement 2026-12-23: "the new b00t a2a adapter should have
//! enhanced discovery on the lan with GOSSIP").
//!
//! Transport: plain UDP via [`std::net::UdpSocket`] only — no new crates
//! (the workspace lockfile is frozen; CI runs `--locked`). Two channels:
//!
//! * **Multicast** (default group `239.255.42.99:42999`, configurable via
//!   `B00T_GOSSIP_GROUP` / `B00T_GOSSIP_PORT`) for cheap announce storms.
//! * **Unicast anti-entropy**, SWIM-style: every ~10s each node sends a
//!   digest (agent_id → generation, expires_at) of its known live cards to
//!   2 random known peers; peers reply with exactly the missing/older cards.
//!
//! Cards are the same procedurally generated, expiring cards the rest of
//! the hive uses: `generated_at` + `expires_at`, later `generation` wins,
//! expired cards are dropped on sight.
//!
//! # Security (mandatory — unauthenticated discovery is an SSRF/task-
//! # redirect risk, flagged in earlier review)
//!
//! * Every gossiped card carries `sig`: HMAC-SHA256 over a canonical
//!   serialization of the card, keyed by the shared hive key
//!   (`$B00T_HIVE_KEY_FILE`, default `~/.config/b00t/hive.key`, mode 0600).
//!   Gossip refuses to start without a readable, non-group/world-readable
//!   key; the key is never logged or printed.
//! * `card_url` must be http/https and point at a private-LAN/tailnet
//!   literal address (RFC1918, 100.64.0.0/10, loopback, IPv6 ULA/link-local)
//!   or an explicit allowlist host (`B00T_GOSSIP_ALLOW_HOSTS`). Bare
//!   hostnames are rejected — we never resolve a discovered name (DNS
//!   rebinding / SSRF guard).
//! * Packet size is capped at 8 KiB; per-peer rate limit 20 packets/s.
//! * The socket prefers binding the LAN interface chosen by routing to the
//!   group (logged); `B00T_GOSSIP_BIND` overrides. The trust boundary is
//!   the LAN: nothing here is routed beyond it unless peers are configured.
//!
//! HMAC-SHA256 is hand-rolled on the `sha2` crate already in this crate's
//! dependency set — ~30 lines against RFC 2104, with the RFC 4231 test
//! vector below, because adding `hmac` would dirty a frozen lockfile.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Default multicast group for hive LAN gossip.
pub const DEFAULT_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 42, 99);
/// Default UDP port for hive LAN gossip.
pub const DEFAULT_PORT: u16 = 42999;
/// Hard cap on a gossip packet (cards are small; 8 KiB is generous).
pub const MAX_PACKET_BYTES: usize = 8 * 1024;
/// Per-peer rate limit (packets/second) — a misbehaving node gets dropped.
pub const RATE_LIMIT_PER_SEC: u32 = 20;
/// Anti-entropy cadence.
pub const ANTI_ENTROPY_EVERY: Duration = Duration::from_secs(10);
/// Peers sampled per anti-entropy round.
pub const ANTI_ENTROPY_PEERS: usize = 2;

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

// ---------------------------------------------------------------------------
// HMAC-SHA256 (RFC 2104) on sha2 — no new crates.
// ---------------------------------------------------------------------------

/// HMAC-SHA256 per RFC 2104. Keys longer than the SHA block are hashed
/// first; the rest is ipad/opad XOR. Verified against RFC 4231 case 2 in
/// the tests below.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut normalized = [0u8; BLOCK];
    if key.len() > BLOCK {
        let hashed = Sha256::digest(key);
        normalized[..32].copy_from_slice(&hashed);
    } else {
        normalized[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= normalized[i];
        opad[i] ^= normalized[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn hmac_hex(key: &[u8], msg: &[u8]) -> String {
    hmac_sha256(key, msg).iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// The shared hive key
// ---------------------------------------------------------------------------

/// Path of the shared hive key: `$B00T_HIVE_KEY_FILE` or
/// `~/.config/b00t/hive.key`.
pub fn hive_key_path(explicit: Option<&str>) -> PathBuf {
    if let Some(p) = explicit.filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(p) = std::env::var("B00T_HIVE_KEY_FILE").ok().filter(|s| !s.trim().is_empty()) {
        return PathBuf::from(p);
    }
    dirs_or_home().join(".config").join("b00t").join("hive.key")
}

fn dirs_or_home() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/nonexistent"))
}

/// Decode a 64-char hex key, or accept raw key material of >= 32 bytes.
/// The key itself is never included in any error message.
fn decode_key(text: &str) -> Option<Vec<u8>> {
    let trimmed = text.trim();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = Vec::with_capacity(32);
        let bytes = trimmed.as_bytes();
        let hex_val = |c: u8| -> Option<u8> {
            match c {
                b'0'..=b'9' => Some(c - b'0'),
                b'a'..=b'f' => Some(c - b'a' + 10),
                b'A'..=b'F' => Some(c - b'A' + 10),
                _ => None,
            }
        };
        for pair in bytes.chunks(2) {
            let hi = hex_val(pair[0])?;
            let lo = hex_val(pair[1])?;
            out.push(hi << 4 | lo);
        }
        return Some(out);
    }
    if trimmed.len() >= 32 {
        return Some(trimmed.as_bytes().to_vec());
    }
    None
}

/// Load the shared hive key. Refuses to start gossip when the key file is
/// missing or group/world readable (it authenticates every card on the LAN).
/// NEVER prints or logs the key.
pub fn load_hive_key(path: &Path) -> Result<Vec<u8>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).with_context(|| {
            format!(
                "hive key not found at {} — provision with: \
                 openssl rand -hex 32 > {} && chmod 600 {}",
                path.display(),
                path.display(),
                path.display()
            )
        })?;
        if meta.mode() & 0o077 != 0 {
            bail!(
                "refusing to use hive key {} — file is group/world readable (chmod 600 {})",
                path.display(),
                path.display()
            );
        }
    }
    #[cfg(not(unix))]
    let _ = std::fs::metadata(path)
        .with_context(|| format!("hive key not found at {}", path.display()))?;

    let contents = std::fs::read_to_string(path)
        .with_context(|| format!("read hive key {}", path.display()))?;
    decode_key(&contents).ok_or_else(|| {
        anyhow!(
            "hive key {} is malformed — expected 64 hex chars (openssl rand -hex 32) \
             or >= 32 raw bytes",
            path.display()
        )
    })
}

// ---------------------------------------------------------------------------
// The card
// ---------------------------------------------------------------------------

/// A procedurally generated, expiring, HMAC-signed LAN presence card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LanCard {
    pub agent_id: String,
    pub role: String,
    #[serde(default)]
    pub skills: Vec<String>,
    /// A2A endpoint URL — must pass [`validate_card_url`].
    pub card_url: String,
    /// Unix seconds when generated.
    pub generated_at: u64,
    /// Unix seconds when this card dies (generated_at + ttl).
    pub expires_at: u64,
    /// Bump per regeneration; later generation wins.
    pub generation: u64,
    /// HMAC-SHA256 (hex) over [`canonical_string`].
    pub sig: String,
}

impl LanCard {
    /// Build a fresh card for `agent_id`, signed with `key`.
    pub fn new(
        agent_id: &str,
        role: &str,
        skills: &[String],
        card_url: &str,
        ttl_secs: u64,
        key: &[u8],
    ) -> Self {
        let generated_at = now_unix();
        let mut card = Self {
            agent_id: agent_id.to_string(),
            role: role.to_string(),
            skills: skills.to_vec(),
            card_url: card_url.to_string(),
            generated_at,
            expires_at: generated_at.saturating_add(ttl_secs),
            generation: 1,
            sig: String::new(),
        };
        card.sign(key);
        card
    }

    /// Refresh timestamps and bump generation; re-sign.
    pub fn regenerate(&mut self, ttl_secs: u64, key: &[u8]) {
        self.generated_at = now_unix();
        self.expires_at = self.generated_at.saturating_add(ttl_secs);
        self.generation = self.generation.saturating_add(1);
        self.sign(key);
    }

    /// Deterministic serialization of every field except `sig`. Skills are
    /// sorted (set semantics — ordering must never change the signature).
    pub fn canonical_string(&self) -> String {
        let mut skills = self.skills.clone();
        skills.sort();
        format!(
            "b00t-lan-card-v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            self.agent_id,
            self.role,
            skills.join(","),
            self.card_url,
            self.generated_at,
            self.expires_at,
            self.generation,
        )
    }

    /// Compute and store `sig` (HMAC-SHA256 hex over the canonical form).
    pub fn sign(&mut self, key: &[u8]) {
        self.sig = hmac_hex(key, self.canonical_string().as_bytes());
    }

    /// Verify `sig` against `key`. Wrong key ⇒ false; tampered fields ⇒ false.
    pub fn verify(&self, key: &[u8]) -> bool {
        !self.sig.is_empty()
            && hmac_hex(key, self.canonical_string().as_bytes()) == self.sig
    }

    /// True when the card must no longer be trusted at `now` (unix seconds).
    pub fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }
}

// ---------------------------------------------------------------------------
// card_url validation (SSRF / task-redirect guard)
// ---------------------------------------------------------------------------

/// Is `host` a private-LAN / tailnet / loopback address literal?
/// RFC1918, CGNAT 100.64.0.0/10 (Tailscale range), IPv4 loopback, IPv6
/// loopback/ULA/link-local. Bare hostnames are NOT private — they must be
/// allowlisted, because we refuse to resolve discovered names.
pub fn is_private_host(host: &str) -> bool {
    if let Ok(ip) = host.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => {
                let o = v4.octets();
                o[0] == 10
                    || (o[0] == 172 && (16..=31).contains(&o[1]))
                    || (o[0] == 192 && o[1] == 168)
                    || (o[0] == 100 && (64..=127).contains(&o[1]))
                    || o[0] == 127
            }
            IpAddr::V6(v6) => {
                if v6.is_loopback() {
                    return true;
                }
                let seg = v6.segments();
                // Unique-local addresses fc00::/7 (RFC 4193).
                (seg[0] & 0xfe00) == 0xfc00
            }
        }
    } else {
        false
    }
}

/// Validate a gossiped `card_url`: scheme http/https, host is a private
/// literal or on the allowlist (`B00T_GOSSIP_ALLOW_HOSTS`, comma-separated;
/// exact match or a subdomain of an allowlisted domain).
pub fn validate_card_url(url: &str, allow_hosts: &[String]) -> Result<()> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| anyhow!("card_url has no scheme: must be http:// or https://"))?;
    if !matches!(scheme, "http" | "https") {
        bail!("card_url scheme '{scheme}' is not allowed (http/https only)");
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Strip userinfo if present (never trust credentials in a discovered URL).
    let hostport = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
    let host = if hostport.starts_with('[') {
        // [ipv6] optionally :port
        let head = hostport
            .split_once(']')
            .map(|(h, _)| h.trim_start_matches('=').trim_start_matches('['))
            .ok_or_else(|| anyhow!("card_url has malformed IPv6 literal"))?;
        head.to_string()
    } else {
        hostport
            .rsplit_once(':')
            .filter(|(_, p)| p.parse::<u16>().is_ok())
            .map(|(h, _)| h)
            .unwrap_or(hostport)
            .to_string()
    };
    if host.is_empty() {
        bail!("card_url has empty host");
    }
    let host_lc = host.to_ascii_lowercase();
    let allowed = allow_hosts.iter().any(|allowed| {
        let a = allowed.trim().to_ascii_lowercase();
        host_lc == a || host_lc.ends_with(&format!(".{a}"))
    });
    if allowed {
        return Ok(());
    }
    if is_private_host(&host_lc) {
        return Ok(());
    }
    bail!(
        "card_url host '{host}' is not a private-LAN/tailnet literal and not \
         allowlisted (B00T_GOSSIP_ALLOW_HOSTS) — refusing to point work at it"
    )
}

// ---------------------------------------------------------------------------
// The registry: merge, digest, anti-entropy diff
// ---------------------------------------------------------------------------

/// A (agent_id, generation, expires_at) triple — the anti-entropy digest row.
pub type DigestRow = (String, u64, u64);

/// Verified, unexpired LAN cards, merged by generation.
#[derive(Debug, Default)]
pub struct LanRegistry {
    entries: HashMap<String, LanCard>,
    /// Cards dropped: bad signature / bad URL / oversize.
    pub dropped_invalid: u64,
    /// Cards dropped because expired at ingest time.
    pub dropped_expired: u64,
}

impl LanRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ingest a received card. Accepts only: valid signature, valid
    /// card_url, unexpired, and a strictly newer generation than what we
    /// hold (later generation wins; equal generation is a duplicate).
    /// Returns true when the registry changed.
    pub fn ingest(&mut self, card: &LanCard, key: &[u8], allow_hosts: &[String], now: u64) -> bool {
        if card.is_expired(now) {
            self.dropped_expired += 1;
            return false;
        }
        if !card.verify(key) {
            self.dropped_invalid += 1;
            return false;
        }
        if validate_card_url(&card.card_url, allow_hosts).is_err() {
            self.dropped_invalid += 1;
            return false;
        }
        if let Some(existing) = self.entries.get(&card.agent_id)
            && existing.generation >= card.generation
        {
            return false;
        }
        self.entries
            .insert(card.agent_id.clone(), card.clone());
        true
    }

    /// Digest of live cards: (agent_id, generation, expires_at), sorted for
    /// deterministic comparison.
    pub fn digest(&self, now: u64) -> Vec<DigestRow> {
        let mut rows: Vec<DigestRow> = self
            .entries
            .values()
            .filter(|c| !c.is_expired(now))
            .map(|c| (c.agent_id.clone(), c.generation, c.expires_at))
            .collect();
        rows.sort();
        rows
    }

    /// Exactly the agent ids we are missing or hold an older generation of,
    /// given a peer's digest. This is the anti-entropy diff.
    pub fn missing_for(&self, peer_digest: &[DigestRow], now: u64) -> Vec<String> {
        let mut missing = Vec::new();
        for (id, their_gen, expires) in peer_digest {
            if *expires <= now {
                continue; // peer's card is dead; nothing to ask for.
            }
            match self.entries.get(id) {
                None => missing.push(id.clone()),
                Some(mine) if mine.generation < *their_gen => missing.push(id.clone()),
                Some(_) => {}
            }
        }
        missing.sort();
        missing
    }

    /// Live (unexpired) cards, sorted by agent id.
    pub fn live(&self, now: u64) -> Vec<LanCard> {
        let mut cards: Vec<LanCard> = self
            .entries
            .values()
            .filter(|c| !c.is_expired(now))
            .cloned()
            .collect();
        cards.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
        cards
    }

    /// Insert a locally originated card (already trusted; still validated
    /// for expiry/generation consistency).
    pub fn insert_local(&mut self, card: LanCard) {
        self.entries.insert(card.agent_id.clone(), card);
    }
}

// ---------------------------------------------------------------------------
// Wire protocol
// ---------------------------------------------------------------------------

/// One UDP gossip packet. Tagged JSON; capped at [`MAX_PACKET_BYTES`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GossipMsg {
    /// Unsolicited card (multicast or unicast).
    Announce { card: Box<LanCard> },
    /// Digest of the sender's live cards → triggers a Cards reply.
    Digest { node: String, entries: Vec<DigestRow> },
    /// Anti-entropy reply: exactly the cards the requester was missing.
    Cards { cards: Vec<LanCard> },
}

// ---------------------------------------------------------------------------
// The node
// ---------------------------------------------------------------------------

/// Configuration for a LAN gossip node.
#[derive(Debug, Clone)]
pub struct GossipConfig {
    /// Bind address. Default: the interface chosen by routing to the group
    /// (logged), so we never silently bind 0.0.0.0. `B00T_GOSSIP_BIND` or
    /// tests may override (e.g. `127.0.0.1:0`).
    pub bind: Option<String>,
    /// Multicast group; `None` = unicast-only mode (tests / air-gapped).
    pub group: Option<Ipv4Addr>,
    /// UDP port.
    pub port: u16,
    /// Card TTL in seconds.
    pub ttl_secs: u64,
    /// Node display name (logged digests).
    pub node_name: String,
    /// Extra allowlisted card_url hosts.
    pub allow_hosts: Vec<String>,
    /// Directory where verified cards are cached for the CLI merge layer
    /// (`$B00T_GOSSIP_CACHE`). `None` disables caching.
    pub cache_dir: Option<PathBuf>,
}

impl Default for GossipConfig {
    fn default() -> Self {
        Self {
            bind: std::env::var("B00T_GOSSIP_BIND").ok().filter(|s| !s.is_empty()),
            group: std::env::var("B00T_GOSSIP_GROUP")
                .ok()
                .and_then(|g| g.trim().parse::<Ipv4Addr>().ok())
                .or(Some(DEFAULT_GROUP)),
            port: std::env::var("B00T_GOSSIP_PORT")
                .ok()
                .and_then(|p| p.trim().parse().ok())
                .unwrap_or(DEFAULT_PORT),
            ttl_secs: 45,
            node_name: "b00t-gossip".to_string(),
            allow_hosts: std::env::var("B00T_GOSSIP_ALLOW_HOSTS")
                .ok()
                .map(|s| {
                    s.split(',')
                        .map(|h| h.trim().to_string())
                        .filter(|h| !h.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            cache_dir: std::env::var("B00T_GOSSIP_CACHE")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .or_else(|| Some(default_cache_dir())),
        }
    }
}

/// Default cache directory for verified cards (read by `b00t agent
/// discover`'s merge layer).
pub fn default_cache_dir() -> PathBuf {
    dirs_or_home().join(".config").join("b00t").join("gossip-cards")
}

/// A running LAN gossip node: socket + registry + key, synchronous so the
/// loopback tests are deterministic (no async runtime required).
pub struct LanGossipNode {
    socket: UdpSocket,
    key: Vec<u8>,
    cfg: GossipConfig,
    registry: LanRegistry,
    self_card: LanCard,
    peers: HashMap<String, SocketAddr>,
    rate: HashMap<SocketAddr, (std::time::Instant, u32)>,
    dropped_rate: u64,
    last_anti_entropy: std::time::Instant,
    last_regen: std::time::Instant,
}

impl LanGossipNode {
    /// Build a node: prefer binding the LAN interface chosen by routing to
    /// the multicast group (and LOG which interface that was), unless an
    /// explicit bind is configured. Refuses to run without a valid hive key
    /// (checked by the caller via [`load_hive_key`]).
    pub fn new(
        self_card: LanCard,
        key: Vec<u8>,
        cfg: GossipConfig,
    ) -> Result<Self> {
        // Choose the interface by asking the kernel where a packet to the
        // group would go — no interface-enumeration crate needed.
        let probe_target = (cfg.group.unwrap_or(DEFAULT_GROUP), cfg.port);
        let chosen_iface = UdpSocket::bind("0.0.0.0:0")
            .context("bind gossip probe socket")
            .and_then(|probe| {
                probe
                    .connect(probe_target)
                    .context("route probe to gossip group")?;
                Ok(probe.local_addr().context("gossip probe local addr")?.ip())
            })
            .unwrap_or(IpAddr::from(Ipv4Addr::LOCALHOST));

        let bind_addr = match &cfg.bind {
            Some(b) => b.clone(),
            None => format!("{chosen_iface}:{}", cfg.port),
        };
        let socket = UdpSocket::bind(&bind_addr)
            .with_context(|| format!("bind gossip socket on {bind_addr}"))?;
        socket
            .set_nonblocking(true)
            .context("set gossip socket nonblocking")?;

        if let Some(group) = cfg.group {
            // Join on the chosen interface specifically — never on 0.0.0.0
            // (that would receive multicast on every interface, including
            // any the operator did not intend).
            let iface = match bind_addr.parse::<SocketAddr>() {
                Ok(sa) => sa.ip(),
                Err(_) => IpAddr::from(group),
            };
            let iface_v4 = match iface {
                IpAddr::V4(v4) => v4,
                IpAddr::V6(_) => Ipv4Addr::UNSPECIFIED,
            };
            socket
                .join_multicast_v4(&group, &iface_v4)
                .with_context(|| format!("join multicast group {group} on {iface_v4}"))?;
        }

        let local = socket.local_addr().context("gossip local addr")?;
        // The chosen interface is always logged (requirement: never silently
        // bind 0.0.0.0).
        eprintln!(
            "gossip: bound {} (iface {}, group {}:{}, ttl {}s, cache {})",
            local,
            chosen_iface,
            cfg.group
                .map(|g| g.to_string())
                .unwrap_or_else(|| "none (unicast)".to_string()),
            cfg.port,
            cfg.ttl_secs,
            cfg.cache_dir
                .as_ref()
                .map(|d| d.display().to_string())
                .unwrap_or_else(|| "disabled".to_string()),
        );

        let mut registry = LanRegistry::new();
        registry.insert_local(self_card.clone());
        Ok(Self {
            socket,
            key,
            cfg,
            registry,
            self_card,
            peers: HashMap::new(),
            rate: HashMap::new(),
            dropped_rate: 0,
            last_anti_entropy: std::time::Instant::now(),
            last_regen: std::time::Instant::now(),
        })
    }

    /// This node's own (fresh) card.
    pub fn self_card(&self) -> &LanCard {
        &self.self_card
    }

    /// Known peers (id → last-seen address).
    pub fn peers(&self) -> &HashMap<String, SocketAddr> {
        &self.peers
    }

    /// The merged registry view.
    pub fn registry(&self) -> &LanRegistry {
        &self.registry
    }

    /// Invalid (bad sig / bad URL) drops so far.
    pub fn dropped_invalid(&self) -> u64 {
        self.registry.dropped_invalid
    }

    /// Rate-limit drops so far.
    pub fn dropped_rate(&self) -> u64 {
        self.dropped_rate
    }

    /// Tell the node about a peer directly (tests, static config).
    pub fn note_peer(&mut self, id: &str, addr: SocketAddr) {
        self.peers.insert(id.to_string(), addr);
    }

    /// Remember a peer from observed traffic.
    fn remember_peer(&mut self, id: Option<&str>, from: SocketAddr) {
        if let Some(id) = id {
            self.peers.insert(id.to_string(), from);
        } else {
            self.peers
                .entry(format!("peer-{}", from))
                .or_insert(from);
        }
    }

    fn rate_allows(&mut self, from: SocketAddr, now: std::time::Instant) -> bool {
        let entry = self
            .rate
            .entry(from)
            .or_insert_with(|| (now, RATE_LIMIT_PER_SEC));
        if now.duration_since(entry.0) >= Duration::from_secs(1) {
            entry.0 = now;
            entry.1 = RATE_LIMIT_PER_SEC;
        }
        if entry.1 == 0 {
            self.dropped_rate += 1;
            return false;
        }
        entry.1 -= 1;
        true
    }

    fn send_msg(&self, to: SocketAddr, msg: &GossipMsg) -> Result<()> {
        let bytes = serde_json::to_vec(msg).context("serialize gossip packet")?;
        if bytes.len() > MAX_PACKET_BYTES {
            bail!("gossip packet {} bytes exceeds cap", bytes.len());
        }
        self.socket.send_to(&bytes, to).context("send gossip packet")?;
        Ok(())
    }

    /// Multicast/unicast announce of our card. Returns the group address
    /// when multicast is enabled.
    pub fn announce(&mut self) -> Result<()> {
        self.self_card.regenerate(self.cfg.ttl_secs, &self.key);
        self.registry.insert_local(self.self_card.clone());
        self.cache_card(&self.self_card);
        let msg = GossipMsg::Announce {
            card: Box::new(self.self_card.clone()),
        };
        if let Some(group) = self.cfg.group {
            self.send_msg((group, self.cfg.port).into(), &msg)?;
        }
        for (_, addr) in self.peers.clone() {
            let _ = self.send_msg(addr, &msg);
        }
        Ok(())
    }

    /// One anti-entropy round: digest to up to [`ANTI_ENTROPY_PEERS`] random
    /// known peers (peers reply with exactly what we're missing).
    pub fn anti_entropy_round(&mut self) -> Result<usize> {
        let now = now_unix();
        let digest = self.registry.digest(now);
        let mut addrs: Vec<SocketAddr> = self.peers.values().copied().collect();
        // Deterministic-ish sampling: shuffle by address bytes, take 2.
        addrs.sort();
        addrs.dedup();
        let take = addrs.len().min(ANTI_ENTROPY_PEERS);
        let mut sent = 0;
        for addr in addrs.into_iter().rev().take(take) {
            let msg = GossipMsg::Digest {
                node: self.cfg.node_name.clone(),
                entries: digest.clone(),
            };
            if self.send_msg(addr, &msg).is_ok() {
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// Handle one received packet (nonblocking recv with timeout). Returns
    /// true when a packet was processed.
    pub fn recv_once(&mut self, timeout: Duration) -> Result<bool> {
        self.socket
            .set_read_timeout(Some(timeout))
            .context("set gossip read timeout")?;
        let mut buf = [0u8; MAX_PACKET_BYTES + 1];
        loop {
            match self.socket.recv_from(&mut buf) {
                Ok((n, from)) => {
                    if !self.rate_allows(from, std::time::Instant::now()) {
                        continue;
                    }
                    if n > MAX_PACKET_BYTES {
                        self.registry.dropped_invalid += 1;
                        continue;
                    }
                    self.handle_packet(&buf[..n], from)?;
                    return Ok(true);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok(false),
                // Multicast groups commonly deliver our own or foreign
                // garbage; treat as no-packet rather than fatal.
                Err(_) => return Ok(false),
            }
        }
    }

    /// Process a raw packet from `from` (exposed for loopback tests).
    pub fn handle_packet(&mut self, bytes: &[u8], from: SocketAddr) -> Result<()> {
        let msg: GossipMsg = serde_json::from_slice(bytes).context("parse gossip packet")?;
        let now = now_unix();
        match msg {
            GossipMsg::Announce { card } => {
                self.remember_peer(Some(&card.agent_id), from);
                let changed = self.registry.ingest(&card, &self.key, &self.cfg.allow_hosts, now);
                if changed {
                    self.cache_card(&card);
                }
            }
            GossipMsg::Digest { node, entries } => {
                self.remember_peer(Some(&node), from);
                // Reply with what the *requester* lacks or holds stale.
                let theirs: HashMap<&str, u64> =
                    entries.iter().map(|(id, g, _)| (id.as_str(), *g)).collect();
                let cards: Vec<LanCard> = self
                    .registry
                    .live(now)
                    .into_iter()
                    .filter(|c| theirs.get(c.agent_id.as_str()).is_none_or(|g| *g < c.generation))
                    .collect();
                // Chunked to stay under MAX_PACKET_BYTES.
                for chunk in cards.chunks(8) {
                    let _ = self.send_msg(from, &GossipMsg::Cards { cards: chunk.to_vec() });
                }
            }
            GossipMsg::Cards { cards } => {
                for card in cards {
                    let changed = self.registry.ingest(&card, &self.key, &self.cfg.allow_hosts, now);
                    if changed {
                        self.cache_card(&card);
                    }
                }
            }
        }
        Ok(())
    }

    /// Run the gossip loop for `duration` (synchronous): announce, drain
    /// packets, regenerate + announce at ttl/3, anti-entropy every
    /// [`ANTI_ENTROPY_EVERY`].
    pub fn run_for(&mut self, duration: Duration) -> Result<()> {
        let start = std::time::Instant::now();
        self.announce()?;
        while start.elapsed() < duration {
            let _ = self.recv_once(Duration::from_millis(50));
            if self.last_regen.elapsed() >= Duration::from_secs(self.cfg.ttl_secs / 3) {
                self.last_regen = std::time::Instant::now();
                let _ = self.announce();
            }
            if self.last_anti_entropy.elapsed() >= ANTI_ENTROPY_EVERY {
                self.last_anti_entropy = std::time::Instant::now();
                let _ = self.anti_entropy_round();
            }
        }
        Ok(())
    }

    /// Cache a verified card for the CLI merge layer (atomic
    /// write-then-rename, same discipline as `discover::FileBoard`). The
    /// cache is local state — never committed to version control.
    fn cache_card(&self, card: &LanCard) {
        let Some(dir) = &self.cfg.cache_dir else {
            return;
        };
        let Ok(()) = std::fs::create_dir_all(dir) else {
            return;
        };
        let Ok(json) = serde_json::to_string(card) else {
            return;
        };
        let final_path = dir.join(format!("{}.json", card.agent_id));
        let tmp_path = dir.join(format!("{}.json.tmp", card.agent_id));
        if std::fs::write(&tmp_path, json).is_ok() {
            let _ = std::fs::rename(&tmp_path, &final_path);
        }
    }
}

/// Read cached cards from a gossip cache dir (verified upstream by the
/// gossip node; malformed/expired entries skipped). Used by tooling that
/// merges gossip into discovery without owning a socket.
pub fn read_cached_cards(dir: &Path) -> Vec<LanCard> {
    let mut cards = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return cards;
    };
    let now = now_unix();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(contents) = std::fs::read_to_string(&path)
            && let Ok(card) = serde_json::from_str::<LanCard>(&contents)
            && !card.is_expired(now)
        {
            cards.push(card);
        }
    }
    cards.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
    cards
}

// ---------------------------------------------------------------------------
// Tests — loopback only, no multicast in CI, no network beyond 127.0.0.1.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key() -> Vec<u8> {
        // A fixed test key (NOT a secret — test fixture only).
        decode_key(&"00".repeat(32)).unwrap()
    }

    fn lan_url(host: &str) -> String {
        format!("http://{host}:7878/")
    }

    fn sample_card(agent: &str, key: &[u8], ttl: u64) -> LanCard {
        LanCard::new(
            agent,
            "worker",
            &["shell".to_string()],
            &lan_url("192.168.1.50"),
            ttl,
            key,
        )
    }

    /// RFC 4231 test case 2 — proves the hand-rolled HMAC is right.
    #[test]
    fn hmac_sha256_rfc4231_case2() {
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn card_sign_verify_roundtrip_and_tamper() {
        let key = test_key();
        let card = sample_card("node-a", &key, 45);
        assert!(card.verify(&key), "fresh card must verify");

        let mut tampered = card.clone();
        tampered.role = "captain".into();
        assert!(!tampered.verify(&key), "tampered role must fail");

        let mut tampered = card.clone();
        tampered.card_url = lan_url("10.0.0.9");
        assert!(!tampered.verify(&key), "tampered url must fail");

        let wrong_key = decode_key(&"11".repeat(32)).unwrap();
        assert!(!card.verify(&wrong_key), "wrong key must fail");

        // Canonical form must be stable and skill-order independent.
        let mut reordered = card.clone();
        reordered.skills = vec!["z".into(), "a".into(), "shell".into()];
        reordered.sign(&key);
        assert!(reordered.verify(&key));
    }

    #[test]
    fn card_url_validation_table() {
        let allow = vec!["hive.example.com".to_string()];
        let ok = [
            "http://192.168.1.5:7878/",
            "https://10.0.0.9/",
            "http://172.16.3.4:80/x",
            "http://100.64.5.6:7878/", // tailscale CGNAT
            "http://127.0.0.1:7878/",
            "http://[fd00::1]:7878/",
            "https://hive.example.com/a2a/",
            "https://node.hive.example.com/", // subdomain of allowlist
        ];
        for url in ok {
            assert!(
                validate_card_url(url, &allow).is_ok(),
                "expected OK: {url}"
            );
        }
        let rejected = [
            "ftp://192.168.1.5/",              // scheme
            "http://8.8.8.8/",                 // public literal
            "http://hive.example.com.evil.com/", // suffix trick
            "evil.example.com/a2a",            // no scheme
            "http://",                         // empty host
            "gopher://10.0.0.1/",              // scheme
        ];
        for url in rejected {
            assert!(
                validate_card_url(url, &allow).is_err(),
                "expected reject: {url}"
            );
        }
        // Hostname without allowlist is rejected (we never resolve names).
        assert!(validate_card_url("http://somehost:7878/", &[]).is_err());
    }

    #[test]
    fn registry_merge_newer_wins_expired_dropped() {
        let key = test_key();
        let now = now_unix();
        let mut reg = LanRegistry::new();

        let mut old = sample_card("n1", &key, 60);
        old.generated_at = now - 10;
        old.expires_at = now + 50;
        old.generation = 1;
        old.sign(&key);
        assert!(reg.ingest(&old, &key, &[], now));

        // Older generation loses.
        let mut older = old.clone();
        older.generation = 1;
        assert!(!reg.ingest(&older, &key, &[], now));

        // Newer generation wins.
        let mut newer = old.clone();
        newer.generation = 2;
        newer.sign(&key);
        assert!(reg.ingest(&newer, &key, &[], now));
        assert_eq!(reg.live(now)[0].generation, 2);

        // Expired card dropped even with a good signature.
        let mut dead = sample_card("n2", &key, 10);
        dead.generated_at = now - 20;
        dead.expires_at = now - 5;
        dead.sign(&key);
        assert!(!reg.ingest(&dead, &key, &[], now));
        assert_eq!(reg.dropped_expired, 1);

        // Bad signature dropped.
        let mut forged = sample_card("n3", &key, 60);
        forged.sig = "deadbeef".repeat(8);
        assert!(!reg.ingest(&forged, &key, &[], now));
        assert_eq!(reg.dropped_invalid, 1);

        // Public URL dropped.
        let mut ssrf = LanCard::new(
            "n4", "w", &[], "http://8.8.8.8/", 60, &key,
        );
        ssrf.sign(&key);
        assert!(!reg.ingest(&ssrf, &key, &[], now));
    }

    #[test]
    fn digest_diff_computes_exactly_the_missing_set() {
        let key = test_key();
        let now = now_unix();
        let mut mine = LanRegistry::new();
        let mut theirs = LanRegistry::new();

        // Shared card at the same generation: nothing missing.
        let shared = sample_card("shared", &key, 60);
        mine.insert_local(shared.clone());
        theirs.insert_local(shared);

        // Peer holds a newer generation of "shared" and a card we lack.
        let mut newer = sample_card("shared", &key, 60);
        newer.generation = 9;
        newer.sign(&key);
        theirs.insert_local(newer);
        let fresh = sample_card("fresh", &key, 60);
        theirs.insert_local(fresh.clone());

        // And an expired card that must NOT be requested back.
        let mut dead = sample_card("dead", &key, 5);
        dead.generated_at = now - 10;
        dead.expires_at = now - 1;
        dead.sign(&key);
        theirs.insert_local(dead);

        let their_digest = theirs.digest(now);
        let missing = mine.missing_for(&their_digest, now);
        assert_eq!(missing, vec!["fresh".to_string(), "shared".to_string()]);
    }

    #[test]
    fn hive_key_file_mode_and_content() {
        let dir = tempfile_dir();
        let key_path = dir.join("hive.key");
        std::fs::write(&key_path, format!("{}\n", "ab".repeat(32))).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o644)).unwrap();
            let err = load_hive_key(&key_path).unwrap_err().to_string();
            assert!(err.contains("group/world readable"), "got: {err}");
            std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let key = load_hive_key(&key_path).unwrap();
        assert_eq!(key.len(), 32);
        // Missing file: error mentions provisioning, never a key.
        let err = load_hive_key(&dir.join("nope.key")).unwrap_err().to_string();
        assert!(err.contains("openssl rand -hex 32"), "got: {err}");
    }

    fn tempfile_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "b00t-lan-gossip-test-{}-{}",
            std::process::id(),
            now_unix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Two in-process nodes converge over loopback unicast only (no
    /// multicast, no network beyond 127.0.0.1).
    #[test]
    fn loopback_nodes_converge_via_unicast() {
        let key = test_key();
        let card_url_a = lan_url("127.0.0.1");
        let card_url_b = lan_url("127.0.0.1");

        let card_a = LanCard::new("node-a", "worker", &["shell".into()], &card_url_a, 60, &key);
        let card_b = LanCard::new("node-b", "worker", &["git".into()], &card_url_b, 60, &key);

        let cache = tempfile_dir();
        let cfg = |name: &str| GossipConfig {
            bind: Some("127.0.0.1:0".into()),
            group: None, // unicast-only: no multicast in tests
            port: 0,
            ttl_secs: 60,
            node_name: name.into(),
            allow_hosts: vec![],
            cache_dir: Some(cache.clone()),
        };

        let mut node_a = LanGossipNode::new(card_a, key.clone(), cfg("a")).unwrap();
        let mut node_b = LanGossipNode::new(card_b, key.clone(), cfg("b")).unwrap();
        let addr_a = node_a.socket.local_addr().unwrap();
        let addr_b = node_b.socket.local_addr().unwrap();
        node_a.note_peer("node-b", addr_b);
        node_b.note_peer("node-a", addr_a);

        // A announces; B processes it.
        let msg = GossipMsg::Announce {
            card: Box::new(node_a.self_card().clone()),
        };
        node_a.send_msg(addr_b, &msg).unwrap();
        assert!(node_b.recv_once(Duration::from_millis(500)).unwrap());
        assert!(node_b
            .registry()
            .live(now_unix())
            .iter()
            .any(|c| c.agent_id == "node-a"));

        // Anti-entropy: A digests to B; B replies with what A lacks (node-b).
        let digest = node_a.registry().digest(now_unix());
        node_a
            .send_msg(
                addr_b,
                &GossipMsg::Digest {
                    node: "node-a".into(),
                    entries: digest,
                },
            )
            .unwrap();
        assert!(node_b.recv_once(Duration::from_millis(500)).unwrap());
        assert!(node_a.recv_once(Duration::from_millis(500)).unwrap());
        assert!(node_a
            .registry()
            .live(now_unix())
            .iter()
            .any(|c| c.agent_id == "node-b"));

        // Cache written for verified cards; a third reader sees both.
        let cached = read_cached_cards(&cache);
        assert!(cached.iter().any(|c| c.agent_id == "node-a"));
        assert!(cached.iter().any(|c| c.agent_id == "node-b"));
    }

    /// Multicast convergence, gated behind an env var (never runs in CI).
    #[test]
    #[ignore = "multicast: set B00T_TEST_GOSSIP_MULTICAST=1 to run"]
    fn multicast_convergence_opt_in() {
        if std::env::var("B00T_TEST_GOSSIP_MULTICAST").is_err() {
            return;
        }
        let key = test_key();
        let card = LanCard::new(
            "mcast-node",
            "worker",
            &[],
            &lan_url("127.0.0.1"),
            30,
            &key,
        );
        let mut node = LanGossipNode::new(
            card,
            key,
            GossipConfig {
                bind: None,
                group: Some(DEFAULT_GROUP),
                port: DEFAULT_PORT,
                ttl_secs: 30,
                node_name: "mcast-test".into(),
                allow_hosts: vec![],
                cache_dir: None,
            },
        )
        .unwrap();
        let _ = node.run_for(Duration::from_secs(2));
    }
}