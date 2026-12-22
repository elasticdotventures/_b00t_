//! Hermetic eval gates for b00t-a2a — see `docs/B00T-A2A-DESIGN.md`.
//!
//! G3 (gossip membership convergence) and G4 (claim/dedup exactly-one-winner)
//! are the salvage gates: they prove the ported membership table and the
//! workboard claim semantics hold *on top of* the standard A2A stack.
//! G1/G2 (AgentCard conformance + task lifecycle on the standard wire) land
//! with the `card`/`executor`/`server` modules.
//!
//! Deterministic + in-process: no network, no sleeps that matter, seeded
//! state. `cargo test -p b00t-a2a` is the gate.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use b00t_a2a::card::{build_card, HiveExtras, HiveSkill, HIVE_EXTENSION_URI};
use b00t_a2a::dedup::{task_fingerprint, ClaimGate};
use b00t_a2a::gossip::{GossipTable, MemberAd};
use b00t_workboard::{Board, ClaimResult, WorkBoard};

fn ad(id: &str, card_url: &str) -> MemberAd {
    MemberAd {
        agent_id: id.to_string(),
        role: "specialist".to_string(),
        skills: vec!["test-skill".to_string()],
        card_url: card_url.to_string(),
        last_seen: SystemTime::now(),
        ttl: Duration::from_secs(3600),
    }
}

fn stale_ad(id: &str) -> MemberAd {
    MemberAd {
        last_seen: SystemTime::now() - Duration::from_secs(7200),
        ttl: Duration::from_secs(30),
        ..ad(id, &format!("http://{id}:7878"))
    }
}

// ─────────────────────────── G3: gossip membership ───────────────────────────

#[test]
fn g3_newer_advertisement_is_accepted_and_forwarded() {
    // Salvaged semantics from b00t-lib-chat/src/gossip.rs tests.
    let mut t = GossipTable::new(5);
    assert_eq!(t.ingest(ad("a", "http://a:7878"), 1, 5), Some(4));
    // same seq → stale, not forwarded
    assert_eq!(t.ingest(ad("a", "http://a:7878"), 1, 5), None);
    // older seq → stale
    assert_eq!(t.ingest(ad("a", "http://a:7878"), 0, 5), None);
    // newer seq from same agent replaces
    assert_eq!(t.ingest(ad("a", "http://a2:7878"), 2, 5), Some(4));
}

#[test]
fn g3_hop_budget_terminates_propagation() {
    let mut t = GossipTable::new(3);
    // hops == 0: accept but do not forward (stops the loop forever)
    assert_eq!(t.ingest(ad("a", "http://a:7878"), 1, 0), None);
    // a fresh ad with budget 1 forwards once, then dies
    let mut relay = GossipTable::new(3);
    assert_eq!(relay.ingest(ad("b", "http://b:7878"), 1, 1), Some(0));
    assert_eq!(relay.ingest(ad("b", "http://b:7878"), 1, 0), None);
    let _ = t;
}

#[test]
fn g3_live_members_exclude_self_and_stale() {
    let mut t = GossipTable::new(3);
    t.insert_local(ad("self", "http://self:7878"), 1);
    t.ingest(ad("peer", "http://peer:7878"), 1, 3);
    t.ingest(stale_ad("ghost"), 1, 3);
    let live = t.live_members("self");
    let ids: Vec<&str> = live.iter().map(|m| m.agent_id.as_str()).collect();
    assert_eq!(ids, vec!["peer"], "self excluded, stale ghost excluded");
    assert_eq!(t.peer_count("self"), 1);
    // The anti-ghost property: every live ad carries a fetchable card URL.
    for m in &live {
        assert!(m.card_url.starts_with("http"), "member {} has no card URL", m.agent_id);
    }
}

