//! Agent coordination system using Redis pub/sub
//!
//! Provides comprehensive agent-to-agent communication including:
//! - Agent discovery and presence tracking
//! - Message routing and blocking reception
//! - Team captain delegation and voting systems
//! - Progress reporting and notifications

use crate::agent_subtype::AgentSubtype;
use crate::B00tResult;
use crate::redis::{AgentMessage, AgentStatus, RedisComms};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::time::{timeout, Instant};
use tracing::{debug, error, info, warn};

/// Agent metadata for discovery and capabilities
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentMetadata {
    pub agent_id: String,
    pub agent_role: String,        // e.g., "captain", "worker", "specialist"
    pub capabilities: Vec<String>, // Skills/domains this agent handles
    pub crew: Option<String>,      // Crew membership
    pub status: AgentStatus,
    pub last_seen: u64,                        // Unix timestamp
    pub load: f32,                             // Current workload 0.0-1.0
    pub specializations: HashMap<String, f32>, // Domain -> proficiency score
    /// Cardinal deployment subtype (cli/sdk/ide.vsix/gui); derived from capabilities tags.
    #[serde(default)]
    pub subtype: AgentSubtype,
}

/// Message types for agent coordination
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "msg_type", content = "data")]
pub enum CoordinationMessage {
    /// Agent presence announcement
    Presence { metadata: AgentMetadata },

    /// Direct message between agents
    DirectMessage {
        from_agent: String,
        to_agent: String,
        subject: String,
        content: String,
        message_id: String,
        reply_to: Option<String>,
        requires_ack: bool,
    },

    /// Task delegation from captain to worker
    TaskDelegation {
        captain_id: String,
        worker_id: String,
        task_id: String,
        task_description: String,
        priority: TaskPriority,
        deadline: Option<u64>,
        required_capabilities: Vec<String>,
        blocking: bool, // Captain waits for completion
        approval: Option<ApprovalGate>, // Optional approval gate
    },

    /// Task approval notification (captain to worker)
    TaskApproval {
        captain_id: String,
        worker_id: String,
        task_id: String,
        approver: String,
    },

    /// Task rejection notification (captain to worker)
    TaskRejection {
        captain_id: String,
        worker_id: String,
        task_id: String,
        reason: String,
    },

    /// Task completion notification
    TaskCompletion {
        worker_id: String,
        captain_id: String,
        task_id: String,
        status: TaskCompletionStatus,
        result: Option<String>,
        artifacts: Vec<String>, // Paths to output files, etc.
    },

    /// Progress update during task execution
    ProgressUpdate {
        agent_id: String,
        task_id: String,
        progress_percent: f32,
        status_message: String,
        estimated_completion: Option<u64>,
    },

    /// Voting proposal from captain
    VotingProposal {
        captain_id: String,
        proposal_id: String,
        subject: String,
        description: String,
        options: Vec<VotingOption>,
        voting_type: VotingType,
        deadline: u64,
        eligible_voters: Vec<String>,
    },

    /// Vote submission
    Vote {
        voter_id: String,
        proposal_id: String,
        vote: VoteChoice,
        reasoning: Option<String>,
    },

    /// Notification about external events (files, PRs, etc.)
    EventNotification {
        event_type: String, // "file_created", "pr_opened", "build_failed", etc.
        source: String,     // System/service that generated the event
        details: serde_json::Value,
        timestamp: u64,
        affected_agents: Option<Vec<String>>, // Target specific agents
    },

    /// Request for specific agent capabilities
    CapabilityRequest {
        requesting_agent: String,
        required_capabilities: Vec<String>,
        task_description: String,
        urgency: RequestUrgency,
    },

