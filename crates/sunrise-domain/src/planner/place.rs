//! Placing listed tasks in free time (`docs/08-features/planner.md` §Placing
//! tasks): what `AutoPlace` ("Plan My Day"), `Spread` (deferring over the
//! coming days, "Next free slot") and `BulkDefer { place: true }` do.
//!
//! A task is taken once every blocker listed with it has been, the nearest
//! deadline first, then in the order listed, and put in the earliest free
//! slot that breaks no rule it can keep. Nothing else moves, and one that gets
//! no slot stays at the time it has, which is then no other's.

use super::rules::{blocks_at, rules_at, PlanSeverity};
use super::search::{ceil_snap, evals_for};
use super::{
    civil::end_at, resolve, Class, PlanIntent, PlanIntentError, PlanPosition, Pos,
    UnscheduleReason, World,
};
use crate::time::SunriseTime;
use jiff::civil::Date;
use std::collections::{BTreeMap, BTreeSet};
use sunrise_id::EntityRef;

/// How many planner days a [`PlanIntent::Spread`] fills, the first
/// included.
pub const SPREAD_DAYS: u8 = 7;

/// The planner days a [`PlanIntent::Spread`] from `from` fills, as
/// far as the calendar goes.
pub fn spread_days(from: Date) -> impl Iterator<Item = Date> {
    from.series(jiff::Span::new().days(1))
        .take(usize::from(SPREAD_DAYS))
}

/// A listed task the user gave a time of their own: it goes there, and the
/// others are placed around it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanPin {
    /// The task, which the intent also lists.
    pub task: EntityRef,
    /// Its start.
    pub at: SunriseTime,
}

/// Why a listed task was given no slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UnplacedReason {
    /// No free time long enough.
    NoRoom,
    /// Free time only after its deadline, which has not passed yet.
    PastDeadline,
    /// Free time only where a `hard` constraint of its own forbids it.
    Constraint,
    /// The task it waits on is not done and has no time ahead.
    WaitsOn(EntityRef),
    /// Already planned for after the days being filled: a deferral never
    /// moves work earlier.
    PlannedLater,
    /// The search budget ran out first.
    NotSearched,
}

/// A task the gesture was asked to place and could not: it stays as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanUnplaced {
    /// The task.
    pub item: EntityRef,
    /// Why.
    pub reason: UnplacedReason,
}

impl UnplacedReason {
    /// The nearest reason for a task moved to its day's no-time lane instead.
    pub(super) const fn unscheduled(self) -> UnscheduleReason {
        match self {
            Self::NoRoom | Self::PlannedLater | Self::NotSearched => UnscheduleReason::NoRoomInDay,
            Self::PastDeadline | Self::Constraint | Self::WaitsOn(_) => {
                UnscheduleReason::WouldViolateHard
            }
        }
    }
}

/// What to place, and where it may go.
pub(super) struct Placing<'p> {
    /// The listed tasks, in order.
    pub(super) order: &'p [usize],
    /// The window days to fill, in order.
    pub(super) days: &'p [usize],
    /// No slot starts before this.
    pub(super) not_before: Option<i64>,
    /// No task moves earlier than it is planned.
    pub(super) defers: bool,
    /// Listed tasks with a time already chosen.
    pub(super) pinned: &'p BTreeMap<usize, (i64, i64)>,
    /// A task given no slot stays at the time it has, rather than going to
    /// its day's no-time lane.
    pub(super) keeps: bool,
}

/// The slot each listed task got, or why it got none.
pub(super) type Slots = BTreeMap<usize, Result<(i64, i64), UnplacedReason>>;

/// What [`place`] found, and what it cost.
#[derive(Debug)]
pub(super) struct Placement {
    pub(super) slots: Slots,
    pub(super) truncated: bool,
    /// What it spent of the search budget.
    #[cfg_attr(not(test), allow(dead_code, reason = "the bound the tests count"))]
    pub(super) evals: u32,
    /// How many starts were looked at.
    #[cfg_attr(not(test), allow(dead_code, reason = "the bound the tests count"))]
    pub(super) steps: usize,
}