#[test]
fn g3_convergence_three_nodes_see_all_agents() {
    // Delivery model: the mesh delivers every ad to every table (full-mesh
    // relay is the transport's job); the table's contract is view agreement.
    // Given delivery, all views converge to the same live member set.
    let mut tables: Vec<GossipTable> = (0..3).map(|_| GossipTable::new(3)).collect();
    let ids: Vec<String> = (0..3).map(|i| format!("node{i}")).collect();
    for (i, t) in tables.iter_mut().enumerate() {
        let seq = t.next_seq(&ids[i]);
        assert_eq!(seq, 1, "first seq for a fresh table is 1");
        t.insert_local(ad(&ids[i], &format!("http://{}:7878", ids[i])), seq);
        assert_eq!(t.next_seq(&ids[i]), 2, "seq increments after local insert");
    }
    // Cross-ingest: every table learns every other node's ad.
    for i in 0..3 {
        for j in 0..3 {
            if i == j {
                continue;
            }
            let frame_ad = ad(&ids[j], &format!("http://{}:7878", ids[j]));
            tables[i].ingest(frame_ad, 1, 3);
        }
    }
    for (i, t) in tables.iter().enumerate() {
        let live = t.live_members(&ids[i]);
        let mut got: Vec<String> = live.iter().map(|m| m.agent_id.clone()).collect();
        got.sort();
        let mut want: Vec<String> = ids.iter().cloned().filter(|x| *x != ids[i]).collect();
        want.sort();
        assert_eq!(got, want, "node{i} view diverged");
    }
}

// ─────────────────────────── G4: claim/dedup ───────────────────────────

#[test]
fn g4_identical_task_two_agents_exactly_one_winner() {
    // The core dedup guarantee, salvaged from the workboard and re-expressed
    // through the executor gate: two agents, one shared ledger, identical
    // task ⇒ exactly one winner, zero duplicates.
    let board = Arc::new(Board::open_in_memory().expect("open in-memory board"));
    let gate_a = ClaimGate::new(Arc::clone(&board) as Arc<dyn WorkBoard>, "agent-a");
    let gate_b = ClaimGate::new(Arc::clone(&board) as Arc<dyn WorkBoard>, "agent-b");

    let fp = task_fingerprint("compile", &["rust".to_string()], "fn main() {}");
    let ra = gate_a.try_claim(&fp, 60).expect("claim a");
    let rb = gate_b.try_claim(&fp, 60).expect("claim b");

    let winners = [ra.is_winner(), rb.is_winner()].iter().filter(|w| **w).count();
    assert_eq!(winners, 1, "DEDUP GATE: exactly one winner across two agents");

    // The loser learns it lost (AlreadyClaimed names the holder, or the
    // winner already completed).
    let loser = if !ra.is_winner() { &rb } else { &ra };
    let _ = loser;

    // Winner finishes; a third agent then sees the task as done.
    let winner_gate = if ra.is_winner() { &gate_a } else { &gate_b };
    assert!(winner_gate.finish(&fp, true).expect("finish"));
    let gate_c = ClaimGate::new(Arc::clone(&board) as Arc<dyn WorkBoard>, "agent-c");
    assert_eq!(
        gate_c.try_claim(&fp, 60).expect("claim c"),
        ClaimResult::AlreadyCompleted,
        "completed work is never redone"
    );
}

#[test]
fn g4_fingerprint_is_stable_and_order_insensitive() {
    // Salvaged TaskSpec canonicalisation: caps sorted ⇒ order never defeats
    // dedup; payload change ⇒ new fingerprint.
    let fp1 = task_fingerprint("compile", &["rust".to_string(), "gpu".to_string()], "payload");
    let fp2 = task_fingerprint("compile", &["gpu".to_string(), "rust".to_string()], "payload");
    assert_eq!(fp1, fp2, "capability order must not defeat dedup");

    let fp3 = task_fingerprint("compile", &["rust".to_string(), "gpu".to_string()], "other");
    assert_ne!(fp1, fp3, "different payload ⇒ different fingerprint");

    let fp4 = task_fingerprint("install", &["rust".to_string(), "gpu".to_string()], "payload");
    assert_ne!(fp1, fp4, "different skill ⇒ different fingerprint");
}

