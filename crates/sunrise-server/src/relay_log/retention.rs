//! Which frames one append deletes, and how much checking that may cost: the
//! decisions of retention, which both stores share.
//!
//! Before an op is deleted its signature is checked (ADR-0086 §6), under the
//! channel's lock and on SQLite the store's. An honest device costs one check,
//! because its highest op is checked first. An op with a bad signature costs one
//! each, and nothing refuses those when a device sends them in its own name, so a
//! channel full of them would hold the lock for minutes.
//!
//! So an append deletes in [`groups`], and stops once it has seen
//! [`MAX_BAD_CHECKS`] bad signatures and freed as many bytes as it added
//! ([`Swept::enough`]). The next append goes on from there. A frame is kept until
//! it is checked, so no claim is ever believed or dropped for want of time, and a
//! channel at its size bound does not grow.

/// How many bad signatures one append reads before it leaves the rest.
pub(crate) const MAX_BAD_CHECKS: u64 = 1024;

/// The most ops in a group of more than one frame.
const GROUP_OPS: u64 = 1024;

/// A frame in the log, without its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stored {
    pub(crate) id: i64,
    pub(crate) n_bytes: u64,
    pub(crate) created_ms: i64,
    pub(crate) n_ops: u64,
}

/// The frames of a channel that are past a bound, oldest first. `frames` is all
/// of them in id order.
///
/// By size, the oldest go until the rest fits. The newest frame is always kept,
/// mirroring the ring: a single frame larger than the whole budget is still
/// delivered rather than silently dropped on arrival.
pub(crate) fn past_bounds(frames: &[Stored], cutoff_ms: i64, max_bytes: u64) -> Vec<Stored> {
    let mut total: u64 = frames.iter().map(|f| f.n_bytes).sum();
    let mut by_size = 0;
    while total > max_bytes && by_size + 1 < frames.len() {
        total = total.saturating_sub(frames[by_size].n_bytes);
        by_size += 1;
    }
    let past = |(at, f): &(usize, &Stored)| *at < by_size || f.created_ms < cutoff_ms;
    let past = frames.iter().enumerate().filter(past);
    past.map(|(_, f)| *f).collect()
}

/// `frames` in runs that hold at most [`GROUP_OPS`] ops each, or one frame.
pub(crate) fn groups(frames: &[Stored]) -> Vec<&[Stored]> {
    let (mut out, mut start, mut ops) = (Vec::new(), 0, 0u64);
    for (at, frame) in frames.iter().enumerate() {
        ops = ops.saturating_add(frame.n_ops);
        if ops > GROUP_OPS && at > start {
            out.push(&frames[start..at]);
            (start, ops) = (at, frame.n_ops);
        }
    }
    if start < frames.len() {
        out.push(&frames[start..]);
    }
    out
}

/// What one append has deleted so far.
#[derive(Debug, Default)]
pub(crate) struct Swept {
    pub(crate) frames: u64,
    pub(crate) bytes: u64,
    /// The bad signatures it read.
    pub(crate) bad: u64,
}

impl Swept {
    /// Count the frames of `group` as deleted.
    pub(crate) fn add(&mut self, group: &[Stored]) {
        self.frames += group.len() as u64;
        self.bytes += group.iter().map(|f| f.n_bytes).sum::<u64>();
    }

    /// Whether an append of `added` bytes leaves the rest to the next one.
    pub(crate) const fn enough(&self, added: u64) -> bool {
        self.bad >= MAX_BAD_CHECKS && self.bytes >= added
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(id: i64, n_bytes: u64, created_ms: i64, n_ops: u64) -> Stored {
        Stored {
            id,
            n_bytes,
            created_ms,
            n_ops,
        }
    }

    fn ids(frames: &[Stored]) -> Vec<i64> {
        frames.iter().map(|f| f.id).collect()
    }

    #[test]
    fn either_bound_takes_a_frame_and_the_newest_stays() {
        let frames = [
            stored(1, 10, 5, 1),
            stored(2, 10, 9, 1),
            stored(3, 10, 4, 1),
            stored(4, 10, 9, 1),
        ];
        assert_eq!(ids(&past_bounds(&frames, 0, 40)), [0; 0]);
        assert_eq!(ids(&past_bounds(&frames, 5, 40)), [3]);
        assert_eq!(ids(&past_bounds(&frames, 5, 30)), [1, 3]);
        assert_eq!(ids(&past_bounds(&frames, 0, 1)), [1, 2, 3]);
    }

    #[test]
    fn a_group_is_bounded_by_its_ops_and_leaves_no_frame_out() {
        let frames = [
            stored(1, 1, 0, 1000),
            stored(2, 1, 0, 24),
            stored(3, 1, 0, 1),
            stored(4, 1, 0, 5000),
            stored(5, 1, 0, 0),
        ];
        let groups: Vec<_> = groups(&frames).into_iter().map(ids).collect();
        assert_eq!(groups, [vec![1, 2], vec![3], vec![4], vec![5]]);
        assert!(super::groups(&[]).is_empty());
    }

    #[test]
    fn an_append_stops_only_when_it_has_freed_what_it_added() {
        let swept = |bad, bytes| Swept {
            frames: 1,
            bytes,
            bad,
        };
        assert!(swept(MAX_BAD_CHECKS, 10).enough(10));
        assert!(!swept(MAX_BAD_CHECKS, 9).enough(10));
        assert!(!swept(MAX_BAD_CHECKS - 1, 10).enough(10));
    }
}
