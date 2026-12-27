//! `sunrise import tasks` through the real binary (issue #1380,
//! `docs/07-clients/importing.md`): a file imported twice makes each task
//! once, a changed row updates the task it made, a file with an unknown
//! stream writes nothing, and the imported tasks are the ones `today` and
//! `show` read. The parsing and the comparison are unit-tested in
//! `crates/sunrise-cli/src/import.rs`; the derived id in
//! `crates/sunrise-domain/tests/frozen_domains.rs`.

use serde_json::Value;
use sunrise_e2e::cli::Device;

/// Today's date in UTC, the zone every [`Device`] reads in.
fn today() -> String {
    jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .date()
        .to_string()
}

/// The ids a listing prints as JSON.
async fn listed(device: &Device, args: &[&str]) -> Vec<String> {
    device
        .json(args)
        .await
        .as_array()
        .map(|ts| {
            ts.iter()
                .filter_map(|t| t["id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// The `id`s of one outcome's rows in an import report.
fn ids(report: &Value, outcome: &str) -> Vec<String> {
    report[outcome]
        .as_array()
        .unwrap_or_else(|| panic!("no `{outcome}` list in {report}"))
        .iter()
        .map(|r| r["id"].as_str().expect("an id").to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_imported_twice_makes_each_task_once() {
    let dir = tempfile::tempdir().unwrap();
    let a = Device {
        relay: None,
        ..Device::new(&dir.path().join("a"), "")
    };
    let file = dir.path().join("tasks.jsonl");
    let rows = |pay_title: &str| {
        format!(
            "{{\"external_id\":\"t-1\",\"title\":\"{pay_title}\",\"stream\":\"Home\",\"contexts\":[\"calls\"],\"priority\":1,\"planned_at\":\"{}\"}}\n\
             {{\"external_id\":\"t-2\",\"title\":\"Renew passport\",\"estimate\":\"45m\",\"due_at\":\"2030-01-15\"}}\n\
             {{\"external_id\":\"t-3\",\"title\":\"Old chore\",\"done\":true}}\n",
            today()
        )
    };
    std::fs::write(&file, rows("Pay #rent @home !3")).unwrap();
    let path = file.to_str().unwrap();

    // "Home" and "calls" do not exist: the whole file is refused, and
    // nothing is written.
    let refused = a.run(&["--json", "import", "tasks", path]).await;
    assert!(
        !refused.status.success(),
        "an unknown stream refuses the file"
    );
    let report: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(report["applied"], false);
    assert_eq!(report["refused"][0]["line"], 1);
    assert!(listed(&a, &["inbox"]).await.is_empty(), "nothing written");
    assert!(a.json(&["streams"]).await.as_array().unwrap().is_empty());

    // A dry run says what it would do and writes nothing either.
    let dry = a
        .json(&["import", "tasks", path, "--create-missing", "--dry-run"])
        .await;
    assert_eq!(dry["applied"], false);
    assert_eq!(ids(&dry, "created").len(), 3);
    assert_eq!(dry["created_streams"][0], "Home");
    assert!(listed(&a, &["inbox"]).await.is_empty());

    let first = a.json(&["import", "tasks", path, "--create-missing"]).await;
    assert_eq!(first["applied"], true);
    let created = ids(&first, "created");
    assert_eq!(created.len(), 3);
    let pay = &created[0];

    // The title is verbatim: no token in it was parsed.
    let t = a.task(pay).await;
    assert_eq!(t["title"], "Pay #rent @home !3");
    assert_eq!(t["priority"], 1);
    assert_eq!(t["contexts"].as_array().unwrap().len(), 1);
    assert!(t["stream"].is_string(), "filed in the stream it created");
    assert_eq!(a.task(&created[2]).await["state"], "done");
    assert_eq!(a.task(&created[1]).await["estimate_s"], 2_700);

    // Planned for today, it is on Today.
    let on_today = listed(&a, &["today"]).await;
    assert_eq!(on_today, vec![pay.clone()]);

    // The same file again: every row unchanged, no task made twice.
    let second = a.json(&["import", "tasks", path]).await;
    assert!(ids(&second, "created").is_empty());
    assert_eq!(ids(&second, "unchanged"), created);
    assert!(second["created_streams"].as_array().unwrap().is_empty());
    assert_eq!(listed(&a, &["today"]).await, vec![pay.clone()]);
    assert_eq!(listed(&a, &["stream", "Home"]).await, vec![pay.clone()]);

    // A changed title is an update of the task the row made.
    std::fs::write(&file, rows("Pay rent")).unwrap();
    let third = a.json(&["import", "tasks", path]).await;
    assert_eq!(ids(&third, "updated"), vec![pay.clone()]);
    assert_eq!(third["updated"][0]["changed"][0], "title");
    assert_eq!(a.task(pay).await["title"], "Pay rent");
    assert_eq!(listed(&a, &["today"]).await, vec![pay.clone()]);

    // The same rows as CSV, under the same source, land on the same tasks.
    let csv = dir.path().join("tasks.csv");
    std::fs::write(&csv, "external_id,title,estimate\nt-2,Renew passport,45m\n").unwrap();
    let from_csv = a.json(&["import", "tasks", csv.to_str().unwrap()]).await;
    assert_eq!(ids(&from_csv, "unchanged"), vec![created[1].clone()]);

    // Under another source, the same external ids are other tasks.
    let other = a
        .json(&["import", "tasks", path, "--source", "elsewhere"])
        .await;
    assert_eq!(ids(&other, "created").len(), 3);
    assert!(ids(&other, "created")
        .iter()
        .all(|id| !created.contains(id)));

    // A task deleted since is refused, not brought back, and the file's
    // other rows are not written either.
    let old_chore = &created[2];
    a.ok(&["delete", old_chore]).await;
    std::fs::write(&file, rows("Pay rent again")).unwrap();
    let after_delete = a.run(&["--json", "import", "tasks", path]).await;
    assert!(
        !after_delete.status.success(),
        "a deleted task refuses the file"
    );
    let report: Value = serde_json::from_slice(&after_delete.stdout).unwrap();
    assert_eq!(report["applied"], false);
    assert_eq!(ids(&report, "refused"), vec![old_chore.clone()]);
    assert_eq!(report["refused"][0]["line"], 3);
    assert_eq!(a.task(pay).await["title"], "Pay rent", "nothing written");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn capture_prints_its_task_as_json() {
    let dir = tempfile::tempdir().unwrap();
    let a = Device {
        relay: None,
        ..Device::new(&dir.path().join("a"), "")
    };
    let made = a.json(&["capture", "Water the plants"]).await;
    let id = made["id"].as_str().expect("an id");
    assert!(id.starts_with("tsk_"), "{made}");
    assert_eq!(made["title"], "Water the plants");
    assert_eq!(a.task(id).await["title"], "Water the plants");
}
