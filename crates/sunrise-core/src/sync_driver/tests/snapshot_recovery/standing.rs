//! What a session makes of a relay that says otherwise than the vault which
//! devices are revoked (ADR-0086 §6).

use super::*;
use crate::relay_intents::{ReinstatementPass, RelayReinstatement};
use crate::relay_standing::Standing;
use std::collections::HashMap;
use sunrise_sync::{
    DeviceStanding, DeviceStandings, ReinstateOutcome, RevokeOutcome, ToldRevocation,
};

/// A relay's `devices` table, and how far its log of each device reaches.
#[derive(Default)]
struct Devices {
    revoked: HashSet<[u8; 16]>,
    heads: HashMap<[u8; 16], u64>,
    asked: usize,
    told: Vec<ToldRevocation>,
    reinstated: Vec<[u8; 16]>,
    fails: Option<fn() -> TransportError>,
    /// Does not take the revocation of this one.
    refuses: Option<[u8; 16]>,
}

#[async_trait]
impl Transport for Devices {
    async fn send_frame(&mut self, _frame: Vec<u8>) -> Result<(), TransportError> {
        Ok(())
    }
    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        Ok(None)
    }
    async fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
    async fn device_standings(
        &mut self,
        devices: &[[u8; 16]],
    ) -> Result<DeviceStandings, TransportError> {
        self.asked += 1;
        if let Some(fails) = self.fails {
            return Err(fails());
        }
        let standing = |id| {
            if self.revoked.contains(id) {
                DeviceStanding::Revoked
            } else {
                DeviceStanding::Active
            }
        };
        Ok(devices.iter().map(|id| (*id, standing(id))).collect())
    }
    async fn tell_revocation(&mut self, told: &ToldRevocation) -> Result<bool, TransportError> {
        self.told.push(*told);
        if self.refuses == Some(told.device_id) {
            return Err(unreachable());
        }
        let head = self.heads.get(&told.maker).copied().unwrap_or(0);
        if head > told.seen_seq {
            return Ok(false);
        }
        self.revoked.insert(told.device_id);
        Ok(true)
    }
    async fn revoke_device(
        &mut self,
        device_id: [u8; 16],
    ) -> Result<RevokeOutcome, TransportError> {
        self.revoked.insert(device_id);
        Ok(RevokeOutcome::Revoked)
    }
    async fn reinstate_device(
        &mut self,
        device_id: [u8; 16],
    ) -> Result<ReinstateOutcome, TransportError> {
        self.reinstated.push(device_id);
        self.revoked.remove(&device_id);
        Ok(ReinstateOutcome::Reinstated)
    }
}

/// The highest op of `of` in the vault-meta stream.
fn meta_head(of: &Core) -> u64 {
    let entries = of.sync_subscribe_entries().unwrap();
    let meta = entries.iter().find(|e| e.stream_id == META_STREAM).unwrap();
    let own = meta.cursors.iter().find(|c| c.device_id == of.device_id());
    own.unwrap().last_applied_seq
}

fn unreachable() -> TransportError {
    TransportError::Unavailable("relay down".into())
}

/// A device that did not make the revocation tells it for the one that did, once
/// the relay has replayed what it has, and once.
#[tokio::test]
async fn a_revocation_the_relay_forgot_is_told_for_the_device_that_made_it() {
    let it = revoked(Undone::Withdrawn).await;
    let mut relay = Devices::default();
    let mut standing = Standing::default();
    standing.see_to(&it.core, &mut relay, false, false).await;
    assert_eq!(relay.asked, 0, "not before the vault-meta stream is read");

    for _ in 0..3 {
        standing.see_to(&it.core, &mut relay, true, true).await;
    }
    assert_eq!(relay.asked, 1);
    let [told] = relay.told[..] else {
        panic!("{:?}", relay.told);
    };
    assert_eq!(told.device_id, it.writer.device_id());
    assert_eq!(told.device_key, Some(it.writer.device_signing_pub()));
    assert_eq!(told.maker, it.revoker.device_id());
    assert_eq!(told.revoked_by, it.revoker.device_signing_pub());
    assert_eq!(told.stream_id, META_STREAM);
    assert!(told.seen_seq > 0 && told.seen_seq < meta_head(&it.revoker));

    Standing::default()
        .see_to(&it.core, &mut relay, true, false)
        .await;
    assert_eq!(relay.asked, 2, "another session asks again");
    assert_eq!(relay.told.len(), 1, "and has nothing to tell");
}