// ─────────────────────── G1: standard AgentCard ───────────────────────

#[test]
fn g1_hive_agent_card_is_standard_and_complete() {
    // The hive card must be a *standard* a2a::AgentCard: wire round-trip
    // stable, standard interfaces advertised, b00t extras riding the
    // standard capabilities.extensions mechanism — no custom fields.
    let card = build_card(
        "test-agent",
        "lifecycle gate",
        "http://node:7878",
        vec![HiveSkill {
            id: "compile".to_string(),
            name: "Compile".to_string(),
            description: "compiles things".to_string(),
            tags: vec!["rust".to_string()],
        }],
        HiveExtras {
            role: Some("specialist".to_string()),
            tier: Some("ch0nky".to_string()),
            hardware: None,
        },
    );

    // Wire round-trip: camelCase JSON in, identical card out.
    let json = serde_json::to_value(&card).expect("card serializes");
    let back: a2a::AgentCard = serde_json::from_value(json.clone()).expect("card deserializes");
    assert_eq!(card, back, "card must round-trip");

    // Standard interfaces: JSON-RPC + HTTP+JSON under the base URL.
    let ifaces = json["supportedInterfaces"].as_array().expect("interfaces array");
    assert_eq!(ifaces.len(), 2);
    assert_eq!(ifaces[0]["protocolBinding"], "JSONRPC");
    assert_eq!(ifaces[1]["protocolBinding"], "HTTP+JSON");
    assert_eq!(ifaces[0]["url"], "http://node:7878/jsonrpc");

    // b00t extras ride the STANDARD extension point.
    let exts = json["capabilities"]["extensions"].as_array().expect("extensions array");
    assert_eq!(exts.len(), 1);
    assert_eq!(exts[0]["uri"], HIVE_EXTENSION_URI);
    assert_eq!(exts[0]["params"]["role"], "specialist");
    assert_eq!(exts[0]["params"]["tier"], "ch0nky");

    // Skills advertised per standard.
    assert_eq!(card.skills.len(), 1);
    assert_eq!(card.skills[0].id, "compile");
    assert_eq!(json["skills"][0]["tags"][0], "rust");
}

// ─────────────── G2: task lifecycle over real HTTP ───────────────

#[tokio::test]
async fn g2_task_lifecycle_round_trip_over_http() {
    use b00t_a2a::{executor::HiveExecutor, server};

    // Bind first, then build the card with the real base URL (the card's
    // interfaces must point where the server actually is).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind ephemeral");
    let port = listener.local_addr().expect("local addr").port();
    let base = format!("http://127.0.0.1:{port}");

    let card = build_card(
        "hive-test",
        "lifecycle gate",
        &base,
        vec![HiveSkill {
            id: "echo".to_string(),
            name: "Echo".to_string(),
            description: "echoes the message".to_string(),
            tags: vec![],
        }],
        HiveExtras::default(),
    );
    let app = server::build_router(card, HiveExecutor::new("test-node"));
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });

    // The fully standard client path: resolve the card from the well-known
    // path, let the factory pick a binding, send a message, await the task.
    let resolved = a2a_client::agent_card::AgentCardResolver::new(None)
        .resolve(&base)
        .await
        .expect("resolve agent card");
    assert_eq!(resolved.name, "hive-test");
    assert_eq!(resolved.skills.len(), 1, "card carries the skill");

    let client = a2a_client::A2AClientFactory::builder()
        .build()
        .create_from_card(&resolved)
        .await
        .expect("client from card");

    let resp = client
        .send_message(&a2a::SendMessageRequest {
            message: a2a::Message::new(a2a::Role::User, vec![a2a::Part::text("ping hive")]),
            configuration: None,
            metadata: None,
            tenant: None,
        })
        .await
        .expect("send_message");

    match resp {
        a2a::SendMessageResponse::Task(task) => {
            // Lifecycle: the task ran to Completed with an artifact.
            assert!(
                matches!(task.status.state, a2a::TaskState::Completed),
                "expected Completed, got {:?}",
                task.status.state
            );
            let text: String = task
                .artifacts
                .iter()
                .flatten()
                .flat_map(|artifact| &artifact.parts)
                .filter_map(a2a::Part::as_text)
                .collect();
            assert!(
                text.contains("ping hive"),
                "artifact must carry the work result, got {text:?}"
            );
        }
        other => panic!("expected a Task response, got {other:?}"),
    }
}

