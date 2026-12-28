//! The queue of frames the pump owes the transport: how the outbox is cut into
//! op batches, what of the queue a turn sends, and what a refused send means for
//! the rest.

use std::collections::HashMap;
use std::time::Duration;

use sunrise_error::ErrorCode;
use sunrise_sync::{Transport, TransportError};

use super::frames::Outgoing;
use super::schedule::{Deadlines, Due, InflightBatch, MAX_RETRY_AFTER};
use crate::core::OutboxOp;

/// A frame [`send_pending`] could not hand over.
#[derive(Debug)]
pub(super) struct SendFailed {
    pub(super) error: TransportError,
    /// Whether it was an op batch, which is queued again.
    pub(super) of_batch: bool,
}

/// Take what the next turn sends out of `queue`: everything up to and with the
/// first op batch, or, while the batches are `held`, everything but them.
pub(super) fn turn_of(queue: &mut Vec<Outgoing>, held: bool) -> Vec<Outgoing> {
    let is_batch = |out: &Outgoing| matches!(out, Outgoing::Batch(_));
    if held {
        let (batches, turn) = std::mem::take(queue).into_iter().partition(is_batch);
        *queue = batches;
        return turn;
    }
    let end = queue.iter().position(is_batch);
    let rest = queue.split_off(end.map_or(queue.len(), |batch| batch + 1));
    std::mem::replace(queue, rest)
}

/// How long to hold the op batches after the relay refused one with `e`: the
/// `Retry-After` of its rate limit. `None` for any other refusal, and for one
/// that names no time, which is what the reconnect schedule is for.
pub(super) fn op_budget_wait(e: &TransportError) -> Option<Duration> {
    match e {
        TransportError::Server {
            code,
            retry_after: Some(wait),
            ..
        } if *code == ErrorCode::RateLimited.as_str() => {
            Some((*wait).clamp(Duration::from_secs(1), MAX_RETRY_AFTER))
        }
        _ => None,
    }
}

/// Hand every queued frame to the transport, in order.
///
/// A batch's retransmit deadline is armed here, from the clock reading after
/// its send returns, so the time a send spends blocked is not counted against
/// the ack it is waiting for. A batch that is no longer in flight has been
/// acked since it was queued, and there is nothing left to send for it.
///
/// A send that fails leaves every frame queued behind it in
/// `pending_sends`, for a caller that goes on with the session. The frame it
/// failed on is dropped, unless it is a batch's.
pub(super) async fn send_pending(
    transport: &mut dyn Transport,
    pending_sends: &mut Vec<Outgoing>,
    inflight: &mut HashMap<u64, InflightBatch>,
    deadlines: &Deadlines,
) -> Result<(), SendFailed> {
    let mut queue = std::mem::take(pending_sends).into_iter();
    while let Some(out) = queue.next() {
        let of_batch = matches!(out, Outgoing::Batch(_));
        let sent = match out {
            Outgoing::Frame(frame) => transport.send_frame(frame).await,
            Outgoing::Batch(batch_id) => {
                let Some(frame) = inflight.get(&batch_id).map(|b| b.frame.clone()) else {
                    continue;
                };
                let sent = transport.send_frame(frame).await;
                match sent {
                    Ok(()) => {
                        if let Some(batch) = inflight.get_mut(&batch_id) {
                            if let Due::AfterSend(delay) = batch.due_at {
                                batch.due_at = Due::At(deadlines.now() + delay);
                            }
                        }
                    }
                    // A batch is never dropped: its deadline is armed only
                    // by a send, so one dropped here would never be resent.
                    Err(_) => pending_sends.push(Outgoing::Batch(batch_id)),
                }
                sent
            }
        };
        if let Err(error) = sent {
            pending_sends.extend(queue);
            return Err(SendFailed { error, of_batch });
        }
    }
    Ok(())
}

/// The most envelope bytes in one `OpBatch`. The relay takes a request body of 2
/// MiB, in which they are base64, and a queue can be longer than that where a
/// device was offline for long or a relay lost what it had (ADR-0086).
pub(super) const BATCH_BYTES: usize = 1024 * 1024;

/// `ops`, in order, cut so that no batch is over [`BATCH_BYTES`] unless it is of
/// one op.
pub(super) fn in_batches(ops: Vec<OutboxOp>) -> Vec<Vec<OutboxOp>> {
    let mut batches: Vec<Vec<OutboxOp>> = Vec::new();
    let mut size = 0;
    for op in ops {
        size += op.1.len();
        match batches.last_mut() {
            Some(batch) if size <= BATCH_BYTES => batch.push(op),
            _ => {
                size = op.1.len();
                batches.push(vec![op]);
            }
        }
    }
    batches
}