    /// Response to capability request
    CapabilityResponse {
        responding_agent: String,
        request_id: String,
        available: bool,
        estimated_availability: Option<u64>,
        proficiency_scores: HashMap<String, f32>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TaskPriority {
    Low,
    Normal,
    High,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TaskCompletionStatus {
    Success,
    Failed(String),         // Error message
    PartialSuccess(String), // Partial completion details
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VotingOption {
    pub id: String,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum VotingType {
    SingleChoice, // Pick one option
    RankedChoice, // Rank options by preference
    Approval,     // Approve multiple options
    VetoCapable,  // Any agent can veto
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum VoteChoice {
    Single(String),        // Option ID
    Ranked(Vec<String>),   // Ordered list of option IDs
    Approval(Vec<String>), // List of approved option IDs
    Veto {
        option_id: String,
        alternative: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum RequestUrgency {
    Low,
    Normal,
    High,
    Emergency,
}

// ---------------------------------------------------------------------------
// Live registry: expiring per-agent cards (dynamic hive discovery)
// ---------------------------------------------------------------------------
// 🤓 The hive is dynamic: agents come and go, so liveness must EXPIRE rather
// than rot in a forever-hash. Each agent owns a key written with an explicit
// TTL; a dead agent's card disappears on its own. The legacy hash is still
// read for back-compat but entries older than the stale window are ignored
// and lazily HDEL'd.

/// Legacy shared hash — kept for back-compat with 0.10.x agents.
pub const LEGACY_REGISTRY_KEY: &str = "b00t:agents:registry";
/// Prefix for live per-agent cards — one key per agent so TTL can expire them.
pub const LIVE_AGENT_KEY_PREFIX: &str = "b00t:agents:live:";
/// Default time-to-live for a live card (seconds). Must exceed the heartbeat
/// interval by a healthy margin so one dropped beat doesn't kill liveness.
pub const DEFAULT_AGENT_TTL_SECS: u64 = 45;
/// Default heartbeat interval (seconds).
pub const DEFAULT_AGENT_HEARTBEAT_SECS: u64 = 15;
/// Legacy entries older than this are treated as stale (the old 5-minute rule).
pub const LEGACY_STALE_SECS: u64 = 300;

fn env_secs(var: &str, fallback: u64) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(fallback)
}

/// Card TTL from `B00T_AGENT_TTL_SECS` (default 45s).
pub fn agent_ttl_secs() -> u64 {
    env_secs("B00T_AGENT_TTL_SECS", DEFAULT_AGENT_TTL_SECS)
}

/// Heartbeat interval from `B00T_AGENT_HEARTBEAT_SECS` (default 15s), clamped
/// so it always leaves at least one fresh beat inside the TTL window.
pub fn agent_heartbeat_secs() -> u64 {
    let ttl = agent_ttl_secs();
    let hb = env_secs("B00T_AGENT_HEARTBEAT_SECS", DEFAULT_AGENT_HEARTBEAT_SECS);
    hb.min(ttl.saturating_sub(1).max(1))
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Procedurally generated, expiring presence card (REQ 1 + REQ 2).
///
/// Built at run time from live facts — nothing here is committed to version
/// control. `expires_at` is authoritative; readers also treat `now >=
/// expires_at` as dead so a slow-Redis clock skew can't resurrect a corpse.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentCard {
    pub agent_id: String,
    pub role: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub crew: Option<String>,
    pub status: AgentStatus,
    /// Unix seconds when this card was generated.
    pub generated_at: u64,
    /// Unix seconds when this card expires (`generated_at` + ttl).
    pub expires_at: u64,
    /// Bump per regeneration; later generation wins when merging sources.
    #[serde(default)]
    pub generation: u64,
    /// Live facts: host, process, and when this process started.
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub started_at: Option<u64>,
    /// Local loopback services visible to this agent (from /proc/net/tcp,
    /// mapped through ports/registry.tsv when present).
    #[serde(default)]
    pub services: Vec<String>,
}

impl AgentCard {
    /// Build a fresh card for `agent_id`/`role` with live facts collected
    /// now. Caller sets capabilities/crew/services explicitly for the
    /// procedurally-generated variant used by `b00t agent announce`.
    pub fn new(agent_id: impl Into<String>, role: impl Into<String>, ttl_secs: u64) -> Self {
        let generated_at = now_unix_secs();
        Self {
            agent_id: agent_id.into(),
            role: role.into(),
            capabilities: Vec::new(),
            crew: None,
            status: AgentStatus::Online,
            generated_at,
            expires_at: generated_at.saturating_add(ttl_secs),
            generation: 1,
            hostname: Some(local_hostname()),
            pid: Some(std::process::id()),
            started_at: None,
            services: Vec::new(),
        }
    }

    /// True when the card must no longer be trusted at `now` (unix seconds).
    pub fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }

    /// Refresh timestamps for re-announcement (bumps generation).
    pub fn regenerate(&mut self, ttl_secs: u64) {
        self.generated_at = now_unix_secs();
        self.expires_at = self.generated_at.saturating_add(ttl_secs);
        self.generation = self.generation.saturating_add(1);
    }

    /// Projection onto the historical registry type so existing consumers
    /// (discover lists, availability checks) keep working unchanged.
    pub fn to_metadata(&self) -> AgentMetadata {
        AgentMetadata {
            agent_id: self.agent_id.clone(),
            agent_role: self.role.clone(),
            capabilities: self.capabilities.clone(),
            crew: self.crew.clone(),
            status: self.status.clone(),
            last_seen: self.generated_at,
            load: 0.0,
            specializations: HashMap::new(),
            subtype: AgentSubtype::default(),
        }
    }
}

/// Result of a registry read that keeps "no live agents" distinct from
/// "registry unreachable" — the honest-fallback and delegate-diagnostics
/// layers need both halves.
#[derive(Debug, Clone, Default)]
pub struct RegistryReport {
    /// Live agents: valid (unexpired) live cards plus fresh legacy entries.
    pub live: Vec<AgentMetadata>,
    /// Whether the shared Valkey was reachable for this read.
    pub redis_ok: bool,
    /// Redacted diagnostic when unreachable (endpoint host:port, no creds).
    pub redis_error: Option<String>,
}

/// Local hostname without pulling in a new crate.
pub fn local_hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            std::env::var("HOSTNAME")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "unknown".to_string())
        })
}

/// Loopback listening services, parsed from /proc/net/tcp{,6} with no new
/// dependencies. When `ports/registry.tsv` (in the cwd) or
/// `$B00T_PORTS_REGISTRY` exists, matching numeric port fields are replaced
/// by the row's first non-numeric field (service name).
///
/// TSV rows are interpreted leniently: any decimal field that equals a
/// listening port maps that port to the row's first non-numeric field.
pub fn listening_local_services() -> Vec<String> {
    let mut ports: Vec<u16> = Vec::new();
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(contents) = std::fs::read_to_string(file) else {
            continue;
        };
        for line in contents.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            // st is field 3 (0A = LISTEN); local_address is field 1.
            if fields.len() < 4 || fields[3] != "0A" {
                continue;
            }
            if let Some(port_hex) = fields[1].rsplit_once(':').map(|(_, p)| p) {
                if let Ok(port) = u16::from_str_radix(port_hex, 16) {
                    if !ports.contains(&port) {
                        ports.push(port);
                    }
                }
            }
        }
    }
    let registry_path = std::env::var("B00T_PORTS_REGISTRY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("ports/registry.tsv"));
    let rows: Vec<Vec<String>> = std::fs::read_to_string(&registry_path)
        .map(|contents| {
            contents
                .lines()
                .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
                .map(|l| {
                    l.split('\t')
                        .map(|f| f.trim().to_string())
                        .collect::<Vec<_>>()
                })
                .collect()
        })
        .unwrap_or_default();
    ports
        .into_iter()
        .map(|port| {
            for row in &rows {
                if row
                    .iter()
                    .any(|f| f.parse::<u16>().map(|p| p == port).unwrap_or(false))
                    && let Some(name) = row.iter().find(|f| f.parse::<u16>().is_err())
                {
                    return name.clone();
                }
            }
            format!("port-{}", port)
        })
        .collect()
}

/// Agent coordinator handles all agent communication and coordination
pub struct AgentCoordinator {
    redis: RedisComms,
    agent_metadata: AgentMetadata,
    inbox_tx: mpsc::UnboundedSender<CoordinationMessage>,
    inbox_rx: Arc<Mutex<mpsc::UnboundedReceiver<CoordinationMessage>>>,
    pending_tasks: Arc<Mutex<HashMap<String, oneshot::Sender<TaskCompletion>>>>,
    pending_votes: Arc<Mutex<HashMap<String, oneshot::Sender<HashMap<String, VoteChoice>>>>>,
    /// Worker-side store of received TaskDelegation messages awaiting approval.
    /// Keyed by task_id; value is a brief description for resumption logging.
    pending_delegations: Arc<Mutex<HashMap<String, String>>>,
    listener_started: bool,
}

impl AgentCoordinator {
    /// Create new agent coordinator
    pub fn new(redis: RedisComms, agent_metadata: AgentMetadata) -> Self {
        let (inbox_tx, inbox_rx) = mpsc::unbounded_channel();
        Self {
            redis,
            agent_metadata,
            inbox_tx,
            inbox_rx: Arc::new(Mutex::new(inbox_rx)),
            pending_tasks: Arc::new(Mutex::new(HashMap::new())),
            pending_votes: Arc::new(Mutex::new(HashMap::new())),
            pending_delegations: Arc::new(Mutex::new(HashMap::new())),
            listener_started: false,
        }
    }

    /// Start agent coordination (announce presence, start listening)
    pub async fn start(&mut self) -> B00tResult<()> {
        if self.listener_started {
            return Ok(());
        }

        // Announce presence
        self.announce_presence().await?;

        // Start listening for messages
        self.start_message_listener().await?;

        // Set up periodic presence updates
        self.start_presence_heartbeat().await?;

        // Register the expiring live card and keep it fresh (REQ 1).
        self.start_live_card_heartbeat().await?;
        self.listener_started = true;

        Ok(())
    }

