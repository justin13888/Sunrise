//! The places a device never used (ADR-0079, ADR-0086 §4).
//!
//! A device whose restore could not read the vault it replaced goes on
//! [`UNREADABLE_LEAP`] above every `seq` it knows it used, and never signs the
//! places between. A replica cannot be sent them, so its contiguous prefix of
//! that device ends below them for good, and a `Subscribe` from the end of the
//! prefix fetches every op above them again, each time.
//!
//! The op above a leap says that it is one: it names no predecessor, which only
//! a device that does not hold it leaves out, and no other gap is as wide. The
//! prefix still ends below the gap, since a prefix is what a digest and a
//! snapshot record state. Only what the relay is asked for goes past it, until
//! the gap is old enough to be passed ([`super::passed`]).
//!
//! A peer that holds the op above a leap was sent it, and the relay sends the
//! ops of a device in order, so it has been sent whatever the relay has below.
//! The device that leapt wrote that op itself, and what its restore lost may
//! still be on the relay. It asks from the end of its prefix until a replay
//! from there has ended.

use rusqlite::{params, Connection};
use sunrise_crypto::decode_envelope;
use sunrise_storage::Db;

use super::ids::i64_of;
use super::passed::is_leap;
use super::restored::UNREADABLE_LEAP;
use super::{Engine, EngineError};

/// The least distance across a gap that is a leap. A device leaps from the
/// highest `seq` its restored copy knew of, and may have used more than that, so
/// the gap a peer sees is a little less than [`UNREADABLE_LEAP`] wide. Half of
/// one is still more ops than a device writes in years.
const LEAST_LEAP: u64 = UNREADABLE_LEAP / 2;

fn u64_of(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}

/// Whether the op of `device` held at `seq`, with none below it down to
/// `below`, is the first after a leap.
pub(super) fn leapt(
    conn: &Connection,
    stream_id: &[u8; 16],
    device: &[u8; 16],
    below: u64,
    seq: u64,
) -> rusqlite::Result<bool> {
    if seq - below < LEAST_LEAP {
        return Ok(false);
    }
    let envelope: Vec<u8> = conn.query_row(
        "SELECT envelope FROM ops WHERE stream_id = ?1 AND device_id = ?2 AND seq = ?3",
        params![&stream_id[..], &device[..], i64_of(seq)],
        |r| r.get(0),
    )?;
    Ok(decode_envelope(&envelope).is_ok_and(|env| env.prev_hash.is_none()))
}

/// Where a `Subscribe` may start for `device`, whose contiguous prefix held here
/// ends at `prefix`: the end of the run above each leap that follows it, as far
/// as nothing says that an op is missing on the way. Also how many leaps those
/// are.
///
/// It is worked out each time and kept nowhere. A digest that names an op below
/// a leap, or a key that is still to come, brings the start back down, and the
/// relay is asked for everything past the prefix again.
fn past_leaps(
    conn: &Connection,
    stream_id: &[u8; 16],
    device: &[u8; 16],
    prefix: u64,
) -> rusqlite::Result<(u64, u64)> {
    let (mut at, mut leaps) = (prefix, 0);
    loop {
        let next: Option<i64> = conn.query_row(
            "SELECT MIN(seq) FROM ops WHERE stream_id = ?1 AND device_id = ?2 AND seq > ?3",
            params![&stream_id[..], &device[..], i64_of(at)],
            |r| r.get(0),
        )?;
        let Some(next) = next.map(u64_of) else { break };
        if !leapt(conn, stream_id, device, at, next)? {
            break;
        }
        let missing: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM chain_expected
                             WHERE stream_id = ?1 AND device_id = ?2 AND seq > ?3 AND seq < ?4)
                 OR EXISTS (SELECT 1 FROM chain_claims
                             WHERE stream_id = ?1 AND device_id = ?2 AND seq > ?3 AND seq < ?4)
                 OR EXISTS (SELECT 1 FROM deferred_ops WHERE stream_id = ?1)",
            params![&stream_id[..], &device[..], i64_of(at), i64_of(next)],
            |r| r.get(0),
        )?;
        if missing {
            break;
        }
        // The end of the run that starts there.
        let end: i64 = conn.query_row(
            "SELECT MIN(o.seq) FROM ops o
              WHERE o.stream_id = ?1 AND o.device_id = ?2 AND o.seq >= ?3
                AND NOT EXISTS (SELECT 1 FROM ops n
                                 WHERE n.stream_id = o.stream_id AND n.device_id = o.device_id
                                   AND n.seq = o.seq + 1)",
            params![&stream_id[..], &device[..], i64_of(next)],
            |r| r.get(0),
        )?;
        (at, leaps) = (u64_of(end), leaps + 1);
    }
    Ok((at, leaps))
}

impl Engine {
    /// The cursors a `Subscribe` to `stream_id` names: the end of each device's
    /// contiguous prefix, or of the run above it where what is between is a leap
    /// ([`past_leaps`]). `unasked` is this device, where the relay has yet to
    /// replay what it has of its own below a leap.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn subscribe_cursors(
        db: &Db,
        stream_id: &[u8; 16],
        unasked: Option<[u8; 16]>,
    ) -> Result<Vec<([u8; 16], u64)>, EngineError> {
        let conn = db.conn();
        let mut out = Vec::new();
        for (device, prefix) in prefixes(conn, stream_id)? {
            let from = if unasked == Some(device) {
                prefix
            } else {
                past_leaps(conn, stream_id, &device, prefix)?.0
            };
            out.push((device, from));
        }
        Ok(out)
    }
}

/// Each device whose ops of `stream_id` this replica holds, with the end of the
/// prefix. A device it holds nothing contiguous of ends at 0.
fn prefixes(conn: &Connection, stream_id: &[u8; 16]) -> rusqlite::Result<Vec<([u8; 16], u64)>> {
    let mut stmt = conn.prepare(
        "SELECT device_id, last_applied_seq FROM sync_cursors WHERE stream_id = ?1
         UNION ALL
         SELECT DISTINCT o.device_id, 0 FROM ops o WHERE o.stream_id = ?1
           AND NOT EXISTS (SELECT 1 FROM sync_cursors c
                            WHERE c.stream_id = o.stream_id AND c.device_id = o.device_id)",
    )?;
    let rows = stmt.query_map([&stream_id[..]], |r| {
        Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?))
    })?;
    rows.filter_map(|row| {
        row.map(|(device, seq)| {
            let device = <[u8; 16]>::try_from(device.as_slice()).ok()?;
            Some((device, u64_of(seq)))
        })
        .transpose()
    })
    .collect()
}

/// How many leaps this replica holds an op above, over every stream.
pub(super) fn count(db: &Db) -> Result<u64, EngineError> {
    let conn = db.conn();
    // Those a record or the wait was passed over are kept as such.
    let passed: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM chain_expected WHERE {}",
            is_leap("op_hash")
        ),
        [],
        |r| r.get(0),
    )?;
    let mut leaps = u64_of(passed);
    for stream in Engine::held_streams(db)? {
        // Almost no stream has an op this far up, and an index says so.
        let far: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM ops WHERE stream_id = ?1 AND seq > ?2)",
            params![&stream[..], i64_of(LEAST_LEAP)],
            |r| r.get(0),
        )?;
        if !far {
            continue;
        }
        for (device, prefix) in prefixes(conn, &stream)? {
            leaps += past_leaps(conn, &stream, &device, prefix)?.1;
        }
    }
    Ok(leaps)
}
