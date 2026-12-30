//! How far a record's places are believed (#1648, ADR-0086 §8).

use super::*;
use crate::engine::{RelayLag, RelayReach};
use crate::snapshot_sync::{recover, Recovery, Round};
use std::collections::HashMap;

/// How far above its last place a device believes a record about its own.
const OWN: u64 = 1 << 20;

/// The end of `whose` prefix in the Inbox, as `core` holds it.
fn at(core: &Core, whose: &Core) -> u64 {
    let entries = core.sync_subscribe_entries().unwrap();
    let inbox = entries.iter().find(|e| e.stream_id == INBOX);
    let device = whose.device_id();
    let mut cursors = inbox.iter().flat_map(|e| &e.cursors);
    let cursor = cursors.find(|c| c.device_id == device);
    cursor.map_or(0, |c| c.last_applied_seq)
}

/// How many ops `core` says it lacks.
async fn missing(core: &Core) -> u64 {
    match core.query(Query::SyncStatus).await.unwrap() {
        QueryResult::SyncStatus(s) => s.missing_ops,
        other => panic!("expected SyncStatus, got {other:?}"),
    }
}

/// The heads of a relay that has every op `devices` wrote in the Inbox.
fn heads(devices: &[Arc<Core>]) -> HashMap<[u8; 16], u64> {
    devices
        .iter()
        .map(|d| (d.device_id(), at(d, d)))
        .filter(|(_, seq)| *seq > 0)
        .collect()
}

fn relay_with(pinned: Vec<u8>, heads: HashMap<[u8; 16], u64>) -> Relay {
    let relay = relay_pinning(Some(pinned));
    relay.lock().heads = Some(Ok([(INBOX, heads)].into()));
    relay
}

async fn catches_up(core: &Core, relay: &Relay) -> Recovery {
    let mut transport = EvictingTransport(Arc::clone(relay));
    recover(core, &mut transport, INBOX, &mut TriedPins::new()).await
}

/// `to` reads what `from` wrote of the vault-meta stream, the keys it made
/// included.
async fn tell(from: &Core, to: &Core) {
    for op in from.own_stream_ops(META_STREAM) {
        // One may come before the op that brings what it is judged by.
        let _ = to.apply_remote_all(&op).await;
    }
}

/// Three devices that hold a task of each of the first two, and nothing else.
struct Three {
    account: Account,
    reader: usize,
    other: usize,
    /// Never the founder, so it can be revoked.
    liar: usize,
}

impl Three {
    async fn new() -> Self {
        let account = Account::of(3).await;
        let liar = (0..3).rev().find(|d| *d != account.founder).unwrap();
        let rest: Vec<usize> = (0..3).filter(|d| *d != liar).collect();
        let it = Self {
            account,
            reader: rest[0],
            other: rest[1],
            liar,
        };
        for from in [it.reader, it.other] {
            let ops = write(it.core(from), "First").await;
            for to in (0..3).filter(|to| *to != from) {
                read(it.core(to), &ops).await;
            }
        }
        it
    }

    fn core(&self, d: usize) -> &Arc<Core> {
        &self.account.devices[d]
    }

    /// The liar's record, with the place of each of `whose` changed by `lie`.
    fn lie(&self, whose: &[usize], lie: impl Fn(u64) -> u64) -> Vec<u8> {
        let ids: Vec<_> = whose.iter().map(|d| self.core(*d).device_id()).collect();
        let writer = self.core(self.liar);
        writer.reclaimed_snapshot(&record_of(writer, INBOX), 1, |device, seq, _| {
            if ids.contains(device) {
                *seq = lie(*seq);
            }
        })
    }

