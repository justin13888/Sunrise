//! A pin that keeps a device behind, and what ends it (#1538).

use super::*;

/// #1556: a refused pin that only an unread op of the vault-meta stream keeps in
/// place is warned about, since nothing here may ever read that op. One that
/// waits for a replay still to come is not.
#[tokio::test]
async fn a_pin_that_an_unread_vault_meta_op_keeps_is_warned_about() {
    use tracing_subscriber::layer::SubscriberExt as _;
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let core = open_arc(dir.path()).await;
    let writer = behind(&core, dw.path()).await;
    read_meta(&writer, &core).await;
    revoke(&core, &writer).await;
    let theirs = own_inbox_record(&writer).await;
    let huge = writer.reclaimed_snapshot(&theirs, 1, |_, seq, _| *seq = u64::MAX >> 2);
    own_inbox_record(&core).await;
    acknowledged(&core);
    for (meta, said) in [
        (MetaRead::Behind, "sync.snapshot.withheld"),
        (MetaRead::Gapped, "sync.snapshot.withheld"),
        (MetaRead::Unread, "sync.snapshot.blocked"),
    ] {
        let log = EventLog::default();
        let subscriber = tracing_subscriber::registry().with(log.clone());
        let guard = tracing::subscriber::set_default(subscriber);
        let mut publisher = Publisher::new(&core, Some(huge.clone()));
        for _ in 0..3 {
            assert!(!publisher.tick(meta).await, "{meta:?}");
            assert_eq!(publisher.pinned().as_ref(), Some(&huge), "{meta:?}");
        }
        drop(guard);
        let events = log.0.lock().clone();
        let kept: Vec<_> = events
            .iter()
            .filter_map(|e| e.ev.as_deref())
            .filter(|ev| ev.starts_with("sync.snapshot.") && !ev.ends_with(".published"))
            .collect();
        assert_eq!(kept, [said], "once, {meta:?}");
    }
}
