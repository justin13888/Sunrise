//! `sunrise routines`: making, editing, skipping and listing routines.
//!
//! Like `tests/commands.rs`, every test runs the **real binary** against a real
//! vault, one process per command.

use std::path::Path;
use std::process::{Command, Output};

fn run_in(vault: &Path, args: &[&str]) -> Output {
    sunrise(vault, args).output().expect("run sunrise")
}

fn sunrise(vault: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sunrise"));
    cmd.args(args)
        .env("SUNRISE_VAULT", vault)
        .env("SUNRISE_KEYSTORE", vault.join("keystore"))
        // Saved views live in the per-device config directory.
        .env("XDG_CONFIG_HOME", vault.join("config"))
        .env("SUNRISE_LOG_FILE", vault.join("log.ndjson"))
        .env_remove("SUNRISE_SYNC_URL")
        .env_remove("SUNRISE_VAULT_ROOT")
        .env_remove("SUNRISE_TZ");
    cmd
}

/// Run and require success, returning stdout.
fn ok(vault: &Path, args: &[&str]) -> String {
    succeeded(args, &run_in(vault, args))
}

fn succeeded(args: &[&str], out: &Output) -> String {
    assert!(
        out.status.success(),
        "`sunrise {}` failed: {}\n{}",
        args.join(" "),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The first whitespace-separated word of the first line: the id a create
/// prints.
fn first_id(stdout: &str) -> String {
    stdout.split_whitespace().next().expect("an id").to_owned()
}

#[test]
fn routines_are_created_edited_skipped_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path();
    let id = first_id(&ok(
        v,
        &[
            "routines",
            "create",
            "Stretch",
            "--rule",
            "FREQ=DAILY",
            "--zone",
            "Europe/Berlin",
        ],
    ));
    assert!(id.starts_with("rtn_"), "{id}");
    ok(
        v,
        &["routines", "edit", "Stretch", "--title", "Stretch well"],
    );
    assert!(ok(v, &["routines"]).contains("Stretch well"));
    let skipped = ok(v, &["routines", "skip", "Stretch well"]);
    assert!(skipped.contains("skipped"), "{skipped}");
    ok(v, &["routines", "archive", &id]);
    ok(v, &["routines", "delete", &id]);
    assert!(!ok(v, &["routines"]).contains(&id));
    assert!(!run_in(v, &["routines", "create", "No rule"])
        .status
        .success());
}

/// A skip names the occurrence it took, undo gives it back, and so does
/// `unskip`; a key that is none of the routine's is refused.
#[test]
fn a_skipped_occurrence_is_given_back() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path();
    let next = || {
        let shown = ok(v, &["routines", "--json"]);
        let rows: serde_json::Value = serde_json::from_str(&shown).unwrap();
        rows[0]["next_key"].as_str().unwrap().to_owned()
    };
    ok(
        v,
        &["routines", "create", "Stretch", "--rule", "FREQ=DAILY"],
    );
    let key = next();
    let skipped = ok(v, &["routines", "skip", "Stretch"]);
    assert!(skipped.contains(&format!("skipped {key}")), "{skipped}");
    assert_ne!(next(), key);
    assert!(ok(v, &["routines"]).contains(&format!("skipped {key}")));
    let back = ok(v, &["routines", "unskip", "Stretch"]);
    assert!(back.contains(&key), "{back}");
    assert_eq!(next(), key);
    ok(v, &["undo"]);
    assert_ne!(next(), key, "undoing an un-skip skips again");

    for args in [
        &["routines", "unskip", "Stretch", "--at", "2001-01-01T09:00"][..],
        &["routines", "skip", "Stretch", "--at", "2001-01-01T09:00"],
        &[
            "routines", "edit", "Stretch", "--title", "x", "--scope", "future",
        ],
    ] {
        assert!(!run_in(v, args).status.success(), "{args:?}");
    }
}