    /// Edits of the reader and of the other device reach each other, and a record of
    /// either is of use to the other. The reader has `skipped` that many places of its
    /// own, which the other sees as a gap until it reads a record the reader writes.
    async fn goes_on(&self, skipped: u64, claim: &str) {
        let (reader, other) = (self.core(self.reader), self.core(self.other));
        let places = [at(other, reader), at(other, other)];
        for (from, to, title) in [
            (reader, other, "Of the reader"),
            (other, reader, "Of the other"),
        ] {
            let ops = write(from, title).await;
            tell(from, to).await;
            read(to, &ops).await;
        }
        let all = ["First", "First", "Of the other", "Of the reader"];
        assert_eq!(titles(other).await, all, "{claim}");
        assert_eq!(missing(other).await > 0, skipped > 0, "{claim}");
        assert_eq!(other.can_seal(INBOX).unwrap().is_some(), skipped > 0);
        if skipped > 0 {
            let relay = relay_with(record_of(reader, INBOX), heads(&self.account.devices));
            assert_eq!(catches_up(other, &relay).await, Recovery::Applied);
        }
        for core in [reader, other] {
            assert_eq!(titles(core).await, all, "{claim}");
            let held = [at(core, reader), at(core, other)];
            assert_eq!(held, [places[0] + skipped + 1, places[1] + 1], "{claim}");
            assert!(core.can_seal(INBOX).unwrap().is_none(), "{claim}");
        }
        assert_eq!(missing(other).await, 0, "{claim}");
        other
            .apply_stream_snapshot(&record_of(reader, INBOX))
            .unwrap();
        assert_eq!(at(other, other), places[1] + 1, "{claim}");
    }
}

/// A record says that it has more ops than there are, of the reader, of another
/// device or of both. The reader takes every later op of the others, and writes on
/// where it was, or at most [`OWN`] places above. Every edit reaches everybody. It
/// does not matter how far the lie goes, whether its writer is a member, or whether
/// the reader hears later that it is not.
#[tokio::test]
async fn a_lie_moves_no_place_but_the_readers_own_and_that_not_far() {
    for far in [1, OWN, OWN + 1, 1 << 62] {
        for hears in [false, true] {
            for whose in [&[0][..], &[1], &[0, 1]] {
                let claim = format!("{whose:?} by {far}, hears {hears}");
                let skipped = if whose.contains(&0) && far <= OWN {
                    far
                } else {
                    0
                };
                let it = Three::new().await;
                let whose: Vec<_> = whose.iter().map(|w| [it.reader, it.other][*w]).collect();
                let relay = relay_with(it.lie(&whose, |n| n + far), heads(&it.account.devices));
                let reader = it.core(it.reader);
                let expected = if skipped > 0 {
                    Recovery::Applied
                } else {
                    Recovery::Failed("covered")
                };
                assert_eq!(catches_up(reader, &relay).await, expected, "{claim}");
                let doubted = whose.len() as u64 - u64::from(skipped > 0);
                assert_eq!(missing(reader).await, doubted, "{claim}");
                if hears {
                    revoke(it.core(it.account.founder), it.core(it.liar)).await;
                    for from in [it.reader, it.other] {
                        for to in [it.reader, it.other].iter().filter(|to| **to != from) {
                            tell(it.core(from), it.core(*to)).await;
                        }
                    }
                    assert_eq!(missing(reader).await, 0, "{claim}: it was made up");
                }
                it.goes_on(skipped, &claim).await;
            }
        }
    }
}

/// One lie after another, each as far as is believed. The reader can still write, no
/// edit is lost, and one record of the reader's closes every gap.
#[tokio::test]
async fn many_lies_about_the_readers_own_places_lose_no_edit() {
    let it = Three::new().await;
    let (reader, other) = (it.core(it.reader), it.core(it.other));
    let mut all = vec!["First".to_owned(), "First".to_owned()];
    for n in 0..24 {
        let last = at(reader, reader);
        let relay = relay_with(
            it.lie(&[it.reader], |_| last + OWN),
            heads(&it.account.devices),
        );
        assert_eq!(catches_up(reader, &relay).await, Recovery::Applied);
        assert_eq!(at(reader, reader), last + OWN);
        // Some lies come one right after another.
        if n % 3 > 0 {
            all.push(format!("Lie {n:02}"));
            read(other, &write(reader, all.last().unwrap()).await).await;
            assert_eq!(at(reader, reader), last + OWN + 1);
        }
    }
    assert_eq!(titles(other).await, all);
    assert!(missing(other).await > 0);
    let relay = relay_with(record_of(reader, INBOX), heads(&it.account.devices));
    assert_eq!(catches_up(other, &relay).await, Recovery::Applied);
    assert_eq!(missing(other).await, 0);
    assert_eq!(at(other, reader), at(reader, reader));
    assert!(other.can_seal(INBOX).unwrap().is_none());
    read(other, &write(reader, "Last").await).await;
    all.push("Last".to_owned());
    for core in [reader, other] {
        let mut held = titles(core).await;
        held.sort();
        all.sort();
        assert_eq!(held, all);
    }
}