/// The relay has the withdrawal, and this device has not read it. It is told that
/// it is behind, and after reading has nothing left to tell.
#[tokio::test]
async fn a_device_that_is_behind_undoes_no_withdrawal() {
    let it = revoked(Undone::Withdrawn).await;
    let mut relay = Devices::default();
    relay
        .heads
        .insert(it.revoker.device_id(), meta_head(&it.revoker));
    let mut standing = Standing::default();
    standing.see_to(&it.core, &mut relay, true, false).await;
    assert_eq!(relay.told.len(), 1);
    assert!(relay.revoked.is_empty());
    standing.see_to(&it.core, &mut relay, true, true).await;
    assert_eq!(relay.asked, 1, "not again before it has read more");

    it.read_the_rest().await;
    standing.see_to(&it.core, &mut relay, true, false).await;
    assert_eq!(relay.told.len(), 1);
    assert!(relay.revoked.is_empty());
}

/// The revoker's later ops arrived and its withdrawal did not. What lies above a
/// gap is not read as far as the relay is told, also once the gap was passed, and
/// neither is an op this build keeps and cannot apply.
#[tokio::test]
async fn an_op_that_is_missing_or_parked_is_not_counted_as_read() {
    let it = revoked(Undone::Withdrawn).await;
    let withdrawal = meta_head(&it.revoker);
    let name = |name: &str| sunrise_domain::ContextDraft {
        name: name.into(),
        ..Default::default()
    };
    let later = Command::CreateContext(name("Errands"));
    it.revoker.submit(later).await.unwrap();
    let ops = unsent(&it.revoker, META_STREAM);
    let above = |op: &&Vec<u8>| sunrise_crypto::decode_envelope(op).unwrap().seq > withdrawal;
    let above: Vec<_> = ops.iter().filter(above).collect();
    assert!(!above.is_empty());
    for op in above {
        it.core.apply_remote_all(op).await.unwrap();
    }
    let seen = |core: &Core| {
        let standings = core.standings().unwrap();
        standings.revoked[&it.writer.device_id()].seen_seq
    };
    let read = seen(&it.core);
    assert!(read > 0 && read < withdrawal, "{read} of {withdrawal}");
    // The log goes on past the gap after a time, and the withdrawal is still missing.
    it.core.set_compaction_policy(crate::CompactionPolicy {
        pass_gap_after_ms: 0,
        ..crate::CompactionPolicy::default()
    });
    it.core.compact_op_log().unwrap();
    acknowledged(&it.core);
    assert_eq!(it.core.can_seal(META_STREAM).unwrap(), None);
    assert_eq!(seen(&it.core), read, "past a gap");
    let mut relay = Devices::default();
    relay
        .heads
        .insert(it.revoker.device_id(), meta_head(&it.revoker));
    Standing::default()
        .see_to(&it.core, &mut relay, true, false)
        .await;
    assert_eq!((relay.told.len(), relay.revoked.len()), (1, 0));

    let parked = it.core.db().conn().execute(
        "INSERT INTO parked_ops SELECT op_id, 'unknown_kind', 'future.kind', 0, 1, 0
           FROM ops WHERE stream_id = ?1 AND device_id = ?2 AND seq = ?3",
        rusqlite::params![&META_STREAM[..], &it.revoker.device_id()[..], read - 1],
    );
    assert_eq!(parked.unwrap(), 1);
    assert_eq!(seen(&it.core), read - 2);

    // Somebody removes it once more here. That is this device's own word.
    revoke(&it.core, &it.writer).await;
    crate::relay_intents::drain(&it.core, &mut relay).await;
    assert_eq!(relay.revoked, HashSet::from([it.writer.device_id()]));
}

