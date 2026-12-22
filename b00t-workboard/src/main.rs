//! `b00t-workboard` CLI — run the Rung 0-2 eval and print the metrics table.
//!
//! ```text
//! b00t-workboard bench                       # R0 vs R1 vs R2 on a tuning workload
//! b00t-workboard bench --ood                 # …plus a held-out workload (OOD gate)
//! b00t-workboard bench --seed 7 --json       # machine-readable artifact
//! ```

use anyhow::Result;
use clap::{Parser, Subcommand};

use b00t_workboard::metrics::Coordination;
use b00t_workboard::sim;
use b00t_workboard::workgen::Workload;

#[derive(Parser)]
#[command(name = "b00t-workboard", about = "Eval-gated work-board seed (Rungs 0-2)")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the coordination eval and print metrics.
    Bench {
        /// RNG seed for the tuning workload.
        #[arg(long, default_value_t = 1337)]
        seed: u64,
        /// Number of distinct tasks.
        #[arg(long, default_value_t = 40)]
        unique: usize,
        /// Extra duplicate submissions per task (0 → no duplicates).
        #[arg(long, default_value_t = 2)]
        dup_extra: usize,
        /// Fraction of tasks that need hardware the local agent lacks.
        #[arg(long, default_value_t = 0.5)]
        specialised: f64,
        /// Also run a held-out workload and report the generalisation gap.
        #[arg(long)]
        ood: bool,
        /// Emit JSON instead of a human table.
        #[arg(long)]
        json: bool,
    },
    /// Host the central single-writer board (Rung 3 server).
    Serve {
        /// Address to bind, e.g. 0.0.0.0:7878.
        #[arg(long, default_value = "0.0.0.0:7878")]
        bind: String,
        /// Path to the SQLite board file.
        #[arg(long, default_value = "workboard.db")]
        db: std::path::PathBuf,
    },
    /// Race N concurrent agents against a central board (Rung 3 client).
    Race {
        /// Central board address, e.g. 100.65.187.40:7878.
        #[arg(long)]
        server: String,
        /// Node id prefix (each agent becomes <prefix>-<i>).
        #[arg(long, default_value = "agent")]
        node: String,
        /// Capabilities this agent advertises (repeatable or comma-separated).
        #[arg(long, value_delimiter = ',', num_args = 0..)]
        caps: Vec<String>,
        /// Number of concurrent agents to race.
        #[arg(long, default_value_t = 8)]
        agents: usize,
        /// Number of distinct tasks in the workload.
        #[arg(long, default_value_t = 40)]
        unique: usize,
        /// Extra duplicate submissions per task.
        #[arg(long, default_value_t = 2)]
        dup_extra: usize,
        /// Fraction of tasks needing specialised hardware.
        #[arg(long, default_value_t = 0.5)]
        specialised: f64,
        /// RNG seed.
        #[arg(long, default_value_t = 1337)]
        seed: u64,
        /// Lease TTL in seconds.
        #[arg(long, default_value_t = 300)]
        ttl: i64,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Bench {
            seed,
            unique,
            dup_extra,
            specialised,
            ood,
            json,
        } => bench(seed, unique, dup_extra, specialised, ood, json),
        Cmd::Serve { bind, db } => serve(bind, db),
        Cmd::Race {
            server,
            node,
            caps,
            agents,
            unique,
            dup_extra,
            specialised,
            seed,
            ttl,
        } => race(server, node, caps, agents, unique, dup_extra, specialised, seed, ttl),
    }
}

fn serve(bind: String, db: std::path::PathBuf) -> Result<()> {
    use b00t_workboard::board::Board;
    use b00t_workboard::server::Server;

    let board = Board::open(&db)?;
    eprintln!("workboard: serving {bind} (board: {})", db.display());
    let server = Server::bind(board, bind)?;
    let addr = server.local_addr()?;
    eprintln!("workboard: bound {addr}; waiting for agents…");
    server.run()
}

