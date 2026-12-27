//! The calendar grid, lowered onto [`sunrise_client_core::calendar`].
//!
//! Which civil days a day or week grid draws, the block value a drag or a
//! drop writes, where blocks sit in lanes, what a snap and a drag do, and the
//! Resolve menu's **Merge** as one call. None of it is computed here.
//!
//! Two of the client layer's names are already taken by the Apple app's own
//! types (`CalendarSpan`, `BlockDragMode`), and the generated Swift is
//! compiled into that module, so the records here are named
//! [`CalendarGridSpan`] and [`BlockDragGesture`].
//!
//! `tz` is an IANA zone name; an unknown one is [`BindingError::BadTime`],
//! never UTC (ADR-0066 §3).

use sunrise_client_core::calendar::{
    self, CalendarDay, CalendarSpan, ClockChangeKind, ClockSpan, DragMode, GridRange,
};
use sunrise_domain::{SunriseTime, Weekday};
use sunrise_id::EntityRef;

use crate::dto::{BlockDraftIn, BlockEdit, BlockGridRow, BlockItem, TimeValue};
use crate::editing::{block_edit, civil_error, editor_error, zone};
use crate::{BindingError, SunriseCore};
use sunrise_client_core::civil::TimeKind;

/// Day or week. See [`sunrise_client_core::calendar::CalendarSpan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CalendarGridSpan {
    /// One civil day.
    Day,
    /// Seven civil days from the `week_start` preference.
    Week,
}

impl From<CalendarGridSpan> for CalendarSpan {
    fn from(s: CalendarGridSpan) -> Self {
        match s {
            CalendarGridSpan::Day => Self::Day,
            CalendarGridSpan::Week => Self::Week,
        }
    }
}

/// Which end of a block a drag holds. See
/// [`sunrise_client_core::calendar::DragMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum BlockDragGesture {
    /// Both ends: the block keeps its length.
    Move,
    /// The end only: the block keeps its start.
    ResizeEnd,
}

impl From<BlockDragGesture> for DragMode {
    fn from(g: BlockDragGesture) -> Self {
        match g {
            BlockDragGesture::Move => Self::Move,
            BlockDragGesture::ResizeEnd => Self::ResizeEnd,
        }
    }
}

/// One civil day of the grid, `[start_ms, end_ms)`: 23 or 25 hours across a
/// DST change. See [`sunrise_client_core::calendar::CalendarDay`].
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct CalendarDayBounds {
    /// The date.
    pub date: jiff::civil::Date,
    /// Its first instant, epoch milliseconds.
    pub start_ms: i64,
    /// The next day's first instant.
    pub end_ms: i64,
}

impl From<CalendarDay> for CalendarDayBounds {
    fn from(d: CalendarDay) -> Self {
        Self {
            date: d.date,
            start_ms: d.start_ms,
            end_ms: d.end_ms,
        }
    }
}

impl From<CalendarDayBounds> for CalendarDay {
    fn from(d: CalendarDayBounds) -> Self {
        Self {
            date: d.date,
            start_ms: d.start_ms,
            end_ms: d.end_ms,
        }
    }
}

/// A range on the grid, epoch milliseconds, half-open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct BlockBounds {
    /// Start.
    pub start_ms: i64,
    /// End.
    pub end_ms: i64,
}

impl From<GridRange> for BlockBounds {
    fn from(r: GridRange) -> Self {
        Self {
            start_ms: r.start_ms,
            end_ms: r.end_ms,
        }
    }
}

impl From<BlockBounds> for GridRange {
    fn from(b: BlockBounds) -> Self {
        Self {
            start_ms: b.start_ms,
            end_ms: b.end_ms,
        }
    }
}

/// A stretch of a day's column, each end a time on the clock in milliseconds
/// from midnight, `0` to 24 hours. See
/// [`sunrise_client_core::calendar::ClockSpan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ClockBounds {
    /// The upper end.
    pub top_ms: i64,
    /// The lower end.
    pub bottom_ms: i64,
}

impl From<ClockSpan> for ClockBounds {
    fn from(c: ClockSpan) -> Self {
        Self {
            top_ms: c.top_ms,
            bottom_ms: c.bottom_ms,
        }
    }
}

/// A stretch of a column the clocks skip or repeat. See
/// [`sunrise_client_core::calendar::ClockChange`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ClockChangeItem {
    /// Whether both passes of a repeated hour are drawn here; otherwise no
    /// moment of the day is.
    pub repeated: bool,
    /// The times on the clock it covers.
    pub clock: ClockBounds,
}

