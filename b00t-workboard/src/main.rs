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
    }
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