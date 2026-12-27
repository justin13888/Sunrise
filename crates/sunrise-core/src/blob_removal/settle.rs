//! A pass over the removals and the returns, one request to the relay each.

use sunrise_sync::{SyncState, Transport, TransportError};

use super::{Removal, Return};
use crate::blob_upload::refuses_this;
use crate::bytes::hex_short;
use crate::core::{Core, CoreError};

/// Record what has been removed, ask back what was restored, and see to what
/// is due: the relay's copy, and this device's.
///
/// Does nothing in a session that is not `Live`: see the module docs. Every
/// step is one the next pass repeats if this one was cut off after it.
/// `Err(())` means the transport has no blob API.
pub(crate) async fn settle_removals<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
) -> Result<(), ()> {
    if core.sync_state() != SyncState::Live {
        return Ok(());
    }
    core.erase_removed_shared_files().await;
    match pass(core, transport).await {
        Ok(()) => Ok(()),
        Err(SettleError::Transport(TransportError::Unsupported)) => Err(()),
        Err(e) => {
            tracing::warn!(
                ev = "sync.blob.erase_failed",
                err_code = "SYNC_NETWORK_UNAVAILABLE",
                err_kind = "transient",
                retryable = true,
                cause = %e,
                "a removed file could not be erased yet; the next pass tries again"
            );
            Ok(())
        }
    }
}

/// What stopped a pass over the removals.
#[derive(Debug, thiserror::Error)]
enum SettleError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error(transparent)]
    Core(#[from] CoreError),
}

/// The restores first: each is a file that could be on its way out. Then that
/// they are told, before the removals, of which there can be thousands.
async fn pass<T: Transport + ?Sized>(core: &Core, transport: &mut T) -> Result<(), SettleError> {
    let settled = core.nothing_to_settle()?;
    if !settled {
        while core.look_at_changed_blobs()? {
            tokio::task::yield_now().await;
        }
        while core.witness_removals()? {
            tokio::task::yield_now().await;
        }
        let mut after = [0; 16];
        while let Some(page) = core.returns_due(&mut after)? {
            for back in page {
                ask_back(core, transport, &back).await?;
            }
        }
    }
    if core.owes_the_relay_word() {
        tell(core, transport).await?;
    }
    if settled {
        return Ok(());
    }
    let asks = !core.knows_it_is_behind()?;
    let mut after = [0; 16];
    while let Some(page) = asks
        .then(|| core.removals_due(&mut after))
        .transpose()?
        .flatten()
    {
        for removal in page {
            if core.still_removed(&removal)? {
                let_go(core, transport, &removal).await?;
            }
        }
    }
    Ok(core.note_settled(asks)?)
}

/// Say that the relay knows of everything this device restored, if it does.
///
/// The relay's time comes first and the look second, so that a restore made
/// while the word is on its way is not covered by it.
async fn tell<T: Transport + ?Sized>(core: &Core, transport: &mut T) -> Result<(), SettleError> {
    let now_ms = core.wall_ms();
    let said = async {
        // Not worth a request while there is something to send.
        if !core.has_told_everything()? {
            return Ok(false);
        }
        let as_of_ms = transport.blob_restores_told(None).await?;
        if !core.has_told_everything()? {
            return Ok(false);
        }
        transport.blob_restores_told(Some(as_of_ms)).await?;
        Ok::<_, SettleError>(true)
    };
    match said.await {
        Ok(true) => {
            core.removals().has_told(now_ms);
            core.sync_live().set_relay_keeps_files(false);
        }
        Err(SettleError::Transport(e)) if is_about_the_blob(&e) => {
            tracing::warn!(
                ev = "sync.blob.restores_untold",
                err_code = "SYNC_OP_INVALID",
                err_kind = "permanent",
                retryable = false,
                cause = %e,
                "the relay is too old to let a removed file go; it keeps every one"
            );
            core.removals().could_not_tell(now_ms);
            core.sync_live().set_relay_keeps_files(true);
        }
        // The next pass looks again, for the ack this one lacked; or it is a
        // loopback that carries blobs and has no removals to settle.
        Ok(false) | Err(SettleError::Transport(TransportError::Unsupported)) => {}
        Err(e) => return Err(e),
    }
    Ok(())
}

async fn ask_back<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    back: &Return,
) -> Result<(), SettleError> {
    let answer = match back.relay_id {
        None => None,
        Some(relay_id) => match transport.blob_restore(&relay_id).await {
            Ok(answer) => Some(answer),
            Err(e) if is_about_the_blob(&e) => {
                put_off(&back.blob_id, &e);
                return Ok(core.put_return_off(back)?);
            }
            Err(e) => return Err(e.into()),
        },
    };
    Ok(core.settle_return(back, answer)?)
}

async fn let_go<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    removal: &Removal,
) -> Result<(), SettleError> {
    let now_ms = i64::try_from(core.now_ms()).unwrap_or(i64::MAX);
    let Some((relay_id, request)) = removal.request(now_ms) else {
        return Ok(core.erase_if_removed(removal)?);
    };
    match transport.blob_delete(&relay_id, &request).await {
        Ok(answer) => {
            tracing::info!(
                ev = "sync.blob.erase_requested",
                blob_h = hex_short(&removal.blob_id),
                "the relay was asked to reclaim a removed file"
            );
            Ok(core.note_relay_removal(removal, &answer)?)
        }
        Err(e) if is_about_the_blob(&e) => {
            put_off(&removal.blob_id, &e);
            Ok(core.put_removal_off(removal)?)
        }
        Err(e) => Err(e.into()),
    }
}

/// Whether the relay refused this one request, as one that does not know it
/// does, rather than being out of reach, busy or closed to this device.
fn is_about_the_blob(e: &TransportError) -> bool {
    match e {
        TransportError::Server { .. } => refuses_this(e),
        TransportError::Protocol(_) => true,
        _ => false,
    }
}

fn put_off(blob_id: &[u8; 16], cause: &TransportError) {
    tracing::warn!(
        ev = "sync.blob.erase_failed",
        err_code = "SYNC_OP_INVALID",
        err_kind = "permanent",
        retryable = false,
        blob_h = hex_short(blob_id),
        cause = %cause,
        "the relay would not answer for a removed file; it is kept, and asked about again later"
    );
}
