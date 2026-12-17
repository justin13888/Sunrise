//! The panic hook `sunrise_log::init` installs writes `core.panic` to the
//! installed file before the panic goes on.
//!
//! Its own test binary, because it installs the process-global subscriber and
//! hook, which a binary can do once. A test build unwinds, so the panicking
//! thread's `join` returns the panic here; a release build aborts after the
//! same hook has run.

use std::path::PathBuf;

use sunrise_log::{LogConfig, LogFormat, LogTarget};

#[test]
fn a_panic_on_another_thread_writes_core_panic_to_the_file() {
    let dir = std::env::temp_dir().join(format!("sunrise-log-panic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path: PathBuf = dir.join("app.ndjson");
    sunrise_log::init(
        LogConfig {
            target: LogTarget::File {
                path: path.clone(),
                keep: sunrise_log::writer::DEFAULT_KEEP,
            },
            filter: "info".to_owned(),
            format: LogFormat::Ndjson,
        },
        "0123456789abcdef-dirty",
    )
    .expect("logger installs");

    let line = line!() + 1;
    let joined = std::thread::spawn(|| panic!("boom at step {}", 7)).join();
    assert!(joined.is_err(), "the thread panicked");

    let text = std::fs::read_to_string(&path).expect("log written");
    let records: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).expect("ndjson"))
        .collect();
    let panic = records
        .iter()
        .find(|r| r["ev"] == "core.panic")
        .unwrap_or_else(|| panic!("no core.panic record in {text}"));
    assert_eq!(panic["level"], "ERROR");
    assert_eq!(panic["build"], "0123456789abcdef-dirty");
    assert_eq!(panic["cause"], "boom at step 7");
    let loc = panic["loc"].as_str().expect("loc");
    assert!(
        loc.contains("panic_hook.rs") && loc.contains(&format!(":{line}:")),
        "{loc}"
    );

    // A second init is refused and leaves the first hook in force.
    assert!(sunrise_log::init(LogConfig::from_env(LogTarget::Stderr), "other").is_err());
    let _ = std::thread::spawn(|| panic!("again")).join();
    let text = std::fs::read_to_string(&path).expect("log written");
    assert!(text.contains(r#""cause":"again""#), "{text}");
    assert!(!text.contains(r#""build":"other""#), "{text}");
}