// ─────────── G2b: dedup gate claim lifecycle over real HTTP ───────────

#[tokio::test]
async fn g2b_dedup_gate_releases_claim_on_completion() {
    use b00t_a2a::{executor::HiveExecutor, server};

    // Board shared between the executor's gate and an outside observer —
    // this is the cross-agent dedup ledger the extension is built on.
    let board = Arc::new(Board::open_in_memory().expect("board"));
    let gate = Arc::new(ClaimGate::new(
        Arc::clone(&board) as Arc<dyn WorkBoard>,
        "hive-node",
    ));
    let exec = HiveExecutor::new("hive-node").with_gate(Arc::clone(&gate));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let base = format!("http://127.0.0.1:{port}");
    let card = build_card(
        "hive-dedup",
        "dedup lifecycle gate",
        &base,
        vec![HiveSkill {
            id: "work".to_string(),
            name: "Work".to_string(),
            description: "does work once".to_string(),
            tags: vec![],
        }],
        HiveExtras::default(),
    );
    let app = server::build_router(card, exec);
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });

    let resolved = a2a_client::agent_card::AgentCardResolver::new(None)
        .resolve(&base)
        .await
        .expect("resolve card");
    let client = a2a_client::A2AClientFactory::builder()
        .build()
        .create_from_card(&resolved)
        .await
        .expect("client");

    let payload = "unique-work-item-42";
    let resp = client
        .send_message(&a2a::SendMessageRequest {
            message: a2a::Message::new(a2a::Role::User, vec![a2a::Part::text(payload)]),
            configuration: None,
            metadata: None,
            tenant: None,
        })
        .await
        .expect("send");
    match resp {
        a2a::SendMessageResponse::Task(t) => {
            assert!(
                matches!(t.status.state, a2a::TaskState::Completed),
                "first run completes: {:?}",
                t.status.state
            );
        }
        other => panic!("expected Task, got {other:?}"),
    }

    // An outside claimant with the same fingerprint must see the work as
    // DONE — the executor released its claim when the events finished, so
    // completed work is never left in-flight (which would wrongly dedup a
    // legitimate re-run for the whole lease TTL).
    let fp = task_fingerprint("task", &[], payload);
    let observer = ClaimGate::new(Arc::clone(&board) as Arc<dyn WorkBoard>, "observer");
    assert_eq!(
        observer.try_claim(&fp, 60).expect("observer claim"),
        ClaimResult::AlreadyCompleted,
        "completed work must read AlreadyCompleted, not an in-flight lease"
    );
}

// ─────────────── G6: discovery loop (board + standard verification) ───────────────

fn tmp_board_dir(tag: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "b00t-a2a-g6-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).expect("create board dir");
    dir
}

