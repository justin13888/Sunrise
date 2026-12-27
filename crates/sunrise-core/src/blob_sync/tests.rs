use super::*;
use crate::attach::{AttachPreview, ThumbnailImage};
use crate::test_support::{a_file_of, a_task, lose_chunks, open_stepped, open_vault, BlobRelay};

/// The read side's queue is the attachments table, so an attachment whose
/// chunks are here is not offered and one whose chunks are not is.
#[tokio::test]
async fn only_attachments_missing_their_bytes_are_offered_for_fetch() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_vault(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(task, "form.pdf".into(), "application/pdf".into(), b"hello")
        .await
        .expect("attach");

    assert!(
        awaiting_bytes(&core).is_empty(),
        "the device that sealed it already has every chunk"
    );

    // Exactly what a replica that received the op and not the bytes looks
    // like.
    lose_chunks(&core);
    let wanted = awaiting_bytes(&core);
    assert_eq!(wanted.len(), 1);
    assert_eq!(wanted[0].attachment, att.id);
}

/// An attachment row whose id is 17 bytes is not truncated into its
/// neighbour's id, which would offer that attachment's blob twice.
#[tokio::test]
async fn an_attachment_row_with_a_wrong_width_id_is_not_offered_for_fetch() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_vault(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(task, "form.pdf".into(), "application/pdf".into(), b"hello")
        .await
        .expect("attach");
    core.db()
        .conn()
        .execute_batch(
            "CREATE TEMP TABLE long_id AS SELECT * FROM attachments;
             UPDATE long_id SET id = CAST(id || x'00' AS BLOB);
             INSERT INTO attachments SELECT * FROM long_id;",
        )
        .expect("plant a row with a 17-byte id");
    lose_chunks(&core);

    let wanted = awaiting_bytes(&core);
    assert_eq!(wanted.len(), 1, "the real row only: {wanted:?}");
    assert_eq!(wanted[0].attachment, att.id);
}

/// More attachments than any one pass used to look at, each with a
/// thumbnail: a device that has none of them gets every one, the oldest
/// included, and the thumbnails before any original.
#[tokio::test]
async fn a_new_device_gets_every_thumbnail_however_many_there_are() {
    const N: usize = 600;
    let dir = tempfile::tempdir().unwrap();
    let core = open_vault(dir.path()).await;
    let task = a_task(&core).await;
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
    jpeg.resize(64, 1);
    let first = core
        .attach_file_with(
            task,
            "a.jpg".into(),
            "image/jpeg".into(),
            b"original",
            AttachPreview {
                thumbnail: Some(ThumbnailImage {
                    mime_type: "image/jpeg".into(),
                    bytes: jpeg,
                }),
                ..AttachPreview::default()
            },
        )
        .await
        .unwrap();
    // The rest as rows, which is all a scan reads: sealing 1200 blobs adds
    // nothing but time.
    let columns: Vec<String> = {
        let db = core.db();
        let mut stmt = db
            .conn()
            .prepare("SELECT name FROM pragma_table_info('attachments')")
            .unwrap();
        let names = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        names
    };
    let selected: Vec<String> = columns
        .iter()
        .map(|c| match c.as_str() {
            "id" | "blob_id" | "thumbnail_blob_id" => "randomblob(16)".into(),
            "created_at_ms" => "created_at_ms + n.i".into(),
            _ => format!("a.{c}"),
        })
        .collect();
    core.db()
        .conn()
        .execute_batch(&format!(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {})
             INSERT INTO attachments ({})
             SELECT {} FROM attachments a, n;",
            N - 1,
            columns.join(", "),
            selected.join(", ")
        ))
        .unwrap();
    lose_chunks(&core);

    let wanted = awaiting_bytes(&core);
    assert_eq!(wanted.len(), 2 * N);
    assert!(wanted[..N].iter().all(|b| b.is_thumbnail));
    assert_eq!(wanted[N - 1].attachment, first.id, "the oldest, last");
}

/// A pass fetches everything there is, not a few of it.
#[tokio::test]
async fn one_pass_brings_everything_here() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_vault(dir.path()).await;
    let task = a_task(&core).await;
    let mut relay = BlobRelay::default();
    let mut atts = Vec::new();
    for i in 0..=(MAX_FETCHES_PER_DRAIN * 2) {
        let att = core
            .attach_file(task, format!("{i}"), "text/plain".into(), &[7; 40])
            .await
            .unwrap();
        relay.blobs.insert(
            att.relay_blob_id().unwrap(),
            crate::test_support::sealed_chunks(&core, &BlobRef::original(&att)),
        );
        atts.push(att);
    }
    lose_chunks(&core);
    down_pass(&core, &mut relay).await.unwrap();
    for att in &atts {
        assert!(core.attachment_is_local(att).unwrap());
    }
    assert!(awaiting_bytes(&core).is_empty());
}

/// A blob whose upload has not finished is asked for again within a second,
/// then ever less often, and costs the ones behind it nothing.
#[tokio::test]
async fn a_blob_the_relay_does_not_have_yet_is_asked_for_less_and_less() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_stepped(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(task, "a".into(), "text/plain".into(), b"bytes")
        .await
        .unwrap();
    let mut later = BlobRelay::holding(&core, &BlobRef::original(&att));
    lose_chunks(&core);
    let mut relay = BlobRelay::default();
    let mut asked_at = Vec::new();
    for second in 0..100 {
        let before = relay.gets.len();
        down_pass(&core, &mut relay).await.unwrap();
        if relay.gets.len() > before {
            asked_at.push(second);
        }
        clock.advance(1_000);
    }
    assert_eq!(asked_at, [0, 1, 3, 7, 15, 31, 63]);

    clock.advance(60 * 60 * 1_000);
    down_pass(&core, &mut later).await.unwrap();
    assert!(core.attachment_is_local(&att).unwrap());
}

/// An unasked download that was cut off is still wanted, and goes on from
/// where it was.
#[tokio::test]
async fn an_unasked_download_that_was_cut_off_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_stepped(dir.path()).await;
    let task = a_task(&core).await;
    let bytes = a_file_of(3);
    let att = core
        .attach_file(task, "a".into(), "text/plain".into(), &bytes)
        .await
        .unwrap();
    let mut relay = BlobRelay::holding(&core, &BlobRef::original(&att));
    lose_chunks(&core);
    relay.refuse_get = Some(Box::new(|idx| {
        (idx == 2).then(crate::test_support::dropped)
    }));
    down_pass(&core, &mut relay).await.unwrap();
    assert!(!core.attachment_is_local(&att).unwrap());

    relay.refuse_get = None;
    relay.gets.clear();
    clock.advance(10_000);
    down_pass(&core, &mut relay).await.unwrap();
    assert_eq!(relay.gets, [2]);
    assert_eq!(core.attachment_bytes(att.id).await.unwrap(), bytes);
}
