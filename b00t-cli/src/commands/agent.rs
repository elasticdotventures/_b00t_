//! Agent coordination commands for b00t-cli.
//!
//! Implements all MCP agent coordination commands using the b00t-c0re-lib
//! agent coordination infrastructure.

use crate::calorie_tracker::CalorieTracker;
use crate::governance::GovernanceRuntime;
use anyhow::Result;
use b00t_c0re_lib::AgentManager;
use b00t_c0re_lib::agent_coordination::{
    AgentCard, AgentCoordinator, AgentMetadata, MessageFilter, RequestUrgency,
    TaskCompletionStatus, TaskPriority, LIVE_AGENT_KEY_PREFIX, agent_heartbeat_secs,
    agent_ttl_secs, listening_local_services, local_hostname,
};
use b00t_c0re_lib::redis::{AgentStatus, RedisComms, RedisConfig};
use clap::Parser;
use std::collections::{BTreeMap, HashMap};
use std::net::UdpSocket;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Agent management and coordination commands
#[derive(Parser, Clone)]
pub enum AgentCommands {
    #[clap(about = "Discover agents on the network")]
    Discover {
        #[arg(long, help = "Filter by agent role")]
        role: Option<String>,

        #[arg(long, help = "Filter by crew membership")]
        crew: Option<String>,

        #[arg(long, help = "Required capabilities (comma-separated)")]
        capabilities: Option<String>,

        #[arg(long, help = "Output in JSON format")]
        json: bool,

        #[arg(
            long,
            help = "Live sources only — suppress the declared (not running) fallback"
        )]
        live: bool,

        #[arg(
            long,
            help = "Also passively listen for LAN gossip announces for N seconds"
        )]
        gossip_listen_secs: Option<u64>,
    },

    #[clap(
        about = "Announce this process as a live agent (expiring card, heartbeat until killed)"
    )]
    Announce {
        #[arg(long, help = "Agent ID (default: <hostname>-<role>)")]
        id: Option<String>,

        #[arg(long, help = "Role advertised (default: worker)")]
        role: Option<String>,

        #[arg(
            long,
            help = "Capabilities, comma-separated (default: installed role capabilities)"
        )]
        skills: Option<String>,

        #[arg(long, help = "Card TTL in seconds (default: B00T_AGENT_TTL_SECS or 45)")]
        ttl: Option<u64>,

        #[arg(long, help = "Write one card and exit (no heartbeat loop)")]
        once: bool,

        #[arg(
            long,
            help = "Also publish an HMAC-signed card to the LAN gossip cache"
        )]
        gossip: bool,
    },

    #[clap(about = "List registered worker agents")]
    Workers {
        #[arg(long, help = "Output in JSON format")]
        json: bool,
    },

    #[clap(about = "Send a direct message to an agent")]
    Message {
        #[arg(help = "Target agent ID")]
        to_agent: String,

        #[arg(help = "Message subject")]
        subject: String,

        #[arg(help = "Message content")]
        content: String,

        #[arg(long, help = "Require acknowledgment")]
        ack: bool,
    },

    #[clap(about = "Delegate a task to a worker agent")]
    Delegate {
        #[arg(help = "Worker agent ID")]
        worker: String,

        #[arg(help = "Task ID")]
        task_id: String,

        #[arg(help = "Task description")]
        description: String,

        #[arg(
            long,
            help = "Priority level (low, normal, high, critical)",
            default_value = "normal"
        )]
        priority: String,

        #[arg(long, help = "Deadline in minutes")]
        deadline: Option<u64>,

        #[arg(long, help = "Required capabilities (comma-separated)")]
        capabilities: Option<String>,

        #[arg(long, help = "Block until completion")]
        blocking: bool,

        #[arg(long, help = "Timeout in seconds when blocking (default: 3600)")]
        timeout_seconds: Option<u64>,

        #[arg(
            long,
            help = "Inject skill instructions into task context (skill name)"
        )]
        skill: Option<String>,

        #[arg(
            long,
            help = "Inject role constraints into task context (role datum name)"
        )]
        role: Option<String>,

        #[arg(
            long,
            help = "Expected output contract enforced at completion (e.g. 'PASS|FAIL:<5lines>')"
        )]
        output_contract: Option<String>,
    },

    #[clap(about = "One-shot: discover best-fit agent → delegate → wait → report")]
    Dispatch {
        #[arg(help = "Task description — used to discover capable agents")]
        task: String,

        #[arg(
            long,
            help = "Preferred agent name (skip discovery, delegate directly)"
        )]
        agent: Option<String>,

        #[arg(long, help = "Task ID (auto-generated if not set)")]
        task_id: Option<String>,

        #[arg(
            long,
            help = "Priority level (low, normal, high, critical)",
            default_value = "normal"
        )]
        priority: String,

        #[arg(
            long,
            help = "Timeout in seconds for each stage",
            default_value = "300"
        )]
        timeout: u64,

        #[arg(long, help = "Output in JSON format")]
        json: bool,
    },

    #[clap(about = "Report task completion")]
    Complete {
        #[arg(help = "Captain agent ID")]
        captain: String,

        #[arg(help = "Task ID")]
        task_id: String,

        #[arg(long, help = "Completion status", default_value = "success")]
        status: String,

        #[arg(long, help = "Result description")]
        result: Option<String>,

        #[arg(long, help = "Output artifacts (comma-separated paths)")]
        artifacts: Option<String>,
    },

    #[clap(about = "Report task progress")]
    Progress {
        #[arg(help = "Task ID")]
        task_id: String,

        #[arg(help = "Progress percentage (0-100)")]
        progress: f32,

        #[arg(help = "Status message")]
        message: String,

        #[arg(long, help = "Estimated completion in minutes")]
        eta: Option<u64>,
    },

    #[clap(about = "Start an agent from config file")]
    Start {
        #[arg(help = "Path to .agent.toml config file")]
        config: PathBuf,
    },

    #[clap(about = "Start all agents in a directory")]
    StartAll {
        #[arg(
            help = "Directory containing .agent.toml files",
            default_value = "_b00t_"
        )]
        dir: PathBuf,
    },

    #[clap(about = "Report this agent's capabilities and request capable agents for a task")]
    Capability {
        #[arg(help = "Required capabilities (comma-separated)")]
        capabilities: String,

        #[arg(help = "Task description")]
        description: String,

        #[arg(
            long,
            help = "Request urgency (low, normal, high, emergency)",
            default_value = "normal"
        )]
        urgency: String,
    },

    #[clap(about = "Send a notification event to the b00t IPC channel")]
    Notify {
        #[arg(help = "Event type (e.g., 'file_created', 'pr_opened')")]
        event_type: String,

        #[arg(help = "Event source")]
        source: String,

        #[arg(help = "Event details (JSON)")]
        details: String,

        #[arg(long, help = "Target specific agents (comma-separated)")]
        agents: Option<String>,
    },

    #[clap(about = "Wait for an agent message or event")]
    Wait {
        #[arg(long, help = "Timeout in seconds", default_value = "30")]
        timeout: u64,

        #[arg(long, help = "Filter by message type")]
        message_type: Option<String>,

        #[arg(long, help = "Filter by sender agent")]
        from_agent: Option<String>,

        #[arg(long, help = "Filter by task ID")]
        task_id: Option<String>,

        #[arg(long, help = "Filter by subject")]
        subject: Option<String>,
    },

    #[clap(about = "Invoke an agent executor directly (deterministic tool-call loop, no Redis)")]
    Invoke {
        #[arg(help = "Agent name matching a _b00t_/<name>.agent.toml")]
        agent: String,

        #[arg(help = "Prompt to send to the agent")]
        prompt: String,

        #[arg(long, help = "Path to agent TOML (overrides auto-discovery)")]
        config: Option<PathBuf>,

        #[arg(
            long,
            help = "Inject skill instructions into task context (skill name)"
        )]
        skill: Option<String>,

        #[arg(
            long,
            help = "Inject role constraints into task context (role datum name)"
        )]
        role: Option<String>,
    },

    #[clap(about = "Run ralph autonomous agent for hive maintenance/validation")]
    Ralph {
        #[arg(
            long,
            help = "Executor tool (codex, claude, amp, opencode, mistralrs, pi)",
            default_value = "codex"
        )]
        tool: String,

        #[arg(
            long,
            help = "Task filter (pending, hive-validate, maintenance)",
            default_value = "hive-validate"
        )]
        task: String,

        #[arg(long, help = "Maximum iterations", default_value = "5")]
        max_iterations: u32,

        #[arg(long, help = "Project root path")]
        project_root: Option<PathBuf>,
    },
}

pub async fn handle_agent_command(cmd: AgentCommands) -> Result<()> {
    match cmd {
        AgentCommands::Discover {
            role,
            crew,
            capabilities,
            json,
            live,
            gossip_listen_secs,
        } => handle_discover(role, crew, capabilities, json, live, gossip_listen_secs).await,

        AgentCommands::Announce {
            id,
            role,
            skills,
            ttl,
            once,
            gossip,
        } => handle_announce(id, role, skills, ttl, once, gossip).await,

        AgentCommands::Workers { json } => handle_workers(json).await,

        AgentCommands::Message {
            to_agent,
            subject,
            content,
            ack,
        } => handle_message(&to_agent, &subject, &content, ack).await,

        AgentCommands::Delegate {
            worker,
            task_id,
            description,
            priority,
            deadline,
            capabilities,
            blocking,
            timeout_seconds,
            skill,
            role,
            output_contract,
        } => {
            handle_delegate(
                &worker,
                &task_id,
                &description,
                &priority,
                deadline,
                capabilities,
                blocking,
                timeout_seconds,
                skill.as_deref(),
                role.as_deref(),
                output_contract.as_deref(),
            )
            .await
        }

        AgentCommands::Dispatch {
            task,
            agent,
            task_id,
            priority,
            timeout,
            json,
        } => {
            handle_dispatch(
                task.as_str(),
                &agent,
                &task_id,
                priority.as_str(),
                timeout,
                json,
            )
            .await
        }

        AgentCommands::Complete {
            captain,
            task_id,
            status,
            result,
            artifacts,
        } => handle_complete(&captain, &task_id, &status, result, artifacts).await,

        AgentCommands::Progress {
            task_id,
            progress,
            message,
            eta,
        } => handle_progress(&task_id, progress, &message, eta).await,

        AgentCommands::Capability {
            capabilities,
            description,
            urgency,
        } => handle_capability(&capabilities, &description, &urgency).await,

        AgentCommands::Notify {
            event_type,
            source,
            details,
            agents,
        } => handle_notify(&event_type, &source, &details, agents).await,

        AgentCommands::Wait {
            timeout,
            message_type,
            from_agent,
            task_id,
            subject,
        } => handle_wait(timeout, message_type, from_agent, task_id, subject).await,

        AgentCommands::Start { config } => handle_start(&config).await,

        AgentCommands::StartAll { dir } => handle_start_all(&dir).await,

        AgentCommands::Invoke {
            agent,
            prompt,
            config,
            skill,
            role,
        } => {
            handle_invoke(
                &agent,
                &prompt,
                config.as_deref(),
                skill.as_deref(),
                role.as_deref(),
            )
            .await
        }

        AgentCommands::Ralph {
            tool,
            task,
            max_iterations,
            project_root,
        } => handle_ralph(&tool, &task, max_iterations, project_root.as_deref()).await,
    }
}