    /// Write this agent's live card and keep it fresh until the process dies.
    ///
    /// The card lives under its own key with an explicit TTL
    /// (`SET … EX`), so a killed agent's liveness expires on its own instead
    /// of rotting in a shared hash. TTL/heartbeat cadence come from
    /// `B00T_AGENT_TTL_SECS` / `B00T_AGENT_HEARTBEAT_SECS`.
    async fn start_live_card_heartbeat(&self) -> B00tResult<()> {
        let redis = self.redis.clone();
        let mut card = AgentCard::new(
            self.agent_metadata.agent_id.clone(),
            self.agent_metadata.agent_role.clone(),
            agent_ttl_secs(),
        );
        card.capabilities = self.agent_metadata.capabilities.clone();
        card.crew = self.agent_metadata.crew.clone();
        let key = format!("{LIVE_AGENT_KEY_PREFIX}{}", card.agent_id);
        let ttl = agent_ttl_secs();
        let heartbeat = agent_heartbeat_secs();

        tokio::spawn(async move {
            // First beat immediately so `start()` implies "announced".
            loop {
                let json = match serde_json::to_string(&card) {
                    Ok(j) => j,
                    Err(e) => {
                        error!("Failed to serialize live card: {e}");
                        break;
                    }
                };
                // SET key json EX ttl — expiry is the liveness contract.
                if let Err(e) = redis.setex(&key, &json, ttl as usize) {
                    warn!("Failed to refresh live card {key}: {e}");
                }
                tokio::time::sleep(Duration::from_secs(heartbeat)).await;
                card.regenerate(ttl);
            }
        });

        Ok(())
    }

    /// Announce agent presence to the network
    pub async fn announce_presence(&self) -> B00tResult<()> {
        let message = CoordinationMessage::Presence {
            metadata: self.agent_metadata.clone(),
        };

        self.redis.publish(
            "b00t:agents:presence",
            &AgentMessage::Session {
                session_id: self.agent_metadata.agent_id.clone(),
                event: crate::redis::SessionEvent::Created,
                data: HashMap::from([(
                    "coordination_message".to_string(),
                    serde_json::to_value(&message)?,
                )]),
            },
        )?;

        Ok(())
    }

    /// Discover other agents in the network.
    ///
    /// Live truth comes from per-agent expiring cards (`b00t:agents:live:*`,)
    /// scanned with SCAN — never KEYS. The legacy shared hash is still read
    /// for back-compat; entries older than the stale window are ignored and
    /// lazily reaped. Errors from the registry surface here (see
    /// [`Self::discover_agents_report`] for the never-error variant that also
    /// explains unreachability).
    pub async fn discover_agents(&self) -> B00tResult<Vec<AgentMetadata>> {
        let report = self.discover_agents_report().await;
        if let Some(err) = &report.redis_error
            && report.live.is_empty()
        {
            // Preserve the old contract: callers that propagated the error
            // keep seeing one when the registry is unreachable AND we have
            // nothing to show.
            anyhow::bail!("{err}");
        }
        Ok(report.live)
    }