/// A routine that repeats after completion is created from its phrase, with
/// deadlines, and completing its open occurrence brings the next.
#[test]
fn a_routine_can_repeat_after_completion_with_a_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path();
    let rows =
        || -> serde_json::Value { serde_json::from_str(&ok(v, &["routines", "--json"])).unwrap() };
    ok(
        v,
        &[
            "routines",
            "create",
            "Change the filter",
            "--rule",
            "3 days after completion",
            "--target",
            "1@18:00",
            "--due",
            "2",
        ],
    );
    let first = rows()[0].clone();
    assert_eq!(first["rule"], "3 days after completion");
    assert_eq!(
        (&first["target"], &first["due"]),
        (&"1@18:00".into(), &"2".into())
    );
    let today: serde_json::Value = serde_json::from_str(&ok(v, &["today", "--json"])).unwrap();
    let open = today
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["title"] == "Change the filter")
        .unwrap_or_else(|| panic!("{today}"))
        .clone();
    assert!(!open["due_at"].is_null(), "{open}");
    ok(v, &["done", open["id"].as_str().unwrap()]);
    let next = rows()[0].clone();
    assert_ne!(next["next_key"], first["next_key"]);
    assert!(next["next_ms"].as_i64() > first["next_ms"].as_i64());

    ok(v, &["routines", "edit", "Change the filter", "--due", "-"]);
    assert!(rows()[0]["due"].is_null());
    assert!(!run_in(
        v,
        &["routines", "edit", "Change the filter", "--due", "soon"]
    )
    .status
    .success());
}

/// `routines edit` moves a routine's start and sets and clears its end. A day
/// alone keeps the time of day, and an end before the start is refused.
#[test]
fn a_routines_start_and_end_are_edited() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path();
    let row = || -> serde_json::Value {
        serde_json::from_str::<serde_json::Value>(&ok(v, &["routines", "--json"])).unwrap()[0]
            .clone()
    };
    let edit = |flags: &[&str]| run_in(v, &[&["routines", "edit", "Swim"], flags].concat());
    #[rustfmt::skip]
    ok(v, &[
        "routines", "create", "Swim", "--rule", "FREQ=DAILY", "--starts", "2031-03-04 07:30",
    ]);
    assert_eq!(row()["starts_at"]["value"], "2031-03-04T07:30:00");
    assert!(row()["ends_at"].is_null());

    assert!(edit(&["--ends", "2031-04-01"]).status.success());
    assert_eq!(row()["ends_at"]["value"], "2031-04-01");
    assert!(edit(&["--starts", "2031-03-20"]).status.success());
    assert_eq!(row()["starts_at"]["value"], "2031-03-20T07:30:00");
    assert_eq!(row()["starts_at"]["kind"], "floating");
    assert!(edit(&["--starts", "2031-03-21 08:15"]).status.success());
    assert_eq!(row()["starts_at"]["value"], "2031-03-21T08:15:00");

    // Refused, and nothing changed.
    for flags in [
        &["--ends", "2031-03-01"][..],
        &["--starts", "2031-05-01"],
        &["--ends", "someday"],
        &["--starts", "-"],
    ] {
        assert!(!edit(flags).status.success(), "{flags:?}");
    }
    assert_eq!(row()["ends_at"]["value"], "2031-04-01");
    // Both at once; the zone of a floating routine leaves it floating.
    let zoned = [
        "--starts",
        "2031-05-01",
        "--ends",
        "2031-06-01",
        "--zone",
        "Asia/Tokyo",
    ];
    assert!(edit(&zoned).status.success());
    assert_eq!(row()["starts_at"]["value"], "2031-05-01T08:15:00");
    assert!(edit(&["--ends", "-"]).status.success());
    assert!(row()["ends_at"].is_null());
    ok(v, &["undo"]);
    assert_eq!(row()["ends_at"]["value"], "2031-06-01");
}