/// One block placed on a day's column. See
/// [`sunrise_client_core::calendar::PlacedBlock`].
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct BlockPlacement {
    /// The block.
    pub block: EntityRef,
    /// Start, clamped to the column.
    pub start_ms: i64,
    /// End, clamped to the column.
    pub end_ms: i64,
    /// Where the two are drawn down the column.
    pub clock: ClockBounds,
    /// Its column among the blocks it overlaps, from 0.
    pub lane: u32,
    /// How many columns its overlapping run needs.
    pub lane_count: u32,
}

/// The days a grid of `span` draws around the instant `anchor_ms`, a week
/// starting on `week_start` (the rule `WeekBlocks` uses).
#[uniffi::export]
pub fn calendar_days(
    anchor_ms: i64,
    span: CalendarGridSpan,
    week_start: Weekday,
    tz: String,
) -> Result<Vec<CalendarDayBounds>, BindingError> {
    calendar::calendar_days(anchor_ms, span.into(), &week_start, &zone(&tz)?)
        .map(|days| days.into_iter().map(CalendarDayBounds::from).collect())
        .map_err(civil_error)
}

/// The anchor moved by `direction` whole spans, in civil days.
#[uniffi::export]
pub fn calendar_step(
    anchor_ms: i64,
    span: CalendarGridSpan,
    direction: i32,
    tz: String,
) -> Result<i64, BindingError> {
    calendar::step_anchor(anchor_ms, span.into(), direction, &zone(&tz)?).map_err(civil_error)
}

/// The start of something moved to `ms` on the grid, in the kind `stored` has.
/// An all-day value, one of an unknown kind and an absent one take the grid's
/// default, a `Zoned` time in `tz`. An end is never written this way: a block
/// intent works its own out, and a form's goes through
/// [`crate::editing::block_editor_edit`].
#[uniffi::export]
pub fn moved_start_value(
    stored: Option<TimeValue>,
    ms: i64,
    tz: String,
) -> Result<TimeValue, BindingError> {
    let stored = stored.map(SunriseTime::from);
    calendar::moved_start(stored.as_ref(), ms, &zone(&tz)?)
        .map(|v| TimeValue::from(&v))
        .map_err(civil_error)
}

/// The draft for a block drawn on the grid or made by dropping tasks on it,
/// both bounds in `kind` (`TimeKind::Zoned` is the grid's default). An end in
/// the second pass of a repeated hour is stored where that hour finishes, so
/// the block is never shorter than the range.
#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn grid_block_draft(
    from_ms: i64,
    to_ms: i64,
    kind: TimeKind,
    stream_id: EntityRef,
    title: Option<String>,
    tasks: Vec<EntityRef>,
    tz: String,
) -> Result<BlockDraftIn, BindingError> {
    let home = sunrise_domain::home_stream(Some(stream_id));
    let d = calendar::new_block_draft(from_ms, to_ms, kind, home, title, tasks, &zone(&tz)?)
        .map_err(editor_error)?;
    Ok(BlockDraftIn::from(&d))
}

/// The edit a drag that moved or resized `block` to `[start_ms, end_ms)`
/// makes: only the bound that moved, in the kind it already had.
#[uniffi::export]
pub fn moved_block_edit(
    block: BlockItem,
    start_ms: i64,
    end_ms: i64,
    tz: String,
) -> Result<BlockEdit, BindingError> {
    calendar::moved_block_patch(&block.to_domain(), start_ms, Some(end_ms), &zone(&tz)?)
        .map(block_edit)
        .map_err(editor_error)
}

/// Where `rows` go on the column `day`, in lanes.
#[uniffi::export]
pub fn lay_out_blocks(
    rows: Vec<BlockGridRow>,
    day: CalendarDayBounds,
    tz: String,
) -> Result<Vec<BlockPlacement>, BindingError> {
    let blocks: Vec<_> = rows.iter().map(|r| r.block.to_domain()).collect();
    Ok(
        calendar::place_blocks(&blocks, &CalendarDay::from(day), &zone(&tz)?)
            .into_iter()
            .map(|p| BlockPlacement {
                block: p.id,
                start_ms: p.start_ms,
                end_ms: p.end_ms,
                clock: p.clock.into(),
                lane: p.lane,
                lane_count: p.lane_count,
            })
            .collect(),
    )
}

/// Something with a time on the grid: a block, a planned task or a preview
/// of either. See [`sunrise_client_core::calendar::GridSpan`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GridSpanItem {
    /// What the caller knows it by, unique among the spans of one call. Two
    /// that start together are ordered by it.
    pub key: String,
    /// Start, epoch milliseconds.
    pub start_ms: i64,
    /// End.
    pub end_ms: i64,
}

