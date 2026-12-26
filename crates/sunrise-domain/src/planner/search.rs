//! The bounded search (`docs/08-features/planner.md` §Solver, steps 2–6).

use super::rules::{blocks_at, blocks_on_day, rules_at, Broken, PlanSeverity};
use super::{Class, Pos, UnscheduleReason, World, DEFAULT_SNAP_S, UNSCHEDULE_DISPLACEMENT_S};
use std::collections::BTreeSet;
use sunrise_id::EntityRef;

/// How many placements of one item the search branches over at first, besides
/// its last resort.
const BRANCH: usize = 4;

/// What the search decided for one rippled item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Choice {
    /// A new slot in its day.
    Slot(i64, i64),
    /// The no-time lane of its day.
    Unschedule(UnscheduleReason),
    /// Where it is, in the drop's way: the last resort of an item with no
    /// no-time lane to go to.
    Stay,
}

/// The best assignment found.
#[derive(Debug)]
pub(crate) struct Found {
    pub(crate) assign: Vec<(usize, Choice)>,
    pub(crate) truncated: bool,
}

/// What an assignment costs: every term of the objective (ADR-0048 §4) but
/// the last, compared in this order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Score {
    /// Hard violations introduced.
    hard: u32,
    /// Items left where they are, overlapping the drop.
    overlapped: u32,
    /// Items left where they are, closer to the drop than the gap.
    crowded: u32,
    /// Items moved or unscheduled.
    moved: u32,
    /// Soft violations introduced.
    soft: u32,
    /// Displacement, seconds.
    displacement: i64,
}

impl std::ops::Add for Score {
    type Output = Self;

    fn add(self, o: Self) -> Self {
        Self {
            hard: self.hard + o.hard,
            overlapped: self.overlapped + o.overlapped,
            crowded: self.crowded + o.crowded,
            moved: self.moved + o.moved,
            soft: self.soft + o.soft,
            displacement: self.displacement + o.displacement,
        }
    }
}

/// A pending item, in the order the search takes them: earliest current
/// start, then id.
type Pending = BTreeSet<(i64, EntityRef, usize)>;

/// The best complete assignment so far: its score, its moved ids in order
/// (the objective's last term), and the choices.
type Best = (Score, Vec<EntityRef>, Vec<(usize, Choice)>);

struct Cand {
    choice: Choice,
    key: (u32, u32, u32, i64, usize),
}

struct Search<'w, 'a> {
    world: &'w World<'a>,
    cur: Vec<Pos>,
    assigned: Vec<bool>,
    /// Each item's broken rules at its position before the diff.
    was: Vec<Vec<Broken>>,
    /// Per window day, the fixed and subject intervals, sorted.
    fixed: Vec<Vec<(i64, i64)>>,
    path: Vec<(usize, Choice)>,
    best: Option<Best>,
    /// How many slots of one item are tried.
    branch: usize,
    /// What has been spent of the budget: one for each item placed, and more
    /// where the snap is finer than the default ([`evals_for`]).
    evals: u32,
    truncated: bool,
}

