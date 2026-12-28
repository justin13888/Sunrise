//! Ops this vault knows it lacks and no gap was reported for (ADR-0086 §3).
//!
//! A relay that lost ops does not know it, so its replay ends as if whole. This
//! vault may know better: an op it holds names one it does not, or another
//! device's digest reaches further. What the relay cannot replay, a snapshot
//! record it pins can carry, once a device that held the ops has put one there
//! ([`super::rollback`]).

use std::collections::HashMap;
use std::time::Duration;

use sunrise_sync::Transport;

use super::{recover_within, GapRecovery, Recovery};
use crate::core::Core;

/// How long a stream's pin is left alone after it did not help. One that would
/// is pinned by another device, which nothing here is told of.
pub(super) const LOOK_EVERY_MS: u64 = 60 * 60_000;

/// When each stream's pin was last asked about for a hole, in this session.
pub(crate) type HoleLooks = HashMap<[u8; 16], u64>;

/// Read the pinned record of each stream this vault knows it lacks an op of,
/// once the relay has replayed it whole and without one. Returns whether a
/// record brought anything, so the session has to re-subscribe.
///
/// It never latches [`sunrise_sync::SyncState::Degraded`]: the relay did all it
/// was asked, and what is missing is counted in
/// [`crate::ChainIntegrity::wanted`].
pub(crate) async fn fill_holes<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    recovery: &mut GapRecovery,
    replayed: impl Fn(&[u8; 16]) -> bool,
    patience: &mut Duration,
) -> bool {
    let now_ms = core.now_ms();
    let mut filled = false;
    for stream in core.streams_with_holes() {
        // A gap the relay did report is `recover_gaps`' to close.
        if !replayed(&stream) || recovery.is_open(&stream) {
            continue;
        }
        let last = recovery.holes.get(&stream);
        if last.is_some_and(|at| now_ms.abs_diff(*at) < LOOK_EVERY_MS) {
            continue;
        }
        recovery.holes.insert(stream, now_ms);
        match recover_within(core, transport, stream, &mut recovery.tried, patience).await {
            Recovery::Applied => filled = true,
            // The same record may apply once what it waits for is here.
            Recovery::Deferred(_) => {
                recovery.tried.remove(&stream);
            }
            Recovery::NeedsUpdate | Recovery::Failed(_) | Recovery::Unchanged => {}
        }
    }
    filled
}
