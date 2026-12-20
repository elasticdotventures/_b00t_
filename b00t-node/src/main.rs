//! `b00t-node` — reference CLI for docs/NODE-COMMS-CONVENTION.md.
//!
//! ```text
//! b00t-node whoami                                  # nick=… node=… home=…
//! b00t-node say '#node' hello                        # append + print subject\tjson
//! b00t-node say '#node' hello --nats                 # …and `nats pub` it
//! b00t-node tail '#res' -n 20 --irc                  # :nick!pid@node NOTICE #res :…
//! b00t-node lease request --mem-mb 4096 --cpu-milli 2000 --ttl-s 900 --purpose build
//! b00t-node lease status | release <id> | renew <id>
//! b00t-node run --mem-mb 4096 --cpu-milli 2000 -- cargo build   # lease+enforce+release
//! b00t-node prune --keep-days 14
//! ```

use b00t_node::irc::{CH_RES, Target};
use b00t_node::lease::{LeaseRequest, with_ledger};
use b00t_node::limits::{Os, enforce_argv};
use b00t_node::{Budget, Channel, Command, Line, Nick, NodeHome, NodeName};
use chrono::Utc;
use clap::{Parser, Subcommand};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "b00t-node",
    version,
    about = "b00t node-local chat, logs and resource leases"
)]
struct Cli {
    /// Override nick (default: derived from B00T_AGENT_ID → _B00T_Agent → USER)
    #[arg(long, global = true, env = "B00T_NICK")]
    nick: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    Whoami,
    /// PRIVMSG (or NOTICE) to a #channel or nick
    Say {
        target: String,
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
        #[arg(long)]
        notice: bool,
        /// Also publish via the `nats` CLI (NATS_URL respected)
        #[arg(long)]
        nats: bool,
    },
    Join {
        channel: String,
        #[arg(long)]
        nats: bool,
    },
    Part {
        channel: String,
        #[arg(long)]
        nats: bool,
    },
    Tail {
        target: String,
        #[arg(short, default_value_t = 20)]
        n: usize,
        /// Render as IRC lines instead of JSON
        #[arg(long)]
        irc: bool,
    },
    Lease {
        #[command(subcommand)]
        op: LeaseOp,
    },
    /// Acquire lease, announce on #res, run under OS limits, release.
    Run {
        #[arg(long)]
        mem_mb: u64,
        #[arg(long)]
        cpu_milli: u64,
        #[arg(long, default_value_t = 3600)]
        ttl_s: i64,
        #[arg(long, default_value = "")]
        purpose: String,
        /// Print the enforced argv instead of executing it
        #[arg(long)]
        dry_run: bool,
        #[arg(required = true, last = true)]
        cmd: Vec<String>,
    },
    Prune {
        #[arg(long, default_value_t = 14)]
        keep_days: i64,
    },
}

#[derive(Subcommand)]
enum LeaseOp {
    Request {
        #[arg(long)]
        mem_mb: u64,
        #[arg(long)]
        cpu_milli: u64,
        #[arg(long, default_value_t = 900)]
        ttl_s: i64,
        #[arg(long, default_value = "")]
        purpose: String,
        /// Holder pid (default: parent shell, so the lease outlives this CLI)
        #[arg(long)]
        pid: Option<u32>,
    },
    Renew {
        id: String,
        #[arg(long, default_value_t = 900)]
        ttl_s: i64,
    },
    Release {
        id: String,
    },
    Status,
}

struct Ctx {
    home: NodeHome,
    node: NodeName,
    nick: Nick,
}

impl Ctx {
    fn emit(
        &self,
        cmd: Command,
        target: Target,
        body: &str,
        nats: bool,
        meta: &[(&str, serde_json::Value)],
    ) -> anyhow_lite::Result<()> {
        let mut line = Line::new(self.node.clone(), self.nick.clone(), cmd, target, body);
        for (k, v) in meta {
            line = line.with_meta(k, v.clone());
        }
        self.home.append(&line)?;
        println!("{}\t{}", line.subject(), line.to_json());
        if nats {
            let st = std::process::Command::new("nats")
                .args(["pub", &line.subject(), &line.to_json()])
                .status();
            if !matches!(st, Ok(s) if s.success()) {
                eprintln!("⚠️ nats pub failed; line kept in JSONL log (broker-less fallback)");
            }
        }
        Ok(())
    }
}

// 🦨 tiny local error alias so the crate stays anyhow-free
mod anyhow_lite {
    pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("b00t-node: {e}");
            ExitCode::FAILURE
        }
    }
}

fn parent_pid() -> u32 {
    // POSIX `ps -o ppid= -p <pid>`; falls back to own pid
    std::process::Command::new("ps")
        .args(["-o", "ppid=", "-p", &std::process::id().to_string()])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or_else(std::process::id)
}

