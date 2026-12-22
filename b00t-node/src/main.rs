//! `b00t-node` — reference CLI for docs/NODE-COMMS-CONVENTION.md.
//!
//! ```text
//! b00t-node whoami                                  # nick=… node=… home=…
//! b00t-node say '#node' hello                        # append + print subject\tjson
//! b00t-node say '#node' hello --nats                 # …and `nats pub` it
//! b00t-node topic '#task-42' "fix posture classifier"
//! b00t-node quit "done"                              # QUIT on #node
//! b00t-node tail '#res' -n 20 --irc                  # :nick!pid@node NOTICE #res :…
//! b00t-node lease request --mem-mb 4096 --cpu-milli 2000 --ttl-s 900 --purpose build
//! b00t-node lease status | release <id> | renew <id>
//! b00t-node run --mem-mb 4096 --cpu-milli 2000 -- cargo build   # lease+enforce+renew+release
//! b00t-node prune --keep-days 14
//! ```

use b00t_node::irc::{CH_LOG, CH_NODE, CH_RES, Target};
use b00t_node::lease::{LeaseRequest, with_ledger};
use b00t_node::limits::{effective_os, enforce_argv};
use b00t_node::{Budget, Channel, Command, Line, Nick, NodeHome, NodeName};
use chrono::Utc;
use clap::{Parser, Subcommand};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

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
    /// Set a channel topic (what the channel is currently for)
    Topic {
        channel: String,
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
        #[arg(long)]
        nats: bool,
    },
    /// Leave the node (posted on #node)
    Quit {
        #[arg(trailing_var_arg = true)]
        text: Vec<String>,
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
    /// Acquire lease, announce on #res, run under OS limits (renewing), release.
    Run {
        #[arg(long)]
        mem_mb: u64,
        #[arg(long)]
        cpu_milli: u64,
        /// Liveness bound; renewed every ttl/2 while the command runs
        #[arg(long, default_value_t = 300)]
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
        /// Holder pid; reaped when it dies. Omit for a TTL-only lease (renew it).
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
    /// Echo `subject\tjson` to stderr instead of stdout (keeps `run` stdout clean)
    echo_stderr: bool,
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
        let out = format!("{}\t{}", line.subject(), line.to_json());
        if self.echo_stderr {
            eprintln!("{out}")
        } else {
            println!("{out}")
        }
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

/// Shell convention: exit code, or 128+signal when killed (OOM-kill → 137).
fn status_code(st: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = st.signal() {
            return 128 + sig;
        }
    }
    st.code().unwrap_or(1)
}

fn grant_body(id: &str, mem_mb: u64, cpu_milli: u64, purpose: &str) -> String {
    format!("GRANT {id} mem={mem_mb}MB cpu={cpu_milli}m {purpose}")
        .trim_end()
        .to_string()
}

// The sender lives inside the scope running the command. Dropping it wakes
// this thread immediately on exit, including early returns during setup.
fn renew_until_done(
    timer: mpsc::Receiver<()>,
    home: &NodeHome,
    budget: Budget,
    id: &str,
    ttl_s: i64,
) {
    let (json, lock) = (home.leases_json(), home.leases_lock());
    // Match Ledger::request's minimum and divide the duration, not whole
    // seconds. A one-second lease needs its first renewal after 500 ms.
    let half = Duration::from_secs(ttl_s.max(1) as u64) / 2;
    while let Err(mpsc::RecvTimeoutError::Timeout) = timer.recv_timeout(half) {
        match with_ledger(&json, &lock, budget, |l| l.renew(id, ttl_s, Utc::now())) {
            Ok((Ok(_), _)) => {}
            Ok((Err(e), _)) => {
                eprintln!("b00t-node: WARN reservation lost during run: {e}");
                break;
            }
            Err(e) => eprintln!("b00t-node: WARN could not renew {id}: {e}"),
        }
    }
}

fn run(cli: Cli) -> anyhow_lite::Result<ExitCode> {
    let nick = match cli.nick {
        Some(n) => Nick::parse(&n)?,
        None => Nick::from_env(),
    };
    let echo_stderr = matches!(cli.cmd, Cmd::Run { .. });
    let ctx = Ctx {
        home: NodeHome::from_env(),
        node: NodeName::from_env(),
        nick,
        echo_stderr,
    };
    let ch = |c: &str| Channel::parse(c).map(Target::Channel);
    let res = ch(CH_RES)?;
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
        Cmd::Join { channel, nats } => ctx.emit(Command::Join, ch(&channel)?, "", nats, &[])?,
        Cmd::Part { channel, nats } => ctx.emit(Command::Part, ch(&channel)?, "", nats, &[])?,
        Cmd::Topic {
            channel,
            text,
            nats,
        } => ctx.emit(Command::Topic, ch(&channel)?, &text.join(" "), nats, &[])?,
        Cmd::Quit { text, nats } => {
            ctx.emit(Command::Quit, ch(CH_NODE)?, &text.join(" "), nats, &[])?
        }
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
                    pid,
                    mem_mb,
                    cpu_milli,
                    ttl_s,
                    purpose,
                };
                let (r, _) = with_ledger(&lj, &ll, budget, |l| l.request(&req, Utc::now()))?;
                match r {
                    Ok(lease) => {
                        let body = grant_body(&lease.id, mem_mb, cpu_milli, &lease.purpose);
                        ctx.emit(
                            Command::Notice,
                            res,
                            &body,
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
                let v =
                    serde_json::json!({"budget": l.budget, "free": l.free(), "leases": l.leases});
                println!("{}", serde_json::to_string_pretty(&v)?);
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
            // holder = this process, which lives exactly as long as the child
            let req = LeaseRequest {
                nick: ctx.nick.to_string(),
                pid: Some(std::process::id()),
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
            // Start renewal before probing the OS or waiting for log I/O.
            let result = std::thread::scope(|scope| -> anyhow_lite::Result<i32> {
                let (_stop, timer) = mpsc::channel();
                let (home, id) = (&ctx.home, &lease.id);
                scope.spawn(move || renew_until_done(timer, home, budget, id, ttl_s));

                let (os, degraded) = effective_os();
                if let Some(why) = degraded {
                    ctx.emit(
                        Command::Notice,
                        ch(CH_LOG)?,
                        &format!("WARN lease {}: {why}", lease.id),
                        false,
                        &[],
                    )?;
                }
                let argv = enforce_argv(os, &lease, &cmd);
                let body = grant_body(&lease.id, mem_mb, cpu_milli, &lease.purpose);
                ctx.emit(
                    Command::Notice,
                    res.clone(),
                    &body,
                    false,
                    &[("argv", argv.clone().into())],
                )?;

                if dry_run {
                    println!("{}", argv.join(" "));
                    return Ok(0);
                }
                let status = std::process::Command::new(&argv[0])
                    .args(&argv[1..])
                    .status()?;
                Ok(status_code(status))
            });

            // The renewer has joined. Release even when setup or spawn failed.
            let finish = |code: i32| -> anyhow_lite::Result<()> {
                let (released, _) = with_ledger(&lj, &ll, budget, |l| l.release(&lease.id))?;
                let body = match released {
                    Ok(_) => format!("RELEASE {} exit={code}", lease.id),
                    Err(e) => format!("WARN run ended without a reservation: {e} exit={code}"),
                };
                ctx.emit(Command::Notice, res, &body, false, &[("exit", code.into())])
            };
            let cleanup = finish(result.as_ref().copied().unwrap_or(1));
            let code = match (result, cleanup) {
                (Ok(code), Ok(())) => code,
                (Err(run), Err(cleanup)) => {
                    return Err(format!("{run} (cleanup also failed: {cleanup})").into());
                }
                (Err(e), _) | (_, Err(e)) => return Err(e),
            };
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