#[allow(clippy::too_many_arguments)]
fn race(
    server: String,
    node: String,
    caps: Vec<String>,
    agents: usize,
    unique: usize,
    dup_extra: usize,
    specialised: f64,
    seed: u64,
    ttl: i64,
) -> Result<()> {
    use b00t_workboard::{run_race, workgen::Workload};

    let workload = Workload::generate(seed, unique, dup_extra, specialised);
    eprintln!(
        "workboard: racing {agents} agents vs {server} \
         ({} submissions, {} distinct)",
        workload.submissions.len(),
        workload.distinct_fingerprints()
    );
    let report = run_race(&workload, &server, &node, caps, agents, ttl)?;

    println!("# b00t-workboard Rung 3 — concurrent network race");
    println!("{:<16} {:>10}", "agents", report.agents);
    println!("{:<16} {:>10}", "submissions", report.submissions);
    println!("{:<16} {:>10}", "distinct", report.distinct);
    println!("{:<16} {:>10}", "wins", report.wins);
    println!("{:<16} {:>10}", "duplicates", report.duplicates);
    println!("{:<16} {:>10}", "skipped", report.skipped);
    println!("{:<16} {:>10}", "misroutes", report.misroutes);
    println!("{:<16} {:>10.2}", "mean rtt (ms)", report.mean_rtt_ms());
    println!("{:<16} {:>10.2}", "p50 rtt (ms)", report.p50_rtt_ms());
    println!("{:<16} {:>10.2}", "p99 rtt (ms)", report.p99_rtt_ms());
    println!("{:<16} {:>10.2?}", "elapsed", report.elapsed);
    println!();
    if report.dedup_holds() {
        println!("DEDUP GATE: PASS (duplicates == 0 under {} concurrent agents)", report.agents);
    } else {
        println!("DEDUP GATE: FAIL ({} duplicate executions!)", report.duplicates);
    }
    Ok(())
}

fn bench(
    seed: u64,
    unique: usize,
    dup_extra: usize,
    specialised: f64,
    ood: bool,
    json: bool,
) -> Result<()> {
    let tuning = Workload::generate(seed, unique, dup_extra, specialised);
    let rows = vec![
        sim::run(&tuning, Coordination::None)?,
        sim::run(&tuning, Coordination::Dedup)?,
        sim::run(&tuning, Coordination::DedupRoute)?,
    ];

    if json {
        let payload = serde_json::json!({
            "tuning": rows,
            "held_out": if ood {
                let ho = Workload::generate(seed.wrapping_add(999), unique, dup_extra, specialised);
                vec![
                    sim::run(&ho, Coordination::None)?,
                    sim::run(&ho, Coordination::Dedup)?,
                    sim::run(&ho, Coordination::DedupRoute)?,
                ]
            } else {
                vec![]
            },
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }

    println!("# b00t-workboard eval — Rung 0/1/2 (tuning workload, seed {seed})");
    println!(
        "{:<14} {:>11} {:>11} {:>9} {:>9} {:>9} {:>10}",
        "rung", "executed", "dups", "dup_rate", "misroute", "coord_ops", "overhead/wk"
    );
    for m in &rows {
        println!(
            "{:<14} {:>11} {:>11} {:>9.3} {:>9} {:>9} {:>10.2}",
            m.rung, m.executed, m.duplicates, m.dup_rate, m.misroutes, m.coord_ops,
            m.coord_overhead_per_work
        );
    }

    if ood {
        let ho = Workload::generate(seed.wrapping_add(999), unique, dup_extra, specialised);
        let ho_rows = vec![
            sim::run(&ho, Coordination::None)?,
            sim::run(&ho, Coordination::Dedup)?,
            sim::run(&ho, Coordination::DedupRoute)?,
        ];
        println!("\n# held-out (OOD) workload, seed {}", ho.seed);
        for m in &ho_rows {
            println!(
                "{:<14} dups={:<6} dup_rate={:<6.3} misroute={:<6} overhead/wk={:.2}",
                m.rung, m.duplicates, m.dup_rate, m.misroutes, m.coord_overhead_per_work
            );
        }
        // Generalisation gap: coordinated dup_rate must stay ≈0 on held-out too.
        let tuned_dedup = rows[1].dup_rate;
        let held_dedup = ho_rows[1].dup_rate;
        let gap = (held_dedup - tuned_dedup).abs();
        println!("\ngeneralisation gap (dedup dup_rate |tuned-held|): {gap:.4}");
        if gap < 0.05 {
            println!("OOD GATE: PASS (gain holds out-of-distribution)");
        } else {
            println!("OOD GATE: FAIL (gain is workload-specific — likely memorisation)");
        }
    }

    Ok(())
}