//! Contract tests for docs/NODE-COMMS-CONVENTION.md. Data lives in tests/fixtures/*.json.

use b00t_node::irc::{CH_NODE, Target};
use b00t_node::lease::{LeaseError, LeaseRequest, with_ledger};
use b00t_node::limits::{Os, enforce_argv};
use b00t_node::{Budget, Channel, Command, Ledger, Line, Nick, NodeHome, NodeName};
use chrono::{Duration, NaiveDate, Utc};
use serde_json::Value;

fn fixture(name: &str) -> Value {
    let p = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_string())
        .collect()
}

fn line(target: &str, body: &str) -> Line {
    Line::new(
        NodeName::from_hostname("maccass.lan").unwrap(),
        Nick::parse("opus").unwrap(),
        Command::Privmsg,
        Target::parse(target).unwrap(),
        body,
    )
}

#[test]
fn names_follow_fixture() {
    let f = fixture("names.json");
    for n in strs(&f["nick_valid"]) {
        assert!(Nick::parse(&n).is_ok(), "nick should be valid: {n:?}");
    }
    for n in strs(&f["nick_invalid"]) {
        assert!(Nick::parse(&n).is_err(), "nick should be invalid: {n:?}");
    }
    for pair in f["nick_derive"].as_array().unwrap() {
        let (i, o) = (pair[0].as_str().unwrap(), pair[1].as_str().unwrap());
        let d = Nick::from_agent_id(i);
        assert_eq!(d.as_str(), o, "derive {i:?}");
        assert!(
            Nick::parse(d.as_str()).is_ok(),
            "derived nick must be valid: {d}"
        );
    }
    for c in strs(&f["channel_valid"]) {
        assert!(Channel::parse(&c).is_ok(), "channel should be valid: {c:?}");
    }
    for c in strs(&f["channel_invalid"]) {
        assert!(
            Channel::parse(&c).is_err(),
            "channel should be invalid: {c:?}"
        );
    }
    for pair in f["node_from_hostname"].as_array().unwrap() {
        let n = NodeName::from_hostname(pair[0].as_str().unwrap()).unwrap();
        assert_eq!(n.0, pair[1].as_str().unwrap());
    }
}

#[test]
fn subject_and_irc_rendering() {
    let l = line(CH_NODE, "hello\nworld");
    assert_eq!(l.subject(), "b00t.node.maccass-lan.chan.node"); // output: b00t.node.maccass-lan.chan.node
    assert_eq!(
        l.to_irc(),
        format!(":opus!{}@maccass-lan PRIVMSG #node :hello world", l.pid)
    );
    let dm = line("sonnet", "ping");
    assert_eq!(dm.subject(), "b00t.node.maccass-lan.dm.sonnet");
}

#[test]
fn line_json_roundtrip_and_rejects_bad_names() {
    let l = line("#res", "x").with_meta("lease", "opus-1");
    let back: Line = serde_json::from_str(&l.to_json()).unwrap();
    assert_eq!(back, l);
    let bad = l.to_json().replace("\"#res\"", "\"#RES\"");
    assert!(
        serde_json::from_str::<Line>(&bad).is_err(),
        "uppercase channel must not deserialize"
    );
}

#[test]
fn log_append_tail_concurrent_and_prune() {
    let dir = tempfile::tempdir().unwrap();
    let home = NodeHome::new(dir.path());
    let t = Target::parse("#node").unwrap();
    // 8 writers × 50 lines with ~4KB bodies (> PIPE_BUF) must not interleave
    let big = "x".repeat(4096);
    std::thread::scope(|s| {
        for _ in 0..8 {
            let (home, big) = (home.clone(), big.clone());
            s.spawn(move || {
                for _ in 0..50 {
                    home.append(&line("#node", &big)).unwrap();
                }
            });
        }
    });
    let all = home.tail_today(&t, usize::MAX).unwrap();
    assert_eq!(all.len(), 400, "every line parses → no torn writes");
    assert_eq!(home.tail_today(&t, 5).unwrap().len(), 5);

    // prune: keep 14 days relative to a fixed "today"
    let today = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
    for d in [
        today,
        today - Duration::days(14),
        today - Duration::days(15),
    ] {
        let p = home.day_file(&t, d);
        std::fs::write(&p, "").unwrap();
    }
    let removed = home.prune(today, 14).unwrap();
    assert_eq!(removed, vec![home.day_file(&t, today - Duration::days(15))]);
}

