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

/// The restores first: each is a file that could be on its way out.
async fn pass<T: Transport + ?Sized>(core: &Core, transport: &mut T) -> Result<(), SettleError> {
    core.note_removed_blobs()?;
    for back in core.returns_due()? {
        ask_back(core, transport, &back).await?;
    }
    for removal in core.removals_due()? {
        if core.still_removed(&removal)? {
            let_go(core, transport, &removal).await?;
        }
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