/// What a task's placement is ordered by: a time, and the place in the list.
type Turn = ((i64, i64), usize);

struct Placer<'w, 'a, 'p> {
    world: &'w World<'a>,
    what: &'p Placing<'p>,
    now: i64,
    listed: BTreeSet<usize>,
    evals: u32,
    steps: usize,
    truncated: bool,
}

/// Place the listed tasks.
///
/// They are taken by nearest deadline of either kind. Where that leaves one
/// with free time only after its hard deadline, they are taken again with the
/// hard deadlines first, and the better of the two is kept: one hard deadline
/// missed fewer, then one task left out fewer.
pub(super) fn place(world: &World<'_>, what: &Placing<'_>) -> Placement {
    let mut placer = Placer {
        world,
        what,
        now: world.inputs.now.as_second(),
        listed: what.order.iter().copied().collect(),
        evals: 0,
        steps: 0,
        truncated: false,
    };
    let misses = |slots: &Slots| {
        let missed = |r: &&Result<_, _>| **r == Err(UnplacedReason::PastDeadline);
        (
            slots.values().filter(missed).count(),
            slots.values().filter(|r| r.is_err()).count(),
        )
    };
    let mut slots = placer.settled(false);
    if misses(&slots).0 > 0 && !placer.truncated {
        let hard_first = placer.settled(true);
        if misses(&hard_first) < misses(&slots) {
            slots = hard_first;
        }
    }
    Placement {
        slots,
        truncated: placer.truncated,
        evals: placer.evals,
        steps: placer.steps,
    }
}