/// A time `routines edit` names is the routine's own wall clock, whatever zone
/// the reader is in, for its start as for its end.
#[test]
fn an_edited_start_is_in_the_routines_own_zone() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path();
    let starts_at = || -> serde_json::Value {
        let rows: serde_json::Value =
            serde_json::from_str(&ok(v, &["routines", "--json"])).unwrap();
        rows[0]["starts_at"].clone()
    };
    #[rustfmt::skip]
    ok(v, &[
        "routines", "create", "Call", "--rule", "FREQ=DAILY", "--zone", "Asia/Tokyo",
        "--starts", "2031-03-04 07:30",
    ]);
    assert_eq!(starts_at()["zone"], "Asia/Tokyo");
    let both = ["--starts", "2031-05-02 09:00", "--ends", "2031-05-02 10:00"];
    ok(v, &[&["routines", "edit", "Call"], &both[..]].concat());
    assert_eq!(starts_at()["value"], "2031-05-02T09:00:00[Asia/Tokyo]");
    assert_eq!(starts_at()["zone"], "Asia/Tokyo");

    #[rustfmt::skip]
    ok(v, &[
        "routines", "edit", "Call", "--floating", "--starts", "2031-05-02 08:00",
    ]);
    assert_eq!(starts_at()["value"], "2031-05-02T08:00:00");
    assert_eq!(starts_at()["kind"], "floating");
}

/// A routine with no time of day, made and edited: a day alone keeps it so, a
/// time gives it one, and `--all-day` takes that away again. Its end is a day.
#[test]
fn a_routine_can_be_all_day() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path();
    let row = || -> serde_json::Value {
        serde_json::from_str::<serde_json::Value>(&ok(v, &["routines", "--json"])).unwrap()[0]
            .clone()
    };
    let edit = |flags: &[&str]| run_in(v, &[&["routines", "edit", "Vitamins"], flags].concat());
    #[rustfmt::skip]
    ok(v, &[
        "routines", "create", "Vitamins", "--rule", "FREQ=DAILY", "--all-day",
        "--starts", "2031-03-04", "--ends", "2031-04-01",
    ]);
    assert_eq!(row()["starts_at"]["kind"], "all_day");
    assert_eq!(row()["starts_at"]["value"], "2031-03-04");
    assert_eq!(row()["ends_at"]["kind"], "all_day");
    assert_eq!(row()["ends_at"]["value"], "2031-04-01");

    assert!(edit(&["--starts", "2031-03-10"]).status.success());
    assert_eq!(row()["starts_at"]["value"], "2031-03-10");
    assert!(edit(&["--title", "Vitamins D"]).status.success());
    assert_eq!(row()["starts_at"]["kind"], "all_day");
    assert!(edit(&["--starts", "2031-03-10 07:30"]).status.success());
    assert_eq!(row()["starts_at"]["value"], "2031-03-10T07:30:00");
    assert!(edit(&["--all-day"]).status.success());
    assert_eq!(row()["starts_at"]["value"], "2031-03-10");
    ok(v, &["undo"]);
    assert_eq!(row()["starts_at"]["value"], "2031-03-10T07:30:00");

    for flags in [
        &["--all-day", "--starts", "2031-03-10 08:00"][..],
        &["--all-day", "--zone", "Asia/Tokyo"],
    ] {
        assert!(!edit(flags).status.success(), "{flags:?}");
    }

    // An end at a time becomes that whole day, so the last day stays.
    let whole = serde_json::json!(["all_day", "2031-04-02"]);
    let end = || serde_json::json!([row()["ends_at"]["kind"], row()["ends_at"]["value"]]);
    assert!(edit(&["--ends", "2031-04-02 17:00"]).status.success());
    assert_eq!(end()[0], "floating");
    assert!(edit(&["--all-day"]).status.success());
    assert_eq!(end(), whole);
    ok(v, &["undo"]);
    assert_eq!(end()[0], "floating");
    let both = ["--all-day", "--ends", "2031-04-02 09:00"];
    assert!(edit(&both).status.success());
    assert_eq!(end(), whole);

    // The list says the day of the next one, and no time.
    ok(v, &["routines", "edit", "Vitamins", "--ends", "-"]);
    #[rustfmt::skip]
    ok(v, &[
        "routines", "create", "Water", "--rule", "FREQ=DAILY", "--all-day",
        "--ends", "2131-04-02 09:00",
    ]);
    let rows: serde_json::Value = serde_json::from_str(&ok(v, &["routines", "--json"])).unwrap();
    let water = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["title"] == "Water")
        .unwrap();
    assert_eq!(water["ends_at"]["value"], "2131-04-02");
    let (day, _) = water["next_key"].as_str().unwrap().split_once('T').unwrap();
    let list = ok(v, &["routines"]);
    let line = list.lines().find(|l| l.contains("Water")).unwrap();
    assert!(line.contains(&format!("next {day} ")), "{line}");
}