fn run(cli: Cli) -> anyhow_lite::Result<ExitCode> {
    let nick = match cli.nick {
        Some(n) => Nick::parse(&n)?,
        None => Nick::from_env(),
    };
    let ctx = Ctx {
        home: NodeHome::from_env(),
        node: NodeName::from_env(),
        nick,
    };
    let res = Target::Channel(Channel::parse(CH_RES)?);
    let budget = Budget::from_env();
    let (lj, ll) = (ctx.home.leases_json(), ctx.home.leases_lock());

    match cli.cmd {
        Cmd::Whoami => println!(
            "nick={} node={} home={}",
            ctx.nick,
            ctx.node,
            ctx.home.root.display()
        ),
        Cmd::Say {
            target,
            text,
            notice,
            nats,
        } => {
            let cmd = if notice {
                Command::Notice
            } else {
                Command::Privmsg
            };
            ctx.emit(cmd, Target::parse(&target)?, &text.join(" "), nats, &[])?;
        }
        Cmd::Join { channel, nats } => ctx.emit(
            Command::Join,
            Target::Channel(Channel::parse(&channel)?),
            "",
            nats,
            &[],
        )?,
        Cmd::Part { channel, nats } => ctx.emit(
            Command::Part,
            Target::Channel(Channel::parse(&channel)?),
            "",
            nats,
            &[],
        )?,
        Cmd::Tail { target, n, irc } => {
            for l in ctx.home.tail_today(&Target::parse(&target)?, n)? {
                println!("{}", if irc { l.to_irc() } else { l.to_json() });
            }
        }
        Cmd::Lease { op } => match op {
            LeaseOp::Request {
                mem_mb,
                cpu_milli,
                ttl_s,
                purpose,
                pid,
            } => {
                let req = LeaseRequest {
                    nick: ctx.nick.to_string(),
                    pid: pid.unwrap_or_else(parent_pid),
                    mem_mb,
                    cpu_milli,
                    ttl_s,
                    purpose,
                };
                let (r, _) = with_ledger(&lj, &ll, budget, |l| l.request(&req, Utc::now()))?;
                match r {
                    Ok(lease) => {
                        ctx.emit(
                            Command::Notice,
                            res,
                            &format!(
                                "GRANT {} mem={}MB cpu={}m {}",
                                lease.id, mem_mb, cpu_milli, lease.purpose
                            ),
                            false,
                            &[("lease", serde_json::to_value(&lease)?)],
                        )?;
                    }
                    Err(e) => {
                        ctx.emit(Command::Notice, res, &format!("DENY {e}"), false, &[])?;
                        return Ok(ExitCode::from(75)); // EX_TEMPFAIL: retry later
                    }
                }
            }
            LeaseOp::Renew { id, ttl_s } => {
                let (r, _) = with_ledger(&lj, &ll, budget, |l| l.renew(&id, ttl_s, Utc::now()))?;
                println!("{}", serde_json::to_string(&r?)?);
            }
            LeaseOp::Release { id } => {
                let (r, _) = with_ledger(&lj, &ll, budget, |l| l.release(&id))?;
                let lease = r?;
                ctx.emit(
                    Command::Notice,
                    res,
                    &format!("RELEASE {}", lease.id),
                    false,
                    &[],
                )?;
            }
            LeaseOp::Status => {
                let (l, reaped) = with_ledger(&lj, &ll, budget, |l| l.clone())?;
                for r in reaped {
                    eprintln!("reaped {}", r.id);
                }
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({"budget": l.budget, "free": l.free(), "leases": l.leases})
                    )?
                );
            }
        },
        Cmd::Run {
            mem_mb,
            cpu_milli,
            ttl_s,
            purpose,
            dry_run,
            cmd,
        } => {
            let req = LeaseRequest {
                nick: ctx.nick.to_string(),
                pid: std::process::id(),
                mem_mb,
                cpu_milli,
                ttl_s,
                purpose,
            };
            let (r, _) = with_ledger(&lj, &ll, budget, |l| l.request(&req, Utc::now()))?;
            let lease = match r {
                Ok(l) => l,
                Err(e) => {
                    ctx.emit(Command::Notice, res, &format!("DENY {e}"), false, &[])?;
                    return Ok(ExitCode::from(75));
                }
            };
            let argv = enforce_argv(Os::current(), &lease, &cmd);
            ctx.emit(
                Command::Notice,
                res.clone(),
                &format!("GRANT {} {}", lease.id, argv.join(" ")),
                false,
                &[],
            )?;
            let code = if dry_run {
                println!("{}", argv.join(" "));
                0
            } else {
                std::process::Command::new(&argv[0])
                    .args(&argv[1..])
                    .status()?
                    .code()
                    .unwrap_or(1)
            };
            let _ = with_ledger(&lj, &ll, budget, |l| l.release(&lease.id))?;
            ctx.emit(
                Command::Notice,
                res,
                &format!("RELEASE {} exit={code}", lease.id),
                false,
                &[("exit", code.into())],
            )?;
            return Ok(ExitCode::from(code.clamp(0, 255) as u8));
        }
        Cmd::Prune { keep_days } => {
            for p in ctx.home.prune(Utc::now().date_naive(), keep_days)? {
                println!("pruned {}", p.display());
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
