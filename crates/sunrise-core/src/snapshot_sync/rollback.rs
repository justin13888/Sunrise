//! A relay that lost ops it had acknowledged, as one restored from a backup
//! has ([ADR-0086](../../../../docs/11-adr/0086-a-device-gives-a-relay-back-what-it-lost.md)).
//!
//! Once a session, before anything is sent in it, the driver asks how far the
//! relay's log reaches and compares ([`Rollback::compare`]). What this device
//! wrote is queued again, and goes out with the outbox. What it can only bring
//! back in a snapshot record is left here, and [`Rollback::repair`] pins one
//! once the relay has those ops, through the repair ADR-0084 describes.
//!
//! It is once a session because the log of a relay cannot go back under one:
//! putting a backup in place takes a restart, which ends every session.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use sunrise_sync::{Transport, TransportError};

use super::holes::LOOK_EVERY_MS;
use super::pins::{note_failed, pin_does, repair_pin, Pass, PinEnd, Withheld};
use crate::bytes::hex_short;
use crate::core::{Core, MetaRead};
use crate::engine::Reach;
use crate::events::RelayRepair;
use crate::sync_driver::SyncShared;

/// The streams the relay lost ops of, and has not got them back yet.
#[derive(Debug, Default)]
pub(crate) struct Rollback {
    open: BTreeMap<[u8; 16], Open>,
}

#[derive(Debug)]
struct Open {
    /// What [`SyncShared::note_relay_lost`] answered: what this session found
    /// lost, and what those before it did that ended before a pin reached it.
    lost: Reach,
    /// When the pin was kept as it is, so that a repair waits for what it was
    /// kept for. Another device may pin a better one meanwhile, and nothing here
    /// is told of that, so it is looked at again after [`LOOK_EVERY_MS`].
    kept_at_ms: Option<u64>,
    /// Whether the pin was found not to carry what was lost, and that said.
    told: bool,
}

impl Rollback {
    /// Ask the relay how far its log of each of `streams` reaches, and queue
    /// again what this device sent it that is no longer there.
    ///
    /// A relay older than the question is taken at its word, as before it.
    ///
    /// # Errors
    /// The relay's refusal, or no answer. Nothing may be sent then: an op sent
    /// now would stand above what the relay lost, and hide it for good.
    pub(crate) async fn compare<T: Transport + ?Sized>(
        core: &Core,
        shared: &SyncShared,
        transport: &mut T,
        streams: &HashSet<[u8; 16]>,
    ) -> Result<Self, TransportError> {
        let mut asked: Vec<_> = streams.iter().copied().collect();
        asked.sort_unstable();
        let heads = match transport.relay_heads(&asked).await {
            Ok(heads) => heads,
            Err(TransportError::Unsupported) => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut open = BTreeMap::new();
        for stream in asked {
            let none = std::collections::HashMap::new();
            let lag = core
                .relay_lag(stream, heads.get(&stream).unwrap_or(&none))
                .map_err(|e| TransportError::Protocol(e.to_string()))?;
            // An earlier session may have found the relay behind and ended
            // before it was whole. What only a record brings back is still
            // looked for in one, though the heads no longer show it.
            if lag.requeued > 0 || !lag.lost.is_empty() {
                core.relay_files().ask_now();
            }
            let lost = shared.note_relay_lost(stream, lag.lost);
            if lag.requeued == 0 && lost.is_empty() && !shared.relay_repair_is_open(&stream) {
                continue;
            }
            if lag.requeued > 0 {
                tracing::warn!(
                    ev = "sync.relay.rolled_back",
                    stream_h = hex_short(&stream),
                    n_ops = lag.requeued,
                    "the relay lost ops it had acknowledged; this device sends its own again"
                );
                shared.note_relay_behind(stream, RelayRepair::Sending);
            }
            open.insert(
                stream,
                Open {
                    lost,
                    kept_at_ms: None,
                    told: false,
                },
            );
        }
        if let Ok(pending) = core.sync_pending() {
            shared.set_pending(pending);
        }
        Ok(Self { open })
    }

    /// See to each stream the relay is behind on: once it has every op this
    /// device can send, a record is pinned that carries the rest, unless the
    /// one pinned does. Returns whether reading a pinned record taught this
    /// vault anything.
    ///
    /// It comes before this device publishes a record of its own. That one would
    /// carry what was lost too, and the pin would be whole with nobody told.
    ///
    /// Nothing at all in a session that found the relay whole. All of it waits
    /// out the relay's rate limit for as long as `patience` lasts.
    pub(crate) async fn repair<T: Transport + ?Sized>(
        &mut self,
        core: &Core,
        shared: &SyncShared,
        transport: &mut T,
        withheld: &mut Withheld,
        meta: MetaRead,
        patience: &mut Duration,
    ) -> bool {
        let mut pass = Pass {
            learned: false,
            patience,
        };
        let due: Vec<_> = self.open.keys().copied().collect();
        for stream in due {
            let Some(it) = self.open.get_mut(&stream) else {
                continue;
            };
            let unsent = core.has_unsent(&stream);
            if core.waits_for_pin(&stream) || (unsent && (it.told || it.lost.is_empty())) {
                continue;
            }
            let rests = it
                .kept_at_ms
                .is_some_and(|at| core.now_ms().abs_diff(at) < LOOK_EVERY_MS);
            if rests && !core.kept_pin_is_due(&stream, withheld, meta) {
                continue;
            }
            let lost = it.lost.clone();
            let end = if lost.is_empty() {
                Ok(PinEnd::Pinned)
            } else {
                let reaches = |core: &Core, blob| core.pin_reaches(stream, blob, &lost);
                match pin_does(core, transport, stream, &mut pass, reaches).await {
                    Ok(true) if unsent => {
                        it.lost.clear();
                        shared.note_relay_lost_is_pinned(&stream);
                        continue;
                    }
                    Ok(true) => Ok(PinEnd::Pinned),
                    Ok(false) => {
                        it.told = true;
                        if it.kept_at_ms.is_none() {
                            shared.note_relay_behind(stream, RelayRepair::Sending);
                        }
                        if unsent {
                            continue;
                        }
                        repair_pin(core, transport, stream, meta, withheld, &mut pass).await
                    }
                    Err(e) => Err(e),
                }
            };
            match end {
                Ok(PinEnd::Pinned) => {
                    self.open.remove(&stream);
                    shared.note_relay_restored(stream);
                }
                Ok(PinEnd::Kept) => {
                    it.kept_at_ms = Some(core.now_ms());
                    shared.note_relay_behind(stream, RelayRepair::Stuck);
                }
                Ok(PinEnd::Unsent) => {}
                Ok(PinEnd::Raced) => core.note_pin_failed(stream),
                Err(TransportError::Unsupported) => {
                    self.open.remove(&stream);
                    shared.note_relay_behind(stream, RelayRepair::Stuck);
                }
                Err(e) => note_failed(core, stream, &e),
            }
        }
        pass.learned
    }
}