/// `routines lapsed` lists each day that passed and none still ahead. The
/// binary reads the real clock, here in UTC, so the missed ones are made by a
/// routine that queues them and is then told to skip.
#[test]
fn lapsed_lists_nothing_still_ahead() {
    let dir = tempfile::tempdir().unwrap();
    let utc = |args: &[&str]| {
        let out = sunrise(dir.path(), args).env("SUNRISE_TZ", "UTC").output();
        succeeded(args, &out.expect("run sunrise"))
    };
    let lapsed = || -> Vec<serde_json::Value> {
        serde_json::from_str(&utc(&["routines", "lapsed", "--json"])).unwrap()
    };
    let today = || {
        jiff::Timestamp::now()
            .to_zoned(jiff::tz::TimeZone::UTC)
            .date()
    };
    let first = today().checked_sub(jiff::Span::new().days(3)).unwrap();
    #[rustfmt::skip]
    utc(&[
        "routines", "create", "Stretch", "--rule", "FREQ=DAILY", "--all-day",
        "--starts", &first.to_string(), "--catchup", "queue",
    ]);
    assert_eq!(lapsed(), Vec::<serde_json::Value>::new());
    assert_eq!(utc(&["routines", "lapsed"]), "");

    let before = today();
    utc(&["routines", "edit", "Stretch", "--catchup", "skip"]);
    let days: Vec<String> = lapsed()
        .iter()
        .map(|t| t["scheduled_at"]["value"].as_str().unwrap().to_owned())
        .collect();
    let to = |end: jiff::civil::Date| -> Vec<String> {
        first
            .series(jiff::Span::new().days(1))
            .take_while(|d| *d < end)
            .map(|d| d.to_string())
            .collect()
    };
    // Midnight may come between the reads.
    assert!(days == to(before) || days == to(today()), "{days:?}");
    assert!(utc(&["routines", "lapsed"]).contains("Stretch"));
}

/// A typed rule this build cannot expand would be saved as a routine that
/// never fires, so create and edit refuse it, naming the `BYSETPOS` spelling
/// of an ordinal `BYDAY`, and nothing is written.
#[test]
fn routines_refuse_a_typed_rule_they_cannot_expand() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path();
    let refused = |args: &[&str]| {
        let out = run_in(v, args);
        assert!(
            !out.status.success(),
            "`sunrise {}` succeeded",
            args.join(" ")
        );
        String::from_utf8_lossy(&out.stderr).into_owned()
    };

    let err = refused(&[
        "routines",
        "create",
        "Standup",
        "--rule",
        "FREQ=MONTHLY;BYDAY=1MO",
    ]);
    assert!(err.contains("BYDAY=MO;BYSETPOS=1"), "{err}");
    let err = refused(&[
        "routines",
        "create",
        "Standup",
        "--rule",
        "RRULE:FREQ=WEEKLY;BYDAY=XX",
    ]);
    assert!(err.contains("BYDAY: XX"), "{err}");
    assert!(!ok(v, &["routines"]).contains("Standup"));

    ok(
        v,
        &[
            "routines",
            "create",
            "Review",
            "--rule",
            "FREQ=WEEKLY;BYDAY=MO",
        ],
    );
    let err = refused(&[
        "routines",
        "edit",
        "Review",
        "--rule",
        "FREQ=MONTHLY;BYDAY=1MO",
    ]);
    assert!(err.contains("BYSETPOS"), "{err}");
    // The edit is refused whole: the stored rule is the one created.
    let shown = ok(v, &["routines", "--json"]);
    assert!(shown.contains(r#""rule":"every week on Mo""#), "{shown}");
}
