//! The removals in the replica of a Stream somebody shared with this account
//! (#1581), a few at a time.
//!
//! Nobody is asked, and one clock decides: what is erased is a copy, which this
//! device downloads again if the file comes back while its owner's relay has it,
//! and which nobody can restore the file from. So a clock that is wrong costs a
//! download.

use rusqlite::{params, Connection};
use sunrise_storage::{BlobStore, Db};

use super::look::{look_at_noted, witness};
use super::{erase, is_current, removals_where, removed_sql, Forks, Removal, AT_ONCE};
use crate::core::CoreError;

/// Bring what `replica` records of a few removed blobs up to date. `true` when
/// there may be more.
pub(crate) fn note_removals(replica: &mut Db, now_ms: i64) -> Result<bool, CoreError> {
    Ok(look_at_noted(replica, now_ms)? == AT_ONCE
        || witness(replica.conn(), now_ms)?
        || end_returned(replica)?)
}

/// The owner's devices tell the relay what came back. Here it only ends the
/// removal.
fn end_returned(replica: &mut Db) -> Result<bool, CoreError> {
    let page = format!("SELECT blob_id FROM blob_returns ORDER BY blob_id LIMIT {AT_ONCE}");
    let ended = replica.with_tx(|tx| {
        tx.execute(
            &format!(
                "DELETE FROM blob_removals WHERE blob_id IN ({page}) AND NOT {}",
                removed_sql("blob_removals.blob_id")
            ),
            [],
        )?;
        tx.execute(
            &format!("DELETE FROM blob_returns WHERE blob_id IN ({page})"),
            [],
        )
    })?;
    Ok(ended == AT_ONCE)
}

/// The next few removals on record in the replica `conn` reads whose file is not
/// erased here. `after` is where the last call got to; `None` is the end.
pub(crate) fn next_removals(
    conn: &Connection,
    after: &mut [u8; 16],
    forks: Forks,
) -> Result<Option<Vec<Removal>>, CoreError> {
    let page = removals_where(
        conn,
        "r.blob_id > ?1 AND r.erased_at_ms IS NULL",
        params![&after[..]],
        forks,
    )?;
    let Some(last) = page.last() else {
        return Ok(None);
    };
    *after = last.blob_id;
    Ok(Some(page))
}

/// Erase from `store` the copy of the file of `removal`, unless `replica` has
/// learned since that it is not removed any more.
pub(crate) fn erase_copy(
    replica: &mut Db,
    store: &BlobStore,
    removal: &Removal,
    forks: Forks,
    now_ms: i64,
) -> Result<(), CoreError> {
    if is_current(replica.conn(), removal, forks)? {
        erase(replica, store, &removal.blob_id, now_ms)?;
    }
    Ok(())
}
