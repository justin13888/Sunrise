//! `sunrise search` end to end (issue #345): the real binary against a real
//! vault, as `cli.rs` runs it.

use std::path::Path;
use std::process::{Command, Output};

/// A keystore of this test's own, under the vault directory, as `cli.rs`
/// keeps one.
fn keystore(vault: &Path) -> std::path::PathBuf {
    vault.join("keystore")
}

fn run(vault: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sunrise"))
        .args(args)
        .env("SUNRISE_VAULT", vault)
        .env("SUNRISE_KEYSTORE", keystore(vault))
        .env_remove("SUNRISE_SYNC_URL")
        .env_remove("SUNRISE_VAULT_ROOT")
        .output()
        .expect("run sunrise")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// The titles of the task hits `search --json` returns for `query`.
fn task_titles(vault: &Path, query: &str) -> Vec<String> {
    let doc: serde_json::Value = serde_json::from_str(
        stdout(&run(vault, &["search", "--json", "--kind", "task", query])).trim(),
    )
    .unwrap();
    let mut titles: Vec<String> = doc["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|g| g["hits"].as_array().cloned().unwrap_or_default())
        .filter_map(|h| h["task"]["title"].as_str().map(str::to_owned))
        .collect();
    titles.sort();
    titles
}

/// `stream:Inbox` finds the tasks of no stream (ADR-0046), and beside a real
/// stream called Inbox finds that stream's tasks instead, as `#inbox` names
/// it in capture and edit. Pinned as it behaves today, which is not by
/// capture's rule: search keeps its "Inbox" candidate beside the real one,
/// the real one wins the exact match because it is listed first, and the
/// second candidate makes the prefix `stream:inb` ambiguous where `#inb`
/// in capture names the real stream alone.
#[test]
fn stream_inbox_finds_the_tasks_of_no_stream_until_a_stream_is_called_inbox() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path();
    run(v, &["streams", "create", "Work"]);
    run(v, &["capture", "Call mum"]);
    run(v, &["capture", "Pack the boxes #work"]);
    assert_eq!(task_titles(v, "stream:Inbox"), ["Call mum"]);
    assert_eq!(task_titles(v, "stream:inb"), ["Call mum"]);

    run(v, &["streams", "create", "Inbox"]);
    run(v, &["capture", "Water the plants #inbox"]);
    assert_eq!(task_titles(v, "stream:Inbox"), ["Water the plants"]);
    let out = run(v, &["search", "--kind", "task", "stream:inb"]);
    assert!(out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("more than one name starts with “inb”"),
        "{err:?}"
    );
    assert!(task_titles(v, "stream:inb").is_empty());
}

/// `search` answers every kind, grouped, with operators, CJK and
/// substrings, and `--json` is the grouped document with each task whole.
#[test]
fn search_groups_every_kind_and_reads_operators() {
    let dir = tempfile::tempdir().unwrap();
    run(dir.path(), &["streams", "create", "Passports"]);
    run(dir.path(), &["capture", "Renew passport #passports !1"]);
    run(dir.path(), &["capture", "東京出張の準備"]);
    let out = stdout(&run(dir.path(), &["search", "pass"]));
    let tasks = out.find("Tasks (1)").expect("a task group");
    let streams = out.find("Streams (1)").expect("a stream group");
    assert!(tasks < streams, "groups in the fixed order: {out:?}");
    assert!(out.contains("Renew passport"), "{out:?}");
    assert!(stdout(&run(dir.path(), &["search", "東京"])).contains("東京出張の準備"));
    let only = stdout(&run(dir.path(), &["search", "--kind", "stream", "pass"]));
    assert!(!only.contains("Tasks"), "{only:?}");
    let filtered = stdout(&run(dir.path(), &["search", "#passports", "!1"]));
    assert!(filtered.contains("Renew passport"), "{filtered:?}");

    let doc: serde_json::Value =
        serde_json::from_str(stdout(&run(dir.path(), &["search", "--json", "passport"])).trim())
            .unwrap();
    assert_eq!(doc["canonical"], "passport");
    let group = &doc["groups"][0];
    assert_eq!(group["kind"], "task");
    assert_eq!(group["total"], 1);
    let hit = &group["hits"][0];
    assert_eq!(hit["title"]["text"], "Renew passport");
    assert_eq!(hit["title"]["ranges"], serde_json::json!([[6, 14]]));
    assert_eq!(hit["task"]["title"], "Renew passport");
    assert_eq!(hit["id"], hit["task"]["id"]);

    let out = run(dir.path(), &["search", "#nowhere"]);
    assert!(out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("nothing is named “nowhere”"), "{err:?}");
}

/// One wrong letter still finds the task, below what matches as typed, and a
/// finished one comes after an open one (issue #1492).
#[test]
fn search_reads_past_a_typo_and_puts_open_tasks_first() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path();
    let filed = stdout(&run(v, &["capture", "File the passport"]));
    run(v, &["capture", "Renew the passport"]);
    let id = filed
        .split_whitespace()
        .find(|w| w.starts_with("tsk_"))
        .expect("capture prints the task's id")
        .to_owned();
    assert!(run(v, &["done", &id]).status.success());
    let order = |query: &str| {
        let out = stdout(&run(v, &["search", query]));
        let at = |title: &str| {
            out.find(title)
                .unwrap_or_else(|| panic!("{title}: {out:?}"))
        };
        (at("Renew the passport"), at("File the passport"))
    };
    let (open, done) = order("pasport");
    assert!(open < done);
    let (open, done) = order("passport");
    assert!(open < done);
}

/// An imported event is a fixed block, found by its location and its notes.
#[test]
fn search_finds_a_block_by_its_location_and_by_is_fixed() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path();
    let ics = v.join("dentist.ics");
    std::fs::write(
        &ics,
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//t//EN\r\nBEGIN:VEVENT\r\n\
         UID:dentist@example.com\r\nDTSTAMP:20261001T080000Z\r\n\
         DTSTART:20261005T090000Z\r\nDTEND:20261005T100000Z\r\nSUMMARY:Checkup\r\n\
         LOCATION:Riverside clinic\r\nDESCRIPTION:Bring the referral\r\n\
         END:VEVENT\r\nEND:VCALENDAR\r\n",
    )
    .unwrap();
    assert!(run(v, &["ical", "import", ics.to_str().unwrap()])
        .status
        .success());
    for query in ["riverside", "referral", "referal", "is:fixed"] {
        let out = run(v, &["search", query]);
        assert!(stdout(&out).contains("Checkup"), "{query}: {out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains("not available"), "{query}: {err:?}");
    }
    assert!(!stdout(&run(v, &["search", "is:flexible"])).contains("Checkup"));
}