/// The same where the reader finds the record in the way of its own: it replaces
/// it, and what it pins is true of every other device.
#[tokio::test]
async fn a_compactor_replaces_a_lie_with_the_truth() {
    let it = Three::new().await;
    let (reader, other) = (it.core(it.reader), it.core(it.other));
    assert!(reader.compacts(INBOX));
    let lie = it.lie(&[it.reader, it.other], |n| n + 7);
    let relay = relay_with(lie.clone(), heads(&it.account.devices));
    record_of(reader, INBOX);
    publisher(reader, &relay).tick(MetaRead::Whole).await;
    let pinned = relay.lock().pinned.clone().unwrap();
    assert_ne!(pinned, lie);
    let pinned = crate::engine::snapshot_reach(&pinned, &INBOX).unwrap();
    let mut honest = record_reach(other).unwrap();
    *honest.get_mut(&reader.device_id()).unwrap() += 7;
    assert_eq!(pinned, honest);
    it.goes_on(7, "replaced").await;
}

/// A place no op fits above is none, whatever the relay says.
#[tokio::test]
async fn a_place_without_room_above_it_is_refused() {
    for reach in [RelayReach::NoRoute, RelayReach::Heads(HashMap::new())] {
        for place in [u64::MAX, i64::MAX as u64, i64::MAX as u64 - 1] {
            let it = Three::new().await;
            for whose in [it.reader, it.other] {
                let lie = it.lie(&[whose], |_| place);
                assert!(it.core(it.reader).apply_record(&lie, &reach).is_err());
            }
            it.goes_on(0, "refused").await;
        }
    }
}

/// A vault put back by hand hears of its own later ops from an honest record.
/// The relay had them, so it signs above them, and no edit is lost.
#[tokio::test]
async fn a_vault_put_back_by_hand_signs_no_place_twice() {
    for old_relay in [false, true] {
        let mut account = Account::of(2).await;
        write(&account.devices[0], "One").await;
        let (old, _dir) = account.fork(0).await;
        write(&account.devices[0], "Two").await;
        let peer = &account.devices[1];
        read(peer, &account.devices[0].own_stream_ops(INBOX)).await;
        let relay = relay_with(record_of(peer, INBOX), heads(&account.devices));
        if old_relay {
            relay.lock().heads = None;
        }
        assert_eq!(catches_up(&old, &relay).await, Recovery::Applied);
        read(peer, &write(&old, "Three").await).await;
        assert_eq!(titles(peer).await, ["One", "Three", "Two"]);
        assert!(peer.can_seal(INBOX).unwrap().is_none());
    }
}

/// The same with a relay put back from a backup as well, as where one machine holds
/// both. A peer's record states places above the relay's heads, and is right. Where
/// both backups are of one moment, nothing but that record says that anything was
/// lost. The vault's can also be the newer one.
#[tokio::test]
async fn a_vault_put_back_with_its_relay_signs_no_place_twice() {
    for vault_is_newer in [false, true] {
        let mut account = Account::of(2).await;
        read(
            &account.devices[1],
            &write(&account.devices[0], "One").await,
        )
        .await;
        let backup = heads(&account.devices);
        let mut all = vec!["One"];
        if vault_is_newer {
            read(
                &account.devices[1],
                &write(&account.devices[0], "Between").await,
            )
            .await;
            all.push("Between");
        }
        let (old, _dir) = account.fork(0).await;
        let [gone, peer] = &account.devices[..] else {
            unreachable!()
        };
        for title in ["Two", "Three"] {
            read(peer, &write(gone, title).await).await;
            all.push(title);
        }
        let lag = old.relay_lag(INBOX, &backup).unwrap();
        assert_eq!(lag != RelayLag::default(), vault_is_newer);
        let relay = relay_with(record_of(peer, INBOX), backup);
        assert_eq!(catches_up(&old, &relay).await, Recovery::Applied);
        for title in ["Next one", "Next two", "Next three"] {
            read(peer, &write(&old, title).await).await;
            all.push(title);
        }
        all.sort_unstable();
        assert_eq!(titles(peer).await, all);
        assert_eq!(titles(&old).await, all);
        assert!(peer.can_seal(INBOX).unwrap().is_none());
    }
}

/// A relay too old to be asked is believed about the others, as before. A device
/// still knows its own log: it skips no more than a restore may.
#[tokio::test]
async fn an_older_relay_is_not_believed_about_the_readers_own_places() {
    let it = Three::new().await;
    let reader = it.core(it.reader);
    let relay = relay_with(it.lie(&[it.reader], |n| n + (1 << 21)), HashMap::new());
    relay.lock().heads = None;
    assert_eq!(
        catches_up(reader, &relay).await,
        Recovery::Failed("covered")
    );
    it.goes_on(0, "own").await;
}

