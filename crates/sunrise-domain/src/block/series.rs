//! A recurring Block's series (`docs/02-domain/time-blocks.md` §Recurring
//! blocks, #342): the routine series model applied to a time range.
//!
//! A series is an anchor range, a rule and a map of per-occurrence
//! exceptions. [`expand_block`] yields the occurrences that intersect a query
//! window, expanded on read and never stored, through the same expander a
//! routine uses ([`crate::routine_gen::expand`]), so a block and a routine
//! with the same rule and anchor have the same occurrence keys.
//!
//! Pure functions of their arguments, with no clock and no storage: every
//! replica derives the same occurrences, the same split and the same split id
//! from the same data.
//!
//! A Block carries them as `Block.rrule`, `Block.exceptions` and
//! `Block.split_from` (#1147), and [`crate::Block::series`] reads a series
//! off one.

use crate::common::NoteBody;
use crate::routine_gen::{
    civil_frame_rule, expand, parse_occurrence_key, within_reach, ExpandError, OccurrenceKey,
    SplitError,
};
use crate::rrule::{Frequency, RRule};
use crate::time::SunriseTime;
use crate::unknown::Unknowns;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Span, Timestamp};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use sunrise_id::{EntityKind, EntityRef};
use thiserror::Error;

/// One occurrence's change (§Recurring blocks, *Exceptions*): either it is
/// cancelled (iCal `EXDATE`), or some of its fields are overridden.
///
/// An exception is one register of the series' exception map, so its fields
/// are written and merged together: two devices changing two different
/// occurrences both keep their change, and two changing the same one resolve
/// to one writer's whole exception.
///
/// On the wire it is `{ cancelled: true }`, or the override map with only
/// the fields it sets (`docs/02-domain/time-blocks.md` §Fields,
/// `BlockException`). Keys a newer build added are kept in `unknown` and
/// written back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockException {
    /// The occurrence is removed from the series. The other fields are then
    /// ignored.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancelled: bool,
    /// The occurrence's new start. Absent keeps the rule's start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts_at: Option<SunriseTime>,
    /// The occurrence's new end. Absent keeps the rule's end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<SunriseTime>,
    /// The occurrence's title, over the series'.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The occurrence's location, over the series'.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// The occurrence's notes, over the series'.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<NoteBody>,
    /// Keys a newer `DOC_SCHEMA_V` wrote that this build does not model,
    /// preserved verbatim. See [`crate::unknown`].
    #[serde(flatten)]
    pub unknown: Unknowns,
}

impl BlockException {
    /// The exception that removes one occurrence (iCal `EXDATE`).
    #[must_use]
    pub fn cancelled() -> Self {
        Self {
            cancelled: true,
            ..Self::default()
        }
    }

    /// Whether the exception moves the occurrence on the timeline.
    #[must_use]
    pub const fn moves(&self) -> bool {
        !self.cancelled && (self.starts_at.is_some() || self.ends_at.is_some())
    }
}

/// A recurring Block's series: its anchor range, its rule and its
/// exceptions, keyed by occurrence key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockSeries {
    /// The anchor: the first occurrence's start, `zoned` or `floating`
    /// (`docs/10-cross-cutting/time.md` §6).
    pub starts_at: SunriseTime,
    /// The first occurrence's end, of the anchor's kind (and zone). Every
    /// occurrence lasts `ends_at − starts_at` in civil terms.
    pub ends_at: SunriseTime,
    /// The rule.
    pub rrule: RRule,
    /// Per-occurrence changes, keyed by occurrence key.
    pub exceptions: BTreeMap<String, BlockException>,
}

/// One occurrence of a recurring Block, as [`expand_block`] yields it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockOccurrence {
    /// The intended civil start, `YYYY-MM-DDTHH:MM`: the routine occurrence
    /// key, which never depends on how a DST gap resolved.
    pub key: String,
    /// The occurrence's start: of the anchor's kind, or the exception's.
    pub starts_at: SunriseTime,
    /// The occurrence's end: of the anchor's kind, or the exception's.
    pub ends_at: SunriseTime,
    /// The exception applied to this occurrence, when it has one.
    pub exception: Option<BlockException>,
}

