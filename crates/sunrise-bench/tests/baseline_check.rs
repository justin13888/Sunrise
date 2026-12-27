//! `baseline --check` fails, by exit status, when a bench it expects did not
//! run, and names the directory it looked for (#366). Its verdict against the
//! hard limits is held here too (#1499): a metric over its limit fails naming
//! its key, one with no limit fails, a file it cannot read or parse fails, and
//! a move from the recorded value fails nothing, whatever its size.
//!
//! Driven through the built binary rather than its functions, because the
//! defect was in what the process reported and returned: the missing
//! `sync_session` samples produced no line and a zero exit.

#![allow(clippy::missing_panics_doc)]

use std::path::Path;
use std::process::Command;

/// A Criterion `sample.json` with two samples, so every percentile has a value.
/// Per-iteration times are 1000 ns and 3000 ns, so `submit`'s p50 is 1.0 µs
/// and its p99 3.0 µs.
const SAMPLE: &str = r#"{"iters":[1.0,1.0],"times":[1000.0,3000.0]}"#;

/// [`SAMPLE`] with every time doubled: `submit`'s p99 becomes 6.0 µs.
const SAMPLE_2X: &str = r#"{"iters":[1.0,1.0],"times":[2000.0,6000.0]}"#;

/// The p99 key `submit` writes, and its value under [`SAMPLE`].
const SUBMIT_P99: &str = "submit_create_task_p99_us";
const SUBMIT_P99_AT_SAMPLE: f64 = 3.0;

fn write_sample(root: &Path, dir: &str) {
    write_sample_with(root, dir, SAMPLE);
}

fn write_sample_with(root: &Path, dir: &str, sample: &str) {
    let mut path = root.to_path_buf();
    path.extend(dir.split('/'));
    let path = path.join("new");
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("sample.json"), sample).unwrap();
}

/// The key the binary records this platform under, derived the way its
/// `platform_key` does: the OS, with `macos` written `darwin`, then the arch.
fn platform_key() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    format!("{os}-{}", std::env::consts::ARCH)
}

fn run_check(criterion: &Path, baseline: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_baseline"))
        .arg("--check")
        .arg(criterion)
        .arg(baseline)
        .output()
        .expect("run baseline");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

/// Every key the binary's `BENCHES` table writes, restated. One added there and
/// not here has no limit in these tests' files, and fails them.
const KEYS: &[&str] = &[
    "submit_create_task_p50_us",
    SUBMIT_P99,
    "query_today_10k_tasks_p99_ms",
    "query_upcoming_30d_10k_tasks_p99_ms",
    "fts_query_10k_p99_ms",
    "sync_session_p99_ms",
    "vault_open_prime_hlc_scan_10k_ops_p99_ms",
    "vault_open_prime_hlc_indexed_10k_ops_p99_ms",
    "vault_open_prime_hlc_scan_100k_ops_p99_ms",
    "vault_open_prime_hlc_indexed_100k_ops_p99_ms",
    "compaction_fold_10k_tasks_p99_ms",
    "compaction_snapshot_10k_tasks_p99_ms",
    "rebuild_refold_10k_tasks_p99_ms",
    "plan_preview_ripple_p99_ms",
    "plan_preview_cross_day_p99_ms",
    "plan_preview_auto_place_p99_ms",
    "plan_preview_occurrence_p99_ms",
    "plan_preview_crowded_p99_ms",
    "cold_start_today_10k_tasks_p50_ms",
    "cold_start_today_10k_tasks_p99_ms",
    "rss_steady_10k_tasks_p99_mib",
];

/// The directories the binary's `BENCHES` table reads, restated. A row added
/// there and not here fails the complete-run test below, reported missing.
fn expected_dirs() -> Vec<&'static str> {
    vec![
        "submit",
        "query_today",
        "query_upcoming",
        "fts/query_10000",
        "sync_session",
        "prime_hlc/scan_10000",
        "prime_hlc/indexed_10000",
        "prime_hlc/scan_100000",
        "prime_hlc/indexed_100000",
        "compaction/fold_10000",
        "compaction/snapshot_10000",
        "rebuild/refold_10000",
        "plan_preview/ripple",
        "plan_preview/cross_day",
        "plan_preview/auto_place",
        "plan_preview/occurrence",
        "plan_preview/crowded",
        "cold_start/today_10000",
        "rss/steady_10000",
    ]
}