    /// Registry read that never errors: unreachable Valkey shows up as
    /// `redis_ok: false` plus a redacted `redis_error`, empty `live`.
    pub async fn discover_agents_report(&self) -> RegistryReport {
        let now = now_unix_secs();
        let mut report = RegistryReport::default();
        let mut live_ids: Vec<String> = Vec::new();

        // 1. Live per-agent cards (each with its own Redis TTL).
        let scan_result = self
            .redis
            .scan(&format!("{LIVE_AGENT_KEY_PREFIX}*"))
            .map_err(|e| format!("Redis registry unreachable at {}: {}", self.redis.endpoint(), e));
        match scan_result {
            Ok(keys) => {
                report.redis_ok = true;
                for key in keys {
                    let agent_id = key.trim_start_matches(LIVE_AGENT_KEY_PREFIX).to_string();
                    if agent_id.is_empty() || agent_id == self.agent_metadata.agent_id {
                        continue;
                    }
                    match self.redis.get(&key) {
                        Ok(Some(json)) => {
                            match serde_json::from_str::<AgentCard>(&json) {
                                Ok(card) if !card.is_expired(now) => {
                                    live_ids.push(agent_id);
                                    report.live.push(card.to_metadata());
                                }
                                Ok(_) => {
                                    // TTL handles removal; belt-and-braces for clock skew.
                                    debug!("ignoring expired live card for {agent_id}");
                                }
                                Err(e) => {
                                    warn!("unparseable live card for {agent_id}: {e}");
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(e) => {
                            warn!("failed to read live card {key}: {e}");
                        }
                    }
                }
            }
            Err(msg) => {
                report.redis_error = Some(msg);
            }
        }

        // 2. Legacy hash for back-compat: fresh entries only, live cards win.
        if report.redis_ok {
            match self.redis.hgetall(LEGACY_REGISTRY_KEY) {
                Ok(data) => {
                    let mut stale_fields: Vec<String> = Vec::new();
                    for (agent_id, metadata_json) in data {
                        if agent_id == self.agent_metadata.agent_id {
                            continue;
                        }
                        let fresh = match serde_json::from_str::<AgentMetadata>(&metadata_json) {
                            Ok(metadata) => {
                                let age = now.saturating_sub(metadata.last_seen);
                                age < LEGACY_STALE_SECS
                                    && !live_ids.iter().any(|id| id == &agent_id)
                            }
                            Err(_) => false,
                        };
                        if fresh {
                            match serde_json::from_str::<AgentMetadata>(&metadata_json) {
                                Ok(metadata) => report.live.push(metadata),
                                Err(_) => stale_fields.push(agent_id),
                            }
                        } else {
                            stale_fields.push(agent_id);
                        }
                    }
                    // Lazy reap: stale entries are deleted as we see them.
                    for field in stale_fields {
                        if let Err(e) = self.redis.hdel(LEGACY_REGISTRY_KEY, &field) {
                            warn!("failed to reap stale legacy entry {field}: {e}");
                        } else {
                            debug!("reaped stale legacy registry entry {field}");
                        }
                    }
                }
                Err(e) => {
                    report.redis_ok = false;
                    report.redis_error = Some(format!(
                        "Redis registry unreachable at {}: {}",
                        self.redis.endpoint(),
                        e
                    ));
                }
            }
        }

        report
    }

    /// Check if a specific worker agent is available and responsive
    pub async fn is_worker_available(&self, worker_id: &str) -> B00tResult<bool> {
        match self.discover_agents().await {
            Ok(agents) => Ok(agents.iter().any(|a| a.agent_id == worker_id && a.status == AgentStatus::Online)),
            Err(_) => Ok(false), // registry unreachable → worker not available
        }
    }

    /// Send direct message to another agent
    pub async fn send_message(
        &self,
        to_agent: &str,
        subject: &str,
        content: &str,
        requires_ack: bool,
    ) -> B00tResult<String> {
        let message_id = uuid::Uuid::new_v4().to_string();
        let message = CoordinationMessage::DirectMessage {
            from_agent: self.agent_metadata.agent_id.clone(),
            to_agent: to_agent.to_string(),
            subject: subject.to_string(),
            content: content.to_string(),
            message_id: message_id.clone(),
            reply_to: None,
            requires_ack,
        };

        self.send_coordination_message(&format!("b00t:agent:{}", to_agent), &message)
            .await?;
        Ok(message_id)
    }

    /// Delegate task to worker agent (captain functionality)
    pub async fn delegate_task(
        &mut self,
        worker_id: &str,
        task_id: &str,
        task_description: &str,
        priority: TaskPriority,
        deadline: Option<Duration>,
        required_capabilities: Vec<String>,
        blocking: bool,
        approval: Option<ApprovalGate>,
    ) -> B00tResult<Option<TaskCompletion>> {
        // Verify worker exists before delegating — with an honest taxonomy of
        // WHY it isn't available (REQ 4): unreachable registry vs declared-
        // but-not-announcing vs unknown id.
        let report = self.discover_agents_report().await;
        if !report
            .live
            .iter()
            .any(|a| a.agent_id == worker_id && a.status == AgentStatus::Online)
        {
            let list = if report.live.is_empty() {
                "none".to_string()
            } else {
                report
                    .live
                    .iter()
                    .map(|a| a.agent_id.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let known_offline = report
                .live
                .iter()
                .any(|a| a.agent_id == worker_id);
            let reason = if !report.redis_ok {
                format!(
                    "shared registry unreachable ({}) — liveness cannot be confirmed",
                    report.redis_error.as_deref().unwrap_or("unknown error")
                )
            } else if known_offline {
                "agent is registered but not announcing as live/online".to_string()
            } else {
                "no agent with that ID is registered or announcing".to_string()
            };
            anyhow::bail!(
                "worker '{}' is not available — {reason}. \
                 Live agents: {}",
                worker_id, list
            );
        }

        let deadline_timestamp = deadline.map(|d| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + d.as_secs()
        });

        // Delegate even when approval is still pending so the worker can track
        // and handle the task in a pending-approval state.
        if let Some(ref gate) = approval {
            if !gate.is_approved() {
                info!(
                    "Delegating task {} to worker {} with approval still pending",
                    task_id, worker_id
                );
            }
        }

        let message = CoordinationMessage::TaskDelegation {
            captain_id: self.agent_metadata.agent_id.clone(),
            worker_id: worker_id.to_string(),
            task_id: task_id.to_string(),
            task_description: task_description.to_string(),
            priority,
            deadline: deadline_timestamp,
            required_capabilities,
            blocking,
            approval,
        };

        // Set up completion listener if blocking
        let completion_receiver = if blocking {
            let (tx, rx) = oneshot::channel();
            self.pending_tasks.lock().await.insert(task_id.to_string(), tx);
            Some(rx)
        } else {
            None
        };

        // Send delegation message
        self.send_coordination_message(&format!("b00t:agent:{}", worker_id), &message)
            .await?;

        // If blocking, wait for completion
        if let Some(receiver) = completion_receiver {
            match timeout(Duration::from_secs(3600), receiver).await {
                // 1 hour timeout
                Ok(Ok(completion)) => Ok(Some(completion)),
                Ok(Err(_)) => anyhow::bail!("Task completion channel closed unexpectedly"),
                Err(_) => anyhow::bail!("Task delegation timed out after 1 hour"),
            }
        } else {
            Ok(None)
        }
    }

    /// Report task completion (worker functionality)
    pub async fn complete_task(
        &self,
        captain_id: &str,
        task_id: &str,
        status: TaskCompletionStatus,
        result: Option<String>,
        artifacts: Vec<String>,
    ) -> B00tResult<()> {
        let message = CoordinationMessage::TaskCompletion {
            worker_id: self.agent_metadata.agent_id.clone(),
            captain_id: captain_id.to_string(),
            task_id: task_id.to_string(),
            status,
            result,
            artifacts,
        };

        self.send_coordination_message(&format!("b00t:agent:{}", captain_id), &message)
            .await?;
        Ok(())
    }

    /// Approve a pending task delegation (captain functionality)
    pub async fn approve_task(
        &self,
        worker_id: &str,
        task_id: &str,
        approver: &str,
    ) -> B00tResult<()> {
        let message = CoordinationMessage::TaskApproval {
            captain_id: self.agent_metadata.agent_id.clone(),
            worker_id: worker_id.to_string(),
            task_id: task_id.to_string(),
            approver: approver.to_string(),
        };

        self.send_coordination_message(&format!("b00t:agent:{}", worker_id), &message)
            .await?;
        Ok(())
    }

    /// Reject a pending task delegation (captain functionality)
    pub async fn reject_task(
        &self,
        worker_id: &str,
        task_id: &str,
        reason: &str,
    ) -> B00tResult<()> {
        let message = CoordinationMessage::TaskRejection {
            captain_id: self.agent_metadata.agent_id.clone(),
            worker_id: worker_id.to_string(),
            task_id: task_id.to_string(),
            reason: reason.to_string(),
        };

        self.send_coordination_message(&format!("b00t:agent:{}", worker_id), &message)
            .await?;
        Ok(())
    }

    /// Send progress update for a task
    pub async fn report_progress(
        &self,
        task_id: &str,
        progress_percent: f32,
        status_message: &str,
        estimated_completion: Option<Duration>,
    ) -> B00tResult<()> {
        let estimated_timestamp = estimated_completion.map(|d| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + d.as_secs()
        });

        let message = CoordinationMessage::ProgressUpdate {
            agent_id: self.agent_metadata.agent_id.clone(),
            task_id: task_id.to_string(),
            progress_percent,
            status_message: status_message.to_string(),
            estimated_completion: estimated_timestamp,
        };

        // Broadcast progress to all interested parties
        self.send_coordination_message("b00t:progress:updates", &message)
            .await?;
        Ok(())
    }

    /// Create voting proposal (captain functionality)
    pub async fn create_voting_proposal(
        &mut self,
        subject: &str,
        description: &str,
        options: Vec<VotingOption>,
        voting_type: VotingType,
        deadline: Duration,
        eligible_voters: Vec<String>,
    ) -> B00tResult<HashMap<String, VoteChoice>> {
        let proposal_id = uuid::Uuid::new_v4().to_string();
        let deadline_timestamp =
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + deadline.as_secs();

        let message = CoordinationMessage::VotingProposal {
            captain_id: self.agent_metadata.agent_id.clone(),
            proposal_id: proposal_id.clone(),
            subject: subject.to_string(),
            description: description.to_string(),
            options,
            voting_type,
            deadline: deadline_timestamp,
            eligible_voters: eligible_voters.clone(),
        };

        // Set up vote collection
        let (tx, rx) = oneshot::channel();
        self.pending_votes.lock().await.insert(proposal_id.clone(), tx);

        // Send proposal to eligible voters
        for voter in &eligible_voters {
            self.send_coordination_message(&format!("b00t:agent:{}", voter), &message)
                .await?;
        }

        // Wait for voting to complete or timeout
        match timeout(deadline, rx).await {
            Ok(Ok(votes)) => Ok(votes),
            Ok(Err(_)) => anyhow::bail!("Voting channel closed unexpectedly"),
            Err(_) => anyhow::bail!("Voting deadline exceeded"),
        }
    }

    /// Submit vote for a proposal
    pub async fn submit_vote(
        &self,
        proposal_id: &str,
        vote: VoteChoice,
        reasoning: Option<String>,
    ) -> B00tResult<()> {
        let message = CoordinationMessage::Vote {
            voter_id: self.agent_metadata.agent_id.clone(),
            proposal_id: proposal_id.to_string(),
            vote,
            reasoning,
        };

        // Send vote back to captain
        self.send_coordination_message("b00t:votes:collection", &message)
            .await?;
        Ok(())
    }

    /// Send event notification (file changes, PR updates, etc.)
    pub async fn notify_event(
        &self,
        event_type: &str,
        source: &str,
        details: serde_json::Value,
        affected_agents: Option<Vec<String>>,
    ) -> B00tResult<()> {
        let message = CoordinationMessage::EventNotification {
            event_type: event_type.to_string(),
            source: source.to_string(),
            details,
            timestamp: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
            affected_agents,
        };

        // Broadcast to all agents or specific targets
        self.send_coordination_message("b00t:events:notifications", &message)
            .await?;
        Ok(())
    }

    /// Wait for specific message (blocking MCP command support)
    pub async fn wait_for_message(
        &mut self,
        timeout_duration: Duration,
        filter: MessageFilter,
    ) -> B00tResult<CoordinationMessage> {
        self.start().await?;
        let deadline = Instant::now() + timeout_duration;
        let mut inbox = self.inbox_rx.lock().await;

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                anyhow::bail!("Message wait timed out");
            }

            match timeout(remaining, inbox.recv()).await {
                Ok(Some(message)) if message_matches_filter(&message, &self.agent_metadata.agent_id, &filter) => {
                    return Ok(message);
                }
                Ok(Some(_)) => continue,
                Ok(None) => anyhow::bail!("Message inbox closed"),
                Err(_) => anyhow::bail!("Message wait timed out"),
            }
        }
    }

    /// Request agents with specific capabilities
    pub async fn request_capability(
        &self,
        required_capabilities: Vec<String>,
        task_description: &str,
        urgency: RequestUrgency,
    ) -> B00tResult<Vec<(String, HashMap<String, f32>)>> {
        let message = CoordinationMessage::CapabilityRequest {
            requesting_agent: self.agent_metadata.agent_id.clone(),
            required_capabilities,
            task_description: task_description.to_string(),
            urgency,
        };

        // Broadcast capability request
        self.send_coordination_message("b00t:capabilities:requests", &message)
            .await?;

        // TODO: Collect responses with timeout
        Ok(vec![])
    }

    // Private helper methods

    async fn send_coordination_message(
        &self,
        channel: &str,
        message: &CoordinationMessage,
    ) -> B00tResult<()> {
        let agent_message = AgentMessage::Session {
            session_id: uuid::Uuid::new_v4().to_string(),
            event: crate::redis::SessionEvent::Updated,
            data: HashMap::from([(
                "coordination_message".to_string(),
                serde_json::to_value(message)?,
            )]),
        };

        self.redis.publish(channel, &agent_message)?;
        Ok(())
    }

    async fn start_message_listener(&mut self) -> B00tResult<()> {
        let mut subscriber = self.redis.create_subscriber()?;

        // Subscribe to agent-specific channel and broadcast channels
        let agent_channel = format!("b00t:agent:{}", self.agent_metadata.agent_id);
        let channels = vec![
            agent_channel.as_str(),
            "b00t:agents:presence",
            "b00t:votes:collection",
            "b00t:progress:updates",
            "b00t:events:notifications",
            "b00t:capabilities:requests",
        ];

        subscriber.subscribe(&channels).await?;

        let pending_tasks = Arc::clone(&self.pending_tasks);
        let pending_votes = Arc::clone(&self.pending_votes);
        let pending_delegations = Arc::clone(&self.pending_delegations);
        let inbox_tx = self.inbox_tx.clone();
        let agent_id = self.agent_metadata.agent_id.clone();

        tokio::spawn(async move {
            while let Ok(Some(msg)) = subscriber.next_message().await {
                if let Err(e) = Self::handle_subscription_message(
                    msg,
                    &agent_id,
                    &pending_tasks,
                    &pending_votes,
                    &pending_delegations,
                    &inbox_tx,
                )
                .await
                {
                    error!("Error handling subscription message: {}", e);
                }
            }
        });

        Ok(())
    }

    /// Handle an incoming pub/sub message.
    async fn handle_subscription_message(
        msg: crate::redis::PubSubMessage,
        agent_id: &str,
        pending_tasks: &Arc<Mutex<HashMap<String, oneshot::Sender<TaskCompletion>>>>,
        _pending_votes: &Arc<Mutex<HashMap<String, oneshot::Sender<HashMap<String, VoteChoice>>>>>,
        pending_delegations: &Arc<Mutex<HashMap<String, String>>>,
        inbox_tx: &mpsc::UnboundedSender<CoordinationMessage>,
    ) -> B00tResult<()> {
        // Parse the AgentMessage envelope
        let agent_msg: crate::redis::AgentMessage = serde_json::from_str(&msg.payload)?;

        // Extract CoordinationMessage if present
        if let crate::redis::AgentMessage::Session { data, .. } = agent_msg {
            if let Some(coord_value) = data.get("coordination_message") {
                let coord_msg: CoordinationMessage = serde_json::from_value(coord_value.clone())?;
                let _ = inbox_tx.send(coord_msg.clone());

                match coord_msg {
                    CoordinationMessage::TaskCompletion {
                        worker_id,
                        task_id,
                        status,
                        result,
                        artifacts,
                        ..
                    } => {
                        // Notify blocking delegate_task() calls
                        let completion = TaskCompletion {
                            task_id: task_id.clone(),
                            status,
                            result,
                            artifacts,
                            worker_id,
                        };

                        if let Some(tx) = pending_tasks.lock().await.remove(&task_id) {
                            let _ = tx.send(completion);
                        }
                    }

                    CoordinationMessage::Vote {
                        voter_id,
                        proposal_id,
                        ..
                    } => {
                        // Collect votes for proposals
                        // This is a simplified version - production would aggregate properly
                        debug!(
                            "Received vote from {} for proposal {}",
                            voter_id, proposal_id
                        );
                    }

                    CoordinationMessage::DirectMessage {
                        to_agent,
                        from_agent,
                        subject,
                        content,
                        ..
                    } => {
                        if to_agent == agent_id {
                            info!(
                                "📨 Direct message from {}: {} - {}",
                                from_agent, subject, content
                            );
                        }
                    }

                    CoordinationMessage::TaskDelegation {
                        worker_id,
                        task_id,
                        task_description,
                        priority,
                        ref approval,
                        ..
                    } => {
                        if worker_id == agent_id {
                            if let Some(gate) = approval {
                                if !gate.is_approved() {
                                    info!(
                                        "📋 Task delegation received: {} (priority: {:?}, pending approval) — stored for later",
                                        task_description, priority
                                    );
                                    // Store the pending delegation so TaskApproval can trigger it.
                                    pending_delegations
                                        .lock()
                                        .await
                                        .insert(task_id.clone(), task_description.clone());
                                    return Ok(());
                                }
                            }
                            info!(
                                "📋 Task delegation received: {} (priority: {:?})",
                                task_description, priority
                            );
                            // Worker agents should handle this by processing the task
                        }
                    }

                    CoordinationMessage::TaskApproval {
                        worker_id,
                        task_id,
                        approver,
                        ..
                    } => {
                        if worker_id == agent_id {
                            let desc = pending_delegations
                                .lock()
                                .await
                                .remove(&task_id);
                            if let Some(task_desc) = desc {
                                info!(
                                    "✅ Task {} approved by {} — triggering execution: {}",
                                    task_id, approver, task_desc
                                );
                                // Task can now proceed; execution logic is caller-supplied.
                            } else {
                                info!("✅ Task {} approved by {} (no pending delegation found)", task_id, approver);
                            }
                        }
                    }

                    CoordinationMessage::TaskRejection {
                        worker_id,
                        task_id,
                        reason,
                        ..
                    } => {
                        if worker_id == agent_id {
                            let removed = pending_delegations
                                .lock()
                                .await
                                .remove(&task_id)
                                .is_some();
                            if removed {
                                info!("❌ Task {} rejected: {} — removed from pending delegations", task_id, reason);
                            } else {
                                info!("❌ Task {} rejected: {}", task_id, reason);
                            }
                        }
                    }

                    CoordinationMessage::ProgressUpdate {
                        task_id,
                        progress_percent,
                        status_message,
                        ..
                    } => {
                        debug!(
                            "📊 Progress update for {}: {}% - {}",
                            task_id, progress_percent, status_message
                        );
                    }

                    CoordinationMessage::Presence { metadata } => {
                        debug!("👋 Agent presence: {}", metadata.agent_id);
                    }

                    _ => {
                        // Other message types can be logged or handled by custom handlers
                        debug!("Received coordination message on channel: {}", msg.channel);
                    }
                }
            }
        }

        Ok(())
    }

    async fn start_presence_heartbeat(&self) -> B00tResult<()> {
        let redis = self.redis.clone();
        let mut metadata = self.agent_metadata.clone();
        let agent_id = metadata.agent_id.clone();

        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));

