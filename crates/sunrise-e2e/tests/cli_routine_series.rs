//! Routines between two CLI vaults on one account, through a real relay and
//! the real `sunrise` binary (issue #1465,
//! `docs/02-domain/routines-and-recurrence.md`).
//!
//! A routine that repeats after completion has one next occurrence, whoever
//! completes the open one: two devices that complete it apart make the same
//! task, not two. A skip and an un-skip on one device reach the other, and an
//! edit of the routine leaves an occurrence the user retitled as it is.

use serde_json::Value;
use sunrise_e2e::cli::{bootstrap_and_recover, first_id, settle, Device};
use sunrise_e2e::spawn_relay_unlimited;

/// `(id, title)` of every open task in stream `name`, by id.
async fn open(device: &Device, name: &str) -> Vec<(String, String)> {
    let listed = device.json(&["stream", name]).await;
    let mut out: Vec<(String, String)> = listed
        .as_array()
        .expect("a list of tasks")
        .iter()
        .filter(|t| t["state"] == "todo")
        .map(|t| {
            let s = |k: &str| t[k].as_str().unwrap_or_default().to_owned();
            (s("id"), s("title"))
        })
        .collect();
    out.sort();
    out
}

/// The one routine titled `title`.
async fn routine(device: &Device, title: &str) -> Value {
    let listed = device.json(&["routines"]).await;
    let mut found: Vec<Value> = listed
        .as_array()
        .expect("a list of routines")
        .iter()
        .filter(|r| r["title"] == title)
        .cloned()
        .collect();
    assert_eq!(found.len(), 1, "{listed}");
    found.remove(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_occurrence_completed_on_two_devices_is_followed_by_one() {
    // This scenario runs more than ten sync sessions per device inside five
    // minutes, past the relay's default budget (#799), so its limits are off.
    let (addr, relay) = spawn_relay_unlimited().await;
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = bootstrap_and_recover(dir.path(), &format!("http://{addr}")).await;
    a.ok(&["streams", "create", "Home"]).await;
    settle(&a, &b).await;

    a.ok(&[
        "routines",
        "create",
        "Change the filter",
        "--rule",
        "3 days after completion",
        "--due",
        "1@18:00",
        "--stream",
        "Home",
        "--zone",
        "UTC",
    ])
    .await;
    settle(&a, &b).await;
    let before = open(&b, "Home").await;
    assert_eq!(before.len(), 1, "only the open occurrence: {before:?}");
    let first = before[0].0.clone();
    assert!(!a.task(&first).await["due_at"].is_null());

    // Each completes it before hearing of the other.
    a.ok(&["done", &first]).await;
    b.ok(&["done", &first]).await;
    settle(&a, &b).await;
    let after = open(&a, "Home").await;
    assert_eq!(after.len(), 1, "one next occurrence: {after:?}");
    assert_ne!(after[0].0, first);
    assert_eq!(after, open(&b, "Home").await);
    let next = |r: Value| (r["next_key"].clone(), r["streak"].clone());
    assert_eq!(
        next(routine(&a, "Change the filter").await),
        next(routine(&b, "Change the filter").await)
    );
    relay.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_skip_an_unskip_and_an_edit_reach_the_other_device() {
    let (addr, relay) = spawn_relay_unlimited().await;
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = bootstrap_and_recover(dir.path(), &format!("http://{addr}")).await;
    a.ok(&["streams", "create", "Garden"]).await;
    let tomorrow = jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .date()
        .tomorrow()
        .unwrap();
    let id = first_id(
        &a.ok(&[
            "routines",
            "create",
            "Water plants",
            "--rule",
            "FREQ=DAILY",
            "--stream",
            "Garden",
            "--zone",
            "UTC",
            "--starts",
            &format!("{tomorrow} 09:00"),
        ])
        .await,
    );
    settle(&a, &b).await;
    let before = open(&b, "Garden").await;
    assert!(before.len() >= 10, "{before:?}");
    let key = routine(&b, "Water plants").await["next_key"]
        .as_str()
        .expect("a next occurrence")
        .to_owned();

    a.ok(&["routines", "skip", &id]).await;
    settle(&a, &b).await;
    for device in [&a, &b] {
        let r = routine(device, "Water plants").await;
        assert_ne!(r["next_key"], key.as_str());
        assert_eq!(r["skipped"][0]["key"], key.as_str());
        assert_eq!(open(device, "Garden").await.len(), before.len() - 1);
    }

    b.ok(&["routines", "unskip", &id]).await;
    settle(&a, &b).await;
    for device in [&a, &b] {
        let r = routine(device, "Water plants").await;
        assert_eq!(r["next_key"], key.as_str());
        assert_eq!(open(device, "Garden").await, before);
    }

    // B retitles the fourth occurrence; A then renames the routine.
    let pivot = tomorrow.checked_add(jiff::Span::new().days(3)).unwrap();
    let edited = first_id(
        &b.ok(&[
            "routines",
            "edit",
            &id,
            "--title",
            "Water the ferns",
            "--scope",
            "this",
            "--at",
            &format!("{pivot}T09:00"),
        ])
        .await,
    );
    settle(&a, &b).await;
    a.ok(&["routines", "edit", &id, "--title", "Water the garden"])
        .await;
    settle(&a, &b).await;
    for device in [&a, &b] {
        let after = open(device, "Garden").await;
        assert_eq!(
            after.iter().map(|t| &t.0).collect::<Vec<_>>(),
            before.iter().map(|t| &t.0).collect::<Vec<_>>(),
            "the same occurrences, none generated twice"
        );
        for (task, title) in &after {
            let want = if *task == edited {
                "Water the ferns"
            } else {
                "Water the garden"
            };
            assert_eq!(title, want, "{task}");
        }
    }
    relay.abort();
}