/// Move the movable items the subjects now collide with, or now break a
/// dependency of, out of the way. `after` holds the subjects' new positions
/// and every other item's old one.
pub(crate) fn ripple(world: &World<'_>, after: &[Pos]) -> Found {
    let n = world.items.len();
    let before: Vec<Pos> = world.items.iter().map(|i| i.before.clone()).collect();
    let was = (0..n)
        .map(|i| match before[i].slot() {
            Some((s, e)) if world.items[i].class == Class::Movable => {
                rules_at(world, i, s, e, &before)
            }
            _ => Vec::new(),
        })
        .collect();
    let mut fixed = vec![Vec::new(); world.window.len()];
    for (i, item) in world.items.iter().enumerate() {
        if !matches!(item.class, Class::Fixed | Class::Subject) {
            continue;
        }
        let Some((s, e)) = after[i].slot() else {
            continue;
        };
        for (d, day) in world.window.iter().enumerate() {
            if s < day.day.1.as_second() && e > day.day.0.as_second() {
                fixed[d].push((s, e));
            }
        }
    }
    for f in &mut fixed {
        f.sort_unstable();
    }
    let mut search = Search {
        world,
        cur: after.to_vec(),
        assigned: vec![false; n],
        was,
        fixed,
        path: Vec::new(),
        best: None,
        branch: BRANCH,
        evals: 0,
        truncated: false,
    };
    let mut pending = Pending::new();
    for &subj in &world.subjects {
        let Some((s, e)) = after[subj].slot() else {
            continue;
        };
        for (j, item) in world.items.iter().enumerate() {
            if item.class != Class::Movable {
                continue;
            }
            if let Some((s2, e2)) = item.before.slot() {
                if s2 < e + world.gap && s < e2 + world.gap {
                    pending.insert((s2, item.id, j));
                }
            }
        }
        search.push_dependents(subj, e, &mut pending);
    }
    search.dfs(&pending, Score::default());
    // The few nearest slots are enough on most days. Where they left an item
    // in the drop's way, what is left of the budget goes to every slot.
    if search
        .best
        .as_ref()
        .is_some_and(|(s, ..)| s.overlapped + s.crowded > 0)
    {
        search.branch = usize::MAX;
        search.dfs(&pending, Score::default());
    }
    let assign = search
        .best
        .take()
        .map_or_else(|| search.last_resorts(&pending), |(.., a)| a);
    Found {
        assign,
        truncated: search.truncated,
    }
}

impl Search<'_, '_> {
    fn dfs(&mut self, pending: &Pending, score: Score) {
        if let Some((best, ..)) = &self.best {
            if score > *best {
                return;
            }
        }
        let Some(&(_, _, i)) = pending.iter().next() else {
            let mut moved: Vec<EntityRef> = self
                .path
                .iter()
                .filter(|(j, c)| match c {
                    Choice::Slot(s, e) => self.world.items[*j].before != Pos::Slot(*s, *e),
                    Choice::Unschedule(_) => true,
                    Choice::Stay => false,
                })
                .map(|(j, _)| self.world.items[*j].id)
                .collect();
            moved.sort_unstable();
            let better = match &self.best {
                None => true,
                Some((b, bm, _)) => (score, &moved) < (*b, bm),
            };
            if better {
                self.best = Some((score, moved, self.path.clone()));
            }
            return;
        };
        if self.evals >= self.world.inputs.search_budget {
            self.truncated = true;
            return;
        }
        let (candidates, evals) = self.candidates(i);
        self.evals = self.evals.saturating_add(evals);
        for cand in candidates {
            if self.truncated {
                break;
            }
            let mut next = pending.clone();
            next.retain(|&(_, _, j)| j != i);
            let (pos, mut cost) = self.cost(i, &cand);
            let old = std::mem::replace(&mut self.cur[i], pos);
            self.assigned[i] = true;
            if let Choice::Slot(s, e) = cand.choice {
                for (j, item) in self.world.items.iter().enumerate() {
                    if item.class != Class::Movable || self.assigned[j] {
                        continue;
                    }
                    if let Some((s2, e2)) = self.cur[j].slot() {
                        if s2 < e + self.world.gap && s < e2 + self.world.gap {
                            next.insert((s2, item.id, j));
                        }
                    }
                }
                cost.hard += self.push_dependents(i, e, &mut next);
            }
            self.path.push((i, cand.choice));
            self.dfs(&next, score + cost);
            self.path.pop();
            self.assigned[i] = false;
            self.cur[i] = old;
        }
    }