/// One [`GridSpanItem`] placed on a day's column. See
/// [`sunrise_client_core::calendar::PlacedSpan`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GridPlacement {
    /// The span's key.
    pub key: String,
    /// Start, clamped to the column.
    pub start_ms: i64,
    /// End, clamped to the column.
    pub end_ms: i64,
    /// Where the two are drawn down the column.
    pub clock: ClockBounds,
    /// Its lane among what it overlaps, from 0.
    pub lane: u32,
    /// How many lanes that run needs; one when nothing overlaps it.
    pub lane_count: u32,
}

/// Where everything timed goes on the column covering `day`, blocks and tasks
/// in one set of lanes, by the clock in `tz`.
#[uniffi::export]
pub fn place_on_grid(
    spans: Vec<GridSpanItem>,
    day: BlockBounds,
    tz: String,
) -> Result<Vec<GridPlacement>, BindingError> {
    let spans = spans.into_iter().map(|s| calendar::GridSpan {
        key: s.key,
        start_ms: s.start_ms,
        end_ms: s.end_ms,
    });
    Ok(calendar::place_spans(spans, day.into(), &zone(&tz)?)
        .into_iter()
        .map(|p| GridPlacement {
            key: p.key,
            start_ms: p.start_ms,
            end_ms: p.end_ms,
            clock: p.clock.into(),
            lane: p.lane,
            lane_count: p.lane_count,
        })
        .collect())
}

/// Where `range` is drawn on the column covering `day`, by the clock in `tz`.
#[uniffi::export]
pub fn clock_bounds(
    range: BlockBounds,
    day: BlockBounds,
    tz: String,
) -> Result<ClockBounds, BindingError> {
    calendar::clock_span(range.into(), day.into(), &zone(&tz)?)
        .map(ClockBounds::from)
        .map_err(civil_error)
}

/// The stretches of the column covering `day` that the clocks in `tz` skip or
/// repeat.
#[uniffi::export]
pub fn clock_changes(day: BlockBounds, tz: String) -> Result<Vec<ClockChangeItem>, BindingError> {
    Ok(calendar::clock_changes(day.into(), &zone(&tz)?)
        .map_err(civil_error)?
        .into_iter()
        .map(|c| ClockChangeItem {
            repeated: c.kind == ClockChangeKind::Repeated,
            clock: c.clock.into(),
        })
        .collect())
}

/// The block a drag between two times on the clock draws on the day starting
/// at `day_start_ms`: snapped, ordered, at least one step.
#[uniffi::export]
pub fn drawn_block_bounds(
    from_clock_ms: i64,
    to_clock_ms: i64,
    minutes: i64,
    day_start_ms: i64,
    tz: String,
) -> Result<BlockBounds, BindingError> {
    calendar::drawn_range(
        from_clock_ms,
        to_clock_ms,
        minutes,
        day_start_ms,
        &zone(&tz)?,
    )
    .map(BlockBounds::from)
    .map_err(civil_error)
}

/// When a task dropped at `clock_ms` on the day starting at `day_start_ms`
/// starts.
#[uniffi::export]
pub fn dropped_task_start(
    clock_ms: i64,
    minutes: i64,
    day_start_ms: i64,
    tz: String,
) -> Result<i64, BindingError> {
    calendar::dropped_start(clock_ms, minutes, day_start_ms, &zone(&tz)?).map_err(civil_error)
}

/// The moment the edge a drag holds is over, after dragging what is at
/// `bounds` by `delta_clock_ms` down the column of the day starting at
/// `day_start_ms`.
#[uniffi::export]
pub fn dragged_block_edge(
    gesture: BlockDragGesture,
    bounds: BlockBounds,
    delta_clock_ms: i64,
    minutes: i64,
    day_start_ms: i64,
    tz: String,
) -> Result<i64, BindingError> {
    calendar::dragged_edge(
        gesture.into(),
        bounds.into(),
        delta_clock_ms,
        minutes,
        day_start_ms,
        &zone(&tz)?,
    )
    .map_err(civil_error)
}

#[uniffi::export(async_runtime = "tokio")]
impl SunriseCore {
    /// The Resolve menu's **Merge**, in one call: create the union of blocks
    /// `a` and `b` and tombstone both, as one commit. Returns the merged
    /// block.
    ///
    /// All of it is written or none, here and on every peer (ADR-0065 §6).
    /// See [`sunrise_client_core::calendar::merge_command`].
    pub async fn merge_blocks(
        &self,
        a: EntityRef,
        b: EntityRef,
        tz: String,
    ) -> Result<EntityRef, BindingError> {
        let reader = zone(&tz)?;
        calendar::merge_blocks(&self.inner, a, b, &reader)
            .await
            .map_err(|e| match e {
                calendar::MergeError::Core { source, .. } => BindingError::from(source),
                other => BindingError::Core(other.to_string()),
            })
    }
}

#[cfg(test)]
mod tests;
