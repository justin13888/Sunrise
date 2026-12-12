//! What the binary says about its storage at startup: the backends on the
//! `srv.start` line, the warning for an in-memory store, exit 69 apart from
//! the config's 78 when the storage does not open, and the data dir's lock
//! file refusing a second relay and an `admin rekey` beside a running one.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use sunrise_server::store::DataDirLock;

const EX_UNAVAILABLE: i32 = 69;
const EX_CONFIG: i32 = 78;

/// A config at `dir/sunrise.toml` binding an ephemeral loopback port, with
/// `storage` as its `[storage]` table's body.
fn config(dir: &Path, storage: &str) -> PathBuf {
    let path = dir.join("sunrise.toml");
    std::fs::write(
        &path,
        format!("[server]\nlisten = \"127.0.0.1:0\"\n[storage]\n{storage}"),
    )
    .unwrap();
    path
}

fn server(config: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sunrise-server"));
    cmd.arg("-c")
        .arg(config)
        .env_remove("SUNRISE_CONFIG")
        .env_remove("SUNRISE_LOG")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    cmd
}

/// Start the server and return how it exited and what it logged. Every case
/// here is a refusal, before the listener binds; one that starts serving is
/// killed after a bound and fails the test.
fn refused(config: &Path) -> (Option<i32>, String) {
    let mut child = server(config).spawn().unwrap();
    for _ in 0..300 {
        if child.try_wait().unwrap().is_some() {
            let out = child.wait_with_output().unwrap();
            return (
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    panic!("the server started instead of refusing");
}

/// Start the server, collect its log up to and including the `srv.start`
/// line, and stop it.
fn startup_log(config: &Path) -> Vec<serde_json::Value> {
    let mut child = server(config).spawn().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut lines = Vec::new();
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            let Ok(record) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            let started = record["ev"] == "srv.start";
            lines.push(record);
            if started {
                break;
            }
        }
        let _ = tx.send(lines);
    });
    let lines = rx.recv_timeout(Duration::from_secs(30));
    let _ = child.kill();
    let _ = child.wait();
    lines.expect("the server logged srv.start within 30 s")
}

fn event<'a>(log: &'a [serde_json::Value], ev: &str) -> Option<&'a serde_json::Value> {
    log.iter().find(|r| r["ev"] == ev)
}

#[test]
fn an_in_memory_store_is_named_and_warned_about() {
    let dir = tempfile::tempdir().unwrap();
    let log = startup_log(&config(dir.path(), ""));

    let start = event(&log, "srv.start").unwrap();
    assert_eq!(start["storage"], "memory", "{start}");
    assert_eq!(start["blobs"], "temporary", "{start}");
    let warned = event(&log, "srv.start.in_memory").expect("srv.start.in_memory");
    assert_eq!(warned["level"], "WARN", "{warned}");
}

#[test]
fn a_data_dir_is_named_and_not_warned_about() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let log = startup_log(&config(
        dir.path(),
        &format!("data_dir = {:?}\n", data.display().to_string()),
    ));

    let start = event(&log, "srv.start").unwrap();
    assert_eq!(start["storage"], "sqlite", "{start}");
    assert_eq!(start["blobs"], "filesystem", "{start}");
    assert!(event(&log, "srv.start.in_memory").is_none());
}

/// A second relay on a data dir a first one holds is refused with exit 69
/// and `STORE_LOCKED`, before it opens the database; `admin rekey` is too,
/// while `admin stats` runs beside it as it always has.
#[test]
fn a_locked_data_dir_refuses_a_second_relay_and_a_rekey() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let config = config(
        dir.path(),
        &format!("data_dir = {:?}\n", data.display().to_string()),
    );
    let held = DataDirLock::acquire(&data).unwrap();

    let (code, log) = refused(&config);
    assert_eq!(code, Some(EX_UNAVAILABLE), "{log}");
    assert!(log.contains("srv.start.store_unavailable"), "{log}");
    assert!(log.contains("STORE_LOCKED"), "{log}");
    assert!(log.contains("another relay"), "{log}");
    assert!(!data.join("sunrise.db").exists(), "nothing was opened");

    let admin = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_sunrise-server"))
            .args(["admin", "-c"])
            .arg(&config)
            .args(args)
            .env_remove("SUNRISE_CONFIG")
            .output()
            .unwrap()
    };
    let stats = admin(&["stats"]);
    assert!(
        stats.status.success(),
        "{}",
        String::from_utf8_lossy(&stats.stderr)
    );
    let key = dir.path().join("next.key");
    std::fs::write(&key, format!("{}\n", "ab".repeat(32))).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let rekey = admin(&["rekey", key.to_str().unwrap()]);
    assert_eq!(rekey.status.code(), Some(1));
    let said = String::from_utf8_lossy(&rekey.stderr);
    assert!(said.contains("another relay"), "{said}");

    drop(held);
}

/// Storage that does not open is not a config error: a data dir that does
/// not exist, and a Postgres nobody listens for, exit 69 with
/// `STORE_UNAVAILABLE`. A key file others can read is still the config's.
#[test]
fn storage_that_does_not_open_exits_69_and_a_bad_config_still_78() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("not-mounted");
    let (code, log) = refused(&config(
        dir.path(),
        &format!("data_dir = {:?}\n", missing.display().to_string()),
    ));
    assert_eq!(code, Some(EX_UNAVAILABLE), "{log}");
    assert!(log.contains("STORE_UNAVAILABLE"), "{log}");

    // Port 1 on loopback: refused at once, nothing to wait out.
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let url = dir.path().join("pg.url");
    std::fs::write(&url, "postgres://sunrise:pw@127.0.0.1:1/sunrise\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&url, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let postgres = format!(
        "data_dir = {:?}\nbackend = \"postgres\"\npostgres_url_file = {:?}\n",
        data.display().to_string(),
        url.display().to_string()
    );
    let (code, log) = refused(&config(dir.path(), &postgres));
    assert_eq!(code, Some(EX_UNAVAILABLE), "{log}");
    assert!(log.contains("STORE_UNAVAILABLE"), "{log}");
    assert!(!log.contains("CONFIG_INVALID"), "{log}");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&url, std::fs::Permissions::from_mode(0o644)).unwrap();
        let (code, log) = refused(&config(dir.path(), &postgres));
        assert_eq!(code, Some(EX_CONFIG), "{log}");
        assert!(log.contains("CONFIG_INVALID"), "{log}");
    }
}