/// The relay forgot the withdrawal. The device that made it asks for the
/// reinstatement again, after the op that says so is at the relay.
#[tokio::test]
async fn a_withdrawal_the_relay_forgot_is_told_again_after_its_op() {
    let it = revoked(Undone::Withdrawn).await;
    let writer = it.writer.device_id();
    let pending = || it.revoker.relay_reinstatement_pending(&writer).unwrap();
    let mut relay = Devices::default();
    let mut standing = Standing::default();
    standing
        .send_queued(&it.revoker, &mut relay, ReinstatementPass::OwedAndRefused)
        .await;
    assert!(it.revoker.has_unsent(&META_STREAM));
    assert!(relay.reinstated.is_empty(), "its op is not there yet");
    acknowledged(&it.revoker);
    standing.see_to(&it.revoker, &mut relay, true, false).await;
    assert_eq!(pending(), RelayReinstatement::Clear);
    let before = relay.reinstated.len();

    relay.revoked.insert(writer);
    let mut standing = Standing::default();
    standing.see_to(&it.revoker, &mut relay, true, false).await;
    assert_eq!(relay.reinstated.len(), before + 1);
    assert!(relay.revoked.is_empty());
    assert_eq!(pending(), RelayReinstatement::Clear);
    assert!(relay.told.is_empty());
}

/// A frame does not repeat a question that failed, and the next tick does.
#[tokio::test]
async fn a_question_that_failed_is_asked_again_on_the_next_tick() {
    let it = revoked(Undone::Withdrawn).await;
    let mut relay = Devices {
        fails: Some(unreachable),
        ..Devices::default()
    };
    let mut standing = Standing::default();
    standing.see_to(&it.core, &mut relay, true, false).await;
    standing.see_to(&it.core, &mut relay, true, false).await;
    assert_eq!(relay.asked, 1);
    relay.fails = None;
    standing.see_to(&it.core, &mut relay, true, true).await;
    assert_eq!(relay.revoked, HashSet::from([it.writer.device_id()]));
}

/// A revocation the relay does not take does not keep the others from it.
#[tokio::test]
async fn one_that_is_refused_holds_up_no_other() {
    let it = revoked(Undone::Withdrawn).await;
    let (first, second) = (it.writer.device_id(), it.third.device_id());
    revoke(&it.revoker, &it.third).await;
    revoke(&it.revoker, &it.writer).await;
    acknowledged(&it.revoker);
    for refused in [first, second] {
        let mut relay = Devices {
            refuses: Some(refused),
            ..Devices::default()
        };
        let mut standing = Standing::default();
        standing.see_to(&it.revoker, &mut relay, true, false).await;
        let other = if refused == first { second } else { first };
        assert_eq!(relay.revoked, HashSet::from([other]));
        relay.refuses = None;
        standing.see_to(&it.revoker, &mut relay, true, true).await;
        assert_eq!(relay.revoked, HashSet::from([first, second]));
    }
}

/// A relay from before the question is asked once a session.
#[tokio::test]
async fn an_older_relay_is_asked_once() {
    let it = revoked(Undone::Withdrawn).await;
    let mut relay = Devices {
        fails: Some(|| TransportError::Unsupported),
        ..Devices::default()
    };
    let mut standing = Standing::default();
    for _ in 0..3 {
        standing.see_to(&it.core, &mut relay, true, true).await;
    }
    assert_eq!(relay.asked, 1);
}

/// A vault that knows of no revocation costs the relay nothing, nor does one of
/// a device that is itself revoked.
#[tokio::test]
async fn a_vault_with_nothing_to_say_asks_nothing() {
    let it = revoked(Undone::Withdrawn).await;
    it.read_the_rest().await;
    let mut relay = Devices::default();
    let mut standing = Standing::default();
    standing.see_to(&it.core, &mut relay, true, true).await;
    assert_eq!(relay.asked, 0);

    revoke(&it.third, &it.core).await;
    revoke(&it.third, &it.writer).await;
    read_meta(&it.third, &it.core).await;
    let mut standing = Standing::default();
    standing.see_to(&it.core, &mut relay, true, true).await;
    assert_eq!(relay.asked, 0);
}