#[test]
fn lease_scenario_from_fixture() {
    let f = fixture("lease_scenario.json");
    let budget: Budget = serde_json::from_value(f["budget"].clone()).unwrap();
    let mut ledger = Ledger::new(budget);
    let mut now = Utc::now();
    for step in f["steps"].as_array().unwrap() {
        match step["op"].as_str().unwrap() {
            "request" => {
                let req = LeaseRequest {
                    nick: step["nick"].as_str().unwrap().into(),
                    pid: Some(1),
                    mem_mb: step["mem_mb"].as_u64().unwrap(),
                    cpu_milli: step["cpu_milli"].as_u64().unwrap(),
                    ttl_s: step["ttl_s"].as_i64().unwrap(),
                    purpose: String::new(),
                };
                let r = ledger.request(&req, now);
                match step["expect"].as_str().unwrap() {
                    "grant" => assert_eq!(r.unwrap().id, step["id"].as_str().unwrap()),
                    "deny" => assert!(matches!(r, Err(LeaseError::Denied { .. })), "{step}"),
                    e => panic!("bad expect {e}"),
                }
            }
            "advance" => now += Duration::seconds(step["secs"].as_i64().unwrap()),
            "reap" => {
                let ids: Vec<String> = ledger
                    .reap(now, |_| true)
                    .into_iter()
                    .map(|l| l.id)
                    .collect();
                assert_eq!(ids, strs(&step["expect_reaped"]));
            }
            "release" => {
                let r = ledger.release(step["id"].as_str().unwrap());
                match step["expect"].as_str().unwrap() {
                    "ok" => assert!(r.is_ok()),
                    "unknown" => assert!(matches!(r, Err(LeaseError::Unknown(_)))),
                    e => panic!("bad expect {e}"),
                }
            }
            "free" => {
                let exp = step["expect"].as_array().unwrap();
                assert_eq!(
                    ledger.free(),
                    (exp[0].as_u64().unwrap(), exp[1].as_u64().unwrap())
                );
            }
            op => panic!("unknown op {op}"),
        }
    }
}

#[test]
fn dead_pid_lease_is_reaped() {
    let mut ledger = Ledger::new(Budget {
        mem_mb: 100,
        cpu_milli: 100,
    });
    let req = LeaseRequest {
        nick: "x".into(),
        pid: Some(999_999),
        mem_mb: 100,
        cpu_milli: 100,
        ttl_s: 3600,
        purpose: String::new(),
    };
    ledger.request(&req, Utc::now()).unwrap();
    assert_eq!(ledger.reap(Utc::now(), |pid| pid != 999_999).len(), 1);
    assert_eq!(ledger.free(), (100, 100));
}

#[test]
fn enforcement_argv_per_os() {
    let mut ledger = Ledger::new(Budget {
        mem_mb: 8192,
        cpu_milli: 4000,
    });
    let req = LeaseRequest {
        nick: "opus".into(),
        pid: Some(1),
        mem_mb: 4000,
        cpu_milli: 1500,
        ttl_s: 60,
        purpose: String::new(),
    };
    let lease = ledger.request(&req, Utc::now()).unwrap();
    let cmd = vec!["cargo".to_string(), "build".to_string()];

    let linux = enforce_argv(Os::Linux, &lease, &cmd).join(" ");
    assert_eq!(
        linux,
        "systemd-run --user --scope --quiet --unit=b00t-lease-opus-1 -p MemoryHigh=3600M -p MemoryMax=4000M -p MemorySwapMax=0 -p CPUQuota=150% -- cargo build"
    );
    assert_eq!(
        enforce_argv(Os::MacOs, &lease, &cmd).join(" "),
        "taskpolicy -c utility cargo build"
    );
    assert_eq!(enforce_argv(Os::Other, &lease, &cmd), cmd);
}