/// Why a series cannot be expanded.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum BlockSeriesError {
    /// The anchor is an instant or a whole day, which has no wall-clock time
    /// to repeat (`docs/10-cross-cutting/time.md` §6).
    #[error("a recurring block's start must be zoned or floating")]
    Anchor,
    /// The end is of another kind or zone than the anchor, or not after it.
    #[error("a recurring block's end must be of its start's kind and after it")]
    End,
    /// The rule repeats after completion, and a block is not completed
    /// (ADR-0082).
    #[error("a block repeats on a calendar and not after it is done")]
    Rule,
    /// The rule could not be expanded over the window.
    #[error(transparent)]
    Expand(#[from] ExpandError),
}

/// Why an edit that moves a series' anchor cannot carry its exceptions
/// along ([`BlockSeries::follow_anchor`]).
#[derive(Debug, Error, PartialEq, Eq)]
#[error("the exception at {key} names no occurrence once the series moves")]
pub struct StrandedException {
    /// The key, before the move, of the exception that would apply to
    /// nothing.
    pub key: String,
}

/// The civil distance from anchor `from` to anchor `to`, when both are
/// `floating` or `zoned`, the kinds a series anchor takes.
pub(crate) fn civil_distance(from: &SunriseTime, to: &SunriseTime) -> Option<SignedDuration> {
    let civil = |t: &SunriseTime| match t {
        SunriseTime::Floating { civil } | SunriseTime::Zoned { civil, .. } => Some(*civil),
        _ => None,
    };
    Some(civil(to)?.duration_since(civil(from)?))
}

/// Occurrence key `key` moved by the civil distance `moved`, when it is an
/// occurrence key and the move stays in range.
pub(crate) fn shift_key(key: &str, moved: SignedDuration) -> Option<String> {
    let at = parse_occurrence_key(key)?.checked_add(moved).ok()?;
    Some(OccurrenceKey::of_civil(at).into_string())
}

/// The anchor of a series, read in civil space.
struct Anchor {
    start: DateTime,
    /// The civil length of every occurrence.
    span: Span,
    /// An upper bound on how long an occurrence lasts on the timeline: the
    /// civil length plus a day for any DST transition inside it.
    reach: SignedDuration,
}

/// A civil value as the UTC instant at the same wall clock: the frame keys
/// are looked up in, which has no DST to move one.
fn civil_utc(civil: DateTime) -> Option<Timestamp> {
    TimeZone::UTC.to_zoned(civil).ok().map(|z| z.timestamp())
}

/// Whether a block can repeat by `rule`. One that repeats after completion is
/// a routine's (ADR-0082): a block has no completion to count from.
pub(super) fn repeats_a_block(rule: &RRule) -> bool {
    rule.freq != Frequency::AfterCompletion
}

impl BlockSeries {
    /// Check that a block can repeat by this series: a `zoned` or `floating`
    /// start, an end of the same kind, in the same zone, strictly after it in
    /// civil terms, and a rule that repeats on a calendar.
    ///
    /// # Errors
    /// [`BlockSeriesError::Anchor`], [`BlockSeriesError::End`] or
    /// [`BlockSeriesError::Rule`].
    pub fn validate(&self) -> Result<(), BlockSeriesError> {
        self.anchor()?;
        if repeats_a_block(&self.rrule) {
            Ok(())
        } else {
            Err(BlockSeriesError::Rule)
        }
    }

    fn anchor(&self) -> Result<Anchor, BlockSeriesError> {
        let (start, end) = match (&self.starts_at, &self.ends_at) {
            (SunriseTime::Floating { civil: s }, SunriseTime::Floating { civil: e }) => (*s, *e),
            (SunriseTime::Zoned { civil: s, tz: a }, SunriseTime::Zoned { civil: e, tz: b })
                if a == b =>
            {
                (*s, *e)
            }
            (SunriseTime::Floating { .. } | SunriseTime::Zoned { .. }, _) => {
                return Err(BlockSeriesError::End)
            }
            _ => return Err(BlockSeriesError::Anchor),
        };
        if end <= start {
            return Err(BlockSeriesError::End);
        }
        let span = start.until(end).map_err(|_| BlockSeriesError::End)?;
        let (Some(s), Some(e)) = (civil_utc(start), civil_utc(end)) else {
            return Err(BlockSeriesError::End);
        };
        let reach = s
            .duration_until(e)
            .saturating_add(SignedDuration::from_hours(24));
        Ok(Anchor { start, span, reach })
    }