impl Placer<'_, '_, '_> {
    /// The listed tasks placed, none of them on one that stays where it is or
    /// before a blocker that does.
    ///
    /// That a task has no slot is found out after others may have been given
    /// the time it keeps. They are then all placed again, with that time taken
    /// from the start, until none is in the way.
    fn settled(&mut self, hard_first: bool) -> Slots {
        let mut stay = Slots::new();
        loop {
            let slots = self.run(hard_first, &stay);
            let known = stay.len();
            stay.extend(slots.iter().filter(|(_, r)| r.is_err()));
            let again = stay.len() > known
                && !self.truncated
                && (!self.in_the_way(&slots).is_empty() || self.one_starts_too_early(&slots));
            if !again {
                return self.give_way(slots);
            }
        }
    }

    /// The time listed task `i` has when it is given no slot, unless it is
    /// over.
    fn kept(&self, i: usize) -> Option<(i64, i64)> {
        self.world.items[i]
            .before
            .slot()
            .filter(|s| self.what.keeps && s.1 > self.now)
    }

    /// Each task that stays at a time, and that time.
    fn all_kept<'s>(&'s self, slots: &'s Slots) -> impl Iterator<Item = (usize, (i64, i64))> + 's {
        let stays = slots.iter().filter(|(_, r)| r.is_err());
        stays.filter_map(|(&i, _)| Some((i, self.kept(i)?)))
    }

    /// The tasks placed over one that stays where it is, or before the end of
    /// a blocker that does. A time the user chose is not one of them.
    fn in_the_way(&self, slots: &Slots) -> Vec<usize> {
        let gap = self.world.gap;
        let kept = Busy::new(self.all_kept(slots).map(|(_, s)| s));
        let clear = |i: usize, (s, e): (i64, i64)| {
            kept.clear_after(s - gap, e + gap).is_none()
                && self.after_blockers(i, slots).is_ok_and(|from| from <= s)
        };
        let placed = slots.iter().filter_map(|(&i, r)| Some((i, r.ok()?)));
        placed
            .filter(|(i, _)| !self.what.pinned.contains_key(i))
            .filter(|&(i, slot)| !clear(i, slot))
            .map(|(i, _)| i)
            .collect()
    }

    /// Whether a task that stays at a time ahead starts before one it waits
    /// on, placed before that was known, is over.
    fn one_starts_too_early(&self, slots: &Slots) -> bool {
        self.all_kept(slots).any(|(i, (s, _))| {
            let named = self.world.items[i].task.map_or(&[][..], |t| &t.blocked_by);
            let mut on = named.iter().filter_map(|b| self.world.index.get(&b.task));
            s >= self.now && on.any(|j| matches!(slots.get(j), Some(Ok((_, e))) if *e > s))
        })
    }

    /// Leave out whatever is still in the way of a task that stays, which it
    /// is only where the budget ran out: with none left to look for another
    /// slot, those tasks stay too.
    fn give_way(&mut self, mut slots: Slots) -> Slots {
        loop {
            let over = self.in_the_way(&slots);
            if over.is_empty() {
                return slots;
            }
            self.truncated = true;
            slots.extend(over.iter().map(|&i| (i, Err(UnplacedReason::NotSearched))));
        }
    }

    /// One pass over the listed tasks, but for those of `stay`, known to have
    /// no slot. `hard_first` takes every hard deadline before any target.
    fn run(&mut self, hard_first: bool, stay: &Slots) -> Slots {
        let world = self.world;
        let mut pos: Vec<Pos> = world.items.iter().map(|i| i.before.clone()).collect();
        for &i in self.what.order {
            pos[i] = Pos::Unplanned;
        }
        let mut slots = stay.clone();
        for (i, (s, e)) in self.all_kept(stay) {
            pos[i] = Pos::Slot(s, e);
        }
        for (&i, &(s, e)) in self.what.pinned {
            pos[i] = Pos::Slot(s, e);
            slots.insert(i, Ok((s, e)));
        }
        let mut busy = Busy::new(
            world
                .items
                .iter()
                .zip(&pos)
                .filter(|(item, _)| item.class != Class::Off)
                .filter_map(|(_, p)| p.slot()),
        );
        for i in self.turns(hard_first) {
            if slots.contains_key(&i) {
                continue;
            }
            let found = self.slot_for(i, &pos, &busy, &slots);
            if let Some((s, e)) = found.ok().or_else(|| self.kept(i)) {
                pos[i] = Pos::Slot(s, e);
                busy.take(s, e);
            }
            slots.insert(i, found);
        }
        slots
    }

    /// The listed tasks in the order they are placed: each after every listed
    /// blocker, and among those free to go, the one whose deadline, or the
    /// deadline of a task waiting on it, is nearest. Tasks a merge left
    /// waiting on each other come last, and are given no slot.
    fn turns(&self, hard_first: bool) -> Vec<usize> {
        let world = self.world;
        let order = self.what.order;
        let place_of: BTreeMap<usize, usize> =
            order.iter().enumerate().map(|(n, &i)| (i, n)).collect();
        let blockers = |i: usize| {
            let named = world.items[i].task.map_or(&[][..], |t| &t.blocked_by);
            named
                .iter()
                .filter_map(|b| world.index.get(&b.task).copied())
                .filter(|j| self.listed.contains(j))
                .collect::<BTreeSet<usize>>()
        };
        let mut waits: BTreeMap<usize, usize> = BTreeMap::new();
        let mut waiting: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for &i in order {
            let on = blockers(i);
            waits.insert(i, on.len());
            for b in on {
                waiting.entry(b).or_default().push(i);
            }
        }
        let kahn = |due: &BTreeMap<usize, (i64, i64)>| {
            let mut waits = waits.clone();
            let turn = |i: usize| -> Turn { (due[&i], place_of[&i]) };
            let mut ready: BTreeSet<Turn> = order
                .iter()
                .filter(|i| waits[i] == 0)
                .map(|&i| turn(i))
                .collect();
            let mut out = Vec::with_capacity(order.len());
            while let Some((_, n)) = ready.pop_first() {
                let i = order[n];
                out.push(i);
                for &d in waiting.get(&i).into_iter().flatten() {
                    let left = waits.entry(d).or_default();
                    *left -= 1;
                    if *left == 0 {
                        ready.insert(turn(d));
                    }
                }
            }
            out
        };
        let mut due: BTreeMap<usize, (i64, i64)> = order
            .iter()
            .map(|&i| {
                let task = world.items[i].task;
                let at =
                    |t: Option<jiff::Timestamp>| t.map_or(i64::MAX, jiff::Timestamp::as_second);
                let hard = at(task.and_then(|t| t.hard_due));
                let target = at(task.and_then(|t| t.target_due));
                let key = if hard_first {
                    (hard, target)
                } else {
                    (hard.min(target), i64::MAX)
                };
                (i, key)
            })
            .collect();
        // A blocker is as urgent as what waits on it, less the time that takes.
        for &i in kahn(&due).iter().rev() {
            for d in waiting.get(&i).into_iter().flatten() {
                let dur = world.items[*d].dur;
                let less = |t: i64| if t == i64::MAX { t } else { t - dur };
                let (hard, target) = due[d];
                let own = due[&i];
                due.insert(i, (own.0.min(less(hard)), own.1.min(less(target))));
            }
        }
        let mut out = kahn(&due);
        let gone: BTreeSet<usize> = out.iter().copied().collect();
        out.extend(order.iter().filter(|i| !gone.contains(i)));
        out
    }

    /// The earliest start `i` may have for what it waits on, or the blocker
    /// that has no time ahead to wait for.
    fn after_blockers(&self, i: usize, slots: &Slots) -> Result<i64, UnplacedReason> {
        let mut from = i64::MIN;
        let named = self.world.items[i].task.map_or(&[][..], |t| &t.blocked_by);
        for b in named {
            let end = match self.world.index.get(&b.task) {
                Some(j) if self.listed.contains(j) => {
                    let placed = slots.get(j);
                    placed
                        .and_then(|r| r.ok().or_else(|| self.kept(*j)))
                        .map(|s| s.1)
                }
                Some(&j) => self.world.items[j].before.slot().map(|s| s.1),
                None => b.end.map(jiff::Timestamp::as_second),
            };
            match end {
                // One still open after its own time is over is no promise of
                // when it will be done.
                Some(e) if e > self.now => from = from.max(e),
                _ => return Err(UnplacedReason::WaitsOn(b.task)),
            }
        }
        Ok(from)
    }

    /// The earliest start a deferral may give `i`: not before the day it is
    /// planned for, nor before the time it is planned at is over.
    fn after_its_plan(&self, i: usize) -> Result<i64, UnplacedReason> {
        let last = self.what.days.last().map(|&d| &self.world.window[d]);
        let (Some(last), true) = (last, self.what.defers) else {
            return Ok(i64::MIN);
        };
        let from = match &self.world.items[i].before {
            Pos::Slot(s, e) if *s >= self.now => *e,
            Pos::Day(d) if *d > last.date => i64::MAX,
            Pos::Day(d) => self
                .what
                .days
                .iter()
                .map(|&n| &self.world.window[n])
                .find(|day| day.date == *d)
                .map_or(i64::MIN, |day| day.day.0.as_second()),
            _ => i64::MIN,
        };
        if from >= last.day.1.as_second() {
            return Err(UnplacedReason::PlannedLater);
        }
        Ok(from)
    }

    /// The earliest free slot for `i` that breaks no soft rule of its own and
    /// starts no task that waits on it too early; failing that, the earliest
    /// free slot that breaks no hard one.
    fn slot_for(
        &mut self,
        i: usize,
        pos: &[Pos],
        busy: &Busy,
        slots: &Slots,
    ) -> Result<(i64, i64), UnplacedReason> {
        let world = self.world;
        let item = &world.items[i];
        let from = self
            .now
            .max(self.what.not_before.unwrap_or(i64::MIN))
            .max(self.after_blockers(i, slots)?)
            .max(self.after_its_plan(i)?);
        // A deadline that has passed can no longer be kept.
        let ahead = |due: Option<jiff::Timestamp>| {
            due.map(jiff::Timestamp::as_second)
                .filter(|d| *d > self.now)
                .unwrap_or(i64::MAX)
        };
        let deadline = ahead(item.task.and_then(|t| t.hard_due));
        let waiting = world.dependents.get(&item.id).into_iter().flatten();
        let good_until = waiting
            .filter_map(|&d| pos[d].slot())
            .map(|(s, _)| s)
            .filter(|s| *s >= self.now)
            .chain([ahead(item.task.and_then(|t| t.target_due))])
            .min()
            .unwrap_or(i64::MAX);
        if self.evals >= world.inputs.search_budget {
            self.truncated = true;
            return Err(UnplacedReason::NotSearched);
        }
        let mut looked = 0;
        let mut a_day = 0;
        let mut fallback = None;
        let mut found = None;
        let mut why = UnplacedReason::NoRoom;
        for &d in self.what.days {
            let (open, shut) = world.window[d].plannable;
            a_day = shut.as_second() - open.as_second();
            let lo = ceil_snap(open.as_second().max(from), world.snap);
            let shut = shut.as_second();
            let mut c = lo;
            while c + item.dur <= shut {
                let (s, e) = (c, c + item.dur);
                looked += 1;
                if let Some(clear) = busy.clear_after(s - world.gap, e + world.gap) {
                    c = ceil_snap(clear + world.gap, world.snap);
                    continue;
                }
                if e > deadline {
                    why = UnplacedReason::PastDeadline;
                    break;
                }
                // Every later start is as late or later.
                if e > good_until && fallback.is_some() {
                    break;
                }
                c += world.snap;
                if !world.reads_back(i, s, e) {
                    continue;
                }
                if blocks_at(world, i, s) {
                    if why == UnplacedReason::NoRoom {
                        why = UnplacedReason::Constraint;
                    }
                    continue;
                }
                fallback = fallback.or(Some((s, e)));
                if e <= good_until && !self.breaks_softly(i, s, e, pos) {
                    found = Some((s, e));
                    break;
                }
            }
            let next = c + item.dur;
            if found.is_some() || (fallback.is_some() && next > good_until) {
                break;
            }
            if next > deadline && Some(&d) != self.what.days.last() {
                why = UnplacedReason::PastDeadline;
                break;
            }
        }
        self.steps += looked;
        self.evals = self.evals.saturating_add(evals_for(looked, a_day));
        found.or(fallback).ok_or(why)
    }

    fn breaks_softly(&self, i: usize, s: i64, e: i64, pos: &[Pos]) -> bool {
        let constrained = self.world.items[i]
            .task
            .is_some_and(|t| !t.constraints.is_empty());
        constrained
            && rules_at(self.world, i, s, e, pos)
                .iter()
                .any(|b| b.1 == PlanSeverity::Soft && b.0 != super::PlanRule::AfterTarget)
    }
}