            loop {
                interval.tick().await;

                // Update timestamp
                metadata.last_seen = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs();

                // Write to Redis hash (agent registry)
                let json = match serde_json::to_string(&metadata) {
                    Ok(j) => j,
                    Err(e) => {
                        error!("Failed to serialize agent metadata: {}", e);
                        continue;
                    }
                };

                if let Err(e) = redis.hset("b00t:agents:registry", &agent_id, &json) {
                    error!("Failed to update agent registry: {}", e);
                    continue;
                }

                // Publish presence announcement
                let presence_msg = CoordinationMessage::Presence {
                    metadata: metadata.clone(),
                };

                let agent_msg = crate::redis::AgentMessage::Session {
                    session_id: uuid::Uuid::new_v4().to_string(),
                    event: crate::redis::SessionEvent::Updated,
                    data: match serde_json::to_value(&presence_msg) {
                        Ok(v) => {
                            let mut map = HashMap::new();
                            map.insert("coordination_message".to_string(), v);
                            map
                        }
                        Err(e) => {
                            error!("Failed to serialize presence message: {}", e);
                            continue;
                        }
                    },
                };

                if let Err(e) = redis.publish("b00t:agents:presence", &agent_msg) {
                    error!("Failed to publish presence: {}", e);
                }
            }
        });

        Ok(())
    }
}