    /// Where `cand` puts item `i`, and what that costs.
    fn cost(&self, i: usize, cand: &Cand) -> (Pos, Score) {
        let item = &self.world.items[i];
        let (hard, _, soft, ..) = cand.key;
        let base = Score {
            hard,
            soft,
            ..Score::default()
        };
        match cand.choice {
            Choice::Slot(s, e) => {
                let (b0, _) = item.before.slot().unwrap_or((s, e));
                let cost = Score {
                    moved: u32::from(item.before != Pos::Slot(s, e)),
                    displacement: (s - b0).abs(),
                    ..base
                };
                (Pos::Slot(s, e), cost)
            }
            Choice::Unschedule(_) => {
                let day = self.world.window[item.day.unwrap_or(0)].date;
                let cost = Score {
                    moved: 1,
                    displacement: UNSCHEDULE_DISPLACEMENT_S,
                    ..base
                };
                (Pos::Day(day), cost)
            }
            Choice::Stay => {
                let near = |gap| {
                    self.cur[i].slot().is_some_and(|(s, e)| {
                        self.world.subjects.iter().any(|&j| {
                            self.cur[j]
                                .slot()
                                .is_some_and(|(s2, e2)| s2 < e + gap && s < e2 + gap)
                        })
                    })
                };
                let overlapped = near(0);
                let cost = Score {
                    overlapped: u32::from(overlapped),
                    crowded: u32::from(!overlapped && near(self.world.gap)),
                    ..base
                };
                (self.cur[i].clone(), cost)
            }
        }
    }

    /// Every item the drop reaches given up where it is: a complete
    /// assignment that moves nothing onto anything, for a search whose budget
    /// ran out before its first.
    fn last_resorts(&mut self, pending: &Pending) -> Vec<(usize, Choice)> {
        pending
            .iter()
            .filter_map(|&(_, _, i)| {
                let cand = self.candidates(i).0.into_iter().find(|c| match c.choice {
                    Choice::Slot(..) => false,
                    Choice::Unschedule(_) | Choice::Stay => true,
                })?;
                self.cur[i] = self.cost(i, &cand).0;
                self.assigned[i] = true;
                Some((i, cand.choice))
            })
            .collect()
    }

    /// Whether item `i` may stay where it is: no item moved out of the drop's
    /// way has taken its place.
    fn may_stay(&self, i: usize) -> bool {
        let gap = self.world.gap;
        let Some((s, e)) = self.cur[i].slot() else {
            return false;
        };
        !self.path.iter().any(|&(j, _)| {
            self.cur[j] != self.world.items[j].before
                && self.cur[j]
                    .slot()
                    .is_some_and(|(s2, e2)| s2 < e + gap && s < e2 + gap)
        })
    }

    /// Item `i` left where it is, breaking the rules the drop now has it
    /// break there.
    fn stay(&self, i: usize) -> Cand {
        let hard = self.cur[i].slot().map_or(0, |(s, e)| {
            rules_at(self.world, i, s, e, &self.cur)
                .iter()
                .filter(|b| b.1 >= PlanSeverity::Hard && !self.was[i].contains(b))
                .count()
        });
        Cand {
            choice: Choice::Stay,
            key: (
                u32::try_from(hard).unwrap_or(u32::MAX),
                0,
                1,
                UNSCHEDULE_DISPLACEMENT_S,
                usize::MAX,
            ),
        }
    }

    /// Queue the movable dependents of item `i` that now start before its
    /// end `e`, and count the ones that cannot move and newly break the
    /// dependency.
    fn push_dependents(&self, i: usize, e: i64, pending: &mut Pending) -> u32 {
        let item = &self.world.items[i];
        let Some(deps) = self.world.dependents.get(&item.id) else {
            return 0;
        };
        let mut hard = 0;
        for &d in deps {
            let Some((ds, _)) = self.cur[d].slot() else {
                continue;
            };
            if ds >= e {
                continue;
            }
            let dep = &self.world.items[d];
            if dep.class == Class::Movable && !self.assigned[d] {
                pending.insert((ds, dep.id, d));
                continue;
            }
            let was_broken = match (dep.before.slot(), item.before.slot()) {
                (Some((bs, _)), Some((_, be))) => bs < be,
                _ => false,
            };
            if !was_broken && dep.class != Class::Off {
                hard += 1;
            }
        }
        hard
    }

