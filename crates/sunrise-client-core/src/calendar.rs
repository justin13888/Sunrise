//! The calendar grid's arithmetic: which civil days it draws, where blocks go
//! on them, what a drag does, and the Resolve menu's **Merge**.
//!
//! A grid is drawn in epoch milliseconds, and every decision behind it is a
//! civil one: a day is 23 or 25 hours across a DST change, a week starts on
//! the `week_start` preference, a height on a column is a time on the clock
//! ([`ClockSpan`]), and a block dragged an hour keeps the kind of time it was.
//! The Apple app made each of these decisions in Swift (`CalendarModel`,
//! `BlockLayout`, `BlockDrag`); they are here so every client draws the same
//! grid.
//!
//! The overlap rule and the merged block's time kind stay the domain's
//! ([`sunrise_domain::overlaps`], [`sunrise_domain::merge_blocks`]).

use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use jiff::Span;
use sunrise_core::{Command, Core, CoreError, Query, QueryResult};
use sunrise_domain::planner::shift_with;
use sunrise_domain::{Block, BlockDraft, BlockPatch, SunriseTime, ValidationError, Weekday};
use sunrise_id::EntityRef;
use thiserror::Error;

use crate::civil::{instant, same_kind_at, seed_ms, stored_end, value_at, CivilError, TimeKind};
use crate::editor::{block_form, block_patch, keeps_kind_on_grid, series_patch, EditorError};

pub mod chip;
mod clock;

pub use clock::{
    clock_changes, clock_span, dragged_edge, drawn_range, dropped_start, snap, ClockChange,
    ClockChangeKind, ClockSpan, DragMode,
};

/// The kind a block drawn on the grid, or made by dropping a task on it, is
/// written as unless the user picks another: 09:00 in this zone, named
/// (`docs/02-domain/time-blocks.md`). A one-off block is a commitment in a
/// place; a habit that follows the user is a routine (ADR-0066 §1).
pub const NEW_BLOCK_KIND: TimeKind = TimeKind::Zoned;

/// Day or week.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarSpan {
    /// One civil day.
    Day,
    /// Seven civil days from the `week_start` preference.
    Week,
}

impl CalendarSpan {
    /// How many civil days the grid draws.
    #[must_use]
    pub const fn day_count(self) -> i32 {
        match self {
            Self::Day => 1,
            Self::Week => 7,
        }
    }
}

/// One civil day of the grid, as the half-open range `[start_ms, end_ms)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarDay {
    /// The date.
    pub date: Date,
    /// Its first instant in the reader's zone, epoch milliseconds.
    pub start_ms: i64,
    /// The next day's first instant: 23 or 25 hours on, across a DST change.
    pub end_ms: i64,
}

/// The days the grid draws for `span` around the instant `anchor_ms`.
///
/// A day grid draws the anchor's date; a week grid draws the seven days of
/// the week containing it that begins on `week_start`, which is the rule
/// `Query::WeekBlocks` uses ([`sunrise_domain::first_day_of_week`]), so the
/// columns and the blocks the query returned agree.
///
/// # Errors
/// [`CivilError`] when `anchor_ms` is no instant or a day falls off the
/// calendar.
pub fn calendar_days(
    anchor_ms: i64,
    span: CalendarSpan,
    week_start: &Weekday,
    reader: &TimeZone,
) -> Result<Vec<CalendarDay>, CivilError> {
    let anchor = instant(anchor_ms)?.to_zoned(reader.clone()).date();
    let first = match span {
        CalendarSpan::Day => anchor,
        CalendarSpan::Week => sunrise_domain::first_day_of_week(anchor, week_start),
    };
    (0..span.day_count())
        .map(|offset| {
            let date = add_days(first, offset)?;
            Ok(CalendarDay {
                date,
                start_ms: day_start_ms(date, reader)?,
                end_ms: day_start_ms(add_days(date, 1)?, reader)?,
            })
        })
        .collect()
}

/// The anchor moved by `direction` whole spans: civil days, so a week across
/// a DST change is seven days and not 168 hours, and the anchor keeps its
/// wall-clock time.
///
/// # Errors
/// [`CivilError`] when `anchor_ms` is no instant or the result falls off the
/// calendar.
pub fn step_anchor(
    anchor_ms: i64,
    span: CalendarSpan,
    direction: i32,
    reader: &TimeZone,
) -> Result<i64, CivilError> {
    let days = direction.saturating_mul(span.day_count());
    instant(anchor_ms)?
        .to_zoned(reader.clone())
        .checked_add(Span::new().days(days))
        .map(|z| z.timestamp().as_millisecond())
        .map_err(|_| CivilError::OutOfRange { ms: anchor_ms })
}