/// Message filter for selective waiting
#[derive(Debug, Clone)]
pub struct MessageFilter {
    pub message_types: Option<Vec<String>>,
    pub from_agents: Option<Vec<String>>,
    pub task_ids: Option<Vec<String>>,
    pub subjects: Option<Vec<String>>,
}

fn message_matches_filter(
    message: &CoordinationMessage,
    recipient: &str,
    filter: &MessageFilter,
) -> bool {
    let message_type = match message {
        CoordinationMessage::Presence { .. } => "Presence",
        CoordinationMessage::DirectMessage { .. } => "DirectMessage",
        CoordinationMessage::TaskDelegation { .. } => "TaskDelegation",
        CoordinationMessage::TaskApproval { .. } => "TaskApproval",
        CoordinationMessage::TaskRejection { .. } => "TaskRejection",
        CoordinationMessage::TaskCompletion { .. } => "TaskCompletion",
        CoordinationMessage::ProgressUpdate { .. } => "ProgressUpdate",
        CoordinationMessage::VotingProposal { .. } => "VotingProposal",
        CoordinationMessage::Vote { .. } => "Vote",
        CoordinationMessage::EventNotification { .. } => "EventNotification",
        CoordinationMessage::CapabilityRequest { .. } => "CapabilityRequest",
        CoordinationMessage::CapabilityResponse { .. } => "CapabilityResponse",
    };

    if let Some(types) = &filter.message_types {
        if !types.iter().any(|value| value == message_type) {
            return false;
        }
    }

    let from_agent = match message {
        CoordinationMessage::Presence { metadata } => Some(metadata.agent_id.as_str()),
        CoordinationMessage::DirectMessage { from_agent, .. } => Some(from_agent.as_str()),
        CoordinationMessage::TaskDelegation { captain_id, .. }
        | CoordinationMessage::TaskApproval { captain_id, .. }
        | CoordinationMessage::TaskRejection { captain_id, .. } => Some(captain_id.as_str()),
        CoordinationMessage::TaskCompletion { worker_id, .. } => Some(worker_id.as_str()),
        CoordinationMessage::ProgressUpdate { agent_id, .. } => Some(agent_id.as_str()),
        CoordinationMessage::VotingProposal { captain_id, .. } => Some(captain_id.as_str()),
        CoordinationMessage::Vote { voter_id, .. } => Some(voter_id.as_str()),
        CoordinationMessage::EventNotification { source, .. } => Some(source.as_str()),
        CoordinationMessage::CapabilityRequest { requesting_agent, .. } => {
            Some(requesting_agent.as_str())
        }
        CoordinationMessage::CapabilityResponse { responding_agent, .. } => {
            Some(responding_agent.as_str())
        }
    };
    if let Some(agents) = &filter.from_agents {
        if !from_agent.is_some_and(|value| agents.iter().any(|agent| agent == value)) {
            return false;
        }
    }

    let task_id = match message {
        CoordinationMessage::TaskDelegation { task_id, .. }
        | CoordinationMessage::TaskApproval { task_id, .. }
        | CoordinationMessage::TaskRejection { task_id, .. }
        | CoordinationMessage::TaskCompletion { task_id, .. }
        | CoordinationMessage::ProgressUpdate { task_id, .. } => Some(task_id.as_str()),
        _ => None,
    };
    if let Some(task_ids) = &filter.task_ids {
        if !task_id.is_some_and(|value| task_ids.iter().any(|task| task == value)) {
            return false;
        }
    }

    let subject = match message {
        CoordinationMessage::DirectMessage { subject, .. } => Some(subject.as_str()),
        CoordinationMessage::VotingProposal { subject, .. } => Some(subject.as_str()),
        _ => None,
    };
    if let Some(subjects) = &filter.subjects {
        if !subject.is_some_and(|value| subjects.iter().any(|expected| expected == value)) {
            return false;
        }
    }

    match message {
        CoordinationMessage::DirectMessage { to_agent, .. }
        | CoordinationMessage::TaskDelegation { worker_id: to_agent, .. }
        | CoordinationMessage::TaskApproval { worker_id: to_agent, .. }
        | CoordinationMessage::TaskRejection { worker_id: to_agent, .. } => to_agent == recipient,
        _ => true,
    }
}

/// Task completion result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskCompletion {
    pub task_id: String,
    pub status: TaskCompletionStatus,
    pub result: Option<String>,
    pub artifacts: Vec<String>,
    pub worker_id: String,
}

/// Approval gate for task delegation.
/// Worker must receive approval before starting work.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalGate {
    pub required_approvals: u32,
    pub approved_by: Vec<String>,
    pub rejected: bool,
    pub rejection_reason: Option<String>,
}