    /// The best few slots for item `i` in its day, nearest its old start
    /// first, and its last resort: unscheduling a task its day's no-time lane
    /// can hold, or leaving anything else where it is. With them, what looking
    /// for them takes of the budget.
    fn candidates(&self, i: usize) -> (Vec<Cand>, u32) {
        let world = self.world;
        let item = &world.items[i];
        let unschedule = |reason| Cand {
            choice: Choice::Unschedule(reason),
            key: (0, 0, 0, UNSCHEDULE_DISPLACEMENT_S, usize::MAX),
        };
        let (Some(d), Some((s0, _))) = (item.day, item.before.slot()) else {
            return (vec![unschedule(UnscheduleReason::NoRoomInDay)], 1);
        };
        let snap = world.snap;
        let gap = world.gap;
        let dur = item.dur;
        let (lo, hi) = world.window[d].plannable;
        let lo = ceil_snap(lo.as_second().max(world.inputs.now.as_second()), snap);
        let hi = hi.as_second() - dur;
        let mut busy: Vec<(i64, i64)> = self.fixed[d].clone();
        let (day_lo, day_hi) = world.window[d].day;
        for j in 0..world.items.len() {
            if j == i || !self.assigned[j] {
                continue;
            }
            if let Some((s, e)) = self.cur[j].slot() {
                if s < day_hi.as_second() && e > day_lo.as_second() {
                    busy.push((s, e));
                }
            }
        }
        busy.sort_unstable();
        let mut soft_busy: Vec<(i64, i64)> = Vec::new();
        for (j, other) in world.items.iter().enumerate() {
            if j == i || self.assigned[j] || other.class != Class::Movable {
                continue;
            }
            if let Some(slot) = self.cur[j].slot() {
                soft_busy.push(slot);
            }
        }
        let has_rules = item.task.is_some_and(|t| {
            t.hard_due.is_some()
                || t.target_due.is_some()
                || !t.blocked_by.is_empty()
                || !t.constraints.is_empty()
        });
        let was = &self.was[i];
        let mut out: Vec<Cand> = Vec::new();
        let mut clean = 0;
        let mut hit_hard = false;
        let mut seq = 0usize;
        if lo <= hi {
            let anchor = floor_snap(s0.clamp(lo, hi), snap).max(lo);
            let mut step = 0i64;
            loop {
                let after = anchor + step * snap;
                let before = anchor - step * snap;
                let mut any = false;
                for (side, c) in [after, before].into_iter().enumerate() {
                    if step == 0 && side == 1 {
                        continue;
                    }
                    if c < lo || c > hi {
                        continue;
                    }
                    any = true;
                    seq += 1;
                    let (s, e) = (c, c + dur);
                    if overlaps_any(&busy, s - gap, e + gap) || !world.reads_back(i, s, e) {
                        continue;
                    }
                    if blocks_at(world, i, s) {
                        hit_hard = true;
                        continue;
                    }
                    let (mut hard, mut soft) = (0u32, 0u32);
                    if has_rules {
                        for b in rules_at(world, i, s, e, &self.cur) {
                            if was.contains(&b) {
                                continue;
                            }
                            match b.1 {
                                PlanSeverity::Hard | PlanSeverity::Blocking => hard += 1,
                                PlanSeverity::Soft => soft += 1,
                                PlanSeverity::Info => {}
                            }
                        }
                    }
                    if hard > 0 {
                        hit_hard = true;
                    }
                    let pushes = u32::try_from(
                        soft_busy
                            .iter()
                            .filter(|&&(s2, e2)| s2 < e + gap && s < e2 + gap)
                            .count(),
                    )
                    .unwrap_or(u32::MAX);
                    if hard == 0 && pushes == 0 && soft == 0 {
                        clean += 1;
                    }
                    out.push(Cand {
                        choice: Choice::Slot(s, e),
                        key: (hard, pushes, soft, (s - s0).abs(), seq),
                    });
                }
                if !any || clean >= self.branch {
                    break;
                }
                step += 1;
            }
        }
        let reason = if hit_hard {
            UnscheduleReason::WouldViolateHard
        } else {
            UnscheduleReason::NoRoomInDay
        };
        out.sort_by_key(|c| c.key);
        out.truncate(self.branch);
        // A block has no no-time lane: a commit cannot write it there.
        let last = if item.is_task && !blocks_on_day(world, i, world.window[d].date) {
            Some(unschedule(reason))
        } else {
            self.may_stay(i).then(|| self.stay(i))
        };
        if let Some(last) = last {
            let at = out.partition_point(|c| c.key < last.key);
            out.insert(at, last);
        }
        (out, evals_for(seq, hi - lo))
    }
}