/// The start of something moved to `ms` on the grid, in the kind `stored` has.
///
/// The grid gives it a time of day, so an all-day value, one of a kind this
/// build cannot write and an absent one are written as a new block is
/// ([`NEW_BLOCK_KIND`]).
///
/// # Errors
/// [`CivilError::OutOfRange`] for milliseconds no timestamp holds.
pub fn moved_start(
    stored: Option<&SunriseTime>,
    ms: i64,
    reader: &TimeZone,
) -> Result<SunriseTime, CivilError> {
    let kept = match stored.filter(|t| keeps_kind_on_grid(t)) {
        Some(t) => same_kind_at(t, ms, reader)?,
        None => None,
    };
    kept.map_or_else(|| value_at(ms, NEW_BLOCK_KIND, reader), Ok)
}

/// A new block's draft from a range on the grid, both bounds in `kind`. The
/// block is never shorter than the range ([`stored_end`]).
///
/// # Errors
/// [`EditorError::EndNotAfterStart`] for an empty or backward range, and
/// [`EditorError::Time`] when a bound cannot be written.
pub fn new_block_draft(
    from_ms: i64,
    to_ms: i64,
    kind: TimeKind,
    stream_id: Option<EntityRef>,
    title: Option<String>,
    tasks: Vec<EntityRef>,
    reader: &TimeZone,
) -> Result<BlockDraft, EditorError> {
    if to_ms <= from_ms {
        return Err(EditorError::EndNotAfterStart);
    }
    Ok(BlockDraft {
        stream_id,
        starts_at: value_at(from_ms, kind, reader)?,
        ends_at: stored_end(&value_at(to_ms, kind, reader)?, to_ms, reader)?,
        title: title.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()),
        title_track_task: false,
        tasks,
    })
}

/// The patch a drag that moved or resized `block` to `[start_ms, end_ms)`
/// makes.
///
/// Only a bound that moved is sent, and it keeps its kind: a floating block
/// dragged an hour later stays floating, and a zoned one stays in its own
/// zone. An all-day block dragged onto a time is given one, so both its
/// bounds become zoned in the reader's zone; so does a kind this build does
/// not know, which the drag explicitly replaces. These are the block
/// editor's rules ([`crate::editor::block_patch`]) with the form untouched
/// but for the two times. A repeating block is moved with every event of its
/// series ([`series_patch`]).
///
/// # Errors
/// [`EditorError::EndNotAfterStart`] for an empty or backward range, and
/// [`EditorError::Time`] when a bound cannot be written.
pub fn moved_block_patch(
    block: &Block,
    start_ms: i64,
    end_ms: i64,
    reader: &TimeZone,
) -> Result<BlockPatch, EditorError> {
    let mut form = block_form(block, reader);
    form.starts_at_ms = start_ms;
    form.ends_at_ms = end_ms;
    if block.rrule.is_some() {
        return series_patch(block, block, &form, reader);
    }
    block_patch(block, &form, reader)
}

/// Where `block` ends when it moves to `start_ms` and keeps its length, epoch
/// milliseconds.
///
/// A block keeps its elapsed length. A repeating one keeps the length its
/// clock times say, which every other event has: 01:00 to 02:00 lasts two
/// hours on a night the hour repeats, and the series does not.
///
/// # Errors
/// [`CivilError`] when the start cannot be written or the end is no moment.
pub fn kept_end_ms(block: &Block, start_ms: i64, reader: &TimeZone) -> Result<i64, CivilError> {
    let elapsed = seed_ms(&block.ends_at, reader) - seed_ms(&block.starts_at, reader);
    if block.rrule.is_none() {
        return Ok(start_ms.saturating_add(elapsed));
    }
    let start = moved_start(Some(&block.starts_at), start_ms, reader)?;
    Ok(shift_with(&block.ends_at, &block.starts_at, &start, reader)
        .map_or(start_ms.saturating_add(elapsed), |end| {
            seed_ms(&end, reader)
        }))
}

/// A range on the grid, epoch milliseconds, half-open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridRange {
    /// Start.
    pub start_ms: i64,
    /// End.
    pub end_ms: i64,
}