/// A `baseline.json` whose limits are far over every sample here but for
/// `submit`'s p99, which gets `submit_p99_limit` or, with `None`, no limit.
/// It records `recorded` (a JSON object body) for this platform. Another
/// platform's limits are there too, and every sample here is over them.
fn baseline_with(dir: &Path, submit_p99_limit: Option<f64>, recorded: &str) -> std::path::PathBuf {
    let limits: Vec<String> = KEYS
        .iter()
        .filter_map(|&key| {
            let limit = if key == SUBMIT_P99 {
                submit_p99_limit?
            } else {
                1e9
            };
            Some(format!(r#""{key}":{limit}"#))
        })
        .collect();
    let elsewhere: Vec<String> = KEYS.iter().map(|key| format!(r#""{key}":0"#)).collect();
    let path = dir.join("baseline.json");
    let platform = platform_key();
    std::fs::write(
        &path,
        format!(
            r#"{{"limits":{{"{platform}":{{{}}},"another-platform":{{{}}}}},"platforms":{{"{platform}":{{{recorded}}}}},"schema_version":1}}"#,
            limits.join(","),
            elsewhere.join(","),
        ),
    )
    .unwrap();
    path
}

fn baseline_file(dir: &Path) -> std::path::PathBuf {
    baseline_with(dir, Some(1e9), "")
}

#[test]
fn a_missing_bench_directory_fails_the_check_and_is_named() {
    let criterion = tempfile::tempdir().unwrap();
    for dir in expected_dirs().into_iter().filter(|d| *d != "sync_session") {
        write_sample(criterion.path(), dir);
    }
    let baseline = baseline_file(criterion.path());

    let (ok, stdout) = run_check(criterion.path(), &baseline);
    assert!(!ok, "--check passed with sync_session missing:\n{stdout}");
    assert!(
        stdout.contains("missing") && stdout.contains("sync_session/new/sample.json"),
        "the missing directory is not named:\n{stdout}"
    );
}

#[test]
fn an_unknown_bench_directory_fails_the_check_and_is_named() {
    let criterion = tempfile::tempdir().unwrap();
    for dir in expected_dirs() {
        write_sample(criterion.path(), dir);
    }
    write_sample(criterion.path(), "ws_handshake");
    let baseline = baseline_file(criterion.path());

    let (ok, stdout) = run_check(criterion.path(), &baseline);
    assert!(!ok, "--check passed with an unknown directory:\n{stdout}");
    assert!(
        stdout.contains("unknown bench directory") && stdout.contains("ws_handshake"),
        "the unknown directory is not named:\n{stdout}"
    );
}

#[test]
fn a_complete_run_with_no_recorded_baseline_passes() {
    let criterion = tempfile::tempdir().unwrap();
    for dir in expected_dirs() {
        write_sample(criterion.path(), dir);
    }
    let baseline = baseline_file(criterion.path());

    let (ok, stdout) = run_check(criterion.path(), &baseline);
    assert!(ok, "a complete run failed the check:\n{stdout}");
    assert!(!stdout.contains("missing"), "{stdout}");
    assert!(!stdout.contains("unknown bench directory"), "{stdout}");
}

/// A complete run with `submit` written from `submit_sample` and every other
/// directory from [`SAMPLE`], so the only thing the verdict can turn on is the
/// baseline.
fn complete_run(submit_sample: &str) -> tempfile::TempDir {
    let criterion = tempfile::tempdir().unwrap();
    for dir in expected_dirs() {
        let sample = if dir == "submit" {
            submit_sample
        } else {
            SAMPLE
        };
        write_sample_with(criterion.path(), dir, sample);
    }
    criterion
}

#[test]
fn a_metric_over_its_limit_fails_the_check_and_is_named() {
    let criterion = complete_run(SAMPLE_2X);
    let limit = SUBMIT_P99_AT_SAMPLE * 1.5;
    let baseline = baseline_with(criterion.path(), Some(limit), "");

    let (ok, stdout) = run_check(criterion.path(), &baseline);
    assert!(!ok, "--check passed a metric over its limit:\n{stdout}");
    assert!(
        stdout.contains(&format!(
            "::error::{SUBMIT_P99} is 6.00, over its limit 4.50"
        )),
        "the metric is not named:\n{stdout}"
    );
    assert_eq!(stdout.matches("::error::").count(), 1, "{stdout}");
}

#[test]
fn a_metric_at_its_limit_passes_the_check() {
    let criterion = complete_run(SAMPLE);
    let baseline = baseline_with(criterion.path(), Some(SUBMIT_P99_AT_SAMPLE), "");

    let (ok, stdout) = run_check(criterion.path(), &baseline);
    assert!(ok, "--check failed a metric at its limit:\n{stdout}");
    assert!(
        stdout.contains(&format!("{} metric(s) within their limits", KEYS.len())),
        "a metric was not judged:\n{stdout}"
    );
}

#[test]
fn a_metric_with_no_limit_fails_the_check_and_is_named() {
    let criterion = complete_run(SAMPLE);
    let baseline = baseline_with(criterion.path(), None, "");

    let (ok, stdout) = run_check(criterion.path(), &baseline);
    assert!(!ok, "--check passed a metric with no limit:\n{stdout}");
    assert!(
        stdout.contains(&format!(
            "::error::{SUBMIT_P99} has no limit on {}",
            platform_key()
        )),
        "the metric is not named:\n{stdout}"
    );
}

#[test]
fn a_move_from_the_recorded_value_is_printed_and_not_judged() {
    let criterion = complete_run(SAMPLE_2X);
    let recorded =
        format!(r#""{SUBMIT_P99}":{SUBMIT_P99_AT_SAMPLE},"rss_steady_10k_tasks_p99_mib":null"#);
    let baseline = baseline_with(criterion.path(), Some(1e9), &recorded);

    let (ok, stdout) = run_check(criterion.path(), &baseline);
    assert!(ok, "--check judged a move:\n{stdout}");
    assert!(stdout.contains("(recorded 3.00, +100.0%)"), "{stdout}");
    assert!(
        stdout.contains(&format!("nothing recorded for {}", platform_key())),
        "{stdout}"
    );
}

#[test]
fn an_invalid_json_baseline_fails_the_check() {
    let criterion = complete_run(SAMPLE);
    let baseline = criterion.path().join("baseline.json");
    std::fs::write(&baseline, r#"{"platforms":"#).unwrap();

    let (ok, stdout) = run_check(criterion.path(), &baseline);
    assert!(!ok, "--check passed an invalid baseline:\n{stdout}");
    assert!(stdout.contains("is not valid JSON"), "{stdout}");
}

#[test]
fn an_unreadable_baseline_fails_the_check() {
    let criterion = complete_run(SAMPLE);
    let baseline = criterion.path().join("no-such-baseline.json");

    let (ok, stdout) = run_check(criterion.path(), &baseline);
    assert!(!ok, "--check passed with no baseline to read:\n{stdout}");
    assert!(stdout.contains("cannot read"), "{stdout}");
}
