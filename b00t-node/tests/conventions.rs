//! Contract tests for docs/NODE-COMMS-CONVENTION.md. Data lives in tests/fixtures/*.json.

use b00t_node::irc::{CH_NODE, Target};
use b00t_node::lease::{LeaseError, LeaseRequest};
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
                    pid: 1,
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
        pid: 999_999,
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
        pid: 1,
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