/// Nothing of a record is applied while the relay does not say how far it
/// reaches, whichever way the record is read. It is once the relay does.
#[tokio::test]
async fn a_relay_that_does_not_answer_is_asked_again() {
    for publishes in [false, true] {
        let account = Account::of(2).await;
        let [reader, writer] = &account.devices[..] else {
            unreachable!()
        };
        write(writer, "Theirs").await;
        write(reader, "Its own").await;
        record_of(reader, INBOX);
        let theirs = record_of(writer, INBOX);
        let relay = relay_with(theirs.clone(), HashMap::new());
        relay.lock().heads = Some(Err(()));
        let mut it = publisher(reader, &relay);
        for _ in 0..2 {
            if publishes {
                it.tick(MetaRead::Whole).await;
            } else {
                assert_eq!(
                    catches_up(reader, &relay).await,
                    Recovery::Deferred("heads")
                );
            }
            account.pass(DAY);
            assert_eq!(at(reader, writer), 0);
            assert_eq!(titles(reader).await, ["Its own"]);
            assert_eq!(relay.lock().pinned.as_ref(), Some(&theirs));
        }
        relay.lock().heads = Some(Ok([(INBOX, heads(&account.devices))].into()));
        if publishes {
            it.tick(MetaRead::Whole).await;
        } else {
            assert_eq!(catches_up(reader, &relay).await, Recovery::Applied);
        }
        assert_eq!(at(reader, writer), at(writer, writer));
        assert_eq!(titles(reader).await, ["Its own", "Theirs"]);
    }
}

/// The relay is asked once a round for a stream, and not at all for a record that
/// says nothing new. One that goes past the answer waits for the next round.
#[tokio::test]
async fn the_relay_is_asked_once_a_round() {
    let account = Account::of(2).await;
    let [reader, writer] = &account.devices[..] else {
        unreachable!()
    };
    write(reader, "Its own").await;
    let known = record_of(reader, INBOX);
    write(writer, "One").await;
    let first = record_of(writer, INBOX);
    let before = heads(&account.devices);
    write(writer, "Two").await;
    let second = record_of(writer, INBOX);
    let relay = relay_with(first.clone(), before.clone());
    let mut transport = EvictingTransport(Arc::clone(&relay));
    let mut round = Round::default();
    let mut reach = async |round: &mut Round, record: &Vec<u8>| {
        let reach = round.reach(reader, &mut transport, INBOX, record).await;
        reach.unwrap()
    };
    assert_eq!(
        reach(&mut round, &known).await,
        Some(RelayReach::Heads(HashMap::new()))
    );
    assert_eq!(relay.lock().head_asks, 0);
    assert_eq!(
        reach(&mut round, &first).await,
        Some(RelayReach::Heads(before.clone()))
    );
    assert_eq!(
        reach(&mut round, &first).await,
        Some(RelayReach::Heads(before))
    );
    let after = heads(&account.devices);
    relay.lock().heads = Some(Ok([(INBOX, after.clone())].into()));
    assert_eq!(reach(&mut round, &second).await, None);
    assert_eq!(relay.lock().head_asks, 1);
    assert_eq!(
        reach(&mut Round::default(), &second).await,
        Some(RelayReach::Heads(after))
    );
}

/// A record that states an op of its writer the relay has not got yet: the edit
/// is shown, the place stays, and the op is taken when it comes.
#[tokio::test]
async fn an_op_the_relay_has_not_got_yet_is_taken_when_it_comes() {
    let account = Account::of(2).await;
    let [reader, writer] = &account.devices[..] else {
        unreachable!()
    };
    let mut ops = write(writer, "One").await;
    let early = heads(&account.devices);
    ops.extend(write(writer, "Two").await);
    let relay = relay_with(record_of(writer, INBOX), early.clone());
    catches_up(reader, &relay).await;
    assert_eq!(titles(reader).await, ["One", "Two"]);
    assert_eq!(at(reader, writer), 0, "no more than it can vouch for");
    assert_eq!(missing(reader).await, 1);
    read(reader, &ops).await;
    assert_eq!(at(reader, writer), at(writer, writer));
    assert_eq!(missing(reader).await, 0);
    assert_eq!(titles(reader).await, ["One", "Two"]);
    assert_eq!(record_reach(reader), record_reach(writer));
}

