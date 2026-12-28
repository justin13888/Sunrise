//! Telling a relay again which devices are revoked, when it has forgotten
//! ([ADR-0086](../../../docs/11-adr/0086-a-device-gives-a-relay-back-what-it-lost.md) §6).
//!
//! A revocation reaches the relay once, from the device that made it
//! ([`crate::relay_intents`]). A relay put back from a backup taken before that
//! serves the revoked device again. So every session asks the relay once what it
//! makes of the devices this vault knows to be revoked, and of those this device
//! let back in, and tells it only where it says otherwise. A vault that never
//! revoked a device asks nothing.
//!
//! | The vault says | The relay says | |
//! |---|---|---|
//! | revoked | it serves the device, or knows of none | any device tells it again, naming who revoked it |
//! | let back in by this device | revoked | the reinstatement is queued again ([`crate::relay_intents`]) |
//!
//! # Order
//!
//! A revocation told again must not undo a withdrawal, and two facts keep it
//! from that. The question waits until the relay has replayed the vault-meta
//! stream, so this vault has read what the relay has. And the relay takes the
//! revocation only while it has no newer op of the device that made it
//! ([`Transport::tell_revocation`]). For the second to hold, a withdrawal's op
//! has to reach the relay before its reinstatement does, which is what
//! [`Standing::reinstate`] waits for.
//!
//! What is asked changes when a revocation or a withdrawal is read, and is asked
//! again then. It is what puts right a reinstatement that crossed with another
//! device's revocation: whoever reads that revocation finds the device served,
//! and tells the relay.

use sunrise_sync::{DeviceStanding, ToldRevocation, Transport, TransportError};

use crate::bytes::hex_short;
use crate::core::{Core, CoreError};
use crate::engine::{Standings, META_STREAM};
use crate::relay_intents::{drain, drain_reinstatements, ReinstatementPass};

/// A session's account of what the relay makes of the account's devices.
#[derive(Debug, Default)]
pub(crate) struct Standing {
    /// What the relay was last asked about.
    asked: Option<Asked>,
    /// The reinstatements to send once the withdrawals have reached the relay.
    reinstate: Option<ReinstatementPass>,
}

#[derive(Debug)]
struct Asked {
    about: Standings,
    /// An op of this device's in the vault-meta stream was still to be sent.
    unsent: bool,
    /// The relay has read further than this vault of a device that revoked one.
    behind: bool,
    /// The question or what followed from it failed.
    failed: bool,
}

impl Asked {
    /// Whether `now` is worth asking about after this.
    fn is_stale(&self, now: &Standings, unsent: bool, on_tick: bool) -> bool {
        let same = if self.behind {
            self.about == *now
        } else {
            let without_seqs = |it: &Standings| {
                let mut it = it.clone();
                it.revoked.values_mut().for_each(|made| made.seen_seq = 0);
                it
            };
            without_seqs(&self.about) == without_seqs(now)
        };
        !same || (self.unsent && !unsent) || (self.failed && on_tick)
    }
}

impl Standing {
    /// Send the relay what is queued for it: the revocations at once, and the
    /// reinstatements `pass` selects once nothing of the vault-meta stream is
    /// unsent.
    pub(crate) async fn send_queued<T: Transport + ?Sized>(
        &mut self,
        core: &Core,
        transport: &mut T,
        pass: ReinstatementPass,
    ) {
        drain(core, transport).await;
        // A pass that is still waiting selects no less than a later one.
        self.reinstate.get_or_insert(pass);
        self.reinstate(core, transport).await;
    }

    async fn reinstate<T: Transport + ?Sized>(&mut self, core: &Core, transport: &mut T) {
        if self.reinstate.is_none() || core.has_unsent(&META_STREAM) {
            return;
        }
        if let Some(pass) = self.reinstate.take() {
            drain_reinstatements(core, transport, pass).await;
        }
    }