    /// The zone this series' occurrences resolve in for a reader in
    /// `reader`: the anchor's own zone when it is `zoned`, the reader's when
    /// it is `floating`, as for a routine. A zone this build does not know
    /// resolves in the reader's (time.md §3).
    #[must_use]
    pub fn occurrence_zone(&self, reader: &TimeZone) -> TimeZone {
        match &self.starts_at {
            SunriseTime::Zoned { tz, .. } => TimeZone::get(tz).unwrap_or_else(|_| reader.clone()),
            _ => reader.clone(),
        }
    }

    /// The rule for an expansion in the civil-as-UTC frame: its `UNTIL` as
    /// wall clock in the anchor's zone ([`civil_frame_rule`]).
    fn civil_frame_rule(&self) -> RRule {
        let zone = match &self.starts_at {
            SunriseTime::Zoned { tz, .. } => TimeZone::get(tz).ok(),
            _ => None,
        };
        civil_frame_rule(&self.rrule, zone.as_ref())
    }

    /// A wall-clock value as a time of the anchor's kind.
    fn time_of(&self, civil: DateTime) -> SunriseTime {
        match &self.starts_at {
            SunriseTime::Zoned { tz, .. } => SunriseTime::zoned(civil, tz.clone()),
            _ => SunriseTime::floating(civil),
        }
    }

    /// The rule's start and end of the occurrence at wall-clock `civil`.
    fn bounds_of(&self, anchor: &Anchor, civil: DateTime) -> Option<(SunriseTime, SunriseTime)> {
        let end = civil.checked_add(anchor.span).ok()?;
        Some((self.time_of(civil), self.time_of(end)))
    }

    /// The intended wall-clock start of occurrence `key`, when the rule
    /// produces it, cancelled or not.
    #[must_use]
    pub fn occurrence_civil(&self, key: &str) -> Option<DateTime> {
        let anchor = self.anchor().ok()?;
        let at = civil_utc(parse_occurrence_key(key)?)?;
        let end = at.checked_add(SignedDuration::from_mins(1)).ok()?;
        expand(
            &self.civil_frame_rule(),
            anchor.start,
            &TimeZone::UTC,
            (at, end),
        )
        .ok()?
        .into_iter()
        .find(|o| o.key.as_str() == key)
        .map(|o| o.civil)
    }

