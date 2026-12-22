//! b00t-a2a binary — `serve` an A2A-compliant hive agent, `ask` one.
//!
//! The node leg of the eval: real OS processes exchanging real A2A wire
//! traffic (card fetch + task round-trip) over HTTP.

use std::sync::Arc;

use anyhow::Context;
use clap::{Parser, Subcommand};

use b00t_a2a::{card, dedup::ClaimGate, executor::HiveExecutor, server};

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
        } => {
            let hive_skills = parse_skills(&skills)?;
            let card = card::build_card(
                &name,
                &format!("b00t hive agent {name}"),
                &base_url,
                hive_skills,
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
            let app = server::build_router(card, exec);
            let addr = bind.parse().context("bind address")?;
            server::serve(addr, app).await
        }
        Cmd::Ask { url, message } => ask(&url, &message).await,
    }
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