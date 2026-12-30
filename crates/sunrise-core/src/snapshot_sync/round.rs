//! What the snapshot passes of one sync round share.

use std::collections::HashMap;
use std::time::Duration;

use sunrise_sync::{Transport, TransportError};

use crate::blob_transfer::RATE_LIMIT_WAIT_TOTAL;
use crate::core::Core;
use crate::engine::RelayReach;
use crate::snapshot_sync::blob_id_of;

/// The state of one round.
#[derive(Debug)]
pub(crate) struct Round {
    /// How much longer the round waits out the relay's rate limit.
    pub(crate) patience: Duration,
    /// How far the relay said it reaches, for each stream it was asked about, and
    /// the blob id of the record it was asked for.
    reach: HashMap<[u8; 16], (RelayReach, [u8; 16])>,
}

impl Default for Round {
    fn default() -> Self {
        Self {
            patience: RATE_LIMIT_WAIT_TOTAL,
            reach: HashMap::new(),
        }
    }
}

impl Round {
    /// How far `record`, fetched before this call, may be believed (ADR-0086
    /// §8). The relay is asked only where the record states a place this vault
    /// does not reach, and once a round for each stream.
    ///
    /// `None` where another record, read after that answer, goes past it. It may be
    /// true, since the relay can have taken more ops in between, so nothing of
    /// it is applied until a later round asks again.
    ///
    /// # Errors
    /// The relay's refusal, or no answer. The record is not to be applied then.
    /// Only a relay that says it has no such route is believed without one.
    pub(crate) async fn reach<T: Transport + ?Sized>(
        &mut self,
        core: &Core,
        transport: &mut T,
        stream: [u8; 16],
        record: &[u8],
    ) -> Result<Option<RelayReach>, TransportError> {
        let beyond = |reach: Option<&RelayReach>| {
            core.states_beyond(record, reach)
                .map_err(|e| TransportError::Protocol(e.to_string()))
        };
        let id = blob_id_of(record);
        if let Some((known, asked_for)) = self.reach.get(&stream) {
            // The relay answered after this one was fetched, so it had said all.
            let answered = *asked_for == id || !beyond(Some(known))?;
            return Ok(answered.then(|| known.clone()));
        }
        if !beyond(None)? {
            return Ok(Some(RelayReach::Heads(HashMap::new())));
        }
        let reach = match transport.relay_heads(&[stream]).await {
            Ok(mut heads) => RelayReach::Heads(heads.remove(&stream).unwrap_or_default()),
            Err(TransportError::Unsupported) => RelayReach::NoRoute,
            Err(e) => return Err(e),
        };
        self.reach.insert(stream, (reach.clone(), id));
        Ok(Some(reach))
    }
}