/// The taken time of the window: disjoint, sorted intervals.
struct Busy(Vec<(i64, i64)>);

impl Busy {
    fn new(taken: impl Iterator<Item = (i64, i64)>) -> Self {
        let mut all: Vec<_> = taken.filter(|(s, e)| e > s).collect();
        all.sort_unstable();
        let mut out: Vec<(i64, i64)> = Vec::with_capacity(all.len());
        for (s, e) in all {
            match out.last_mut() {
                Some(last) if s <= last.1 => last.1 = last.1.max(e),
                _ => out.push((s, e)),
            }
        }
        Self(out)
    }

    /// The end of the first interval overlapping `[s, e)`, or `None` where it
    /// is free.
    fn clear_after(&self, s: i64, e: i64) -> Option<i64> {
        let n = self.0.partition_point(|&(_, be)| be <= s);
        self.0.get(n).filter(|&&(bs, _)| bs < e).map(|&(_, be)| be)
    }

    /// Take the free `[s, e)`, joining what it touches.
    fn take(&mut self, s: i64, e: i64) {
        let n = self.0.partition_point(|&(_, be)| be < s);
        let mut merged = (s, e);
        let mut m = n;
        while let Some(&(bs, be)) = self.0.get(m).filter(|&&(bs, _)| bs <= merged.1) {
            merged = (merged.0.min(bs), merged.1.max(be));
            m += 1;
        }
        self.0.splice(n..m, [merged]);
    }
}

