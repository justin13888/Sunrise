//! `core-v0.2.0` as the tests play it: how that release chooses a Stream key,
//! what it refuses, and what it remembers having been sealed to whom.
//!
//! It keeps nothing about a key but the devices that delivered it. Its
//! `key_envelope_recipients` is a set here, since migration 0068 stopped using
//! that table.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;
use rusqlite::{Connection, Transaction};

use super::{Keychain, MAX_EPOCH_LEAP};
use crate::bytes::to16;

/// That release's `WRITABLE_KEY`: it asks who sent the key and nothing else.
pub(super) const WRITABLE: &str = "NOT EXISTS (
    SELECT 1 FROM stream_key_holders h
    JOIN device_read_bounds b ON b.device_id = h.holder_device_id
    WHERE h.stream_id = k.stream_id AND h.epoch = k.epoch AND h.key_id = k.key_id
      AND h.named_by = h.holder_device_id)";

/// `(stream, epoch, device)`.
type Sealed = ([u8; 16], u32, [u8; 16]);

#[derive(Default)]
pub(crate) struct OlderBuild {
    on: AtomicBool,
    /// The epochs it was told a device was sent.
    sealed: Mutex<BTreeSet<Sealed>>,
    /// The key ids of the envelopes to this device it refused for their epoch.
    refused: Mutex<BTreeSet<[u8; 8]>>,
}

impl Keychain {
    /// Act as `core-v0.2.0` from here on, or stop. What this vault was told so
    /// far, that release was told too.
    pub(crate) fn play_older_build(&self, conn: &Connection, on: bool) {
        self.older_build.on.store(on, Ordering::Relaxed);
        let mut stmt = conn
            .prepare("SELECT DISTINCT stream_id, epoch, holder_device_id FROM stream_key_holders")
            .unwrap();
        let told = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|row| {
                let (stream, epoch, device): (Vec<u8>, u32, Vec<u8>) = row.unwrap();
                (to16(&stream).unwrap(), epoch, to16(&device).unwrap())
            });
        self.older_build.sealed.lock().extend(told);
    }

    pub(crate) fn is_older_build(&self) -> bool {
        self.older_build.on.load(Ordering::Relaxed)
    }

    /// What it bundles: every key it would write under, at any epoch.
    pub(super) fn older_bundle_sql(&self) -> Option<String> {
        let sql = format!(
            "SELECT stream_id, epoch, key_id, 1, 1 FROM stream_keys k WHERE {WRITABLE}
             ORDER BY stream_id, rowid"
        );
        self.is_older_build().then_some(sql)
    }

    /// Whether it would refuse an envelope to this device for `epoch`, as too far
    /// above the highest it holds. Remembered, because it never asks again.
    pub(crate) fn refuses_leap(
        &self,
        tx: &Transaction<'_>,
        (stream_id, epoch): (&[u8; 16], u32),
        key_id: [u8; 8],
        to_me: bool,
    ) -> rusqlite::Result<bool> {
        let highest = self.max_epoch_tx(tx, stream_id)?.unwrap_or(0);
        let refuses = self.is_older_build() && epoch > highest.saturating_add(MAX_EPOCH_LEAP);
        if refuses && to_me {
            self.older_build.refused.lock().insert(key_id);
        }
        Ok(refuses)
    }

    pub(crate) fn refused_keys(&self) -> BTreeSet<[u8; 8]> {
        self.older_build.refused.lock().clone()
    }

    pub(crate) fn note_sealed(&self, stream_id: &[u8; 16], epoch: u32, device: &[u8; 16]) {
        let mut sealed = self.older_build.sealed.lock();
        sealed.insert((*stream_id, epoch, *device));
    }

    pub(crate) fn was_told_sealed(
        &self,
        stream_id: &[u8; 16],
        epoch: u32,
        device: &[u8; 16],
    ) -> bool {
        let sealed = self.older_build.sealed.lock();
        sealed.contains(&(*stream_id, epoch, *device))
    }

    /// The epoch it writes under: the highest held, and on the vault-meta stream
    /// the highest writable one where there is one.
    pub(super) fn older_live_epoch_tx(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
    ) -> rusqlite::Result<Option<u32>> {
        if *stream_id == crate::engine::META_STREAM {
            let sql = format!(
                "SELECT MAX(k.epoch) FROM stream_keys k WHERE k.stream_id = ? AND {WRITABLE}"
            );
            if let Some(found) = Self::epoch_query(tx, &sql, stream_id)? {
                return Ok(Some(found));
            }
        }
        self.max_epoch_tx(tx, stream_id)
    }
}
