//! Attachments across the seam by path (#1490), against a real vault.
//! `flavor = "multi_thread"` for the reason `seam.rs` gives.

use sunrise_core_bindings::dto::AttachPreviewIn;
use sunrise_core_bindings::{BindingError, CoreCommand, CoreQuery, CoreQueryResult};

mod support;
use support::{draft, open_core};

/// By path, which is how an app attaches a file and how it hands one to another
/// app: neither direction carries the bytes across the seam. What
/// was never uploaded says so, and nothing is in transit without a session.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_attaches_and_is_saved_by_path_across_the_seam() {
    let (dir, core) = open_core().await;
    let task = core
        .submit(CoreCommand::CreateTask {
            draft: draft("File the tax return"),
        })
        .await
        .expect("create")
        .entity;
    let bytes = vec![7u8; 600_000];
    let from = dir.path().join("return.pdf");
    std::fs::write(&from, &bytes).expect("write the file");
    let path = |p: &std::path::Path| p.to_str().expect("UTF-8").to_owned();

    let att = core
        .attach_file_at(
            task,
            path(&from),
            None,
            "application/pdf".into(),
            AttachPreviewIn::default(),
        )
        .await
        .expect("attach");
    assert_eq!(
        (att.filename.as_str(), att.size_bytes, att.chunk_count),
        ("return.pdf", 600_000, 3)
    );

    let to = dir.path().join("copy.pdf");
    assert_eq!(
        core.save_attachment(att.id, path(&to)).await.expect("save"),
        600_000
    );
    assert_eq!(std::fs::read(&to).expect("read"), bytes);

    assert!(core.attachment_upload_pending(att.clone()).expect("queue"));
    assert_eq!(core.attachment_upload_hold(att).expect("hold"), None);
    assert!(core.attachment_transfers().is_empty());

    let missing = core
        .attach_file_at(
            task,
            path(&dir.path().join("nothing")),
            None,
            "text/plain".into(),
            AttachPreviewIn::default(),
        )
        .await;
    assert!(
        matches!(missing, Err(BindingError::Attachment(_))),
        "{missing:?}"
    );
}

/// The marker on a list's rows, in one read, by the task ids the list holds.
/// A removed file stops counting.
#[tokio::test(flavor = "multi_thread")]
async fn a_lists_attachment_counts_cross_the_seam() {
    let (_dir, core) = open_core().await;
    let mut tasks = Vec::new();
    for title in ["File the tax return", "Nothing attached"] {
        let create = CoreCommand::CreateTask {
            draft: draft(title),
        };
        tasks.push(core.submit(create).await.expect("create").entity);
    }
    let att = core
        .attach_file(
            tasks[0],
            "return.pdf".into(),
            "application/pdf".into(),
            b"%PDF-1.7 return".to_vec(),
            AttachPreviewIn::default(),
        )
        .await
        .expect("attach");

    let CoreQueryResult::AttachmentCounts { counts } = core
        .query(CoreQuery::AttachmentCounts)
        .await
        .expect("counts")
    else {
        panic!("wrong result variant");
    };
    assert_eq!(counts.get(&tasks[0].to_str()), Some(&1));
    assert_eq!(counts.len(), 1);

    core.submit(CoreCommand::DetachFile { id: att.id })
        .await
        .expect("detach");
    let after = core
        .query(CoreQuery::AttachmentCounts)
        .await
        .expect("counts");
    assert!(
        matches!(&after, CoreQueryResult::AttachmentCounts { counts } if counts.is_empty()),
        "{after:?}"
    );
}
