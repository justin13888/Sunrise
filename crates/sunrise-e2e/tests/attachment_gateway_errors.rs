//! A gateway between a device and its relay that answers `502` and `504` in
//! pages of its own (issue #1579).
//!
//! Such an answer says nothing about the request. It was read as the relay
//! refusing it, so an upload dropped its id and sent every chunk again, and one
//! error on `POST /blobs/told` told the user that the relay was too old to erase
//! files. Here both happen on the way to the real relay, through the real
//! transport: the upload goes on under the id it had, and nobody is told
//! anything about the relay's version.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sunrise_core::{Clock, Command, Core, Query, QueryResult, SystemClock};
use sunrise_crypto::blob_chunk::CHUNK_PLAINTEXT_LEN;
use sunrise_domain::TaskDraft;
use sunrise_e2e::{open_core_with_factory, open_paired_core, spawn_relay, wait_live, ws_factory};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

/// Shared paired-device vault root, as in the other two-core tests.
const ROOT: [u8; 32] = [0x43; 32];

/// Generous CI-safe cap: each retry rides the harness's 200 ms resync interval.
const TIMEOUT: Duration = Duration::from_secs(60);

const POLL: Duration = Duration::from_millis(25);

/// The method and path of a request, and whether the gateway answered it.
type Seen = Arc<Mutex<Vec<(String, bool)>>>;

/// How a request starts and ends that the gateway answers itself, and the status
/// it answers with.
type Fail = (&'static str, &'static str, &'static str);

/// Forwards to `relay`, one request to a connection, except the first request
/// that each of `fails` matches. That one gets a page of the gateway's own.
async fn spawn_gateway(relay: SocketAddr, fails: Vec<Fail>) -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let seen = Seen::default();
    let log = Arc::clone(&seen);
    let fails = Arc::new(Mutex::new(fails));
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            tokio::spawn(carry(client, relay, Arc::clone(&fails), Arc::clone(&log)));
        }
    });
    (addr, seen)
}

async fn carry(
    mut client: TcpStream,
    relay: SocketAddr,
    fails: Arc<Mutex<Vec<Fail>>>,
    seen: Seen,
) -> std::io::Result<()> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(client.read_u8().await?);
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    let what = text
        .split(" HTTP/1.1")
        .next()
        .unwrap_or_default()
        .to_owned();
    let fail = {
        let mut fails = fails.lock().expect("unpoisoned");
        let at = fails
            .iter()
            .position(|(start, end, _)| what.starts_with(start) && what.ends_with(end));
        at.map(|at| fails.remove(at).2)
    };
    seen.lock()
        .expect("unpoisoned")
        .push((what, fail.is_some()));
    if let Some(status) = fail {
        let length = text.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<u64>().ok())?
        });
        // All of the request is read first, or the reply may be lost to a reset.
        tokio::io::copy(
            &mut (&mut client).take(length.unwrap_or(0)),
            &mut tokio::io::sink(),
        )
        .await?;
        let page = "<html><body><h1>Sorry</h1></body></html>";
        let reply = format!(
            "HTTP/1.1 {status}\r\ncontent-type: text/html\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{page}",
            page.len()
        );
        client.write_all(reply.as_bytes()).await?;
        return client.shutdown().await;
    }
    let mut upstream = TcpStream::connect(relay).await?;
    // The next request comes on a connection of its own, so that its head is
    // read here too.
    let line_end = text.find("\r\n").unwrap_or(0) + 2;
    upstream.write_all(&head[..line_end]).await?;
    upstream.write_all(b"connection: close\r\n").await?;
    upstream.write_all(&head[line_end..]).await?;
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

async fn relay_keeps_files(core: &Core) -> bool {
    match core.query(Query::SyncStatus).await.expect("a status") {
        QueryResult::SyncStatus(status) => status.relay_keeps_files,
        other => panic!("not a status: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gateways_error_ends_no_upload_and_says_nothing_of_the_relays_age() {
    let (relay_addr, relay) = spawn_relay().await;
    let (gateway, seen) = spawn_gateway(
        relay_addr,
        vec![
            ("PUT /api/v1/blobs/up_", "/1", "502 Bad Gateway"),
            ("PUT /api/v1/blobs/up_", "/2", "504 Gateway Timeout"),
            ("POST /api/v1/blobs/told", "", "502 Bad Gateway"),
        ],
    )
    .await;
    let dir_a = tempfile::tempdir().expect("a vault dir");
    let dir_b = tempfile::tempdir().expect("a vault dir");
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let to_relay = ws_factory(gateway);
    let a = open_core_with_factory(dir_a.path(), ROOT, gateway, Arc::clone(&clock), to_relay).await;
    let b = open_paired_core(dir_b.path(), &a, relay_addr, Arc::clone(&clock)).await;
    wait_live(&a, TIMEOUT).await;
    wait_live(&b, TIMEOUT).await;

    let task = a
        .submit(Command::CreateTask(TaskDraft {
            title: "Send the signed lease".into(),
            ..Default::default()
        }))
        .await
        .expect("create task")
        .entity;
    // Three chunks: no record a core uploads for itself is as long.
    let bytes: Vec<u8> = (0..2 * CHUNK_PLAINTEXT_LEN + 77)
        .map(|i| u8::try_from(i % 251).expect("a modulus below 256 fits a byte"))
        .collect();
    let att = a
        .attach_file(task, "lease.pdf".into(), "application/pdf".into(), &bytes)
        .await
        .expect("attach the file");
    assert_eq!(att.chunk_count, 3);

    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let told = || {
        let seen = seen.lock().expect("unpoisoned");
        seen.iter()
            .filter(|(what, _)| what.ends_with("/told"))
            .count()
    };
    let got = loop {
        // The wrong conclusion would stand for an hour.
        assert!(!relay_keeps_files(&a).await, "the relay is not old");
        match b.attachment_bytes(att.id).await {
            Ok(got) if told() > 0 => break got,
            Ok(_) => {}
            Err(e) => assert!(
                tokio::time::Instant::now() < deadline,
                "the bytes never reached B ({e}): {seen:?}"
            ),
        }
        tokio::time::sleep(POLL).await;
    };
    assert_eq!(got, bytes, "B reassembles exactly what A attached");
    assert!(!relay_keeps_files(&a).await, "the relay is not old");

    let seen = seen.lock().expect("unpoisoned").clone();
    let failed = seen.iter().filter(|(_, failed)| *failed).count();
    assert_eq!(failed, 3, "every error was answered: {seen:?}");
    let puts: Vec<&str> = seen
        .iter()
        .filter_map(|(what, _)| what.strip_prefix("PUT /api/v1/blobs/"))
        .collect();
    let id = puts
        .iter()
        .find_map(|put| put.strip_suffix("/2"))
        .expect("the last chunk was sent");
    let sent: Vec<&str> = puts
        .iter()
        .filter_map(|put| put.strip_prefix(id)?.strip_prefix('/'))
        .collect();
    // Each chunk that a page answered goes once more, and no other does.
    assert_eq!(sent, ["0", "1", "1", "2", "2"], "under one id: {puts:?}");

    a.shutdown().await;
    b.shutdown().await;
    relay.abort();
}