impl ApprovalGate {
    pub fn new(required: u32) -> Self {
        Self {
            required_approvals: required,
            approved_by: Vec::new(),
            rejected: false,
            rejection_reason: None,
        }
    }

    pub fn is_approved(&self) -> bool {
        self.approved_by.len() >= self.required_approvals as usize && !self.rejected
    }

    pub fn approve(&mut self, approver: &str) {
        if !self.approved_by.contains(&approver.to_string()) {
            self.approved_by.push(approver.to_string());
        }
    }

    pub fn reject(&mut self, reason: &str) {
        self.rejected = true;
        self.rejection_reason = Some(reason.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redis::RedisConfig;

    #[test]
    fn test_agent_metadata_serialization() {
        let metadata = AgentMetadata {
            agent_id: "test-agent".to_string(),
            agent_role: "worker".to_string(),
            capabilities: vec!["rust".to_string(), "testing".to_string()],
            crew: Some("backend".to_string()),
            status: AgentStatus::Online,
            last_seen: 1234567890,
            load: 0.5,
            specializations: HashMap::from([
                ("rust".to_string(), 0.9),
                ("testing".to_string(), 0.8),
            ]),
            subtype: Default::default(),
        };

        let json = serde_json::to_string(&metadata).unwrap();
        let deserialized: AgentMetadata = serde_json::from_str(&json).unwrap();
        assert_eq!(metadata.agent_id, deserialized.agent_id);
    }

    #[test]
    fn test_voting_choice_serialization() {
        let choices = vec![
            VoteChoice::Single("option1".to_string()),
            VoteChoice::Ranked(vec!["opt1".to_string(), "opt2".to_string()]),
            VoteChoice::Veto {
                option_id: "bad_option".to_string(),
                alternative: Some("better_option".to_string()),
            },
        ];

        for choice in choices {
            let json = serde_json::to_string(&choice).unwrap();
            let _: VoteChoice = serde_json::from_str(&json).unwrap();
        }
    }

    #[tokio::test]
    async fn test_agent_coordinator_creation() {
        let config = RedisConfig::default();
        let redis = RedisComms::new(config, "test-agent".to_string()).unwrap();

        let metadata = AgentMetadata {
            agent_id: "test-agent".to_string(),
            agent_role: "test".to_string(),
            capabilities: vec!["testing".to_string()],
            crew: None,
            status: AgentStatus::Online,
            last_seen: 1234567890,
            load: 0.0,
            specializations: HashMap::new(),
            subtype: Default::default(),
        };

        let coordinator = AgentCoordinator::new(redis, metadata);
        assert_eq!(coordinator.agent_metadata.agent_id, "test-agent");
    }

    // --- ApprovalGate tests ---

    #[test]
    fn test_approval_gate_new_not_approved() {
        let gate = ApprovalGate::new(2);
        assert_eq!(gate.required_approvals, 2);
        assert!(gate.approved_by.is_empty());
        assert!(!gate.rejected);
        assert!(gate.rejection_reason.is_none());
        assert!(!gate.is_approved());
    }

    #[test]
    fn test_approval_gate_approve_single() {
        let mut gate = ApprovalGate::new(1);
        assert!(!gate.is_approved());

        gate.approve("alice");
        assert!(gate.is_approved());
        assert_eq!(gate.approved_by, vec!["alice"]);
    }

    #[test]
    fn test_approval_gate_requires_multiple_approvals() {
        let mut gate = ApprovalGate::new(2);

        gate.approve("alice");
        assert!(!gate.is_approved());

        gate.approve("bob");
        assert!(gate.is_approved());
        assert_eq!(gate.approved_by.len(), 2);
    }

    #[test]
    fn test_approval_gate_deduplicates_approvers() {
        let mut gate = ApprovalGate::new(2);

        gate.approve("alice");
        gate.approve("alice"); // same approver, should not add duplicate
        assert_eq!(gate.approved_by.len(), 1);
        assert!(!gate.is_approved());

        gate.approve("bob");
        assert!(gate.is_approved());
        assert_eq!(gate.approved_by.len(), 2);
    }

    #[test]
    fn test_approval_gate_reject() {
        let mut gate = ApprovalGate::new(1);

        gate.approve("alice");
        assert!(gate.is_approved());

        gate.reject("not enough information");
        assert!(!gate.is_approved());
        assert!(gate.rejected);
        assert_eq!(
            gate.rejection_reason.as_deref(),
            Some("not enough information")
        );
    }

    #[test]
    fn test_approval_gate_reject_before_approval() {
        let mut gate = ApprovalGate::new(1);

        gate.reject("policy violation");
        assert!(!gate.is_approved());
        assert!(gate.rejected);

        // Approval after rejection should not change rejection status
        gate.approve("alice");
        assert!(!gate.is_approved()); // still rejected
        assert!(gate.rejected);
    }

    #[test]
    fn test_approval_gate_serialization_roundtrip() {
        let mut gate = ApprovalGate::new(2);
        gate.approve("alice");
        gate.approve("bob");

        let json = serde_json::to_string(&gate).unwrap();
        let deserialized: ApprovalGate = serde_json::from_str(&json).unwrap();

        assert!(deserialized.is_approved());
        assert_eq!(deserialized.approved_by.len(), 2);
        assert!(deserialized.approved_by.contains(&"alice".to_string()));
        assert!(deserialized.approved_by.contains(&"bob".to_string()));
    }

    #[test]
    fn test_approval_gate_new_with_zero_required() {
        let gate = ApprovalGate::new(0);
        // With 0 required approvals, an empty approved_by list satisfies the threshold
        assert!(gate.is_approved());
    }

    // ─── Worker availability tests ────────────────────────────────────────

    #[tokio::test]
    async fn test_delegate_fails_when_worker_not_available() {
        let config = RedisConfig::default();
        let redis = RedisComms::new(config, "test-captain".to_string()).unwrap();

        let metadata = AgentMetadata {
            agent_id: "test-captain".to_string(),
            agent_role: "captain".to_string(),
            capabilities: vec![],
            crew: None,
            status: AgentStatus::Online,
            last_seen: 0,
            load: 0.0,
            specializations: HashMap::new(),
            subtype: Default::default(),
        };

        let mut coordinator = AgentCoordinator::new(redis, metadata);

        // Delegate to a non-existent worker — should fail with clear error
        let result = coordinator
            .delegate_task(
                "nonexistent-worker",
                "task-001",
                "test task",
                TaskPriority::Normal,
                None,
                vec![],
                false, // non-blocking
                None,
            )
            .await;

        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("not available"),
            "Expected 'not available' in error, got: {}",
            err_msg
        );
    }

    #[tokio::test]
    async fn test_is_worker_available_returns_false_for_nonexistent() {
        let config = RedisConfig::default();
        let redis = RedisComms::new(config, "test-checker".to_string()).unwrap();

        let metadata = AgentMetadata {
            agent_id: "test-checker".to_string(),
            agent_role: "cli".to_string(),
            capabilities: vec![],
            crew: None,
            status: AgentStatus::Online,
            last_seen: 0,
            load: 0.0,
            specializations: HashMap::new(),
            subtype: Default::default(),
        };

        let coordinator = AgentCoordinator::new(redis, metadata);
        let available = coordinator
            .is_worker_available("nonexistent-worker")
            .await
            .unwrap();
        assert!(!available, "Worker should not be available");
    }

    #[test]
    fn test_message_filter_matches_direct_message_for_recipient() {
        let message = CoordinationMessage::DirectMessage {
            from_agent: "sm3lly".to_string(),
            to_agent: "fung1".to_string(),
            subject: "kr0ki-handshake".to_string(),
            content: "hello".to_string(),
            message_id: "message-1".to_string(),
            reply_to: None,
            requires_ack: true,
        };
        let filter = MessageFilter {
            message_types: Some(vec!["DirectMessage".to_string()]),
            from_agents: Some(vec!["sm3lly".to_string()]),
            task_ids: None,
            subjects: Some(vec!["kr0ki-handshake".to_string()]),
        };

        assert!(message_matches_filter(&message, "fung1", &filter));
        assert!(!message_matches_filter(&message, "other-agent", &filter));
    }

    #[test]
    fn test_message_filter_rejects_non_matching_sender() {
        let message = CoordinationMessage::DirectMessage {
            from_agent: "other-agent".to_string(),
            to_agent: "fung1".to_string(),
            subject: "kr0ki-handshake".to_string(),
            content: "hello".to_string(),
            message_id: "message-2".to_string(),
            reply_to: None,
            requires_ack: false,
        };
        let filter = MessageFilter {
            message_types: None,
            from_agents: Some(vec!["sm3lly".to_string()]),
            task_ids: None,
            subjects: None,
        };

        assert!(!message_matches_filter(&message, "fung1", &filter));
    }

    // ── REQ 1/5: expiring liveness semantics ──

    #[test]
    fn test_agent_card_expiry_with_injected_now() {
        // Injected `now` — expiry math must not depend on wall clock.
        let mut card = AgentCard::new("ttl-test-agent", "worker", 30);
        let gen_at = card.generated_at;
        assert_eq!(card.expires_at, gen_at + 30);
        assert!(!card.is_expired(gen_at), "fresh card must be live");
        assert!(
            !card.is_expired(gen_at + 29),
            "one second before expiry must be live"
        );
        assert!(
            card.is_expired(card.expires_at),
            "expiry instant itself must be expired (>= semantics)"
        );
        assert!(card.is_expired(gen_at + 31));

        // Regeneration bumps generation and re-stamps timestamps.
        let g0 = card.generation;
        card.regenerate(30);
        assert_eq!(card.generation, g0 + 1);
        assert!(!card.is_expired(card.generated_at));
        assert_eq!(card.status, AgentStatus::Online);

        // Card survives a serde round-trip unchanged (that is what lives in Redis).
        let json = serde_json::to_string(&card).unwrap();
        let back: AgentCard = serde_json::from_str(&json).unwrap();
        assert_eq!(back.agent_id, card.agent_id);
        assert_eq!(back.expires_at, card.expires_at);
        assert_eq!(back.generation, card.generation);

        // Projection keeps discover/delegate consumers working.
        let meta = card.to_metadata();
        assert_eq!(meta.agent_id, "ttl-test-agent");
        assert_eq!(meta.status, AgentStatus::Online);
        assert_eq!(meta.last_seen, card.generated_at);
    }

    #[test]
    fn test_env_secs_helper_defaults_and_parse() {
        // A var that is certainly unset must fall back; no env mutation needed.
        assert_eq!(env_secs("B00T_TEST_DEFINITELY_UNSET_VAR_XYZ", 45), 45);
        // A malformed value must also fall back rather than panic.
        unsafe { std::env::set_var("B00T_TEST_ENV_SECS_BAD", "not-a-number") };
        assert_eq!(env_secs("B00T_TEST_ENV_SECS_BAD", 15), 15);
    }

    /// REQ 1 live behaviour: legacy stale entries are ignored (and lazily
    /// reaped) while live per-agent cards drive `discover_agents_report`.
    /// Skips cleanly when no Redis is reachable (mirrors redis.rs tests).
    #[tokio::test]
    async fn test_discover_agents_report_legacy_reap_and_live_cards() {
        let comms = RedisComms::new(RedisConfig::default(), "test-discover".to_string()).unwrap();
        if !comms.is_available() {
            eprintln!("skipping: no Redis reachable in this environment");
            return;
        }

        // Seed: one fresh + one stale legacy entry, one live card.
        let now = now_unix_secs();
        let fresh_meta = AgentMetadata {
            agent_id: "test-legacy-fresh".to_string(),
            agent_role: "worker".to_string(),
            capabilities: vec![],
            crew: None,
            status: AgentStatus::Online,
            last_seen: now,
            load: 0.0,
            specializations: HashMap::new(),
            subtype: Default::default(),
        };
        let stale_meta = AgentMetadata {
            last_seen: now.saturating_sub(LEGACY_STALE_SECS + 60),
            ..fresh_meta.clone()
        };
        let _ = comms.hset(
            LEGACY_REGISTRY_KEY,
            "test-legacy-fresh",
            &serde_json::to_string(&fresh_meta).unwrap(),
        );
        let _ = comms.hset(
            LEGACY_REGISTRY_KEY,
            "test-legacy-stale",
            &serde_json::to_string(&stale_meta).unwrap(),
        );
        let card = AgentCard::new("test-live-card", "worker", DEFAULT_AGENT_TTL_SECS);
        let _ = comms.setex(
            &format!("{LIVE_AGENT_KEY_PREFIX}test-live-card"),
            &serde_json::to_string(&card).unwrap(),
            DEFAULT_AGENT_TTL_SECS as usize,
        );

        let metadata = AgentMetadata {
            agent_id: "test-coordinator".to_string(),
            agent_role: "test".to_string(),
            capabilities: vec![],
            crew: None,
            status: AgentStatus::Online,
            last_seen: now,
            load: 0.0,
            specializations: HashMap::new(),
            subtype: Default::default(),
        };
        let coordinator = AgentCoordinator::new(
            RedisComms::new(RedisConfig::default(), "test-coordinator".to_string()).unwrap(),
            metadata,
        );
        let report = coordinator.discover_agents_report().await;
        assert!(report.redis_ok, "shared registry must be reachable here");
        assert!(report.redis_error.is_none());
        let ids: Vec<&str> = report.live.iter().map(|a| a.agent_id.as_str()).collect();
        assert!(ids.contains(&"test-legacy-fresh"), "fresh legacy entry is live");
        assert!(ids.contains(&"test-live-card"), "live card is live");
        assert!(
            !ids.contains(&"test-legacy-stale"),
            "stale legacy entry must never surface as live"
        );

        // Lazy reap: the stale field must be gone from the hash now.
        let remaining = comms.hgetall(LEGACY_REGISTRY_KEY).unwrap_or_default();
        assert!(
            !remaining.contains_key("test-legacy-stale"),
            "stale legacy entry must be lazily HDEL'd"
        );

        // Cleanup so repeat runs stay clean.
        let _ = comms.hdel(LEGACY_REGISTRY_KEY, "test-legacy-fresh");
        let _ = comms.del(&format!("{LIVE_AGENT_KEY_PREFIX}test-live-card"));
    }
}
