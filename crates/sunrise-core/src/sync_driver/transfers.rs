//! Attachment bytes beside the session, not inside it.
//!
//! A file can take minutes over a slow link, and the session's transport is
//! `&mut`: while a chunk was in flight on it, no op was sent and no frame was
//! read. So a session asks its transport for others of the same kind
//! ([`Transport::blob_channel`]) and runs the transfers on those, as futures
//! the pump polls when it has nothing else to do. Being futures of the
//! session's own task, they end with it, at most one chunk each short of where
//! they were.
//!
//! There are two lanes, one each way, so that a long upload does not hold up
//! the download somebody is watching. Each does a pass whenever it is kicked,
//! and also while something waits out a retry delay, then says it is done
//! with that kick, which is what [`Core::attachment_transfers_settled`]
//! waits for.
//!
//! A transport with no second connection to give, which in this workspace is
//! an in-process loopback, carries the transfers itself, one bounded drain per
//! kick.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use sunrise_sync::Transport;

use super::BoxTransport;
use crate::blob_transfer::Lane;
use crate::core::Core;

/// The longest a lane sleeps while something waits out a retry delay.
const RETRY_POLL: Duration = Duration::from_secs(5);

/// The shortest such sleep, for a download somebody is watching.
const REQUEST_POLL: Duration = Duration::from_millis(500);

/// A session's transfers.
pub(super) struct Transfers<'a> {
    core: &'a Core,
    lanes: Option<Pin<Box<dyn Future<Output = ()> + Send + 'a>>>,
}

impl<'a> Transfers<'a> {
    /// The transfers of a session on `transport`, whose requests present
    /// `bearer` in place of the credential it was dialled with.
    pub(super) fn open(core: &'a Core, transport: &dyn Transport, bearer: Option<&str>) -> Self {
        let channel = || transport.blob_channel(bearer);
        let lanes = channel().zip(channel()).map(|(up, down)| {
            core.transfers().lanes_opened();
            Box::pin(async move {
                tokio::join!(lane(core, up, Lane::Up), lane(core, down, Lane::Down));
            }) as Pin<Box<dyn Future<Output = ()> + Send + 'a>>
        });
        Self { core, lanes }
    }

    /// There may be something to transfer.
    pub(super) async fn kick(&mut self, transport: &mut dyn Transport) {
        if self.lanes.is_some() {
            self.core.transfers().wake();
        } else {
            crate::blob_sync::drain(self.core, transport).await;
        }
    }

    /// Move bytes, for as long as this is polled. Never resolves.
    pub(super) async fn run(&mut self) {
        if let Some(lanes) = &mut self.lanes {
            lanes.await;
        }
        std::future::pending::<()>().await;
    }
}

/// One direction's transfers, a pass per ask.
async fn lane(core: &Core, mut transport: BoxTransport, which: Lane) {
    let signals = core.transfers();
    loop {
        let asked = signals.asked();
        let supported = match which {
            Lane::Up => crate::blob_sync::up_pass(core, transport.as_mut()).await,
            Lane::Down => crate::blob_sync::down_pass(core, transport.as_mut()).await,
        }
        .is_ok();
        signals.finished(which, asked);
        let retry = async {
            match (supported, retry_after(core, which)) {
                (true, Some(wait)) => tokio::time::sleep(wait).await,
                _ => std::future::pending().await,
            }
        };
        tokio::select! {
            () = signals.asked_since(asked) => {}
            () = retry => {}
        }
    }
}

/// How long until `which` should look again without being asked, or `None`
/// when nothing it does is waiting.
fn retry_after(core: &Core, which: Lane) -> Option<Duration> {
    match which {
        Lane::Up => {
            let lost = core.relay_files().next_ms(core.now_ms());
            let lost = Duration::from_millis(lost).max(RETRY_POLL);
            let waiting = core.uploads_waiting().ok()?;
            Some(if waiting { RETRY_POLL } else { lost })
        }
        Lane::Down => {
            if core.fetches_requested().ok()? {
                return Some(REQUEST_POLL);
            }
            core.transfers()
                .next_retry_ms(core.now_ms())
                .map(|ms| Duration::from_millis(ms).max(REQUEST_POLL))
        }
    }
}
