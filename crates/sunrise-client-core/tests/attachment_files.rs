//! A file on disk attached and saved again, a chunk at a time, on a real
//! vault.

use std::path::Path;

use sunrise_client_core::attachment_files::{attach_path, save_to_path};
use sunrise_core::{AttachError, AttachPreview, Command, Core, CoreConfig, Unlock};
use sunrise_crypto::keys::VaultRootKey;
use sunrise_domain::TaskDraft;
use sunrise_id::EntityRef;

async fn open(dir: &Path) -> Core {
    Core::open(
        CoreConfig::production(dir.to_path_buf(), "0.1.0+test"),
        Unlock::DevicePaired {
            root: VaultRootKey::from_bytes([9; 32]),
            paired: None,
        },
    )
    .await
    .expect("open a scratch vault")
}

async fn a_task(core: &Core) -> EntityRef {
    core.submit(Command::CreateTask(TaskDraft {
        title: "Renew the passport".into(),
        ..TaskDraft::default()
    }))
    .await
    .unwrap()
    .entity
}

#[tokio::test]
async fn a_file_goes_in_and_comes_out_whole() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(&dir.path().join("vault")).await;
    let task = a_task(&core).await;
    let bytes: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
    let from = dir.path().join("form.pdf");
    std::fs::write(&from, &bytes).unwrap();

    let att = attach_path(
        &core,
        task,
        &from,
        None,
        "application/pdf".into(),
        AttachPreview::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        (att.filename.as_str(), att.size_bytes),
        ("form.pdf", 700_000)
    );

    let to = dir.path().join("out");
    std::fs::create_dir(&to).unwrap();
    let path = to.join("copy.pdf");
    std::fs::write(&path, b"what was there").unwrap();
    assert_eq!(save_to_path(&core, att.id, &path).await.unwrap(), 700_000);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(std::fs::read_dir(&to).unwrap().count(), 1);

    // A second save that fails leaves the first alone.
    std::fs::remove_dir_all(dir.path().join("vault/blobs")).unwrap();
    assert!(matches!(
        save_to_path(&core, att.id, &path).await,
        Err(AttachError::BytesNotHere { .. })
    ));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(std::fs::read_dir(&to).unwrap().count(), 1);
}

/// Open pressed twice: both saves are of the whole file, and neither takes the
/// other's away.
#[tokio::test]
async fn two_saves_to_one_path_do_not_share_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(&dir.path().join("vault")).await;
    let task = a_task(&core).await;
    let bytes: Vec<u8> = (0..900_000u32).map(|i| (i % 251) as u8).collect();
    let from = dir.path().join("form.pdf");
    std::fs::write(&from, &bytes).unwrap();
    let mime = "application/pdf".to_owned();
    let att = attach_path(&core, task, &from, None, mime, AttachPreview::default())
        .await
        .unwrap();

    let to = dir.path().join("out");
    std::fs::create_dir(&to).unwrap();
    let path = to.join("copy.pdf");
    let (one, two) = tokio::join!(
        save_to_path(&core, att.id, &path),
        save_to_path(&core, att.id, &path)
    );
    assert_eq!((one.unwrap(), two.unwrap()), (900_000, 900_000));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(std::fs::read_dir(&to).unwrap().count(), 1);
}

#[tokio::test]
async fn what_is_not_a_readable_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(&dir.path().join("vault")).await;
    let task = a_task(&core).await;
    for path in [dir.path().join("nothing"), dir.path().to_path_buf()] {
        let refused = attach_path(
            &core,
            task,
            &path,
            None,
            "text/plain".into(),
            AttachPreview::default(),
        )
        .await;
        assert!(matches!(refused, Err(AttachError::File(_))), "{refused:?}");
    }
}
