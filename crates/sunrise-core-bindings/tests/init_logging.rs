//! `init_logging` opens the apps' log file once and writes `app.start`.
//!
//! Its own test binary: it installs the process-global subscriber, which a
//! process can do once.

use sunrise_core_bindings::build_info::{core_build_info, BUILD_DESCRIBE};
use sunrise_core_bindings::logging::{init_logging, LOG_FILE_NAME};

fn start_lines(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|l| l.contains(r#""ev":"app.start""#))
        .collect()
}

#[test]
fn init_logging_writes_app_start_once_and_a_second_call_is_a_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("Logs").join("Sunrise Dev");
    let logs_str = logs.to_str().unwrap().to_owned();

    init_logging(
        logs_str.clone(),
        "1.4".into(),
        "812".into(),
        "abc123".into(),
    )
    .expect("first call opens the log");
    init_logging(logs_str, "9.9".into(), "1".into(), "other".into())
        .expect("a second call succeeds");
    let elsewhere = dir.path().join("elsewhere");
    init_logging(
        elsewhere.to_str().unwrap().into(),
        "1.4".into(),
        "812".into(),
        "abc123".into(),
    )
    .expect("and changes nothing, wherever it points");
    assert!(!elsewhere.exists());

    let text = std::fs::read_to_string(logs.join(LOG_FILE_NAME)).expect("log file");
    let starts = start_lines(&text);
    assert_eq!(starts.len(), 1, "{text}");
    let line = starts[0];
    let info = core_build_info();
    for field in [
        r#""app_v":"1.4""#.to_owned(),
        r#""app_build":"812""#.to_owned(),
        r#""app_commit":"abc123""#.to_owned(),
        format!(r#""build":"{BUILD_DESCRIBE}""#),
        format!(r#""storage_v":{}"#, info.storage_v),
        format!(r#""wire_v":{}"#, info.wire_proto_v),
        format!(r#""doc_v":{}"#, info.doc_schema_v),
        format!(r#""crypto_v":{}"#, info.crypto_suite_v),
    ] {
        assert!(line.contains(&field), "{field} missing from {line}");
    }
}