    /// Ask the relay what it makes of the devices this vault knows something of,
    /// if that has not been asked yet, and tell it where it is wrong.
    ///
    /// `replayed` is whether the relay has replayed the vault-meta stream in
    /// this session, and `on_tick` whether a failure may be tried again.
    pub(crate) async fn see_to<T: Transport + ?Sized>(
        &mut self,
        core: &Core,
        transport: &mut T,
        replayed: bool,
        on_tick: bool,
    ) {
        if on_tick {
            self.reinstate.get_or_insert(ReinstatementPass::Owed);
        }
        self.reinstate(core, transport).await;
        if !replayed {
            return;
        }
        let Ok(about) = core.standings() else {
            return;
        };
        let unsent = core.has_unsent(&META_STREAM);
        let stale = |asked: &Asked| asked.is_stale(&about, unsent, on_tick);
        if !self.asked.as_ref().is_none_or(stale) {
            return;
        }
        let mut asked = Asked {
            about,
            unsent,
            behind: false,
            failed: false,
        };
        match put_right(core, transport, &mut asked).await {
            Ok(true) => {
                self.reinstate.get_or_insert(ReinstatementPass::Owed);
                self.reinstate(core, transport).await;
            }
            // A relay from before the question serves whom it serves, as ever.
            Ok(false) | Err(TransportError::Unsupported) => {}
            Err(e) => {
                asked.failed = true;
                tracing::warn!(
                    ev = "sync.device.standing_unknown",
                    err_code = "SYNC_NETWORK_UNAVAILABLE",
                    err_kind = "transient",
                    retryable = true,
                    cause = %e,
                    "the relay did not say or take which devices are revoked; it is asked again"
                );
            }
        }
        self.asked = Some(asked);
    }
}

/// Ask, and tell the relay of each revocation it does not act on. Returns whether
/// a reinstatement was queued again. One the relay does not take keeps none of
/// the others from it.
async fn put_right<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    asked: &mut Asked,
) -> Result<bool, TransportError> {
    let about = asked.about.clone();
    let ids: Vec<[u8; 16]> = about
        .revoked
        .keys()
        .chain(&about.withdrawn)
        .copied()
        .collect();
    if ids.is_empty() {
        return Ok(false);
    }
    let local = |e: CoreError| TransportError::Protocol(e.to_string());
    let (mut queued, mut failed) = (false, None);
    let answers = transport.device_standings(&ids).await?;
    for (device, made) in &about.revoked {
        if answers.get(device) == Some(&DeviceStanding::Revoked) {
            continue;
        }
        // The sends before this one waited for the network, and a withdrawal
        // may have been made here meanwhile.
        if core.standings().map_err(local)?.revoked.get(device) != Some(made) {
            continue;
        }
        let Some(maker_key) = core.signing_key_of(&made.by).map_err(local)? else {
            continue;
        };
        let device_key = core.signing_key_of(device).map_err(local)?;
        if device_key.is_none() && answers.get(device) == Some(&DeviceStanding::Unknown) {
            // Neither of them has anything of it to refuse.
            continue;
        }
        let told = ToldRevocation {
            device_id: *device,
            device_key,
            revoked_by: maker_key,
            revoked_at_ms: made.at_ms,
            stream_id: META_STREAM,
            maker: made.by,
            seen_seq: made.seen_seq,
        };
        match transport.tell_revocation(&told).await {
            Ok(true) => tracing::warn!(
                ev = "sync.device.revoke_told_again",
                subject_h = hex_short(device),
                "the relay served a revoked device, as one restored from a backup does; it has \
                 been told again"
            ),
            Ok(false) => {
                asked.behind = true;
                tracing::warn!(
                    ev = "sync.device.revoke_behind",
                    subject_h = hex_short(device),
                    "the relay serves a revoked device, and has ops of the device that revoked \
                     it which this one has not read; it is told again when they are, or by that \
                     device"
                );
            }
            Err(e) => failed = Some(e),
        }
    }
    for device in &about.withdrawn {
        if answers.get(device) == Some(&DeviceStanding::Revoked) {
            queued |= core.queue_reinstatement_again(device).map_err(local)?;
        }
    }
    // The queue has what was found, and the failure is said and tried again.
    failed.map_or(Ok(queued), Err)
}