    /// The intended wall-clock starts of the occurrences the rule produces
    /// among `keys`, by key: [`Self::occurrence_civil`] of each, in one walk
    /// of the rule however many there are (#1570).
    fn occurrence_civils<'k>(
        &self,
        anchor: &Anchor,
        keys: impl Iterator<Item = &'k str>,
    ) -> BTreeMap<String, DateTime> {
        let rule = self.civil_frame_rule();
        // A key too far on for an expansion names no occurrence, and must not
        // take the others with it.
        let spans: BTreeMap<&str, (Timestamp, Timestamp)> = keys
            .filter_map(|key| {
                let at = civil_utc(parse_occurrence_key(key)?)?;
                let end = at.checked_add(SignedDuration::from_mins(1)).ok()?;
                within_reach(&rule, anchor.start, end).then_some((key, (at, end)))
            })
            .collect();
        let from = spans.values().map(|(at, _)| *at).min();
        let to = spans.values().map(|(_, end)| *end).max();
        let (Some(from), Some(to)) = (from, to) else {
            return BTreeMap::new();
        };
        expand(&rule, anchor.start, &TimeZone::UTC, (from, to))
            .unwrap_or_default()
            .into_iter()
            .filter(|o| spans.contains_key(o.key.as_str()))
            .map(|o| (o.key.into_string(), o.civil))
            .collect()
    }

    /// Whether the rule produces occurrence `key`, before its exceptions.
    #[must_use]
    pub fn produces_key(&self, key: &str) -> bool {
        self.occurrence_civil(key).is_some()
    }

    /// The rule's start and end of occurrence `key`, before its exception,
    /// when the rule produces it.
    #[must_use]
    pub fn occurrence_bounds(&self, key: &str) -> Option<(SunriseTime, SunriseTime)> {
        let anchor = self.anchor().ok()?;
        self.bounds_of(&anchor, self.occurrence_civil(key)?)
    }

    /// Re-key the exceptions for an edit that moved the anchor from `was`'s
    /// to this series': each key moves by the civil distance the anchor
    /// moved, so an exception keeps applying to the occurrence it named (an
    /// occurrence key is the intended civil start). `was` is the series
    /// before the edit, holding the same exceptions. An exception's own
    /// `starts_at` and `ends_at` are times the user chose and do not move.
    ///
    /// A key that is not an occurrence key, or an anchor that is not a civil
    /// time, is kept as it is. An exception `was` did not apply moves with
    /// the rest and still applies to nothing.
    ///
    /// # Errors
    /// [`StrandedException`] when an exception `was` applied would apply to
    /// nothing once moved, because this rule does not produce the moved key
    /// (a rule whose `BYDAY` holds the weekday while the anchor's date
    /// moves). The exceptions are left as they were.
    pub fn follow_anchor(&mut self, was: &Self) -> Result<(), StrandedException> {
        let Some(moved) = civil_distance(&was.starts_at, &self.starts_at) else {
            return Ok(());
        };
        if moved.is_zero() {
            return Ok(());
        }
        let mut exceptions = BTreeMap::new();
        for (key, exception) in &self.exceptions {
            let shifted = shift_key(key, moved);
            let applied = was.produces_key(key);
            let follows = shifted.as_deref().is_some_and(|k| self.produces_key(k));
            if applied && !follows {
                return Err(StrandedException { key: key.clone() });
            }
            exceptions.insert(shifted.unwrap_or_else(|| key.clone()), exception.clone());
        }
        self.exceptions = exceptions;
        Ok(())
    }

    /// Edit one occurrence (§Recurring blocks, *Edit scope* "this"): write
    /// `exception` at `key`, replacing any exception already there.
    ///
    /// # Errors
    /// [`SplitError::BadKey`] when `key` is not `YYYY-MM-DDTHH:MM`, and
    /// [`SplitError::NotAnOccurrence`] when the rule does not produce it.
    pub fn except(&mut self, key: &str, exception: BlockException) -> Result<(), SplitError> {
        self.check_key(key)?;
        self.exceptions.insert(key.to_owned(), exception);
        Ok(())
    }

    /// Whether `key` names one of this series' occurrences, as an edit or a
    /// binding of one occurrence needs.
    ///
    /// # Errors
    /// [`SplitError::BadKey`] when `key` is not `YYYY-MM-DDTHH:MM`, and
    /// [`SplitError::NotAnOccurrence`] when the rule does not produce it.
    pub fn check_key(&self, key: &str) -> Result<(), SplitError> {
        parse_occurrence_key(key).ok_or_else(|| SplitError::BadKey(key.into()))?;
        if !self.produces_key(key) {
            return Err(SplitError::NotAnOccurrence(key.into()));
        }
        Ok(())
    }

    /// Split the series at occurrence `key` (§Recurring blocks, *Edit scope*
    /// "this and future"), as a routine's series splits.
    ///
    /// The ended series keeps every occurrence before `key`: its rule's
    /// `UNTIL` becomes the start of the last one, of the anchor's kind, and
    /// it keeps the exceptions before `key`. It is `None` when `key` is the
    /// first occurrence, which leaves nothing before it. The continuation is
    /// anchored at `key` with the series' length, a `COUNT` reduced by the
    /// occurrences before `key`, and the exceptions at or after it. Its id is
    /// [`split_block_id`] of the series root and `key`.
    ///
    /// # Errors
    /// [`SplitError`] when `key` is not one of this series' occurrences.
    pub fn split_at(&self, key: &str) -> Result<BlockSeriesSplit, SplitError> {
        parse_occurrence_key(key).ok_or_else(|| SplitError::BadKey(key.into()))?;
        let civil = self
            .occurrence_civil(key)
            .ok_or_else(|| SplitError::NotAnOccurrence(key.into()))?;
        let anchor = self
            .anchor()
            .map_err(|_| SplitError::NotAnOccurrence(key.into()))?;
        let (Some(from), Some(to)) = (civil_utc(anchor.start), civil_utc(civil)) else {
            return Err(SplitError::NotAnOccurrence(key.into()));
        };
        let before = expand(
            &self.civil_frame_rule(),
            anchor.start,
            &TimeZone::UTC,
            (from, to),
        )?;

        let ended = before.last().map(|last| {
            let mut ended = self.clone();
            ended.rrule.until = Some(self.time_of(last.civil));
            ended.exceptions.retain(|k, _| k.as_str() < key);
            ended
        });

        let (starts_at, ends_at) = self
            .bounds_of(&anchor, civil)
            .ok_or_else(|| SplitError::NotAnOccurrence(key.into()))?;
        let mut continuation = self.clone();
        continuation.starts_at = starts_at;
        continuation.ends_at = ends_at;
        continuation.rrule.count = self
            .rrule
            .count
            .map(|c| c.saturating_sub(u32::try_from(before.len()).unwrap_or(u32::MAX)));
        continuation.exceptions.retain(|k, _| k.as_str() >= key);
        Ok(BlockSeriesSplit {
            ended,
            continuation,
        })
    }
}