/// Place what `intent` lists: an [`PlanIntent::AutoPlace`], a
/// [`PlanIntent::Spread`] or a [`PlanIntent::BulkDefer`] that places. Any
/// other intent lists nothing to place.
pub(super) fn solve(world: &World<'_>, intent: &PlanIntent) -> Result<Placement, PlanIntentError> {
    let (tasks, days, not_before, pins): (_, Vec<Date>, _, &[PlanPin]) = match intent {
        PlanIntent::AutoPlace {
            tasks,
            day,
            not_before,
            pinned,
        } => (tasks, vec![*day], not_before.as_ref(), pinned),
        PlanIntent::Spread { tasks, from } => (tasks, spread_days(*from).collect(), None, &[]),
        PlanIntent::BulkDefer { tasks, to, .. } => (tasks, vec![*to], None, &[]),
        _ => return Err(PlanIntentError::BadList),
    };
    let zone = &world.inputs.zone;
    let order: Vec<usize> = tasks
        .iter()
        .map(|id| world.subject_index(*id))
        .collect::<Result<_, _>>()?;
    let days: Vec<usize> = days
        .into_iter()
        .map(|d| world.day_index(d))
        .collect::<Result<_, _>>()?;
    let mut pinned = BTreeMap::new();
    for p in pins {
        // A time for a task the intent does not list, or a second one.
        if !tasks.contains(&p.task) {
            return Err(PlanIntentError::BadList);
        }
        let i = world.subject_index(p.task)?;
        let s = resolve(&p.at, zone)?;
        if pinned.insert(i, (s, s + world.items[i].dur)).is_some() {
            return Err(PlanIntentError::BadList);
        }
    }
    let what = Placing {
        order: &order,
        days: &days,
        not_before: not_before.map(|t| resolve(t, zone)).transpose()?,
        defers: matches!(intent, PlanIntent::Spread { .. }),
        pinned: &pinned,
        keeps: !matches!(intent, PlanIntent::BulkDefer { .. }),
    };
    Ok(place(world, &what))
}

