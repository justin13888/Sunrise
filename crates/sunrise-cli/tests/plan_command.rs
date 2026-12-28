//! `sunrise plan` and `defer <id>... spread` end to end (issue #1482): the
//! real binary against a real vault, as `commands.rs` runs it.

use std::path::Path;
use std::process::{Command, Output};

fn run_in(vault: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sunrise"))
        .args(args)
        .env("SUNRISE_VAULT", vault)
        .env("SUNRISE_KEYSTORE", vault.join("keystore"))
        .env("XDG_CONFIG_HOME", vault.join("config"))
        .env("SUNRISE_LOG_FILE", vault.join("log.ndjson"))
        .env_remove("SUNRISE_SYNC_URL")
        .env_remove("SUNRISE_VAULT_ROOT")
        .env_remove("SUNRISE_TZ")
        .output()
        .expect("run sunrise")
}

/// Run and require success, returning stdout.
fn ok(vault: &Path, args: &[&str]) -> String {
    let out = run_in(vault, args);
    assert!(
        out.status.success(),
        "`sunrise {}` failed: {}\n{}",
        args.join(" "),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The first word printed: the id a create prints.
fn first_id(stdout: &str) -> String {
    stdout.split_whitespace().next().expect("an id").to_owned()
}

fn field<'a>(show: &'a str, name: &str) -> &'a str {
    show.lines()
        .find_map(|l| l.strip_prefix(name))
        .map_or("", str::trim)
}

/// The fixed-offset zone in which it is now between 12:00 and 12:59, so that
/// the day has free time left whatever hour the tests run at.
fn zone_where_it_is_midday() -> String {
    let hour = jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .hour();
    // The tzdb's `Etc` names have the POSIX sign: `Etc/GMT-3` is three hours east.
    format!("Etc/GMT{:+}", hour - 12)
}

/// `sunrise plan` shows the day's plan, writes it only on a yes, and a later
/// process takes the whole of it back.
#[test]
fn plan_previews_applies_on_a_yes_and_is_undone_by_a_later_process() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path();
    let zone = zone_where_it_is_midday();
    let run = |args: &[&str]| ok(v, &[&["--tz", zone.as_str()], args].concat());
    let plan = |id: &str| field(&run(&["show", id]), "scheduled").to_owned();
    let today = first_id(&run(&["capture", "Write report ^today"]));
    let loose = first_id(&run(&["capture", "Someday"]));
    let was = plan(&today);

    // No answer is a no, and an undated task is only counted.
    let out = run(&["plan"]);
    assert!(out.contains("Write report  (Planned)"), "{out}");
    assert!(!out.contains("Someday"), "{out}");
    assert!(out.contains("--undated"), "{out}");
    assert!(out.contains("nothing was changed"), "{out}");
    assert_eq!(plan(&today), was);
    assert!(run(&["plan", "--undated"]).contains("Someday"));

    // Named, it is planned too, at the time given.
    let out = run(&["plan", "--at", &loose, "23:00", "--yes"]);
    assert!(out.contains("applied"), "{out}");
    assert_ne!(plan(&today), was);
    assert!(plan(&loose).contains("23:00"), "{}", plan(&loose));

    let undid = run(&["undo"]);
    assert!(undid.contains("plan the day (2 tasks)"), "{undid}");
    assert_eq!(plan(&today), was);
    assert_eq!(plan(&loose), "-");
    run(&["redo"]);
    assert_ne!(plan(&today), was);
    run(&["undo"]);

    let out = run(&["plan", "--skip", &today]);
    assert!(out.contains("nothing to plan"), "{out}");
    let json: serde_json::Value = serde_json::from_str(&run(&["plan", "--json", "--yes"])).unwrap();
    assert_eq!(json["placed"][0]["id"], today.as_str());
    assert_eq!(json["placed"][0]["why"], "planned");
    assert_eq!(json["undated"][0]["id"], loose.as_str());
    assert_eq!(json["undated"][0]["attachments"], 0);
    assert_eq!(json["applied"], true);
    assert!(!run_in(v, &["plan", "--at", &today, "tomorrow"])
        .status
        .success());
}

/// `defer ... spread` shows where each task would go and which do not fit, and
/// writes it, counting the deferral, only on a yes. A later process takes the
/// plans back; the deferral stays counted.
#[test]
fn defer_spread_asks_places_each_task_and_is_undone_by_a_later_process() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path();
    let zone = zone_where_it_is_midday();
    let run = |args: &[&str]| ok(v, &[&["--tz", zone.as_str()], args].concat());
    let shown = |id: &str| {
        let show = run(&["show", id]);
        let [plan, count] = ["scheduled", "deferred"].map(|name| field(&show, name).to_owned());
        (plan, count)
    };
    let one = first_id(&run(&["capture", "One ^today"]));
    let two = first_id(&run(&["capture", "Two ^today"]));
    let gate = first_id(&run(&["capture", "Gate"]));
    let waits = first_id(&run(&["capture", "Waits ^today"]));
    run(&["edit", &waits, &format!("blocked:{gate}")]);
    let was = [shown(&one), shown(&two)];

    // No answer is a no.
    let out = run(&["defer", &one, &two, &waits, "spread"]);
    let (placed, left) = out.split_once("Did not fit").expect("a list");
    assert!(placed.contains("One") && placed.contains("Two"), "{out}");
    assert!(left.contains("waits on \u{201c}Gate\u{201d}"), "{out}");
    assert!(left.contains("nothing was changed"), "{out}");
    assert_eq!([shown(&one), shown(&two)], was);
    let json = run(&["defer", &one, "spread", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["applied"], false);
    assert_eq!(json["placed"][0]["id"], one.as_str());
    assert_eq!(shown(&one), was[0]);

    run(&["defer", &one, &two, &waits, "spread", "--yes"]);
    let now = [shown(&one), shown(&two)];
    assert_eq!([&*now[0].1, &*now[1].1], ["1", "1"]);
    assert_ne!(now[0].0, now[1].0);
    assert_eq!(shown(&waits).1, "0");

    run(&["undo"]);
    let back = [shown(&one), shown(&two)];
    assert_eq!([&back[0].0, &back[1].0], [&was[0].0, &was[1].0]);
    assert_eq!([&*back[0].1, &*back[1].1], ["1", "1"]);
}

/// The next free slot is written at once, so what it was is said.
#[test]
fn a_deferral_to_the_next_free_slot_says_which_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path();
    let zone = zone_where_it_is_midday();
    let run = |args: &[&str]| ok(v, &[&["--tz", zone.as_str()], args].concat());
    let one = first_id(&run(&["capture", "One ^today"]));
    let out = run(&["triage", "defer", &one, "next"]);
    let show = run(&["show", &one]);
    let plan = field(&show, "scheduled");
    let time = plan.split_whitespace().find(|w| w.contains(':')).unwrap();
    assert!(out.contains(time), "{out} is not {plan}");
}
