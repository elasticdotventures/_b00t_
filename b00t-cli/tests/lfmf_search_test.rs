//! Offline LFMF retrieval. Run against a selected candidate with B00T_TEST_BINARY.
use b00t_c0re_lib::{LfmfConfig, LfmfSystem};
use serde::Deserialize;
use std::fs;
use std::process::Command;
use tempfile::TempDir;

#[derive(Deserialize)]
struct Search {
    query: String,
    limit: usize,
    topics: Vec<String>,
}

#[derive(Deserialize)]
struct Fixture {
    tool: String,
    lessons: Vec<String>,
    cases: Vec<Search>,
}

fn setup() -> (TempDir, Fixture) {
    let fixture: Fixture = serde_json::from_str(include_str!("fixtures/lfmf_search.json")).unwrap();
    let dir = TempDir::new().unwrap();
    let learn = dir.path().join("_b00t_/learn");
    fs::create_dir_all(&learn).unwrap();
    let path = learn.join(format!("{}.md", fixture.tool));
    fs::write(path, fixture.lessons.join("\n---\n")).unwrap();
    (dir, fixture)
}

#[tokio::test]
async fn filesystem_search_returns_only_matching_lessons() {
    let (dir, fixture) = setup();
    let mut config = LfmfConfig::default();
    config.filesystem.learn_dir = dir
        .path()
        .join("_b00t_/learn")
        .to_string_lossy()
        .into_owned();
    let mut system = LfmfSystem::new(config);
    for search in fixture.cases {
        let rows = system
            .get_advice(&fixture.tool, &search.query, Some(search.limit))
            .await
            .unwrap();
        assert_eq!(
            rows.len(),
            search.topics.len(),
            "{:?}: {rows:?}",
            search.query
        );
        for (row, expected) in rows.iter().zip(search.topics) {
            assert!(
                row.contains(&format!("[{expected}]")),
                "{:?}: {row}",
                search.query
            );
        }
    }
}

#[test]
fn learn_search_keeps_diagnostics_out_of_stdout() {
    let (dir, fixture) = setup();
    let binary = std::env::var_os("B00T_TEST_BINARY")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_b00t-cli").into());
    let binary = std::path::absolute(binary).unwrap();
    for search in fixture.cases {
        let output = Command::new(&binary)
            .current_dir(dir.path())
            .env_clear()
            .env("HOME", dir.path())
            .env("PATH", dir.path())
            .env("IRONTOLOGY_BIN", dir.path().join("absent"))
            .arg("--path")
            .arg(dir.path().join("_b00t_"))
            .args([
                "learn",
                &fixture.tool,
                "--search",
                &search.query,
                "--limit",
                &search.limit.to_string(),
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        if search.topics.is_empty() {
            assert!(stdout.is_empty(), "{:?}: {stdout}", search.query);
            assert!(stderr.contains("No matching lessons"), "{stderr}");
        } else {
            assert!(stdout.starts_with("## Lessons"), "{stdout}");
            assert!(
                stdout.contains(&format!("({} total)", search.topics.len())),
                "{stdout}"
            );
            for expected in search.topics {
                assert!(stdout.contains(&format!("[{expected}]")), "{stdout}");
            }
        }
    }
}