#[test]
fn unit_name_is_systemd_safe_for_any_legal_nick() {
    // RFC 2812 nicks may contain []{}|^\` which systemd unit names reject
    let mut ledger = Ledger::new(Budget {
        mem_mb: 100,
        cpu_milli: 100,
    });
    let nick = Nick::from_agent_id("{{_B00T_Agent}}");
    let req = LeaseRequest {
        nick: nick.to_string(),
        pid: None,
        mem_mb: 0,
        cpu_milli: 5,
        ttl_s: 60,
        purpose: String::new(),
    };
    let lease = ledger.request(&req, Utc::now()).unwrap();
    let argv = enforce_argv(Os::Linux, &lease, &["true".to_string()]);
    let unit = argv.iter().find(|a| a.starts_with("--unit=")).unwrap();
    assert!(
        unit["--unit=".len()..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "{unit}"
    );
    assert!(
        argv.contains(&"MemoryMax=16M".to_string()),
        "mem floor: {argv:?}"
    );
    assert!(
        argv.contains(&"CPUQuota=1%".to_string()),
        "cpu floor: {argv:?}"
    );
}

#[test]
fn ttl_only_lease_survives_pid_probe() {
    let mut ledger = Ledger::new(Budget {
        mem_mb: 100,
        cpu_milli: 100,
    });
    let req = LeaseRequest {
        nick: "x".into(),
        pid: None,
        mem_mb: 10,
        cpu_milli: 10,
        ttl_s: 60,
        purpose: String::new(),
    };
    ledger.request(&req, Utc::now()).unwrap();
    assert!(
        ledger.reap(Utc::now(), |_| false).is_empty(),
        "pid=None must not be pid-reaped"
    );
    assert_eq!(
        ledger
            .reap(Utc::now() + Duration::seconds(61), |_| true)
            .len(),
        1,
        "TTL still bounds it"
    );
}

#[test]
fn corrupt_ledger_is_quarantined_not_fatal() {
    let dir = tempfile::tempdir().unwrap();
    let home = NodeHome::new(dir.path());
    std::fs::write(home.leases_json(), "{\"budget\": {\"mem").unwrap(); // torn write
    let b = Budget {
        mem_mb: 64,
        cpu_milli: 64,
    };
    let (free, _) = with_ledger(&home.leases_json(), &home.leases_lock(), b, |l| l.free()).unwrap();
    assert_eq!(free, (64, 64));
    let quarantined = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains("corrupt-"))
        .count();
    assert_eq!(quarantined, 1);
}

#[test]
fn node_name_deserialization_is_validated() {
    assert!(serde_json::from_str::<NodeName>("\"maccass-lan\"").is_ok());
    assert!(
        serde_json::from_str::<NodeName>("\"maccass.lan\"").is_err(),
        "must be pre-normalized"
    );
    assert!(serde_json::from_str::<NodeName>("\"../etc\"").is_err());
}