fn record_reach(core: &Core) -> Option<Reach> {
    crate::engine::snapshot_reach(&record_of(core, INBOX), &INBOX)
}

/// A relay restored from a backup, or a new one the account moved to, had fewer
/// ops than an honest record states. The edits are all there, and the gap is one
/// the sync status counts, as long as the device that wrote them does not write
/// again. A rebuild of the projection keeps them too.
#[tokio::test]
async fn a_relay_that_lost_ops_leaves_a_gap_that_is_shown() {
    for moved in [false, true] {
        let account = Account::of(3).await;
        let [reader, writer, holder] = &account.devices[..] else {
            unreachable!()
        };
        let first = write(writer, "One").await;
        read(reader, &first).await;
        read(holder, &first).await;
        let backup = heads(&account.devices);
        read(holder, &write(writer, "Two").await).await;
        let known = if moved { HashMap::new() } else { backup };
        let relay = relay_with(record_of(holder, INBOX), known);
        catches_up(reader, &relay).await;
        for _ in 0..2 {
            assert_eq!(titles(reader).await, ["One", "Two"], "moved {moved}");
            assert_eq!(missing(reader).await, 1, "moved {moved}");
            reader.rebuild_projection().unwrap();
        }
        assert_eq!(at(reader, writer), 1);
        // The writer comes back, and its next op stands above what was lost.
        read(holder, &write(writer, "Three").await).await;
        let relay = relay_with(record_of(holder, INBOX), heads(&account.devices));
        assert_eq!(catches_up(reader, &relay).await, Recovery::Applied);
        assert_eq!(titles(reader).await, ["One", "Three", "Two"]);
        assert_eq!(missing(reader).await, 0, "moved {moved}");
        assert_eq!(at(reader, writer), at(writer, writer));
    }
}

/// A record with a side of a fork that the reader lacks states only places it has
/// (#1647), or lies about them as well. The side comes, and no place moves.
#[tokio::test]
async fn a_side_that_a_record_adds_moves_no_place() {
    for far in [0, 1, 1 << 62] {
        let mut account = Account::of(3).await;
        let (copy, _dir) = account.fork(1).await;
        let [reader, copied, holder] = &account.devices[..] else {
            unreachable!()
        };
        let one = write(copied, "One side").await;
        write(&copy, "The other").await;
        read(reader, &one).await;
        read(holder, &one).await;
        holder.join_fork(&record_of(&copy, INBOX)).unwrap();
        let record = holder.reclaimed_snapshot(&record_of(holder, INBOX), 1, |device, seq, _| {
            *seq += if *device == copied.device_id() {
                far
            } else {
                0
            };
        });
        let relay = relay_with(record, heads(&account.devices));
        let caught = catches_up(reader, &relay).await;
        assert_eq!(caught, Recovery::Failed("covered"), "by {far}");
        assert_eq!(titles(reader).await, ["One side", "The other"], "by {far}");
        assert_eq!(at(reader, copied), at(copied, copied), "by {far}");
        read(reader, &write(copied, "Later").await).await;
        let all = ["Later", "One side", "The other"];
        assert_eq!(titles(reader).await, all, "by {far}");
    }
}

/// A record of another history lies too. Its state is joined, the place of the other
/// device stays, and the reader's own moves as far as it was told.
#[tokio::test]
async fn a_lie_beside_a_fork_moves_the_readers_own_place_alone() {
    let mut account = Account::of(3).await;
    let (copy, _dir) = account.fork(1).await;
    let [reader, forked, liar] = &account.devices[..] else {
        unreachable!()
    };
    read(reader, &write(forked, "One side").await).await;
    read(liar, &write(&copy, "Other side").await).await;
    read(liar, &write(reader, "Its own").await).await;
    read(reader, &write(liar, "Of the liar").await).await;
    let ids = [reader, liar].map(|core| core.device_id());
    let lie = liar.reclaimed_snapshot(&record_of(liar, INBOX), 1, |device, seq, _| {
        if ids.contains(device) {
            *seq += 5;
        }
    });
    let places = [at(reader, reader), at(reader, liar)];
    let relay = relay_with(lie, heads(&account.devices));
    catches_up(reader, &relay).await;
    let all = ["Its own", "Of the liar", "One side", "Other side"];
    assert_eq!(titles(reader).await, all);
    assert_eq!(
        [at(reader, reader), at(reader, liar)],
        [places[0] + 5, places[1]]
    );
    read(reader, &write(liar, "Later").await).await;
    assert!(titles(reader).await.contains(&"Later".to_owned()));
    read(forked, &write(reader, "Next").await).await;
    assert_eq!(at(reader, reader), places[0] + 6);
    assert!(titles(forked).await.contains(&"Next".to_owned()));
}

