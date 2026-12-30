//! How far a record's frontier is believed (ADR-0086 §8).
//!
//! A frontier entry says that the record's state has every op of a device
//! through a place. A reader raises its floor there: it never applies an op of
//! that device below it again, and never signs one of its own there. An entry
//! that says too much therefore hides later edits, or leaves a hole in the
//! reader's own log. The writer's signature does not rule that out, since a
//! device that was removed, or a member that lies, signs too.
//!
//! An op reaches another device through the relay, which says how far its log of
//! each device goes and takes from a device only that device's ops. So an entry
//! counts as far as that. One above it moves no floor and no cursor: the state
//! and the ops of the record are joined, and the place is noted as one its
//! writer says is missing here, as from a digest.
//!
//! A place of the reader's own is believed without the relay as well, up to
//! [`UNREADABLE_LEAP`] above its last. A vault and a relay put back from backups
//! of one moment agree, so nothing here shows that places were used since but a
//! peer's record, and signing one of those again loses the edit for the peers.
//! A lie then makes the reader skip places, which its next record closes for the
//! others.

use std::collections::{BTreeSet, HashMap};

use rusqlite::Transaction;
use sunrise_storage::Db;

use super::pin::cursor;
use super::{in_tx, parse, Record};
use crate::engine::restored::UNREADABLE_LEAP;
use crate::engine::{Engine, EngineError};

/// The highest place a record may state. An op has to fit above it, and SQLite
/// holds no number past `i64::MAX`.
pub(super) const MAX_PLACE: u64 = i64::MAX as u64 - (1 << 32);

/// What the relay said of how far its log of a stream reaches. Asked after the
/// record in hand was fetched, so that it counts every op the record can.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RelayReach {
    /// The highest `seq` it has had of each device. One left out had none.
    Heads(HashMap<[u8; 16], u64>),
    /// It has no such route, and said so. A record is believed about the other
    /// devices as before there was one.
    NoRoute,
}

impl Engine {
    /// Whether `record` states a place this replica does not reach, and that
    /// `reach` does not vouch for where it is given. Bytes that are no record
    /// state none.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn states_beyond(
        &self,
        db: &mut Db,
        record: &[u8],
        reach: Option<&RelayReach>,
    ) -> Result<bool, EngineError> {
        let Ok(rec) = parse(record) else {
            return Ok(false);
        };
        let nothing = RelayReach::Heads(HashMap::new());
        let reach = reach.unwrap_or(&nothing);
        in_tx(db, |tx| Ok(!self.beyond(tx, &rec, reach)?.is_empty()))
    }

    /// The devices whose place in `rec` is above what this replica holds and
    /// above what `reach` vouches for. This device's own is not, up to as far
    /// above its last as a restore may skip.
    pub(super) fn beyond(
        &self,
        tx: &Transaction<'_>,
        rec: &Record,
        reach: &RelayReach,
    ) -> rusqlite::Result<BTreeSet<[u8; 16]>> {
        let me = self.keychain.device_id();
        let mut beyond = BTreeSet::new();
        for e in &rec.entries {
            let vouched = match reach {
                RelayReach::Heads(heads) => heads.get(&e.device).copied().unwrap_or(0),
                RelayReach::NoRoute if e.device == me => 0,
                RelayReach::NoRoute => u64::MAX,
            };
            let vouched = if e.device == me {
                let last = self.next_seq_tx(tx, &rec.stream_id)? - 1;
                vouched.max(last.saturating_add(UNREADABLE_LEAP))
            } else {
                vouched
            };
            if e.floor.seq > vouched && e.floor.seq > cursor(tx, &rec.stream_id, &e.device)? {
                beyond.insert(e.device);
            }
        }
        Ok(beyond)
    }
}