#[test]
fn ledger_admission_holds_across_processes() {
    // 8 concurrent CLI processes ask for 1000MB each against a 4000MB budget:
    // exactly 4 GRANT (exit 0), 4 DENY (exit 75). Proves the flock, not just threads.
    let dir = tempfile::tempdir().unwrap();
    let kids: Vec<_> = (0..8)
        .map(|i| {
            std::process::Command::new(env!("CARGO_BIN_EXE_b00t-node"))
                .args([
                    "--nick",
                    &format!("p{i}"),
                    "lease",
                    "request",
                    "--mem-mb",
                    "1000",
                    "--cpu-milli",
                    "1",
                    "--ttl-s",
                    "60",
                ])
                .env("B00T_NODE_HOME", dir.path())
                .env("B00T_NODE", "test-node")
                .env("B00T_NODE_MEM_MB", "4000")
                .env("B00T_NODE_CPU_MILLI", "4000")
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    let codes: Vec<i32> = kids
        .into_iter()
        .map(|mut c| c.wait().unwrap().code().unwrap())
        .collect();
    assert_eq!(codes.iter().filter(|&&c| c == 0).count(), 4, "{codes:?}");
    assert_eq!(codes.iter().filter(|&&c| c == 75).count(), 4, "{codes:?}");
}

#[cfg(unix)]
mod leased_run {
    use super::{Ledger, NodeHome, fixture};
    use std::io::{Read, Write};
    use std::process::{Child, Command, Stdio};

    fn command(dir: &tempfile::TempDir, nick: &str, action: &[&str]) -> Command {
        let f = fixture("short-lease.json");
        let field = |key: &str| f[key].as_str().unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_b00t-node"));
        cmd.env_clear()
            .env("HOME", dir.path())
            .env("B00T_NODE_HOME", dir.path())
            .env("B00T_NODE", field("node"))
            .env("B00T_NODE_MEM_MB", field("mem_mb"))
            .env("B00T_NODE_CPU_MILLI", field("cpu_milli"))
            .args(["--nick", field(nick)])
            .args(action)
            .args([
                "--mem-mb",
                field("mem_mb"),
                "--cpu-milli",
                field("cpu_milli"),
                "--ttl-s",
                field("ttl_s"),
            ]);
        // Linux CI must not depend on a systemd user manager.
        if cfg!(target_os = "macos") {
            cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        } else {
            cmd.env("PATH", dir.path());
        }
        cmd
    }

    // Read directly. A status command (or the next request) reaps dead
    // holders and could hide a missing release.
    fn snapshot(dir: &tempfile::TempDir) -> Ledger {
        let path = NodeHome::new(dir.path()).leases_json();
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    fn start(dir: &tempfile::TempDir) -> Child {
        let f = fixture("short-lease.json");
        let mut holder = command(dir, "holder", &["run"])
            .args(["--", f["child"].as_str().unwrap()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Wait for the child's echo, not a guess at how long startup took.
        holder.stdin.as_mut().unwrap().write_all(b".").unwrap();
        holder
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut [0])
            .unwrap();
        holder
    }

    #[test]
    fn run_keeps_a_one_second_lease_until_the_child_exits() {
        let dir = tempfile::tempdir().unwrap();
        let mut holder = start(&dir);
        let delay = fixture("short-lease.json")["hold_ms"].as_u64().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(delay));
        let request = || {
            command(&dir, "contender", &["lease", "request"])
                .output()
                .unwrap()
        };
        let competing = request();
        let active = holder.try_wait().unwrap().is_none();
        let exited = holder.wait_with_output().unwrap(); // closes stdin
        assert!(active && exited.status.success(), "{exited:?}");
        assert_eq!(competing.status.code(), Some(75), "{competing:?}");
        assert!(snapshot(&dir).leases.is_empty());
        let after = request();
        assert!(after.status.success(), "{after:?}");
    }

    #[test]
    fn failed_spawn_releases_the_lease() {
        let dir = tempfile::tempdir().unwrap();
        let failure = command(&dir, "holder", &["run"])
            .env("PATH", dir.path()) // no taskpolicy wrapper on macOS
            .arg("--")
            .arg(dir.path().join("absent"))
            .output()
            .unwrap();
        assert!(!failure.status.success());
        assert!(snapshot(&dir).leases.is_empty());
    }

    #[test]
    fn failed_grant_and_release_notices_report_both_errors() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::File::create(dir.path().join("irc")).unwrap();
        let failure = command(&dir, "holder", &["run"])
            .arg("--")
            .arg(dir.path().join("absent"))
            .output()
            .unwrap();
        assert!(!failure.status.success());
        assert!(snapshot(&dir).leases.is_empty());
        let log = String::from_utf8_lossy(&failure.stderr);
        assert!(log.contains("cleanup also failed"), "{log}");
    }
}