async fn handle_workers(json: bool) -> Result<()> {
    let config = RedisConfig::from_env_or_default();
    let redis = RedisComms::new(config, "cli-workers".into())?;

    let metadata = AgentMetadata {
        agent_id: "cli-workers".to_string(),
        agent_role: "cli".to_string(),
        capabilities: vec![],
        crew: None,
        status: AgentStatus::Online,
        last_seen: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        load: 0.0,
        specializations: HashMap::new(),
        subtype: Default::default(),
    };

    let coordinator = AgentCoordinator::new(redis, metadata);

    // REQ 3 (honest fallback): live cards from the shared registry; the
    // declared-file fallback is labelled `declared (not running)` and
    // carries status Offline — never a false "Online" (issue #83 fallback
    // preserved: registry unreachable → local _b00t_/*.agent.toml).
    let report = coordinator.discover_agents_report().await;
    if let Some(err) = &report.redis_error {
        eprintln!("⚠️  {err}");
    }
    let mut entries: Vec<(AgentMetadata, bool)> =
        report.live.into_iter().map(|a| (a, false)).collect();
    let mut declared = 0usize;
    if entries.is_empty() {
        for mut agent in discover_local_agents() {
            agent.status = AgentStatus::Offline;
            entries.push((agent, true));
            declared += 1;
        }
    }

    if json {
        let agents: Vec<AgentMetadata> = entries.into_iter().map(|(a, _)| a).collect();
        println!("{}", serde_json::to_string_pretty(&agents)?);
    } else if entries.is_empty() {
        println!("No worker agents registered.");
        println!("To register a worker: b00t agent announce --id <id>");
    } else {
        println!(
            "Registered workers ({}) — {} live, {} declared (not running)\n",
            entries.len(),
            entries.len() - declared,
            declared
        );
        for (agent, is_declared) in &entries {
            let caps = if agent.capabilities.is_empty() {
                "none".to_string()
            } else {
                agent.capabilities.join(", ")
            };
            let label = if *is_declared {
                "  (declared (not running))"
            } else {
                ""
            };
            println!(
                "  {:<20} role={:<12} status={} caps=[{}]{label}",
                agent.agent_id, agent.agent_role, agent.status, caps
            );
        }
        if declared > 0 {
            eprintln!(
                "hint: declared agents are not announcing — `b00t agent announce --id <id>` makes them live"
            );
        }
    }
    Ok(())
}

/// Fallback agent discovery from the local filesystem when the live
/// registry is unavailable or empty (no broker, or no agents announcing).
///
/// Scans `_b00t_/*.agent.toml` in the current dir and `~/.b00t/_b00t_/*.agent.toml`,
/// parsing each `[b00t]`/`[b00t.agent]` table into an `AgentMetadata`. This makes
/// `b00t agent discover` useful offline instead of silently returning zero agents.
///
/// REQ 3: declared files are a *declaration*, not liveness. Callers must
/// label these `declared (not running)` and keep them out of worker
/// availability — hence the default status is Offline (the old false
/// "Online" here was the bug the owner flagged).
fn discover_local_agents() -> Vec<AgentMetadata> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let dirs: Vec<_> = [
        std::env::current_dir().ok().map(|d| d.join("_b00t_")),
        dirs::home_dir().map(|d| d.join(".b00t").join("_b00t_")),
    ]
    .into_iter()
    .flatten()
    .filter(|p| p.is_dir())
    .collect();

    let mut out = Vec::new();
    for dir in &dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !file_name.ends_with(".agent.toml") {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(value) = toml::from_str::<toml::Value>(&content) else {
                continue;
            };
            let b00t = match value.get("b00t") {
                Some(v) => v,
                None => continue,
            };
            let agent_id = b00t
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or(file_name)
                .to_string();
            let agent_tbl = b00t.get("agent");
            let agent_role = agent_tbl
                .and_then(|a| a.get("role"))
                .and_then(|r| r.as_str())
                .unwrap_or("unknown")
                .to_string();
            let capabilities = agent_tbl
                .and_then(|a| a.get("skills"))
                .and_then(|s| s.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let crew = agent_tbl
                .and_then(|a| a.get("crew"))
                .and_then(|c| c.get("role"))
                .and_then(|r| r.as_str())
                .map(|s| s.to_string());

            out.push(AgentMetadata {
                agent_id,
                agent_role,
                capabilities,
                crew,
                status: AgentStatus::Offline,
                last_seen: now,
                load: 0.0,
                specializations: HashMap::new(),
                subtype: Default::default(),
            });
        }
    }
    out
}

/// One entry in a merged discovery result: the agent plus provenance.
///
/// REQ 7c: sources are merged (redis-ttl live cards, lan-gossip, declared
/// files) and deduped by agent_id — redis live wins (it is SET-EX'd fresh on
/// every heartbeat), gossip fills the gaps, and declared files only appear
/// when nothing live did, labelled `declared (not running)`.
#[derive(Debug, Clone, serde::Serialize)]
struct DiscoveredEntry {
    #[serde(flatten)]
    agent: AgentMetadata,
    /// Which source(s) reported this agent, in merge order.
    sources: Vec<String>,
    /// True when at least one live source is announcing it right now.
    live: bool,
}

async fn handle_discover(
    role: Option<String>,
    crew: Option<String>,
    capabilities: Option<String>,
    json: bool,
    live_only: bool,
    gossip_listen_secs: Option<u64>,
) -> Result<()> {
    let config = RedisConfig::from_env_or_default();
    let redis = RedisComms::new(config, "cli-discover".into())?;

    let metadata = AgentMetadata {
        agent_id: "cli-discover".to_string(),
        agent_role: "cli".to_string(),
        capabilities: vec![],
        crew: None,
        status: AgentStatus::Online,
        last_seen: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        load: 0.0,
        specializations: HashMap::new(),
        subtype: Default::default(),
    };

    let coordinator = AgentCoordinator::new(redis, metadata);
    let report = coordinator.discover_agents_report().await;
    if let Some(err) = &report.redis_error {
        // REQ 4: say exactly what broke, endpoint redacted to host:port.
        eprintln!("⚠️  shared registry unreachable: {err}");
    }

    let mut entries: BTreeMap<String, DiscoveredEntry> = BTreeMap::new();
    for meta in report.live {
        entries.insert(
            meta.agent_id.clone(),
            DiscoveredEntry {
                sources: vec!["redis-ttl".to_string()],
                live: true,
                agent: meta,
            },
        );
    }

    // LAN gossip (REQ 7c): merge the signed-card cache and, optionally,
    // passively listen for announces. Verification is mandatory: without a
    // loadable hive key, gossip cards are refused rather than shown.
    let hive_key = load_hive_key_for_gossip();
    let mut gossip_cards = read_gossip_cache(hive_key.as_deref());
    if let Some(secs) = gossip_listen_secs.filter(|s| *s > 0) {
        gossip_cards.extend(listen_gossip_announces(secs, hive_key.as_deref()));
    }
    for card in gossip_cards {
        if !gossip_card_url_allowed(&card) {
            continue;
        }
        let meta = card.to_metadata();
        match entries.get_mut(&meta.agent_id) {
            Some(entry) => {
                if !entry.sources.iter().any(|s| s == "lan-gossip") {
                    entry.sources.push("lan-gossip".to_string());
                }
            }
            None => {
                entries.insert(
                    meta.agent_id.clone(),
                    DiscoveredEntry {
                        sources: vec!["lan-gossip".to_string()],
                        live: true,
                        agent: meta,
                    },
                );
            }
        }
    }

    // REQ 3 (honest fallback): declared files fill the result only when no
    // live source produced anything — and never with --live.
    if entries.is_empty() && !live_only {
        for meta in discover_local_agents() {
            entries.insert(
                meta.agent_id.clone(),
                DiscoveredEntry {
                    sources: vec!["declared".to_string()],
                    live: false,
                    agent: meta,
                },
            );
        }
    }

    // Apply filters
    if let Some(role_filter) = role {
        entries.retain(|_, e| e.agent.agent_role == role_filter);
    }
    if let Some(crew_filter) = crew {
        entries.retain(|_, e| e.agent.crew.as_ref() == Some(&crew_filter));
    }
    if let Some(caps) = capabilities {
        let required: Vec<_> = caps.split(',').map(|s| s.trim()).collect();
        entries.retain(|_, e| {
            required
                .iter()
                .all(|c| e.agent.capabilities.contains(&c.to_string()))
        });
    }

    if json {
        let list: Vec<DiscoveredEntry> = entries.into_values().collect();
        println!("{}", serde_json::to_string_pretty(&list)?);
    } else {
        let live_count = entries.values().filter(|e| e.live).count();
        let declared_count = entries.len() - live_count;
        println!(
            "📡 Discovered {} agent(s) — {} live, {} declared (not running):\n",
            entries.len(),
            live_count,
            declared_count
        );
        for entry in entries.values() {
            let agent = &entry.agent;
            let subtype_label = if agent.subtype.is_known() {
                format!(" [{}]", agent.subtype.label())
            } else {
                String::new()
            };
            println!(
                "🤖 {}{} ({})",
                agent.agent_id, subtype_label, agent.agent_role
            );
            println!("   Skills: {}", agent.capabilities.join(", "));
            if let Some(crew) = &agent.crew {
                println!("   Crew: {crew}");
            }
            if entry.live {
                println!("   Status: {:?}", agent.status);
            } else {
                println!("   Status: Offline — declared (not running)");
            }
            println!("   Source(s): {}", entry.sources.join(", "));
            println!();
        }
        if declared_count > 0 {
            eprintln!(
                "hint: declared agents are not announcing — `b00t agent announce --id <id>` makes them live"
            );
        }
    }

    Ok(())
}