/// What looking at `slots` slots takes of the budget, for an item that can
/// start anywhere in `room` seconds: one for as many as the default snap has
/// there, and one more for each time as many again. So a budget lets a search
/// at a fine snap look at no more slots than one at the default snap.
fn evals_for(slots: usize, room: i64) -> u32 {
    let at_default = usize::try_from(room.max(0) / i64::from(DEFAULT_SNAP_S)).unwrap_or(0) + 1;
    u32::try_from(slots.div_ceil(at_default).max(1)).unwrap_or(u32::MAX)
}

/// Place each of `order` in the first free slot of window day `d`, in order,
/// at or after `not_before` and now. `None` for a task with no room.
pub(crate) fn auto_place(
    world: &World<'_>,
    order: &[usize],
    d: usize,
    not_before: Option<i64>,
) -> Vec<(usize, Option<(i64, i64)>)> {
    let day = &world.window[d];
    let (day_lo, day_hi) = (day.day.0.as_second(), day.day.1.as_second());
    let listed: BTreeSet<usize> = order.iter().copied().collect();
    let mut busy: Vec<(i64, i64)> = world
        .items
        .iter()
        .enumerate()
        .filter(|(j, item)| !listed.contains(j) && item.class != Class::Off)
        .filter_map(|(_, item)| item.before.slot())
        .filter(|&(s, e)| s < day_hi && e > day_lo)
        .collect();
    busy.sort_unstable();
    let lo = day
        .plannable
        .0
        .as_second()
        .max(world.inputs.now.as_second())
        .max(not_before.unwrap_or(i64::MIN));
    let lo = ceil_snap(lo, world.snap);
    let hi = day.plannable.1.as_second();
    let mut out = Vec::with_capacity(order.len());
    for &i in order {
        let dur = world.items[i].dur;
        let mut c = lo;
        let mut found = None;
        while c + dur <= hi {
            let (s, e) = (c, c + dur);
            if !overlaps_any(&busy, s - world.gap, e + world.gap)
                && world.reads_back(i, s, e)
                && !blocks_at(world, i, s)
            {
                found = Some((s, e));
                break;
            }
            c += world.snap;
        }
        if let Some(slot) = found {
            let at = busy.partition_point(|b| *b < slot);
            busy.insert(at, slot);
        }
        out.push((i, found));
    }
    out
}

/// Whether `[s, e)` overlaps any interval of `sorted` (sorted by start).
fn overlaps_any(sorted: &[(i64, i64)], s: i64, e: i64) -> bool {
    // Only intervals starting before `e` can overlap; scan those back from
    // the last, which is cheap because intervals in a day are few and short.
    let upto = sorted.partition_point(|&(bs, _)| bs < e);
    sorted[..upto].iter().any(|&(_, be)| be > s)
}

fn ceil_snap(x: i64, snap: i64) -> i64 {
    x.div_euclid(snap) * snap + if x.rem_euclid(snap) == 0 { 0 } else { snap }
}

fn floor_snap(x: i64, snap: i64) -> i64 {
    x.div_euclid(snap) * snap
}