/// The two series a split leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockSeriesSplit {
    /// The series split, ended before the key; `None` when the key was its
    /// first occurrence, so the block it belongs to is superseded whole.
    pub ended: Option<BlockSeries>,
    /// The series that continues from the key, before the edit is applied
    /// to it.
    pub continuation: BlockSeries,
}

impl crate::Block {
    /// The Block as its occurrence `occ` reads (§Recurring blocks): its
    /// start and end are the occurrence's, and the exception's title,
    /// location and notes stand over the series'. Its `tasks` are the ones
    /// bound to that occurrence ([`crate::Block::tasks_at`]): those bound to
    /// the whole block, and those bound to it alone. Every other field, the
    /// series' rule, exceptions and occurrence bindings included, is the
    /// Block's.
    #[must_use]
    pub fn at_occurrence(&self, occ: &BlockOccurrence) -> Self {
        let mut block = self.clone();
        block.tasks = self.tasks_at(&occ.key);
        block.starts_at = occ.starts_at.clone();
        block.ends_at = occ.ends_at.clone();
        if let Some(x) = &occ.exception {
            if let Some(title) = &x.title {
                block.title = Some(title.clone());
            }
            if let Some(location) = &x.location {
                block.location = Some(location.clone());
            }
            if let Some(notes) = &x.notes {
                block.notes = Some(notes.clone());
            }
        }
        block
    }
}

impl crate::BlockPatch {
    /// Whether the patch changes nothing but what one occurrence's exception
    /// can carry: its start, its end and a title. What an edit of scope
    /// [`crate::EditScope::This`] may hold. Clearing the title, tracking the
    /// bound task's title and moving the block to another stream are the
    /// series'.
    #[must_use]
    pub const fn is_occurrence_edit(&self) -> bool {
        self.title_track_task.is_none()
            && self.stream_id.is_none()
            && !matches!(self.title, Some(None))
    }

    /// Write the patch onto occurrence exception `x`, over what it already
    /// holds. Only the fields [`Self::is_occurrence_edit`] admits are read.
    pub fn apply_to_exception(self, x: &mut BlockException) {
        if let Some(starts_at) = self.starts_at {
            x.starts_at = Some(starts_at);
        }
        if let Some(ends_at) = self.ends_at {
            x.ends_at = Some(ends_at);
        }
        if let Some(Some(title)) = self.title {
            x.title = Some(title.trim().to_owned());
        }
    }
}