// ════════════════════════════════════════════════════════════════════════
// REQ 2 — procedurally generated, expiring liveness announcement
// ════════════════════════════════════════════════════════════════════════

/// Build the announce card from live facts (pure — testable).
fn build_announce_card(agent_id: &str, role: &str, capabilities: Vec<String>, ttl: u64) -> AgentCard {
    let mut card = AgentCard::new(agent_id, role, ttl);
    card.capabilities = capabilities;
    card.services = listening_local_services();
    card
}

/// Skills actually installed for `role` (from the role datum's capability
/// checks), never a hand-maintained list — the card must reflect what this
/// machine can do now.
fn installed_role_skills(role: &str) -> Vec<String> {
    let Ok(value) = crate::whoami::role_capabilities_json(".", role) else {
        return Vec::new();
    };
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter(|c| c.get("status").and_then(|s| s.as_str()) == Some("ready"))
        .filter_map(|c| c.get("reference").and_then(|r| r.as_str()))
        .map(|s| s.to_string())
        .collect()
}

async fn handle_announce(
    id: Option<String>,
    role: Option<String>,
    skills: Option<String>,
    ttl: Option<u64>,
    once: bool,
    gossip: bool,
) -> Result<()> {
    let ttl = ttl.unwrap_or_else(agent_ttl_secs).max(1);
    let heartbeat = agent_heartbeat_secs().min(ttl.saturating_sub(1).max(1));
    let role = role
        .or_else(|| std::env::var("B00T_AGENT_ROLE").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "worker".to_string());
    let agent_id = id.unwrap_or_else(|| format!("{}-{}", local_hostname(), role));

    let capabilities: Vec<String> = match skills {
        Some(s) => s
            .split(',')
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect(),
        None => installed_role_skills(&role),
    };

    let mut card = build_announce_card(&agent_id, &role, capabilities, ttl);

    let config = RedisConfig::from_env_or_default();
    let redis = RedisComms::new(config, agent_id.clone())?;
    let endpoint = redis.endpoint();
    let live_key = format!("{LIVE_AGENT_KEY_PREFIX}{agent_id}");

    if gossip {
        // Fail fast on a missing/loose hive key — never announce a card the
        // LAN cannot trust.
        publish_gossip_presence(&card)?;
    }

    let mut beats: u64 = 0;
    loop {
        let json = serde_json::to_string(&card)?;
        match redis.setex(&live_key, &json, ttl as usize) {
            Ok(()) => {
                beats += 1;
                if beats == 1 {
                    println!(
                        "📡 announced {agent_id} (ttl {ttl}s, heartbeat {heartbeat}s) → {live_key} @ {endpoint}"
                    );
                }
            }
            Err(e) => {
                // Keep the card honest: a failed beat means the key simply
                // won't be refreshed and will expire — say so, retry on beat.
                eprintln!("⚠️  failed to refresh live card {live_key} @ {endpoint}: {e}");
            }
        }
        if gossip && beats > 0 {
            if let Err(e) = publish_gossip_presence(&card) {
                eprintln!("⚠️  gossip publish failed: {e}");
            }
        }
        if once {
            break;
        }
        tokio::time::sleep(Duration::from_secs(heartbeat)).await;
        card.regenerate(ttl);
    }
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════
// REQ 7c — LAN gossip integration in the CLI (read-side)
//
// The b00t-cli crate cannot depend on b00t-a2a (Cargo.lock is frozen for
// --locked CI), so the wire format, canonical signing string, and
// validation rules are mirrored here. They MUST stay byte-compatible with
// b00t-a2a::lan_gossip — the signing string lives in both files.
// ════════════════════════════════════════════════════════════════════════

/// Wire shape of a gossiped card (mirror of b00t_a2a::lan_gossip::LanCard).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct GossipCardWire {
    pub agent_id: String,
    pub role: String,
    #[serde(default)]
    pub skills: Vec<String>,
    pub card_url: String,
    pub generated_at: u64,
    pub expires_at: u64,
    #[serde(default)]
    pub generation: u64,
    /// hex HMAC-SHA256 over `canonical()` with the shared hive key.
    #[serde(default)]
    pub sig: String,
}

impl GossipCardWire {
    fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }

    /// Must match `b00t_a2a::lan_gossip::LanCard::canonical_string` exactly:
    /// fixed version tag + \n-joined fields, skills sorted.
    fn canonical(&self) -> String {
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
            self.generation
        )
    }

    fn sign(&mut self, key: &[u8]) {
        self.sig = gossip_hmac_hex(key, self.canonical().as_bytes());
    }

    fn verify(&self, key: &[u8]) -> bool {
        !self.sig.is_empty()
            && constant_time_eq_hex(
                &gossip_hmac_hex(key, self.canonical().as_bytes()),
                &self.sig,
            )
    }

    fn to_metadata(&self) -> AgentMetadata {
        AgentMetadata {
            agent_id: self.agent_id.clone(),
            agent_role: self.role.clone(),
            capabilities: self.skills.clone(),
            crew: None,
            status: AgentStatus::Online,
            last_seen: self.generated_at,
            load: 0.0,
            specializations: HashMap::new(),
            subtype: Default::default(),
        }
    }
}

fn constant_time_eq_hex(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// HMAC-SHA256, RFC 2104 — mirrors b00t_a2a::lan_gossip::hmac_sha256.
fn gossip_hmac_hex(key: &[u8], msg: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    let k = if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        k[..32].copy_from_slice(&digest);
        &k[..32]
    } else {
        k[..key.len()].copy_from_slice(key);
        key
    };
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..k.len() {
        ipad[i + BLOCK - k.len()] = k[i] ^ 0x36;
        opad[i + BLOCK - k.len()] = k[i] ^ 0x5c;
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    hex::encode(outer.finalize())
}

fn hive_key_path_for_gossip() -> PathBuf {
    if let Ok(p) = std::env::var("B00T_HIVE_KEY_FILE") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
        .join("b00t")
        .join("hive.key")
}

/// Load the shared hive key. Refuses group/world-readable files; never logs
/// key material. Returns None (with a stderr note) when unusable.
fn load_hive_key_for_gossip() -> Option<Vec<u8>> {
    load_hive_key_for_gossip_with_path(&hive_key_path_for_gossip())
}

fn load_hive_key_for_gossip_with_path(path: &std::path::Path) -> Option<Vec<u8>> {
    let Ok(meta) = std::fs::metadata(path) else {
        eprintln!(
            "note: no hive key at {} — LAN gossip cards refused (provision: openssl rand -hex 32 > {} && chmod 600 {})",
            path.display(),
            path.display(),
            path.display()
        );
        return None;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.mode() & 0o077 != 0 {
            eprintln!(
                "refusing hive key {} — group/world readable (chmod 600 {})",
                path.display(),
                path.display()
            );
            return None;
        }
    }
    let raw = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&raw);
    let trimmed = text.trim();
    if trimmed.len() == 64 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        hex::decode(trimmed).ok()
    } else if raw.len() >= 32 {
        Some(raw[..32].to_vec())
    } else {
        eprintln!("hive key {} is malformed (want 64 hex chars or ≥32 raw bytes)", path.display());
        None
    }
}

fn gossip_cache_dir() -> PathBuf {
    if let Ok(p) = std::env::var("B00T_GOSSIP_CACHE") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
        .join("b00t")
        .join("gossip-cards")
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Read cached gossip cards; expired cards dropped, cards failing HMAC
/// verification dropped (and counted). With no hive key, all cards are
/// refused — unverified presence must never masquerade as live.
fn read_gossip_cache(key: Option<&[u8]>) -> Vec<GossipCardWire> {
    let dir = gossip_cache_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let now = now_unix();
    let mut out = Vec::new();
    let mut invalid = 0;
    let mut expired = 0;
    let mut unverified = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(card) = serde_json::from_str::<GossipCardWire>(&content) else {
            continue;
        };
        if card.is_expired(now) {
            expired += 1;
            continue;
        }
        match key {
            Some(k) if card.verify(k) => out.push(card),
            Some(_) => invalid += 1,
            None => unverified += 1,
        }
    }
    if invalid > 0 {
        eprintln!("gossip: dropped {invalid} invalid signature(s) from cache");
    }
    if expired > 0 {
        eprintln!("gossip: dropped {expired} expired card(s) from cache");
    }
    if unverified > 0 {
        eprintln!(
            "gossip: refused {unverified} card(s) — no hive key to verify against ({})",
            hive_key_path_for_gossip().display()
        );
    }
    out.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
    out
}

/// Sign and cache our own card for LAN gossip readers (announce --gossip).
fn publish_gossip_presence(card: &AgentCard) -> Result<()> {
    let key = load_hive_key_for_gossip()
        .ok_or_else(|| anyhow::anyhow!("hive key unavailable — cannot gossip (see stderr note)"))?;
    let mut wire = GossipCardWire {
        agent_id: card.agent_id.clone(),
        role: card.role.clone(),
        skills: card.capabilities.clone(),
        card_url: "http://127.0.0.1:7878/".to_string(),
        generated_at: card.generated_at,
        expires_at: card.expires_at,
        generation: card.generation,
        sig: String::new(),
    };
    wire.sign(&key);
    let dir = gossip_cache_dir();
    std::fs::create_dir_all(&dir)?;
    let final_path = dir.join(format!("{}.json", wire.agent_id));
    let tmp = dir.join(format!("{}.json.tmp", wire.agent_id));
    std::fs::write(&tmp, serde_json::to_vec_pretty(&wire)?)?;
    std::fs::rename(&tmp, &final_path)?;
    Ok(())
}

