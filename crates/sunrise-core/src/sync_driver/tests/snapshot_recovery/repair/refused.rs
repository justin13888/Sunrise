//! An overdue pin whose writer or signature the repairing device refuses.

use super::*;

/// A compactor that holds none of what `writer` pinned, `writer`, which it has
/// since revoked, and a device that holds all of it. The holder's look is due.
/// Returns the writer's records of the Inbox: all it holds, and less.
async fn revoked_writers_account() -> (Account, Vec<u8>, Vec<u8>) {
    let account = Account::of(3).await;
    let [compactor, writer, holder] = &account.devices[..] else {
        unreachable!()
    };
    let first = write(writer, "First").await;
    read(holder, &first).await;
    let less = record_of(writer, INBOX);
    read(writer, &write(holder, "Second").await).await;
    let all = record_of(writer, INBOX);
    revoke(compactor, writer).await;
    read_meta(compactor, holder).await;
    acknowledged(compactor);
    acknowledged(holder);
    account.pass(8 * DAY);
    (account, all, less)
}

/// #1538: a revoked device's record that reaches everything, or says it does,
/// is a pin no device applies. The holder replaces it on a second look, though
/// it is not the compactor, and then the compactor catches up. Nothing it holds
/// is lost, and it looks no further.
#[tokio::test]
async fn a_revoked_writers_pin_is_never_taken_for_complete() {
    for claim in ["all of it", "less", "far more"] {
        let (account, all, less) = revoked_writers_account().await;
        let [compactor, writer, holder] = &account.devices[..] else {
            unreachable!()
        };
        let pinned = match claim {
            "all of it" => all,
            "less" => less,
            _ => writer.reclaimed_snapshot(&all, 1, |_, seq, _| *seq = u64::MAX >> 2),
        };
        let relay = relay_pinning(Some(pinned.clone()));
        let mut it = publisher(holder, &relay);
        assert!(!it.tick(MetaRead::Behind).await, "{claim}: taught nothing");
        // One the holder's own record covers can go at once.
        if claim == "far more" {
            for meta in [MetaRead::Behind, MetaRead::Gapped] {
                it.tick(meta).await;
                assert_eq!(it.pinned().as_ref(), Some(&pinned), "{claim}, {meta:?}");
            }
        }
        it.tick(MetaRead::Whole).await;
        assert_ne!(it.pinned().as_ref(), Some(&pinned), "{claim}");
        assert_covers(it.pinned().as_ref(), &[&record_of(holder, INBOX)]);
        assert_eq!(inbox_len(holder).await, 2, "{claim}");

        let mut transport = EvictingTransport(Arc::clone(&relay));
        let mut tried = TriedPins::new();
        let recovered = crate::snapshot_sync::recover(compactor, &mut transport, INBOX, &mut tried);
        assert_eq!(recovered.await, crate::snapshot_sync::Recovery::Applied);
        assert_eq!(inbox_len(compactor).await, 2, "{claim}");
        it.asked();
        for _ in 0..3 {
            account.pass(DAY);
            it.tick(MetaRead::Whole).await;
            assert_eq!(it.asked().2, 0, "{claim}");
        }
    }
}

/// #1538: a record whose signature is not its writer's is worth nothing however
/// far it reaches, and no op can change that: it is replaced at once.
#[tokio::test]
async fn a_forged_pin_is_never_taken_for_complete() {
    let account = Account::of(3).await;
    let [_, writer, holder] = &account.devices[..] else {
        unreachable!()
    };
    read(writer, &write(holder, "Held").await).await;
    let huge =
        |record: &Vec<u8>| writer.reclaimed_snapshot(record, 1, |_, seq, _| *seq = u64::MAX >> 2);
    let record = record_of(writer, INBOX);
    account.pass(8 * DAY);
    for mut forged in [record.clone(), huge(&record)] {
        *forged.last_mut().unwrap() ^= 1;
        let relay = relay_pinning(Some(forged));
        account.pass(DAY);
        let mut it = publisher(holder, &relay);
        it.tick(MetaRead::Whole).await;
        assert_eq!(it.asked().2, 1);
        assert_covers(it.pinned().as_ref(), &[&record]);
    }
}

/// #1538: a pin that reaches everything and is of a member stops being complete
/// the day its writer is revoked, also where this process compared it before.
#[tokio::test]
async fn a_pin_stops_being_complete_when_its_writer_is_revoked() {
    let account = Account::of(3).await;
    let [_, writer, holder] = &account.devices[..] else {
        unreachable!()
    };
    read(writer, &write(holder, "Held").await).await;
    let theirs = record_of(writer, INBOX);
    let relay = relay_pinning(Some(theirs.clone()));
    let mut it = publisher(holder, &relay);
    account.pass(8 * DAY);
    it.tick(MetaRead::Whole).await;
    assert_eq!(it.pinned().as_ref(), Some(&theirs), "complete");
    revoke(holder, writer).await;
    acknowledged(holder);
    account.pass(DAY);
    it.tick(MetaRead::Whole).await;
    it.tick(MetaRead::Whole).await;
    assert_ne!(it.pinned().as_ref(), Some(&theirs));
    assert_covers(it.pinned().as_ref(), &[&theirs]);
}

/// A record of the Inbox by a device of another account, which a member refuses
/// for as long as an op of the vault-meta stream could still name its writer.
pub(super) async fn strangers_record() -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let root = VaultRootKey::from_bytes([0x77; 32]);
    let unlock = Unlock::DevicePaired { root, paired: None };
    let stranger = Core::open(make_cfg(dir.path()), unlock).await.unwrap();
    own_inbox_record(&stranger).await
}

/// #1530, #1538: a device that is not the compactor finds an overdue pin it
/// refuses for something the vault-meta stream may still overturn. It keeps the
/// pin until it has read that stream and looked once more, the same day.
#[tokio::test]
async fn an_overdue_unverified_pin_is_replaced_on_the_second_look() {
    let account = Account::of(2).await;
    let holder = &account.devices[1];
    write(holder, "Held").await;
    let theirs = strangers_record().await;
    let relay = relay_pinning(Some(theirs.clone()));
    let mut it = publisher(holder, &relay);
    account.pass(8 * DAY);
    for (meta, stands) in [
        (MetaRead::Behind, true),
        (MetaRead::Behind, true),
        (MetaRead::Gapped, true),
        (MetaRead::Whole, false),
    ] {
        it.tick(meta).await;
        assert_eq!(it.pinned().as_ref() == Some(&theirs), stands, "{meta:?}");
    }
    assert_covers(it.pinned().as_ref(), &[&record_of(holder, INBOX)]);

    // The whole stream read from the start: a look, and one more.
    relay.lock().pinned = Some(theirs.clone());
    account.pass(DAY);
    it.tick(MetaRead::Whole).await;
    assert_eq!(it.pinned().as_ref(), Some(&theirs));
    it.tick(MetaRead::Whole).await;
    assert_ne!(it.pinned().as_ref(), Some(&theirs));
}