/// The id of the Block that continues series `root` from occurrence `key`.
///
/// A function of the pair, so two devices that split the same series at the
/// same occurrence create one Block and merge its fields. Its own hash
/// domain of its own, so it never collides with an id derived for something else
/// from the same bytes.
#[must_use]
pub fn split_block_id(root: &EntityRef, key: &str) -> EntityRef {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sunrise.block_split.v1");
    hasher.update(root.bytes());
    hasher.update(key.as_bytes());
    let hash = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash.as_bytes()[..16]);
    EntityRef::new(EntityKind::Block, bytes)
}

/// Every occurrence of `series` that intersects `window`, for a reader in
/// `reader`, ordered by resolved start, then key.
///
/// Expanded on read, never stored: the rule goes through
/// [`crate::routine_gen::expand`] in civil space from the anchor, in the
/// series' occurrence zone, so the keys are the routine keys and a DST
/// transition moves an occurrence's instant and never its key or its
/// wall-clock length. An occurrence that starts before the window and runs
/// into it is yielded.
///
/// Exceptions apply by key: a cancelled occurrence is not yielded, an
/// override of fields only is yielded at the rule's time with the exception
/// attached, and an override that moves the occurrence is yielded where it
/// moved to, when that intersects the window, wherever the rule put it. A
/// moved occurrence's absent bound keeps the rule's. An exception whose key
/// the rule does not produce applies to nothing.
///
/// A series whose start or end is of a kind this build does not know yields
/// no occurrences (ADR-0045 §6): any schedule guessed for it could be the
/// wrong one. So does a rule holding a value this build does not know
/// ([`crate::routine_gen::expand`]).
///
/// # Errors
/// [`BlockSeriesError::Anchor`] or [`BlockSeriesError::End`] when the series
/// breaks its anchor rules, and
/// [`BlockSeriesError::Expand`] when the window is too large to expand.
pub fn expand_block(
    series: &BlockSeries,
    window: (Timestamp, Timestamp),
    reader: &TimeZone,
) -> Result<Vec<BlockOccurrence>, BlockSeriesError> {
    if series.starts_at.is_unknown() || series.ends_at.is_unknown() {
        return Ok(Vec::new());
    }
    let anchor = series.anchor()?;
    let zone = series.occurrence_zone(reader);
    let intersects = |s: &SunriseTime, e: &SunriseTime| {
        matches!(
            (s.resolve_in(reader), e.resolve_in(reader)),
            (Some(s), Some(e)) if s < window.1 && e > window.0
        )
    };

    // An occurrence that starts up to its length before the window can still
    // run into it.
    let from = window.0.checked_sub(anchor.reach).unwrap_or(Timestamp::MIN);
    let mut out = Vec::new();
    for occ in expand(&series.rrule, anchor.start, &zone, (from, window.1))? {
        let exception = series.exceptions.get(occ.key.as_str());
        if exception.is_some_and(|x| x.cancelled || x.moves()) {
            continue;
        }
        let Some((starts_at, ends_at)) = series.bounds_of(&anchor, occ.civil) else {
            continue;
        };
        if intersects(&starts_at, &ends_at) {
            out.push(BlockOccurrence {
                key: occ.key.into_string(),
                starts_at,
                ends_at,
                exception: exception.cloned(),
            });
        }
    }

    // A moved occurrence lands wherever its exception says, so it is placed
    // from its key rather than found by the window.
    let moved = || series.exceptions.iter().filter(|(_, x)| x.moves());
    let civils = series.occurrence_civils(&anchor, moved().map(|(key, _)| key.as_str()));
    for (key, x) in moved() {
        let Some(&civil) = civils.get(key) else {
            continue;
        };
        let Some((rule_start, rule_end)) = series.bounds_of(&anchor, civil) else {
            continue;
        };
        let starts_at = x.starts_at.clone().unwrap_or(rule_start);
        let ends_at = x.ends_at.clone().unwrap_or(rule_end);
        if intersects(&starts_at, &ends_at) {
            out.push(BlockOccurrence {
                key: key.clone(),
                starts_at,
                ends_at,
                exception: Some(x.clone()),
            });
        }
    }

    out.sort_by(|a, b| {
        a.starts_at
            .cmp_in(&b.starts_at, reader)
            .then_with(|| a.key.cmp(&b.key))
    });
    Ok(out)
}

#[cfg(test)]
mod tests;