/// Task `i` placed at `slot`, as it is written: a pinned one in the kind its
/// time was given in.
pub(super) fn slot_out(
    world: &World<'_>,
    intent: &PlanIntent,
    i: usize,
    (s, e): (i64, i64),
) -> PlanPosition {
    let pin = match intent {
        PlanIntent::AutoPlace { pinned, .. } => pinned.iter().find(|p| p.task == world.items[i].id),
        _ => None,
    };
    match pin {
        Some(p) => PlanPosition::Slot {
            start: p.at.clone(),
            end: end_at(&p.at, e, &world.inputs.zone).0,
        },
        None => world.slot_out(i, s, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_time_joins_what_touches_and_answers_the_first_overlap() {
        let mut busy = Busy::new([(5, 7), (0, 2), (2, 3), (6, 9), (4, 4)].into_iter());
        assert_eq!(busy.0, [(0, 3), (5, 9)]);
        assert_eq!(busy.clear_after(3, 5), None);
        assert_eq!(busy.clear_after(2, 6), Some(3));
        assert_eq!(busy.clear_after(3, 6), Some(9));
        assert_eq!(busy.clear_after(9, 20), None);
        busy.take(3, 5);
        assert_eq!(busy.0, [(0, 9)]);
        busy.take(12, 13);
        assert_eq!(busy.0, [(0, 9), (12, 13)]);
    }

    #[test]
    fn a_spread_fills_its_days_and_stops_at_the_end_of_the_calendar() {
        let from = jiff::civil::date(2026, 12, 29);
        let days: Vec<Date> = spread_days(from).collect();
        assert_eq!(days.len(), usize::from(SPREAD_DAYS));
        assert_eq!(days[6], jiff::civil::date(2027, 1, 4));
        assert_eq!(spread_days(Date::MAX).count(), 1);
    }
}