/// One block placed on one day's column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacedBlock {
    /// The block.
    pub id: EntityRef,
    /// Its start, clamped to the column, epoch milliseconds.
    pub start_ms: i64,
    /// Its end, clamped to the column.
    pub end_ms: i64,
    /// Where the two are drawn down the column.
    pub clock: ClockSpan,
    /// Which column it takes among the blocks it overlaps, from 0.
    pub lane: u32,
    /// How many columns its cluster of overlapping blocks needs.
    pub lane_count: u32,
}

/// Where `blocks` go on the column `day`: [`place_spans`] with each bound
/// resolved in `reader`.
///
/// A block with a bound that has no instant there cannot be drawn and is left
/// out, rather than drawn at a stand-in time.
#[must_use]
pub fn place_blocks(blocks: &[Block], day: &CalendarDay, reader: &TimeZone) -> Vec<PlacedBlock> {
    let spans = blocks.iter().filter_map(|b| {
        Some(GridSpan {
            key: b.id,
            start_ms: b.starts_at.resolve_in(reader)?.as_millisecond(),
            end_ms: b.ends_at.resolve_in(reader)?.as_millisecond(),
        })
    });
    let window = GridRange {
        start_ms: day.start_ms,
        end_ms: day.end_ms,
    };
    place_spans(spans, window, reader)
        .into_iter()
        .map(|p| PlacedBlock {
            id: p.key,
            start_ms: p.start_ms,
            end_ms: p.end_ms,
            clock: p.clock,
            lane: p.lane,
            lane_count: p.lane_count,
        })
        .collect()
}

/// Something with a time on the grid, before it has a place: a block, a
/// planned task, a plan's preview of either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridSpan<K> {
    /// What the caller knows it by. Two spans that start together are ordered
    /// by it, so it must not depend on the order a query answered in.
    pub key: K,
    /// Start, epoch milliseconds.
    pub start_ms: i64,
    /// End.
    pub end_ms: i64,
}

/// One [`GridSpan`] placed on one day's column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacedSpan<K> {
    /// The span's key.
    pub key: K,
    /// Its start, clamped to the column, epoch milliseconds.
    pub start_ms: i64,
    /// Its end, clamped to the column.
    pub end_ms: i64,
    /// Where the two are drawn down the column.
    pub clock: ClockSpan,
    /// Which lane it takes among what it overlaps, from 0.
    pub lane: u32,
    /// How many lanes its cluster needs: it is drawn `1 / lane_count` of the
    /// column wide.
    pub lane_count: u32,
}

/// Where everything timed goes on the column covering `day`, blocks and
/// planned tasks alike, in one set of lanes.
///
/// A span is on the column when it overlaps it (half-open, so one ending at
/// midnight is not on the next day) and is clamped to it, so one running in
/// from yesterday is drawn from the top.
///
/// Overlapping spans share the width and nothing else does: they are split
/// into runs that overlap **transitively** (A overlaps B and B overlaps C
/// puts all three in one run, even when A and C do not touch), and each takes
/// the first lane whose last occupant has finished, so back-to-back spans
/// reuse a lane. A span nothing overlaps is alone in its run and has the
/// column to itself. Ordered by where they are drawn, then key.
///
/// What overlaps is judged on the clock, where the spans are drawn, and not on
/// the timeline: the two passes through an hour the clocks repeat are drawn in
/// one place, so a span in each shares the width although neither is on while
/// the other is.
#[must_use]
pub fn place_spans<K: Ord>(
    spans: impl IntoIterator<Item = GridSpan<K>>,
    day: GridRange,
    reader: &TimeZone,
) -> Vec<PlacedSpan<K>> {
    let mut spans: Vec<PlacedSpan<K>> = spans
        .into_iter()
        .filter(|s| s.end_ms > day.start_ms && s.start_ms < day.end_ms)
        .filter_map(|s| {
            let on_day = GridRange {
                start_ms: s.start_ms.max(day.start_ms),
                end_ms: s.end_ms.min(day.end_ms),
            };
            Some(PlacedSpan {
                key: s.key,
                start_ms: on_day.start_ms,
                end_ms: on_day.end_ms,
                clock: clock_span(on_day, day, reader).ok()?,
                lane: 0,
                lane_count: 1,
            })
        })
        .collect();
    spans.sort_by(|a, b| {
        (a.clock.top_ms, a.start_ms)
            .cmp(&(b.clock.top_ms, b.start_ms))
            .then_with(|| a.key.cmp(&b.key))
    });

    let mut placed = Vec::with_capacity(spans.len());
    let mut cluster: Vec<PlacedSpan<K>> = Vec::new();
    let mut cluster_end = i64::MIN;
    for span in spans {
        if !cluster.is_empty() && span.clock.top_ms >= cluster_end {
            pack(std::mem::take(&mut cluster), &mut placed);
            cluster_end = i64::MIN;
        }
        cluster_end = cluster_end.max(span.clock.bottom_ms);
        cluster.push(span);
    }
    pack(cluster, &mut placed);
    placed
}