/// A device that holds ops the relay lost, of a device that is gone, and a
/// compactor with a gap there. No record can close it, so the holder puts its own
/// back after the compactor's, once for each and no more. No edit leaves the pin.
#[tokio::test]
async fn a_gap_that_stays_costs_one_record_for_each_of_the_compactors() {
    let account = Account::of(3).await;
    let [compactor, holder, gone] = &account.devices[..] else {
        unreachable!()
    };
    read(holder, &write(gone, "Lost").await).await;
    read(holder, &write(compactor, "Kept").await).await;
    let mut known = heads(&account.devices);
    known.remove(&gone.device_id());
    let relay = relay_with(record_of(holder, INBOX), known);
    let mut last = Vec::new();
    for day in 0..28 {
        account.pass(DAY);
        for core in [compactor, holder] {
            core.compact_op_log().unwrap();
            let mut it = publisher(core, &relay);
            it.asked();
            it.tick(MetaRead::Whole).await;
            if it.asked().2 > 0 {
                last.push((day, core.device_id() == holder.device_id()));
            }
        }
        read(compactor, &write(holder, &format!("Day {day:02}")).await).await;
    }
    let held = titles(compactor).await;
    assert!(held.contains(&"Lost".to_owned()), "{held:?}");
    let by_holder = last.iter().filter(|(_, holder)| *holder).count();
    assert!(by_holder <= last.len() - by_holder, "{last:?}");
    let pinned = relay.lock().pinned.clone().unwrap();
    let reach = crate::engine::snapshot_reach(&pinned, &INBOX).unwrap();
    assert_eq!(reach.get(&gone.device_id()), Some(&1));
}

/// An account in which a device believed a lie before the rule: it skipped places
/// of its own, and drops what another writes. The other cannot write a record
/// above the hole.
async fn hit() -> Three {
    let mut it = Three::new().await;
    // The other is the one that can remove it, and pair.
    while it.other != it.account.founder {
        it = Three::new().await;
    }
    let (reader, other) = (it.core(it.reader), it.core(it.other));
    let lie = it.lie(&[it.reader, it.other], |n| n + 1000);
    reader.apply_stream_snapshot(&lie).unwrap();
    read(other, &write(reader, "Above the hole").await).await;
    read(reader, &write(other, "Dropped").await).await;
    assert!(!titles(reader).await.contains(&"Dropped".to_owned()));
    assert!(other.can_seal(INBOX).unwrap().is_some());
    assert!(missing(other).await > 0);
    it
}

/// The hole closes for the others with a record of the device that skipped. That
/// record says of the other what the lie said, so the other skips places too, and
/// loses nothing by it. That device itself is well again once it is removed and
/// paired anew, after that.
#[tokio::test]
async fn an_account_that_believed_a_lie_before_can_be_put_right() {
    let it = hit().await;
    let (reader, other) = (it.core(it.reader), it.core(it.other));
    let place = at(other, other);
    let relay = relay_with(record_of(reader, INBOX), heads(&it.account.devices));
    assert_eq!(catches_up(other, &relay).await, Recovery::Applied);
    let next = write(other, "Next").await;
    let skipped = at(other, other) - place - 1;
    assert!(0 < skipped && skipped <= OWN, "{skipped}");
    assert!(other.can_seal(INBOX).unwrap().is_none());

    revoke(other, reader).await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = repair_cfg(&it.account.clock, dir.path());
    let paired = behind_as(41, other, cfg).await;
    tell(other, &paired).await;
    paired
        .apply_stream_snapshot(&record_of(other, INBOX))
        .unwrap();
    read(&paired, &next).await;
    let all = ["Above the hole", "Dropped", "First", "First", "Next"];
    assert_eq!(titles(&paired).await, all);
}

/// Removed first, it takes the only record that closes the hole with it.
#[tokio::test]
async fn removing_a_device_does_not_close_a_hole_in_its_log() {
    let it = hit().await;
    let (reader, other) = (it.core(it.reader), it.core(it.other));
    revoke(other, reader).await;
    for _ in 0..60 {
        it.account.pass(DAY);
        other.compact_op_log().unwrap();
        assert!(other.can_seal(INBOX).unwrap().is_some());
    }
}
