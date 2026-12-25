//! Attachments across the seam by path (#1490), against a real vault.
//! `flavor = "multi_thread"` for the reason `seam.rs` gives.

use sunrise_core_bindings::dto::AttachPreviewIn;
use sunrise_core_bindings::{BindingError, CoreCommand};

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