/// Greedy lane packing of one transitively-overlapping run.
fn pack<K>(mut cluster: Vec<PlacedSpan<K>>, out: &mut Vec<PlacedSpan<K>>) {
    let mut lane_ends: Vec<i64> = Vec::new();
    for span in &mut cluster {
        let clock = span.clock;
        let lane = lane_ends
            .iter()
            .position(|end| *end <= clock.top_ms)
            .unwrap_or_else(|| {
                lane_ends.push(clock.bottom_ms);
                lane_ends.len() - 1
            });
        lane_ends[lane] = clock.bottom_ms;
        span.lane = u32::try_from(lane).unwrap_or(u32::MAX);
    }
    let lane_count = u32::try_from(lane_ends.len()).unwrap_or(u32::MAX);
    out.extend(
        cluster
            .into_iter()
            .map(|span| PlacedSpan { lane_count, ..span }),
    );
}

/// Why a merge did not happen. A merge is one commit, so nothing of it is
/// ever left half done.
#[derive(Debug, Error)]
pub enum MergeError {
    /// The union does not validate: in practice two or more bound tasks and
    /// no title on either block.
    #[error(transparent)]
    Invalid(#[from] ValidationError),
    /// A block named is not in the vault (deleted elsewhere, or another
    /// vault's id), or is not a block.
    #[error("no block {0}")]
    NotABlock(EntityRef),
    /// The vault refused the read or the write.
    #[error("{source}")]
    Core {
        /// What the core said.
        source: CoreError,
    },
}

/// The command that merges `a` and `b`, once their union is known to
/// validate in `reader`: [`Command::MergeBlocks`], which creates the union
/// and tombstones both originals as one commit (ADR-0065 §6), so no replica
/// ever shows the union beside an original or the originals gone with no
/// union (`docs/02-domain/time-blocks.md` §Conflicts).
///
/// # Errors
/// [`ValidationError`] when the union does not validate.
pub fn merge_command(a: &Block, b: &Block, reader: &TimeZone) -> Result<Command, MergeError> {
    sunrise_domain::merge_blocks(a, b, reader)?;
    Ok(Command::MergeBlocks { a: a.id, b: b.id })
}

/// Merge the blocks `a` and `b` in `core`, read in `reader`: one call for
/// the Resolve menu's **Merge**, submitting [`merge_command`]. Returns the
/// merged block.
///
/// # Errors
/// [`MergeError`]. Nothing is written unless all of the merge is.
pub async fn merge_blocks(
    core: &Core,
    a: EntityRef,
    b: EntityRef,
    reader: &TimeZone,
) -> Result<EntityRef, MergeError> {
    let first = read_block(core, a).await?;
    let second = read_block(core, b).await?;
    let merge = merge_command(&first, &second, reader)?;
    Ok(core
        .submit(merge)
        .await
        .map_err(|source| MergeError::Core { source })?
        .entity)
}

/// One block, read from the vault.
async fn read_block(core: &Core, id: EntityRef) -> Result<Block, MergeError> {
    match core.query(Query::EntityById(id)).await {
        Ok(QueryResult::Blocks(mut rows)) if rows.len() == 1 => Ok(rows
            .pop()
            .map(|r| r.block)
            .ok_or(MergeError::NotABlock(id))?),
        Ok(_) => Err(MergeError::NotABlock(id)),
        Err(source) => Err(MergeError::Core { source }),
    }
}

/// The first instant of `date` in `reader`.
fn day_start_ms(date: Date, reader: &TimeZone) -> Result<i64, CivilError> {
    reader
        .to_zoned(date.to_datetime(Time::midnight()))
        .map(|z| z.timestamp().as_millisecond())
        .map_err(|_| out_of_range(date))
}

/// `date` moved `days` on.
fn add_days(date: Date, days: i32) -> Result<Date, CivilError> {
    date.checked_add(Span::new().days(days))
        .map_err(|_| out_of_range(date))
}

/// The domain's out-of-range error for a date.
fn out_of_range(date: Date) -> CivilError {
    CivilError::Unresolvable(sunrise_domain::Unresolvable::OutOfRange {
        value: date.to_string(),
    })
}

#[cfg(test)]
mod tests;
