//! `b00t-cli winapp`: drive Windows apps from WSL.

use crate::winapp::doctor::{self, Check, Outcome};
use crate::winapp::host::{Host, WslHost};
use crate::winapp::ops::{self, InstallPlan, State};
use crate::winapp::record::{self, Record};
use crate::winapp::spec::{find_spec, load_specs};
use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser, Debug)]
pub struct WinappArgs {
    /// Directory of app descriptions (the repository's `winapps`).
    #[arg(long)]
    pub dir: PathBuf,
    #[command(subcommand)]
    pub command: WinappCommand,
}

#[derive(Subcommand, Debug)]
pub enum WinappCommand {
    /// Every described app and its state
    List,
    /// Check the minimum version and run the smoke test
    Health { app: String },
    /// Diagnose the app and its add-ons; changes no app or add-on settings; starts Blender in the background with your add-ons
    Doctor { app: String },
    /// Show the install command; --apply runs it elevated
    Install {
        app: String,
        #[arg(long)]
        apply: bool,
    },
    /// Run the app's executable; `wsl:` arguments become Windows paths; arguments are logged
    Run {
        app: String,
        /// Short name of the executable
        #[arg(long)]
        exe: Option<String>,
        #[arg(last = true)]
        args: Vec<String>,
    },
}

impl WinappArgs {
    /// Do the command and return the exit code. All but `list` are logged,
    /// whether they succeed or not.
    pub fn execute(&self) -> Result<i32> {
        let (command, app, args) = match &self.command {
            WinappCommand::List => return self.list(&WslHost),
            WinappCommand::Health { app } => ("health", app, Vec::new()),
            WinappCommand::Doctor { app } => ("doctor", app, Vec::new()),
            WinappCommand::Install { app, apply } => {
                let args = apply.then(|| "--apply".to_string());
                ("install", app, args.into_iter().collect())
            }
            WinappCommand::Run { app, exe, args } => {
                let mut logged = Vec::new();
                if let Some(exe) = exe {
                    logged.extend(["--exe".to_string(), exe.clone(), "--".to_string()]);
                }
                logged.extend_from_slice(args);
                ("run", app, logged)
            }
        };
        let time = chrono::Utc::now().to_rfc3339();
        let started = Instant::now();
        let mut transcript = None;
        let result = self.invoke(&WslHost, &mut transcript);
        let record = Record {
            time,
            app: app.clone(),
            command: command.to_string(),
            args,
            exit_code: *result.as_ref().unwrap_or(&1),
            duration_ms: started.elapsed().as_millis(),
            transcript,
            session: std::env::var("B00T_SESSION").ok(),
        };
        // A log that cannot be written does not change what the command did.
        if let Err(e) = record::append(&record::log_path(), &record) {
            eprintln!("Warning: {e:#}");
        }
        result
    }

    fn list(&self, host: &dyn Host) -> Result<i32> {
        for spec in load_specs(&self.dir)? {
            let state = match ops::state(&spec, host)? {
                State::Installed(v) => format!("installed {v}"),
                State::TooOld(v) => {
                    format!("too old {v} (want {} or newer)", spec.min_version)
                }
                State::Unverified(why) => format!("unverified ({why})"),
                State::Missing => "missing".to_string(),
            };
            println!("{}\t{state}", spec.name);
        }
        Ok(0)
    }

    fn invoke(&self, host: &dyn Host, transcript: &mut Option<String>) -> Result<i32> {
        let specs = load_specs(&self.dir)?;
        match &self.command {
            WinappCommand::List => self.list(host),
            WinappCommand::Health { app } => {
                let spec = find_spec(&specs, app)?;
                let version = ops::health(spec, &self.dir.join("fixtures"), host)?;
                println!("{}: healthy {version}", spec.name);
                Ok(0)
            }
            WinappCommand::Doctor { app } => {
                let checks = doctor::run(find_spec(&specs, app)?, &self.dir, host)?;
                print!("{}", report(&checks));
                let failed = checks
                    .iter()
                    .any(|c| matches!(c.outcome, Outcome::Fail { .. }));
                Ok(i32::from(failed))
            }
            WinappCommand::Install { app, apply } => {
                let spec = find_spec(&specs, app)?;
                match ops::plan_install(spec, host)? {
                    InstallPlan::Present(v) => println!("{}: already present {v}", spec.name),
                    InstallPlan::Install { args } if *apply => {
                        let win_admin = self.dir.join("../_b00t_/scripts/win-admin.sh");
                        *transcript = ops::apply_install(spec, &args, &win_admin, host)?;
                        println!("{}: installed", spec.name);
                    }
                    InstallPlan::Install { args } => println!(
                        "{}: not installed; --apply would run elevated: {}",
                        spec.name,
                        args.join(" ")
                    ),
                }
                Ok(0)
            }
            WinappCommand::Run { app, exe, args } => {
                ops::run(find_spec(&specs, app)?, exe.as_deref(), args, host)
            }
        }
    }
}

/// `PASS`, `FAIL` with its `fix:` line, or `SKIP`, one check each.
fn report(checks: &[Check]) -> String {
    checks
        .iter()
        .map(|Check { name, outcome }| match outcome {
            Outcome::Pass(found) if found.is_empty() => format!("PASS  {name}\n"),
            Outcome::Pass(found) => format!("PASS  {name} ({found})\n"),
            Outcome::Fail { why, fix } => format!("FAIL  {name}: {why}\n      fix: {fix}\n"),
            Outcome::Skip(why) => format!("SKIP  {name}: {why}\n"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_lines() {
        let check = |name: &str, outcome| Check {
            name: name.to_string(),
            outcome,
        };
        let checks = [
            check("a", Outcome::Pass("1.0".into())),
            check(
                "b",
                Outcome::Fail {
                    why: "w".into(),
                    fix: "f".into(),
                },
            ),
            check("c", Outcome::Skip("s".into())),
        ];
        assert_eq!(
            report(&checks),
            "PASS  a (1.0)\nFAIL  b: w\n      fix: f\nSKIP  c: s\n"
        );
    }

    #[test]
    fn parses_run_passthrough() {
        let cli = WinappArgs::try_parse_from([
            "winapp", "--dir", "d", "run", "kicad", "--", "version", "--help",
        ])
        .unwrap();
        let WinappCommand::Run { app, exe, args } = cli.command else {
            panic!("not run");
        };
        assert_eq!((app.as_str(), exe), ("kicad", None));
        assert_eq!(args, ["version", "--help"]);
    }
}