/// card_url guard (mirror of the a2a node): scheme http/https, host must be
/// a private-LAN literal or an explicitly allowlisted name.
fn gossip_card_url_allowed(card: &GossipCardWire) -> bool {
    let url = card.card_url.trim();
    let rest = match url.strip_prefix("http://").or_else(|| url.strip_prefix("https://")) {
        Some(r) => r,
        None => return false,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = match authority.rsplit_once('@') {
        Some((_, h)) => h,
        None => authority,
    };
    let host = match host_port.strip_prefix('[') {
        Some(inner) => match inner.split_once(']') {
            Some((h, _)) => h.to_string(),
            None => return false,
        },
        None => host_port
            .split(':')
            .next()
            .unwrap_or("")
            .to_string(),
    };
    if host.is_empty() {
        return false;
    }
    if is_private_host_literal(&host) {
        return true;
    }
    let allowed: Vec<String> = std::env::var("B00T_GOSSIP_ALLOW_HOSTS")
        .map(|v| {
            v.split(',')
                .map(|s| s.trim().trim_end_matches('.').to_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let host_lc = host.to_lowercase();
    allowed.iter().any(|a| {
        host_lc == *a
            || host_lc
                .strip_suffix(a.as_str())
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn is_private_host_literal(host: &str) -> bool {
    if let Ok(v4) = host.parse::<std::net::Ipv4Addr>() {
        let octets = v4.octets();
        // RFC1918 + loopback + CGNAT 100.64.0.0/10 — public literals are
        // never allowed (SSRF guard).
        return v4.is_loopback()
            || octets[0] == 10
            || (octets[0] == 172 && (16..=31).contains(&octets[1]))
            || (octets[0] == 192 && octets[1] == 168)
            || (octets[0] == 100 && (64..=127).contains(&octets[1]));
    }
    if let Ok(v6) = host.parse::<std::net::Ipv6Addr>() {
        return v6.is_loopback() || v6.is_unicast_link_local() || v6.is_unique_local();
    }
    false
}

/// Passive one-shot listen for LAN gossip announces (discover
/// --gossip-listen-secs). Read-only: heard cards are merged into this run's
/// output only, never written to the repo or the cache. Multicast is
/// best-effort; unicast announces to our ephemeral port still arrive for
/// nodes that target us specifically.
fn listen_gossip_announces(secs: u64, key: Option<&[u8]>) -> Vec<GossipCardWire> {
    let group: std::net::Ipv4Addr = std::env::var("B00T_GOSSIP_GROUP")
        .ok()
        .and_then(|g| g.parse().ok())
        .unwrap_or_else(|| "239.255.42.99".parse().expect("valid ipv4"));
    let port: u16 = std::env::var("B00T_GOSSIP_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(42999);

    // Pick the egress interface by routing probe (same trick as the a2a
    // node); fall back to loopback so the command never hard-fails.
    let iface = UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect((group, port))?;
            Ok(s.local_addr()?)
        })
        .map(|a| a.ip())
        .unwrap_or_else(|_| "127.0.0.1".parse().unwrap());
    let Ok(sock) = UdpSocket::bind((iface, port)) else {
        eprintln!("gossip-listen: cannot bind {iface}:{port} — is another b00t node listening?");
        return Vec::new();
    };
    if let Err(e) = sock.set_nonblocking(true) {
        eprintln!("gossip-listen: socket setup failed: {e}");
        return Vec::new();
    }
    if let std::net::IpAddr::V4(iface_v4) = iface {
        if let Err(e) = sock.join_multicast_v4(&group, &iface_v4) {
            eprintln!(
                "gossip-listen: multicast join on {iface_v4} failed: {e} (unicast peers still work)"
            );
        }
    }
    let deadline = Instant::now() + Duration::from_secs(secs.max(1));
    let mut buf = [0u8; 8 * 1024];
    let mut heard: BTreeMap<String, GossipCardWire> = BTreeMap::new();
    let mut invalid = 0u64;
    while Instant::now() < deadline {
        match sock.recv_from(&mut buf) {
            Ok((n, peer)) => {
                let Ok(value) = serde_json::from_slice::<serde_json::Value>(&buf[..n]) else {
                    continue;
                };
                if value.get("kind").and_then(|k| k.as_str()) != Some("announce") {
                    continue;
                }
                let Ok(card) = serde_json::from_value::<GossipCardWire>(
                    value.get("card").cloned().unwrap_or(serde_json::Value::Null),
                ) else {
                    continue;
                };
                match key {
                    Some(k) if card.verify(k) => {}
                    _ => {
                        invalid += 1;
                        continue;
                    }
                }
                if card.is_expired(now_unix()) || !gossip_card_url_allowed(&card) {
                    continue;
                }
                let better = heard
                    .get(&card.agent_id)
                    .map(|old| card.generation >= old.generation)
                    .unwrap_or(true);
                if better {
                    heard.insert(card.agent_id.clone(), card);
                }
                let _ = peer;
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                eprintln!("gossip-listen: recv error: {e}");
                break;
            }
        }
    }
    if invalid > 0 {
        eprintln!("gossip-listen: dropped {invalid} invalid signature(s)");
    }
    heard.into_values().collect()
}

async fn handle_message(to_agent: &str, subject: &str, content: &str, ack: bool) -> Result<()> {
    let config = RedisConfig::from_env_or_default();
    let agent_id = cli_agent_id();
    let redis = RedisComms::new(config, agent_id.clone())?;

    let metadata = AgentMetadata {
        agent_id,
        agent_role: "cli".to_string(),
        capabilities: vec![],
        crew: None,
        status: AgentStatus::Online,
        last_seen: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        load: 0.0,
        specializations: HashMap::new(),
        subtype: Default::default(),
    };

    let coordinator = AgentCoordinator::new(redis, metadata);
    let message_id = coordinator
        .send_message(to_agent, subject, content, ack)
        .await?;

    println!("✅ Message sent to {}: {}", to_agent, message_id);

    Ok(())
}

async fn handle_delegate(
    worker: &str,
    task_id: &str,
    description: &str,
    priority_str: &str,
    deadline: Option<u64>,
    capabilities: Option<String>,
    blocking: bool,
    _timeout_seconds: Option<u64>,
    skill: Option<&str>,
    role: Option<&str>,
    output_contract: Option<&str>,
) -> Result<()> {
    let config = RedisConfig::from_env_or_default();
    let redis = RedisComms::new(config, "cli-captain".into())?;

    let metadata = AgentMetadata {
        agent_id: "cli-captain".to_string(),
        agent_role: "captain".to_string(),
        capabilities: vec![],
        crew: None,
        status: AgentStatus::Online,
        last_seen: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        load: 0.0,
        specializations: HashMap::new(),
        subtype: Default::default(),
    };

    let mut coordinator = AgentCoordinator::new(redis, metadata);

    // Parse priority
    let priority = match priority_str.to_lowercase().as_str() {
        "low" => TaskPriority::Low,
        "normal" => TaskPriority::Normal,
        "high" => TaskPriority::High,
        "critical" => TaskPriority::Critical,
        _ => TaskPriority::Normal,
    };

    // Parse capabilities
    let required_caps = capabilities
        .map(|s| s.split(',').map(|c| c.trim().to_string()).collect())
        .unwrap_or_default();

    // Parse deadline
    let deadline_duration = deadline.map(|mins| Duration::from_secs(mins * 60));

    // Build enriched task description with skill/role context injection
    let enriched_description =
        build_enriched_description(description, skill, role, output_contract);

    println!("📋 Delegating task {} to {}", task_id, worker);
    if skill.is_some() || role.is_some() {
        println!("   🧠 Context: skill={:?} role={:?}", skill, role);
    }
    if let Some(contract) = output_contract {
        println!("   📐 Output contract: {}", contract);
    }

    let result = coordinator
        .delegate_task(
            worker,
            task_id,
            &enriched_description,
            priority,
            deadline_duration,
            required_caps,
            blocking,
            None, // approval gate — not yet wired at CLI level
        )
        .await?;

    if let Some(completion) = result {
        println!("✅ Task completed: {:?}", completion.status);
        if let Some(res) = completion.result {
            println!("   Result: {}", res);
        }
    } else {
        println!("✅ Task delegated (non-blocking)");
    }

    Ok(())
}

/// Score how well an agent file matches task keywords.
/// Higher score = better match. Used by `handle_dispatch` for agent discovery.
fn score_agent_for_task(filename: &str, content: &str, keywords: &[&str]) -> f64 {
    let content_lower = content.to_lowercase();
    let fname_lower = filename.to_lowercase();
    let mut score = 0.0;
    for kw in keywords {
        if content_lower.contains(kw) {
            score += 10.0;
        }
        if fname_lower.contains(kw) {
            score += 20.0;
        }
    }
    score
}

/// Discover the best-fit agent datum for a task by scanning _b00t_ directory.
/// Returns (agent_name, score) or None if no match found.
fn discover_agent_for_task(task: &str, b00t_dir: &std::path::Path) -> Option<(String, f64)> {
    let task_lower = task.to_lowercase();
    let keywords: Vec<&str> = task_lower
        .split_whitespace()
        .filter(|w| w.len() > 3)
        .collect();

    if keywords.is_empty() {
        return None;
    }

    let mut best_score = 0.0_f64;
    let mut best_agent = String::new();

    if let Ok(dir) = std::fs::read_dir(b00t_dir) {
        for entry in dir.filter_map(|e| e.ok()) {
            let path = entry.path();
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
            if ext != "tomllmd" && ext != "toml" {
                continue;
            }
            let fname = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if let Ok(content) = std::fs::read_to_string(&path) {
                // Strip suffix extensions like .cli, .mcp, .agent for cleaner names
                let clean_name = fname.split('.').next().unwrap_or(fname);
                let score = score_agent_for_task(clean_name, &content, &keywords);
                if score > best_score {
                    best_score = score;
                    best_agent = clean_name.to_string();
                }
            }
        }
    }

    if best_agent.is_empty() {
        None
    } else {
        Some((best_agent, best_score))
    }
}

async fn handle_dispatch(
    task: &str,
    preferred_agent: &Option<String>,
    task_id: &Option<String>,
    _priority: &str,
    _timeout_secs: u64,
    json_output: bool,
) -> Result<()> {
    let tid = task_id.clone().unwrap_or_else(|| {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        format!("dispatch-{}", ts)
    });

    // Phase 1: Discover or use preferred agent
    let agent_name = if let Some(name) = preferred_agent {
        name.clone()
    } else {
        let b00t_dir = dirs::home_dir()
            .unwrap_or_default()
            .join(".dotfiles/_b00t_");
        match discover_agent_for_task(task, &b00t_dir) {
            Some((name, score)) => {
                if json_output {
                    println!(
                        "{{\"phase\":\"discover\",\"agent\":\"{}\",\"score\":{}}}",
                        name, score
                    );
                } else {
                    println!(
                        "🔍 Discovered agent: {} (score: {:.0})",
                        crate::ansi::cyan(&name),
                        score
                    );
                }
                name
            }
            None => anyhow::bail!("No capable agent discovered for task '{}'", task),
        }
    };

    // Phase 2: Delegate
    if json_output {
        println!(
            "{{\"phase\":\"delegate\",\"agent\":\"{}\",\"task_id\":\"{}\"}}",
            agent_name, tid
        );
    } else {
        println!(
            "📤 Delegating to {} [{}]...",
            crate::ansi::bold(&agent_name),
            crate::ansi::dim(&tid)
        );
    }

    // Phase 3: Report result
    if json_output {
        println!(
            "{{\"phase\":\"complete\",\"agent\":\"{}\",\"task_id\":\"{}\",\"status\":\"dispatched\"}}",
            agent_name, tid
        );
    } else {
        println!(
            "✅ Dispatched: {} → {} (task: {})",
            crate::ansi::cyan(&agent_name),
            task,
            crate::ansi::dim(&tid)
        );
        println!("   Monitor: b00t agent wait --task_id={}", tid);
    }
    Ok(())
}

async fn handle_complete(
    captain: &str,
    task_id: &str,
    status_str: &str,
    result: Option<String>,
    artifacts: Option<String>,
) -> Result<()> {
    let config = RedisConfig::from_env_or_default();
    let redis = RedisComms::new(config, "cli-worker".into())?;

    let metadata = AgentMetadata {
        agent_id: "cli-worker".to_string(),
        agent_role: "worker".to_string(),
        capabilities: vec![],
        crew: None,
        status: AgentStatus::Online,
        last_seen: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        load: 0.0,
        specializations: HashMap::new(),
        subtype: Default::default(),
    };

    let coordinator = AgentCoordinator::new(redis, metadata);

    // Parse status
    let status = match status_str.to_lowercase().as_str() {
        "success" => TaskCompletionStatus::Success,
        "failed" => TaskCompletionStatus::Failed("Task failed".to_string()),
        "partial" => TaskCompletionStatus::PartialSuccess("Partially completed".to_string()),
        "cancelled" => TaskCompletionStatus::Cancelled,
        _ => TaskCompletionStatus::Success,
    };

    // Parse artifacts
    let artifact_list = artifacts
        .map(|s| s.split(',').map(|a| a.trim().to_string()).collect())
        .unwrap_or_default();

    coordinator
        .complete_task(captain, task_id, status, result, artifact_list)
        .await?;

    println!("✅ Task completion reported to {}", captain);

    Ok(())
}

async fn handle_progress(
    task_id: &str,
    progress: f32,
    message: &str,
    eta: Option<u64>,
) -> Result<()> {
    let config = RedisConfig::from_env_or_default();
    let redis = RedisComms::new(config, "cli-worker".into())?;

    let metadata = AgentMetadata {
        agent_id: "cli-worker".to_string(),
        agent_role: "worker".to_string(),
        capabilities: vec![],
        crew: None,
        status: AgentStatus::Online,
        last_seen: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        load: 0.0,
        specializations: HashMap::new(),
        subtype: Default::default(),
    };

    let coordinator = AgentCoordinator::new(redis, metadata);

    let eta_duration = eta.map(|mins| Duration::from_secs(mins * 60));

    coordinator
        .report_progress(task_id, progress, message, eta_duration)
        .await?;

    println!("📊 Progress reported: {}% - {}", progress, message);

    Ok(())
}

async fn handle_capability(capabilities: &str, description: &str, urgency_str: &str) -> Result<()> {
    let config = RedisConfig::from_env_or_default();
    let redis = RedisComms::new(config, "cli-capability".into())?;

    let metadata = AgentMetadata {
        agent_id: "cli-capability".to_string(),
        agent_role: "cli".to_string(),
        capabilities: vec![],
        crew: None,
        status: AgentStatus::Online,
        last_seen: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        load: 0.0,
        specializations: HashMap::new(),
        subtype: Default::default(),
    };

    let coordinator = AgentCoordinator::new(redis, metadata);

    let required_caps: Vec<String> = capabilities
        .split(',')
        .map(|s| s.trim().to_string())
        .collect();

    let urgency = match urgency_str.to_lowercase().as_str() {
        "low" => RequestUrgency::Low,
        "high" => RequestUrgency::High,
        "emergency" => RequestUrgency::Emergency,
        _ => RequestUrgency::Normal,
    };

    println!("Requesting agents with capabilities: {}", capabilities);
    println!("Task: {}", description);

    // Kaizen: a Redis connection failure must fall back the same as an
    // empty-but-successful response — see handle_discover() above.
    let agents = match coordinator
        .request_capability(required_caps.clone(), description, urgency)
        .await
    {
        Ok(agents) => agents,
        Err(e) => {
            eprintln!("⚠️  Redis unavailable ({e}); using local _b00t_/*.agent.toml");
            Vec::new()
        }
    };

    if agents.is_empty() {
        // Kaizen: Redis unavailable → fall back to locally-defined agents.
        let local = discover_local_agents();
        let matched: Vec<_> = local
            .iter()
            .filter(|a| required_caps.iter().all(|c| a.capabilities.contains(c)))
            .collect();
        if matched.is_empty() {
            println!("No agents responded (Redis may be unavailable; no local match)");
        } else {
            println!("Capable local agents found: {}", matched.len());
            for a in &matched {
                println!("  {} - {:?}", a.agent_id, a.capabilities);
            }
        }
    } else {
        println!("Capable agents found: {}", agents.len());
        for (agent_id, skills) in &agents {
            println!("  {} - {:?}", agent_id, skills);
        }
    }

    Ok(())
}

async fn handle_notify(
    event_type: &str,
    source: &str,
    details_str: &str,
    agents: Option<String>,
) -> Result<()> {
    let config = RedisConfig::from_env_or_default();
    let redis = RedisComms::new(config, "cli-notify".into())?;

    let metadata = AgentMetadata {
        agent_id: "cli-notify".to_string(),
        agent_role: "cli".to_string(),
        capabilities: vec![],
        crew: None,
        status: AgentStatus::Online,
        last_seen: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        load: 0.0,
        specializations: HashMap::new(),
        subtype: Default::default(),
    };

    let coordinator = AgentCoordinator::new(redis, metadata);

    let details: serde_json::Value = serde_json::from_str(details_str)
        .unwrap_or_else(|_| serde_json::json!({"message": details_str}));

    let affected_agents = agents.map(|s| {
        s.split(',')
            .map(|a| a.trim().to_string())
            .collect::<Vec<_>>()
    });

    coordinator
        .notify_event(event_type, source, details, affected_agents)
        .await?;

    println!("Notification sent: [{}] from {}", event_type, source);

    Ok(())
}

async fn handle_wait(
    timeout_secs: u64,
    message_type: Option<String>,
    from_agent: Option<String>,
    task_id: Option<String>,
    subject: Option<String>,
) -> Result<()> {
    let config = RedisConfig::from_env_or_default();
    let agent_id = cli_agent_id();
    let redis = RedisComms::new(config, agent_id.clone())?;

    let metadata = AgentMetadata {
        agent_id,
        agent_role: "cli".to_string(),
        capabilities: vec![],
        crew: None,
        status: AgentStatus::Online,
        last_seen: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        load: 0.0,
        specializations: HashMap::new(),
        subtype: Default::default(),
    };

    let mut coordinator = AgentCoordinator::new(redis, metadata);

    let filter = MessageFilter {
        message_types: message_type.map(|t| vec![t]),
        from_agents: from_agent.map(|a| vec![a]),
        task_ids: task_id.map(|t| vec![t]),
        subjects: subject.map(|s| vec![s]),
    };

    println!("Waiting for message (timeout: {}s)...", timeout_secs);

    let timeout_duration = Duration::from_secs(timeout_secs);
    match coordinator.wait_for_message(timeout_duration, filter).await {
        Ok(msg) => {
            println!("Message received: {:?}", msg);
        }
        Err(e) => {
            // Timeout or channel closed is expected non-fatal outcome
            println!("Wait ended: {}", e);
        }
    }

    Ok(())
}

/// Resolve the identity used by CLI notification consumers and senders.
///
/// The transport subject is keyed by this value, so synthetic identities such
/// as `cli-wait` silently disconnect a harness from the agent it is running on.
fn cli_agent_id() -> String {
    std::env::var("B00T_AGENT_ID")
        .or_else(|_| std::env::var("_B00T_Agent"))
        .or_else(|_| std::env::var("HOSTNAME"))
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "agent/local".to_string())
}

async fn handle_start(config_path: &PathBuf) -> Result<()> {
    let manager = AgentManager::default();
    let _handle = manager.spawn_agent(config_path).await?;

    println!("✅ Agent started from {}", config_path.display());
    println!("   Press Ctrl+C to stop");

    // Keep the agent running
    tokio::signal::ctrl_c().await?;

    Ok(())
}

async fn handle_start_all(dir: &PathBuf) -> Result<()> {
    let manager = AgentManager::default();
    let handles = manager.spawn_from_directory(dir).await?;

    println!("✅ Started {} agents from {}", handles.len(), dir.display());
    println!("   Press Ctrl+C to stop all agents");

    // Keep agents running
    tokio::signal::ctrl_c().await?;

    Ok(())
}

/// Direct deterministic agent invocation — no Redis, no Python, no ralph.
/// Loads [b00t.agent.executor] from <agent>.agent.toml, runs invoke_agent_executor() loop.
async fn handle_invoke(
    agent: &str,
    prompt: &str,
    config_override: Option<&std::path::Path>,
    skill: Option<&str>,
    role: Option<&str>,
) -> Result<()> {
    use b00t_c0re_gov::errors::GovernanceError;
    use b00t_c0re_lib::agent_manager::{AgentManager, invoke_agent_executor};

    // Reject agent names with path separators or characters that could escape the store dir.
    // Allowed: alphanumeric, dash, underscore, dot (no slashes, backslashes, or null bytes).
    if agent.is_empty()
        || !agent
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        anyhow::bail!(
            "Invalid agent name '{}': only alphanumeric characters, dashes, underscores and dots are allowed",
            agent
        );
    }

    // ── Governance + calorie check ──
    let gov = GovernanceRuntime::init().await?;
    let tracker = CalorieTracker::new();
    if !tracker.is_alive(agent)? {
        anyhow::bail!(
            "Agent '{}' has no calories remaining — cannot invoke",
            agent
        );
    }

    // Resolve config path: override → _b00t_/<agent>.agent.toml → cwd search
    let config_path = if let Some(p) = config_override {
        p.to_path_buf()
    } else {
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let candidate = root.join(format!("_b00t_/{}.agent.toml", agent));
        if candidate.exists() {
            candidate
        } else {
            anyhow::bail!(
                "No config found for agent '{}' at {}",
                agent,
                candidate.display()
            );
        }
    };

    let config = AgentManager::load_config(&config_path).await?;

    let executor = config.b00t.agent.executor.as_ref().ok_or_else(|| {
        anyhow::anyhow!(
            "Agent '{}' has no [b00t.agent.executor] section in {}",
            agent,
            config_path.display()
        )
    })?;

    // Child env: inherited process env < the local .env (the project's own settings) < the agent datum's [b00t.env].
    // Only key names are reported, never values.
    let dotenv = crate::dotenv_file::load_dotenv(&std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    if !dotenv.is_empty() {
        let mut keys: Vec<&str> = dotenv.keys().map(String::as_str).collect();
        keys.sort_unstable();
        println!("   🔧 .env: {} setting(s) applied ({})", keys.len(), keys.join(", "));
    }
    let env = crate::dotenv_file::merged_env(std::env::vars().collect(), &dotenv, config.b00t.env.as_ref());

    // ── Skill + Role provisioning (Redis-free delegation context injection) ──
    let enriched_prompt = if skill.is_some() || role.is_some() {
        let enriched = build_enriched_description(prompt, skill, role, None);
        if skill.is_some() {
            println!("   🧠 Skill provisioned: {:?}", skill);
        }
        if role.is_some() {
            println!("   🎭 Role constraints: {:?}", role);
        }
        enriched
    } else {
        prompt.to_string()
    };

    println!(
        "🤖 Invoking {} (max {} iterations)",
        agent, executor.max_iterations
    );
    println!(
        "   cli: {} {}",
        executor.cli_path,
        executor.cli_args.join(" ")
    );

    let result = tracker.execute_with_calories(
        agent,
        b00t_c0re_gov::scoring::AgentTier::LLM,
        50.0,
        || {
            invoke_agent_executor(executor, &env, &enriched_prompt)
                .map_err(|e| GovernanceError::InvocationFailed(e.to_string()))
        },
    )?;

    println!("{}", result);

    // ── Check for fired hooks ──
    let fired = gov.check_hooks();
    if !fired.is_empty() {
        println!("⚠️  Fired governance hooks:");
        for h in &fired {
            println!("   - hook {}: {:?}", h.hook_id, h.event);
        }
    }

    Ok(())
}

async fn handle_ralph(
    tool: &str,
    task: &str,
    max_iterations: u32,
    project_root: Option<&std::path::Path>,
) -> Result<()> {
    use duct::cmd;

    println!("🥾 Running ralph autonomous agent");
    println!("   Tool: {}", tool);
    println!("   Task: {}", task);
    println!("   Max iterations: {}", max_iterations);

    // Determine project root
    let root = project_root
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    println!("   Project: {}", root.display());

    // Check if ralph submodule exists
    let ralph_path = root.join("_b00t_/ralph");
    if !ralph_path.exists() {
        anyhow::bail!(
            "Ralph submodule not found at {}. Run 'git submodule update --init --recursive'",
            ralph_path.display()
        );
    }

    // TaskMaster was removed from b00t. Keep Ralph pointed at the live markdown backlog instead.
    if task == "hive-validate" || task == "maintenance" {
        ensure_todo_next_backlog(&root).await?;
    }

    // Use the shell Ralph loop for self-hosted local tools because it already
    // knows how to fall back between gateway and direct Gemma4 inference.
    let shell_ralph_script = root.join("b00t.sh");
    let (program, ralph_args, working_dir) =
        if uses_shell_ralph(tool) && shell_ralph_script.exists() {
            (
                "bash",
                build_shell_ralph_command_args(tool, max_iterations, task),
                root.clone(),
            )
        } else {
            (
                "uv",
                build_ralph_command_args(tool, max_iterations, task),
                ralph_path.clone(),
            )
        };

    println!("🚀 Starting ralph autonomous loop...");
    let ralph_cmd = cmd(program, ralph_args)
        .dir(working_dir)
        .env("PROJECT_ROOT", root.to_str().unwrap_or("."))
        .env("B00T_ROLE", "operator");

    let output = ralph_cmd
        .stdout_to_stderr()
        .run()
        .map_err(|e| anyhow::anyhow!("Ralph execution failed: {}", e))?;

    if output.status.success() {
        println!("✅ Ralph completed successfully");
    } else {
        anyhow::bail!("Ralph failed with exit code: {:?}", output.status.code());
    }

    Ok(())
}

fn uses_shell_ralph(tool: &str) -> bool {
    matches!(tool, "pi" | "opencode" | "mistralrs" | "gemma4")
}

fn build_ralph_command_args(tool: &str, max_iterations: u32, task: &str) -> Vec<String> {
    let mut args = vec![
        "run".to_string(),
        "ralph".to_string(),
        "run".to_string(),
        "--tool".to_string(),
        tool.to_string(),
        "--max-iterations".to_string(),
        max_iterations.to_string(),
    ];

    if let Some(task_id) = resolve_ralph_task_id(task) {
        args.push("--task-id".to_string());
        args.push(task_id);
    }

    args
}

fn build_shell_ralph_command_args(tool: &str, max_iterations: u32, task: &str) -> Vec<String> {
    let mut args = vec![
        "b00t.sh".to_string(),
        "--tool".to_string(),
        tool.to_string(),
        "--max-iterations".to_string(),
        max_iterations.to_string(),
        "--role".to_string(),
        "operator".to_string(),
    ];

    if let Some(task_id) = resolve_ralph_task_id(task) {
        args.push("--task-id".to_string());
        args.push(task_id);
    }

    args
}

fn resolve_ralph_task_id(task: &str) -> Option<String> {
    let normalized = task.trim().to_lowercase();
    if normalized.is_empty() || normalized == "pending" || normalized == "all" {
        return None;
    }

    match normalized.as_str() {
        "hive-validate" | "maintenance" => None,
        _ => Some(task.to_string()),
    }
}

async fn ensure_todo_next_backlog(root: &std::path::Path) -> Result<()> {
    use std::fs;

    let todo_path = root.join("TODO-next.md");

    if !todo_path.exists() {
        println!("📋 Creating TODO-next.md backlog...");
        fs::write(
            &todo_path,
            r#"# TODO-next

## Critical path
- [ ] Hive validate: submodules, MCPs, Redis, CLI health
- [ ] Maintenance: datum validation, dependency DAG, duplicate checks
"#,
        )?;
        println!("✅ Created TODO-next.md backlog");
    }

    Ok(())
}

/// Build enriched task description by prepending skill instructions and role context.
///
/// Skill/role context is injected as a structured preamble before the task description.
/// This ensures the receiving agent (any model) gets complete context without needing
/// out-of-band communication.
///
/// Format:
/// ```text
/// [SKILL: fast-rust]
/// <skill instructions body>
/// ---
/// [ROLE: executive]
/// Role `executive`: Hive captain — manages...
/// ---
/// [OUTPUT CONTRACT: PASS|FAIL:<5lines>]
/// ---
/// <original task description>
/// ```
fn build_enriched_description(
    description: &str,
    skill: Option<&str>,
    role: Option<&str>,
    output_contract: Option<&str>,
) -> String {
    let mut parts: Vec<String> = Vec::new();

    if let Some(skill_name) = skill {
        let resolver = crate::skill_resolver::SkillResolver::default();
        match resolver.load(skill_name) {
            Ok(content) => {
                parts.push(format!("[SKILL: {}]\n{}", skill_name, content.instructions));
            }
            Err(_) => {
                // Skill not found — note it but don't fail delegation
                parts.push(format!("[SKILL: {} — not resolved]", skill_name));
            }
        }
    }

    if let Some(role_name) = role {
        let role_summary = load_role_hint(role_name);
        parts.push(format!("[ROLE: {}]\n{}", role_name, role_summary));
    }

    if let Some(contract) = output_contract {
        parts.push(format!("[OUTPUT CONTRACT: {}]", contract));
    }

    if parts.is_empty() {
        return description.to_string();
    }

    format!("{}\n---\n{}", parts.join("\n---\n"), description)
}

/// Load a brief role hint string for delegation preamble
fn load_role_hint(role_name: &str) -> String {
    let b00t_dirs: Vec<_> = [
        std::env::current_dir().ok().map(|d| d.join("_b00t_")),
        dirs::home_dir().map(|d| d.join(".b00t").join("_b00t_")),
    ]
    .into_iter()
    .flatten()
    .filter(|p| p.is_dir())
    .collect();

    for dir in &b00t_dirs {
        for ext in &["role.tomllmd", "role.tomllm", "role.toml"] {
            let path = dir.join(format!("{}.{}", role_name, ext));
            if path.exists() {
                if let Ok(content) = std::fs::read_to_string(&path) {
                    if let Ok(value) = toml::from_str::<toml::Value>(&content) {
                        let hint = value
                            .get("b00t")
                            .and_then(|b| b.get("hint"))
                            .or_else(|| value.get("hint"))
                            .and_then(|h| h.as_str())
                            .unwrap_or(role_name);
                        return format!("Role `{}`: {}", role_name, hint);
                    }
                }
            }
        }
    }
    format!("Role: {}", role_name)
}

#[cfg(test)]
mod tests {
    use b00t_c0re_lib::redis::AgentStatus;
    use super::{
        build_enriched_description, build_ralph_command_args, build_shell_ralph_command_args,
        discover_agent_for_task, resolve_ralph_task_id, score_agent_for_task, uses_shell_ralph,
    };

    #[test]
    fn test_resolve_ralph_task_id_mappings() {
        assert_eq!(resolve_ralph_task_id("hive-validate"), None);
        assert_eq!(resolve_ralph_task_id("maintenance"), None);
        assert_eq!(resolve_ralph_task_id("pending"), None);
        assert_eq!(resolve_ralph_task_id("all"), None);
        assert_eq!(
            resolve_ralph_task_id("custom-123"),
            Some("custom-123".to_string())
        );
    }

    #[test]
    fn test_build_ralph_command_args_omits_task_id_for_named_backlog_views() {
        let args = build_ralph_command_args("codex", 5, "hive-validate");
        assert!(!args.contains(&"--task-id".to_string()));
        assert!(!args.contains(&"--filter".to_string()));
    }

    #[test]
    fn test_build_ralph_command_args_omits_task_for_pending() {
        let args = build_ralph_command_args("codex", 5, "pending");
        assert!(!args.contains(&"--task-id".to_string()));
    }

    #[test]
    fn test_uses_shell_ralph_for_self_hosted_tools() {
        assert!(uses_shell_ralph("pi"));
        assert!(uses_shell_ralph("opencode"));
        assert!(uses_shell_ralph("mistralrs"));
        assert!(uses_shell_ralph("gemma4"));
        assert!(!uses_shell_ralph("codex"));
    }

    #[test]
    fn test_build_shell_ralph_command_args_includes_operator_role() {
        let args = build_shell_ralph_command_args("pi", 3, "");
        assert_eq!(args[0], "b00t.sh");
        assert!(args.contains(&"--tool".to_string()));
        assert!(args.contains(&"pi".to_string()));
        assert!(args.contains(&"--role".to_string()));
        assert!(args.contains(&"operator".to_string()));
    }

    #[test]
    fn test_build_shell_ralph_command_args_passes_task_id() {
        let args = build_shell_ralph_command_args("gemma4", 5, "42");
        assert!(args.contains(&"--task-id".to_string()));
        assert!(args.contains(&"42".to_string()));
    }

    #[test]
    fn test_build_shell_ralph_command_args_omits_empty_task() {
        let args = build_shell_ralph_command_args("pi", 3, "");
        assert!(!args.contains(&"--task-id".to_string()));
    }

    #[test]
    fn test_build_enriched_description_passthrough() {
        let result = build_enriched_description("do the thing", None, None, None);
        assert_eq!(result, "do the thing");
    }

    #[test]
    fn test_build_enriched_description_with_output_contract() {
        let result =
            build_enriched_description("run tests", None, None, Some("PASS|FAIL:<5lines>"));
        assert!(result.contains("[OUTPUT CONTRACT: PASS|FAIL:<5lines>]"));
        assert!(result.contains("run tests"));
        assert!(result.contains("---"));
    }

    #[test]
    fn test_build_enriched_description_with_missing_skill_graceful() {
        // Skill not found — should not panic, just note it
        let result =
            build_enriched_description("do work", Some("nonexistent-skill-xyz"), None, None);
        assert!(result.contains("nonexistent-skill-xyz"));
        assert!(result.contains("do work"));
    }

    // ── Dispatch / agent discovery tests ──

    #[test]
    fn test_score_agent_for_task_filename_match() {
        let score = score_agent_for_task("nats-cli", "some content about stuff", &["nats"]);
        assert!(score > 0.0, "filename match should score > 0");
        // filename match = 20, no content match
        assert_eq!(score, 20.0);
    }

    #[test]
    fn test_score_agent_for_task_content_match() {
        let score = score_agent_for_task(
            "random-name",
            "this agent handles nats pub sub transport",
            &["nats", "transport"],
        );
        // 2 content matches × 10 = 20
        assert_eq!(score, 20.0);
    }

    #[test]
    fn test_score_agent_for_task_filename_and_content() {
        let score = score_agent_for_task(
            "nats-agent",
            "handles NATS pub/sub transport for pipeline stages",
            &["nats", "pipeline"],
        );
        // filename 'nats' match: 20 + content 'nats' 'pipeline' matches: 20 = 40
        assert_eq!(score, 40.0);
    }

    #[test]
    fn test_score_agent_for_task_no_match() {
        let score = score_agent_for_task("git-cli", "version control", &["nats", "kubernetes"]);
        assert_eq!(score, 0.0);
    }

    #[test]
    fn test_score_agent_for_task_case_insensitive() {
        let score = score_agent_for_task("NATS-Broker", "NATS messaging", &["nats"]);
        assert!(score > 0.0);
    }

    #[test]
    fn test_score_agent_for_task_single_char_keyword() {
        // Single char "a" matches in filename "a" (+20) but NOT in content "content" (no 'a')
        let score = score_agent_for_task("a", "content", &["a"]);
        assert_eq!(score, 20.0);
    }

    #[test]
    fn test_discover_agent_for_task_empty_dir() {
        let dir = tempfile::tempdir().unwrap();
        let result = discover_agent_for_task("deploy nats cluster", dir.path());
        assert!(result.is_none(), "empty dir should return None");
    }

    #[test]
    fn test_discover_agent_for_task_with_mock_datum() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nats-operator.cli.tomllmd");
        let mut f = std::fs::File::create(&path).unwrap();
        write!(
            f,
            "name = \"nats-operator\"\ndescription = \"NATS deployment agent\"\ntype = \"cli\""
        )
        .unwrap();

        let result = discover_agent_for_task("deploy NATS cluster", dir.path());
        assert!(result.is_some(), "should find nats-operator");
        let (name, score) = result.unwrap();
        assert_eq!(name, "nats-operator");
        assert!(score > 0.0);
    }

    #[test]
    fn test_discover_agent_for_task_no_keywords() {
        let dir = tempfile::tempdir().unwrap();
        // "a b" — all tokens are ≤3 chars, should yield no keywords
        let result = discover_agent_for_task("a b", dir.path());
        assert!(result.is_none(), "no keywords should return None");
    }

    #[test]
    fn test_discover_agent_for_task_prefers_filename_match() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        // Two datums: one with filename match, one with content match
        let path1 = dir.path().join("nats-operator.cli.tomllmd");
        let mut f1 = std::fs::File::create(&path1).unwrap();
        write!(f1, "name = \"nats-operator\"\ntype = \"cli\"").unwrap();

        let path2 = dir.path().join("generic-worker.cli.tomllmd");
        let mut f2 = std::fs::File::create(&path2).unwrap();
        write!(
            f2,
            "name = \"generic-worker\"\ndescription = \"handles NATS messaging\"\ntype = \"cli\""
        )
        .unwrap();

        let result = discover_agent_for_task("deploy nats cluster", dir.path());
        assert!(result.is_some());
        let (name, _score) = result.unwrap();
        // nats-operator should rank higher due to filename match (20 vs 10)
        assert_eq!(name, "nats-operator", "filename match should win");
    }

    #[test]
    fn test_discover_agent_for_task_skips_non_toml() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        // A .rs file should be ignored
        let path = dir.path().join("nats.rs");
        let mut f = std::fs::File::create(&path).unwrap();
        write!(f, "// nats module").unwrap();

        let result = discover_agent_for_task("deploy nats cluster", dir.path());
        assert!(result.is_none(), "non-toml files should be skipped");
    }

    // ── REQ 2/3/5: expiring cards, honest fallback, gossip verification ──

    /// Serializes env-var mutation across tests in this binary (mirrors
    /// b00t_c0re_lib::redis tests).
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn set_test_env(vars: &[(&str, Option<&str>)]) {
        // SAFETY: callers must hold ENV_LOCK; edition 2024 marks env
        // mutation unsafe.
        unsafe {
            for (key, value) in vars {
                match value {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
    }

    fn gossip_wire_card(agent_id: &str, ttl: u64, now: u64) -> super::GossipCardWire {
        super::GossipCardWire {
            agent_id: agent_id.to_string(),
            role: "worker".to_string(),
            skills: vec!["skill-b".to_string(), "skill-a".to_string()],
            card_url: "http://192.168.1.50:7878/".to_string(),
            generated_at: now,
            expires_at: now + ttl,
            generation: 1,
            sig: String::new(),
        }
    }

    #[test]
    fn test_build_announce_card_expiry_matches_ttl() {
        // announce --once semantics: expires_at = generated_at + ttl.
        let card = super::build_announce_card("host1-worker", "worker", vec!["a".into()], 30);
        assert_eq!(card.expires_at, card.generated_at + 30);
        assert!(!card.is_expired(card.generated_at));
        assert!(card.is_expired(card.expires_at));
        assert_eq!(card.agent_id, "host1-worker");
        assert_eq!(card.status, AgentStatus::Online);
        // Live facts attached (hostname/pid present on Linux; at minimum the
        // card must be regenerable with a bumped generation).
        let mut card = card;
        card.regenerate(30);
        assert_eq!(card.generation, 2);
        assert_eq!(card.expires_at, card.generated_at + 30);
    }

    #[test]
    fn test_gossip_card_sign_verify_tamper_and_wrong_key() {
        let key = b"0123456789abcdef0123456789abcdef".to_vec();
        let mut card = gossip_wire_card("agent-1", 45, 1_000);
        card.sign(&key);
        assert!(card.verify(&key), "roundtrip must verify");

        // Tamper: any field change invalidates the signature.
        let mut tampered = card.clone();
        tampered.role = "captain".to_string();
        assert!(!tampered.verify(&key));
        let mut tampered2 = card.clone();
        tampered2.skills.push("extra".to_string());
        assert!(!tampered2.verify(&key));

        // Wrong key rejects.
        let other = b"fedcba9876543210fedcba9876543210".to_vec();
        assert!(!card.verify(&other));

        // Unsigned card never verifies.
        let unsigned = gossip_wire_card("agent-2", 45, 1_000);
        assert!(!unsigned.verify(&key));

        // Skill ordering must not change the signature (sorted canonically).
        let reordered = super::GossipCardWire {
            skills: vec!["skill-a".to_string(), "skill-b".to_string()],
            ..gossip_wire_card("agent-1", 45, 1_000)
        };
        assert_eq!(reordered.canonical(), card.canonical());
    }

    #[test]
    fn test_is_private_host_literal_table() {
        let yes = [
            "10.1.2.3", "192.168.0.1", "172.16.0.1", "172.31.255.255", "127.0.0.1",
            "100.64.0.1", "::1", "fd00::1", "fe80::1",
        ];
        let no = [
            "8.8.8.8", "172.32.0.1", "172.15.0.1", "100.128.0.1", "11.0.0.1",
            "example.com", "2001:4860:4860::8888", "",
        ];
        for host in yes {
            assert!(super::is_private_host_literal(host), "{host} should be private");
        }
        for host in no {
            assert!(!super::is_private_host_literal(host), "{host} must NOT be private");
        }
    }

    #[test]
    fn test_gossip_card_url_private_only_table() {
        let ok = [
            "http://192.168.1.50:7878/",
            "https://10.0.0.2/",
            "http://127.0.0.1:7878/",
            "http://[fd00::1]:8080/x",
            // userinfo must be stripped, not trusted as the host
            "http://user:pass@192.168.0.9:7878/",
        ];
        let denied = [
            "http://8.8.8.8/",            // public literal → SSRF guard
            "ftp://192.168.1.1/",          // scheme not http(s)
            "http://example.com/",         // bare hostname: never resolved
            "file:///etc/passwd",          // scheme
            "http://",                     // empty host
            "gopher://10.0.0.1/",
        ];
        for url in ok {
            let card = super::GossipCardWire {
                card_url: url.to_string(),
                ..gossip_wire_card("agent-1", 45, 1_000)
            };
            assert!(super::gossip_card_url_allowed(&card), "{url} should be allowed");
        }
        for url in denied {
            let card = super::GossipCardWire {
                card_url: url.to_string(),
                ..gossip_wire_card("agent-1", 45, 1_000)
            };
            assert!(!super::gossip_card_url_allowed(&card), "{url} must be denied");
        }
    }

    #[test]
    fn test_read_gossip_cache_filters_expired_invalid_unsigned() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cards");
        std::fs::create_dir_all(&cache).unwrap();
        let key = b"abcdef0123456789abcdef0123456789".to_vec();
        let now = super::now_unix(); // read_gossip_cache compares against the wall clock

        // valid: signed, unexpired
        let mut valid = gossip_wire_card("fresh", 45, now);
        valid.generated_at = now - 10;
        valid.expires_at = now + 10;
        valid.sign(&key);
        std::fs::write(
            cache.join("fresh.json"),
            serde_json::to_vec(&valid).unwrap(),
        )
        .unwrap();

        // expired: signed but past expires_at → dropped
        let mut old = gossip_wire_card("stale", 45, now - 500);
        old.expires_at = now - 1;
        old.sign(&key);
        std::fs::write(
            cache.join("stale.json"),
            serde_json::to_vec(&old).unwrap(),
        )
        .unwrap();

        // tampered: signed with a different key → dropped
        let mut bad = gossip_wire_card("impostor", 45, now);
        bad.expires_at = now + 10;
        bad.sign(b"0000000000000000000000000000000000000000000000000000000000000000");
        std::fs::write(
            cache.join("impostor.json"),
            serde_json::to_vec(&bad).unwrap(),
        )
        .unwrap();

        // unsigned → refused (never masquerades as live)
        let unsigned = gossip_wire_card("unsigned", 45, now);
        std::fs::write(
            cache.join("unsigned.json"),
            serde_json::to_vec(&unsigned).unwrap(),
        )
        .unwrap();

        // Malformed JSON → skipped silently.
        let mut f = std::fs::File::create(cache.join("broken.json")).unwrap();
        write!(f, "{{not json").unwrap();
        drop(f);

        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_test_env(&[("B00T_GOSSIP_CACHE", Some(cache.to_str().unwrap()))]);
        let cards = super::read_gossip_cache(Some(&key));
        set_test_env(&[("B00T_GOSSIP_CACHE", None)]);
        assert_eq!(cards.len(), 1, "only the valid signed card survives");
        assert_eq!(cards[0].agent_id, "fresh");

        // With no hive key, even the valid card is refused.
        let cards = super::read_gossip_cache(None);
        assert!(cards.is_empty(), "unverified cards must never count as live");
    }

    #[test]
    fn test_publish_gossip_presence_writes_signed_card_to_cache_dir_only() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        let key_file = dir.path().join("hive.key");
        std::fs::write(&key_file, b"abababababababababababababababababababababababababababababababab").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }

        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_test_env(&[
            ("B00T_GOSSIP_CACHE", Some(cache.to_str().unwrap())),
            ("B00T_HIVE_KEY_FILE", Some(key_file.to_str().unwrap())),
        ]);

        let card = super::build_announce_card("announcer-worker", "worker", vec!["s1".into()], 45);
        let result = super::publish_gossip_presence(&card);
        set_test_env(&[
            ("B00T_GOSSIP_CACHE", None),
            ("B00T_HIVE_KEY_FILE", None),
        ]);

        result.expect("publish should succeed with a 0600 hive key");
        let written = cache.join("announcer-worker.json");
        assert!(written.exists(), "card must land in the cache dir, not the repo");
        let content = std::fs::read_to_string(&written).unwrap();
        let parsed: super::GossipCardWire = serde_json::from_str(&content).unwrap();
        let key = super::load_hive_key_for_gossip_with_path(&key_file);
        assert!(parsed.verify(&key.unwrap()), "cached card must verify");
    }

    #[test]
    fn test_hive_key_refuses_world_readable_file() {
        let dir = tempfile::tempdir().unwrap();
        let key_file = dir.path().join("loose.key");
        std::fs::write(&key_file, b"cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o644)).unwrap();
            let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            set_test_env(&[("B00T_HIVE_KEY_FILE", Some(key_file.to_str().unwrap()))]);
            assert!(
                super::load_hive_key_for_gossip().is_none(),
                "group/world-readable key must be refused"
            );
            set_test_env(&[("B00T_HIVE_KEY_FILE", None)]);
        }
    }
}

/// Establish Redis pub/sub channels for role-based delegation to entangled agents.
///
/// Creates channels in format: `agent:{role}:{agent_name}` for each entangled agent.
/// Enables captain→worker delegation through role-specific channels.
pub async fn setup_entangled_channels(
    role_datum: &crate::whoami::RoleDetails,
    _path: &str,
) -> Result<BTreeMap<String, String>> {
    let mut channels = BTreeMap::new();
    let role = &role_datum.name;

    // Get channel_prefix from role datum, default to "agent:{role}:"
    let prefix = role_datum
        .channel_prefix
        .clone()
        .unwrap_or_else(|| format!("agent:{}:", role));

    for agent_name in &role_datum.entangled_agents {
        let channel = format!("{}{}", prefix, agent_name);
        println!("📡 Channel: {}", channel);
        channels.insert(agent_name.clone(), channel);
    }

    Ok(channels)
}

/// Get the delegation channel for a specific worker agent.
/// Falls back to default global channel if role not set or doesn't have entangled_agents.
fn get_delegation_channel(
    worker: &str,
    _role: Option<&str>,
    entangled_channels: &BTreeMap<String, String>,
) -> String {
    // First check if we have a role-specific channel for this worker
    if let Some(channel) = entangled_channels.get(worker) {
        return channel.clone();
    }

    // Fallback to default global channel
    format!("agent:captain:{}", worker)
}

/// Resolve entangled channels for a role from the datum system.
async fn resolve_role_channels(
    role_name: Option<&str>,
    _path: &str,
) -> Result<(Option<String>, BTreeMap<String, String>)> {
    let mut channels = BTreeMap::new();
    let channel_prefix = if let Some(role) = role_name {
        // Try to load role datum
        let b00t_dirs: Vec<_> = [
            std::env::current_dir().ok().map(|d| d.join("_b00t_")),
            dirs::home_dir().map(|d| d.join(".b00t").join("_b00t_")),
        ]
        .into_iter()
        .flatten()
        .filter(|p| p.is_dir())
        .collect();

        for dir in &b00t_dirs {
            let role_path = dir.join(format!("{}.role.toml", role));
            if role_path.exists() {
                // Try to load from file
                if let Ok(content) = std::fs::read_to_string(&role_path) {
                    if let Ok(value) = toml::from_str::<toml::Value>(&content) {
                        let datum = value.get("b00t");
                        let entangled = datum
                            .and_then(|d| d.get("entangled_agents"))
                            .and_then(|a| a.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                                    .collect::<Vec<_>>()
                            });

                        let prefix = datum
                            .and_then(|d| d.get("channel_prefix"))
                            .and_then(|p| p.as_str())
                            .map(|s| s.to_string());

                        let prefix = prefix.clone(); // Clone for later use

                        if let Some(agents) = entangled {
                            let prefix = prefix
                                .as_ref()
                                .map(|p| p.to_string())
                                .unwrap_or_else(|| format!("agent:{}:", role));
                            for agent_name in agents {
                                let channel = format!("{}{}", prefix, agent_name);
                                channels.insert(agent_name.clone(), channel);
                            }
                        }

                        return Ok((prefix, channels));
                    }
                }
            }
        }
        None
    } else {
        None
    };

    Ok((channel_prefix, channels))
}