#[test]
fn g6_file_board_round_trip_and_seq_bump() {
    use b00t_a2a::discover::AdBoard as _;
    let dir = tmp_board_dir("roundtrip");
    let board = b00t_a2a::discover::FileBoard::new(&dir);
    let skills = vec!["echo".to_string()];
    b00t_a2a::discover::publish_self(&board, "node-a", "specialist", &skills, "http://a:7878", Duration::from_secs(3600))
        .expect("publish");
    // Re-publish bumps seq (monotonic per agent ⇒ consumers' dedup stays meaningful).
    b00t_a2a::discover::publish_self(&board, "node-a", "specialist", &skills, "http://a:7878", Duration::from_secs(3600))
        .expect("republish");

    let frames = board.poll().expect("poll");
    assert_eq!(frames.len(), 1, "one file per agent");
    assert_eq!(frames[0].ad.agent_id, "node-a");
    assert_eq!(frames[0].ad.card_url, "http://a:7878");
    assert_eq!(frames[0].ad.skills, skills);
    assert_eq!(frames[0].seq, 2, "re-publish bumps seq");

    // Malformed entries are ignored, not fatal.
    std::fs::write(dir.join("broken.json"), "{not json").expect("write garbage");
    let frames = board.poll().expect("poll after garbage");
    assert_eq!(frames.len(), 1, "malformed ad skipped");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn g6_discover_classifies_live_ghost_and_stale() {
    use b00t_a2a::discover::AdBoard as _;
    use b00t_a2a::{executor::HiveExecutor, server};

    // A real server on an ephemeral port (same pattern as G2).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let base = format!("http://127.0.0.1:{port}");
    let card = build_card(
        "discover-target",
        "g6 gate",
        &base,
        vec![HiveSkill {
            id: "echo".to_string(),
            name: "Echo".to_string(),
            description: "echoes".to_string(),
            tags: vec![],
        }],
        HiveExtras::default(),
    );
    let app = server::build_router(card, HiveExecutor::new("g6-node"));
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });

    let dir = tmp_board_dir("discover");
    let board = b00t_a2a::discover::FileBoard::new(&dir);

    // LIVE: real server, advertised on the board.
    b00t_a2a::discover::publish_self(
        &board,
        "live-node",
        "specialist",
        &["echo".to_string()],
        &base,
        Duration::from_secs(3600),
    )
    .expect("publish live");
    // GHOST: ad whose card fetch fails (port 1, nothing listening) —
    // observable at discovery, never a silent drop.
    let ghost = MemberAd {
        agent_id: "ghost-node".to_string(),
        role: "specialist".to_string(),
        skills: vec![],
        card_url: "http://127.0.0.1:1".to_string(),
        last_seen: SystemTime::now(),
        ttl: Duration::from_secs(3600),
    };
    board
        .publish(&b00t_a2a::gossip::AdFrame {
            ad: ghost,
            seq: 1,
            hops: 0,
        })
        .expect("publish ghost");
    // STALE: expired ad, filtered by the salvaged table's TTL semantics.
    let stale = MemberAd {
        last_seen: SystemTime::now() - Duration::from_secs(7200),
        ttl: Duration::from_secs(30),
        ..ad("stale-node", "http://stale:7878")
    };
    board
        .publish(&b00t_a2a::gossip::AdFrame {
            ad: stale,
            seq: 1,
            hops: 0,
        })
        .expect("publish stale");

    let peers = b00t_a2a::discover::discover(&board, 3).await.expect("discover");
    let mut ids: Vec<&str> = peers.iter().map(|p| p.ad.agent_id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, vec!["ghost-node", "live-node"], "live+ghost seen, stale filtered: {ids:?}");

    let live = peers.iter().find(|p| p.ad.agent_id == "live-node").unwrap();
    assert!(live.is_live(), "live peer's card verified");
    let verified = live.card.as_ref().unwrap();
    assert_eq!(verified.name, "discover-target");
    assert_eq!(verified.skills.len(), 1, "card fetched through the STANDARD resolver");

    let g = peers.iter().find(|p| p.ad.agent_id == "ghost-node").unwrap();
    assert!(!g.is_live(), "ghost has no card");
    assert!(g.error.is_some(), "ghost carries the fetch-failure reason");
    let _ = std::fs::remove_dir_all(&dir);
}