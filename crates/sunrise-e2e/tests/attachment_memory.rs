//! A large attachment never sits in memory, on a device or on the relay
//! (#1490).
//!
//! Two devices and the relay between them share this one process, and the test
//! counts every byte Rust code allocates in it, so one bound covers all three:
//! attaching the file, uploading it, the relay checking and committing it,
//! downloading it, and writing it out again. The file is several times the
//! bound, so any step that held it whole would be over.
//!
//! One test, alone in its binary: a second would allocate in the same count.

#![allow(clippy::missing_panics_doc)]

use std::alloc::System;
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

use cap::Cap;
use sunrise_core::{AttachPreview, Clock, Command, NewAttachment, SystemClock};
use sunrise_domain::TaskDraft;
use sunrise_e2e::{
    open_paired_core, open_synced_core, spawn_relay_unlimited, wait_live, wait_tasks_converge,
};

#[global_allocator]
static HEAP: Cap<System> = Cap::new(System, usize::MAX);

const MIB: usize = 1024 * 1024;
/// Close to the 100 MB an attachment may be.
const FILE: usize = 90 * MIB;
/// What the three of them may hold beyond what they held idle. Generous
/// against the few chunks in flight, and less than a third of the file.
const BOUND: usize = 24 * MIB;
const TIMEOUT: Duration = Duration::from_secs(60);
/// A debug build seals, hashes and opens the file several times over.
const TRANSFER: Duration = Duration::from_secs(600);

/// The byte at `at` of the file, which is made as it is read and checked as it
/// is written, so the test holds none of it either.
fn byte(at: usize) -> u8 {
    u8::try_from(at.wrapping_mul(2_654_435_761) >> 7 & 0xff).expect("masked to a byte")
}

struct Source {
    at: usize,
}

impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(FILE - self.at);
        for (i, b) in buf[..n].iter_mut().enumerate() {
            *b = byte(self.at + i);
        }
        self.at += n;
        Ok(n)
    }
}

struct Check {
    at: usize,
}

impl Write for Check {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        for (i, b) in buf.iter().enumerate() {
            assert_eq!(*b, byte(self.at + i), "byte {}", self.at + i);
        }
        self.at += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// How far the process went over `idle` so far.
fn over(idle: usize, step: &str) {
    let peak = HEAP.max_allocated().saturating_sub(idle);
    assert!(
        peak < BOUND,
        "{step} took the heap {} MiB over idle, for a file of {} MiB",
        peak / MIB,
        FILE / MIB
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_file_crosses_the_relay_without_ever_being_in_memory() {
    let (addr, relay) = spawn_relay_unlimited().await;
    let dir_a = tempfile::tempdir().expect("a vault dir");
    let dir_b = tempfile::tempdir().expect("a vault dir");
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let a = open_synced_core(dir_a.path(), [0x42; 32], addr, Arc::clone(&clock)).await;
    let b = open_paired_core(dir_b.path(), &a, addr, Arc::clone(&clock)).await;
    wait_live(&a, TIMEOUT).await;
    wait_live(&b, TIMEOUT).await;
    let task = a
        .submit(Command::CreateTask(TaskDraft {
            title: "Send the survey".into(),
            ..Default::default()
        }))
        .await
        .expect("create task")
        .entity;
    wait_tasks_converge(&a, &b, 1, TIMEOUT).await;

    // Pairing derives keys with a memory-hard function, so what the process
    // had reached before is far more than the file. The peak is counted from
    // its own high-water mark: fill up to it, and any growth shows.
    let idle = HEAP.max_allocated();
    let ballast = vec![1u8; idle.saturating_sub(HEAP.allocated())];

    let att = a
        .attach_from(
            NewAttachment {
                parent: task,
                filename: "survey.bin".into(),
                mime_type: "application/octet-stream".into(),
                size_bytes: FILE as u64,
                preview: AttachPreview::default(),
            },
            &mut Source { at: 0 },
        )
        .await
        .expect("attach");
    over(idle, "attaching");

    tokio::time::timeout(TRANSFER, async {
        while a.attachment_upload_pending(&att).expect("the queue") {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the upload finishes");
    over(idle, "uploading");

    tokio::time::timeout(TRANSFER, b.fetch_attachment(att.id))
        .await
        .expect("the download finishes")
        .expect("download");
    over(idle, "downloading");

    let mut check = Check { at: 0 };
    let written = b
        .write_attachment_to(att.id, &mut check)
        .await
        .expect("write it out");
    assert_eq!((written, check.at), (FILE as u64, FILE));
    over(idle, "writing it out");

    drop(ballast);
    a.shutdown().await;
    b.shutdown().await;
    relay.abort();
}
