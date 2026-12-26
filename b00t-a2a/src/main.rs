//! b00t-a2a binary — `serve` an A2A-compliant hive agent, `ask` one.
//!
//! The node leg of the eval: real OS processes exchanging real A2A wire
//! traffic (card fetch + task round-trip) over HTTP.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};

use b00t_a2a::{card, dedup::ClaimGate, discover, executor::HiveExecutor, lan_gossip, server};

#[derive(Parser)]
#[command(name = "b00t-a2a", about = "A2A-compliant hive agent (standard wire + b00t extensions)")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Serve this node as an A2A agent.
    Serve {
        /// Agent name (also the gossip agent id).
        #[arg(long, default_value = "b00t-node")]
        name: String,
        /// Public base URL clients will use (card interfaces point here).
        #[arg(long)]
        base_url: String,
        /// Bind address.
        #[arg(long, default_value = "127.0.0.1:7878")]
        bind: String,
        /// Skills to advertise: "id:name:tags" comma-separated.
        #[arg(long, default_value = "echo:Echo:test")]
        skills: String,
        /// Attach the claim/dedup gate backed by a SQLite board at this path.
        #[arg(long)]
        board: Option<String>,
        /// Publish this node's gossip advertisement to an ad board dir —
        /// this is how other agents discover it (see the `discover` command).
        #[arg(long)]
        advertise: Option<String>,
        /// Role advertised on the gossip board.
        #[arg(long, default_value = "specialist")]
        role: String,
        /// Advertisement TTL in seconds; refreshed at ttl/3 so a live node
        /// never ages out of peers' views.
        #[arg(long, default_value = "3600")]
        ad_ttl: u64,
    },
    /// Discover hive peers: poll the gossip ad board, verify every
    /// AgentCard through the standard resolver, report LIVE/GHOST.
    Discover {
        /// Gossip ad board directory (what `serve --advertise` writes).
        #[arg(long)]
        board: String,
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
        /// Hop budget for the salvaged gossip-table fold.
        #[arg(long, default_value = "3")]
        max_hops: u8,
    },
    /// LAN gossip discovery: announce + listen over UDP with HMAC-signed,
    /// expiring cards — works with NO Redis and NO NATS. Cards are cached
    /// to the gossip cache dir, which `b00t agent discover` merges.
    Gossip {
        /// Agent id (defaults to the node name).
        #[arg(long, default_value = "b00t-gossip")]
        id: String,
        /// Role advertised on the LAN.
        #[arg(long, default_value = "specialist")]
        role: String,
        /// Skills to advertise, comma-separated.
        #[arg(long, default_value = "")]
        skills: String,
        /// A2A base URL clients will use (must be private-LAN/tailnet).
        #[arg(long, default_value = "http://127.0.0.1:7878/")]
        card_url: String,
        /// Card TTL in seconds (heartbeats at ttl/3).
        #[arg(long, default_value = "45")]
        ttl: u64,
        /// Run for N seconds then exit (0 = until killed).
        #[arg(long, default_value = "0")]
        listen_secs: u64,
        /// Path to the shared hive key (default $B00T_HIVE_KEY_FILE or
        /// ~/.config/b00t/hive.key; mode 0600 required).
        #[arg(long)]
        hive_key: Option<String>,
    },
    /// Ask a served agent: resolve its card, send one message, print the task.
    Ask {
        /// Base URL of the agent to ask.
        url: String,
        /// Message text.
        #[arg(long, default_value = "ping")]
        message: String,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Serve {
            name,
            base_url,
            bind,
            skills,
            board,
            advertise,
            role,
            ad_ttl,
        } => {
            let hive_skills = parse_skills(&skills)?;
            let card = card::build_card(
                &name,
                &format!("b00t hive agent {name}"),
                &base_url,
                hive_skills.clone(),
                card::HiveExtras::default(),
            );
            let mut exec = HiveExecutor::new(name.clone());
            if let Some(path) = board {
                let board = Arc::new(
                    b00t_workboard::Board::open(&path)
                        .context("open dedup board")?,
                );
                exec = exec.with_gate(Arc::new(ClaimGate::new(board, name.clone())));
            }
            // Discovery: advertise on the gossip board so peers can find
            // this node (board poll → standard card verification → LIVE).
            if let Some(dir) = advertise {
                let ad_board = discover::FileBoard::new(dir);
                let skill_ids: Vec<String> =
                    hive_skills.iter().map(|s| s.id.clone()).collect();
                let ttl = Duration::from_secs(ad_ttl);
                discover::publish_self(&ad_board, &name, &role, &skill_ids, &base_url, ttl)
                    .context("publish advertisement")?;
                println!("advertised: {name} @ {base_url} (role {role}, ttl {ad_ttl}s)");
                // Keep the ad fresh: re-publish at ttl/3 so a live node never
                // ages out of peers' views; the seq bump keeps consumers'
                // dedup meaningful across refreshes.
                let refresh_board = ad_board.clone();
                let refresh_name = name.clone();
                let refresh_role = role.clone();
                tokio::spawn(async move {
                    let interval = (ttl / 3).max(Duration::from_secs(1));
                    loop {
                        tokio::time::sleep(interval).await;
                        if let Err(e) = discover::publish_self(
                            &refresh_board,
                            &refresh_name,
                            &refresh_role,
                            &skill_ids,
                            &base_url,
                            ttl,
                        ) {
                            eprintln!("ad refresh failed: {e}");
                        }
                    }
                });
            }
            let app = server::build_router(card, exec);
            let addr = bind.parse().context("bind address")?;
            server::serve(addr, app).await
        }
        Cmd::Discover {
            board,
            json,
            max_hops,
        } => {
            let board = discover::FileBoard::new(board);
            let peers = discover::discover(&board, max_hops).await?;
            if json {
                let out: Vec<serde_json::Value> = peers
                    .iter()
                    .map(|p| {
                        serde_json::json!({
                            "agent_id": p.ad.agent_id,
                            "role": p.ad.role,
                            "skills": p.ad.skills,
                            "card_url": p.ad.card_url,
                            "live": p.is_live(),
                            "card": p.card.as_ref().map(|c| serde_json::json!({
                                "name": c.name,
                                "version": c.version,
                            })),
                            "error": p.error,
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                if peers.is_empty() {
                    println!("(board empty — no advertisements yet)");
                }
                for p in &peers {
                    let status = if p.is_live() { "LIVE " } else { "GHOST" };
                    let skills = if p.ad.skills.is_empty() {
                        "-".to_string()
                    } else {
                        p.ad.skills.join(", ")
                    };
                    println!(
                        "{status}  {}  [{}]  skills: {skills}",
                        p.ad.agent_id, p.ad.role
                    );
                    println!("        url:   {}", p.ad.card_url);
                    if let Some(c) = &p.card {
                        println!(
                            "        card:  {} v{} (verified via standard resolver)",
                            c.name, c.version
                        );
                    }
                    if let Some(reason) = &p.error {
                        println!("        reason: {reason}");
                    }
                }
            }
            let live = peers.iter().filter(|p| p.is_live()).count();
            if live == 0 {
                eprintln!("discover: no live peers");
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::Ask { url, message } => ask(&url, &message).await,
        Cmd::Gossip {
            id,
            role,
            skills,
            card_url,
            ttl,
            listen_secs,
            hive_key,
        } => gossip_cmd(&id, &role, &skills, &card_url, ttl, listen_secs, hive_key),
    }
}

#[allow(clippy::too_many_arguments)]
fn gossip_cmd(
    id: &str,
    role: &str,
    skills: &str,
    card_url: &str,
    ttl: u64,
    listen_secs: u64,
    hive_key: Option<String>,
) -> anyhow::Result<()> {
    let key_path = lan_gossip::hive_key_path(hive_key.as_deref());
    let key = lan_gossip::load_hive_key(&key_path)
        .context("load hive key (gossip refuses to run unauthenticated)")?;
    let skill_ids: Vec<String> = skills
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let card = lan_gossip::LanCard::new(id, role, &skill_ids, card_url, ttl, &key);
    let mut cfg = lan_gossip::GossipConfig::default();
    cfg.ttl_secs = ttl;
    cfg.node_name = id.to_string();
    let mut node = lan_gossip::LanGossipNode::new(card, key, cfg)
        .context("start LAN gossip node")?;
    if listen_secs == 0 {
        // Until killed: announce now, then loop the same cadence forever.
        node.announce()?;
        loop {
            let _ = node.recv_once(std::time::Duration::from_millis(50));
            std::thread::sleep(std::time::Duration::from_millis(ttl.saturating_mul(1000) / 3));
            let _ = node.announce();
            let _ = node.anti_entropy_round();
        }
    } else {
        node.run_for(std::time::Duration::from_secs(listen_secs))?;
        println!(
            "gossip: listened {}s, {} peer(s), {} invalid drop(s)",
            listen_secs,
            node.peers().len(),
            node.dropped_invalid()
        );
    }
    Ok(())
}

fn parse_skills(spec: &str) -> anyhow::Result<Vec<card::HiveSkill>> {
    spec.split(',')
        .map(|entry| {
            let mut parts = entry.split(':');
            let id = parts.next().context("skill id")?.trim().to_string();
            let name = parts.next().unwrap_or(id.as_str()).trim().to_string();
            let tags: Vec<String> = parts
                .next()
                .unwrap_or("")
                .split('|')
                .filter(|t| !t.is_empty())
                .map(str::to_string)
                .collect();
            Ok(card::HiveSkill {
                description: name.clone(),
                id,
                name,
                tags,
            })
        })
        .collect()
}

async fn ask(url: &str, message: &str) -> anyhow::Result<()> {
    use a2a::{Message, Part, Role, SendMessageRequest, SendMessageResponse, TaskState};
    use a2a_client::{agent_card::AgentCardResolver, A2AClientFactory};

    // Standard discovery: fetch the card from the well-known path.
    let card = AgentCardResolver::new(None).resolve(url).await?;
    println!("card: {} v{}", card.name, card.version);
    println!("skills: {}", card.skills.iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join(", "));

    let client = A2AClientFactory::builder().build().create_from_card(&card).await?;
    let resp = client
        .send_message(&SendMessageRequest {
            message: Message::new(Role::User, vec![Part::text(message)]),
            configuration: None,
            metadata: None,
            tenant: None,
        })
        .await?;

    match resp {
        SendMessageResponse::Task(task) => {
            println!("task {}: {:?}", task.id, task.status.state);
            let text: String = task
                .artifacts
                .iter()
                .flatten()
                .flat_map(|a| &a.parts)
                .filter_map(Part::as_text)
                .collect();
            if !text.is_empty() {
                println!("artifact: {text}");
            }
            if task.status.state == TaskState::Completed {
                println!("PASS: task round-trip completed");
            } else {
                println!("task ended in {:?} (work not duplicated)", task.status.state);
                if let Some(m) = &task.status.message {
                    println!("reason: {}", m.text().unwrap_or_default());
                }
            }
        }
        SendMessageResponse::Message(m) => {
            println!("message: {}", m.text().unwrap_or_default());
        }
    }
    Ok(())
}