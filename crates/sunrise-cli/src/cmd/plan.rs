//! `plan` ("Plan My Day") and `defer <id>... spread`: tasks given times in
//! free time (`docs/08-features/planner.md` §Plan My Day, §Placing tasks).
//!
//! Which tasks the day takes is the core's answer (`Query::DayToPlan`), and
//! where each goes is its planner's, so what this prints is what the apps
//! preview. Neither writes anything until the preview is confirmed; what it
//! then commits is that preview and one `sunrise undo`.

use std::collections::BTreeMap;
use std::io::Write as _;

use serde_json::{json, Value};
use sunrise_cli::i18n::strings;
use sunrise_cli::when::{self, When};
use sunrise_core::{DayToPlan, PlanError, Query, QueryResult};
use sunrise_domain::planner::{
    PlanDiff, PlanIntent, PlanMove, PlanPin, PlanPosition, UnplacedReason,
};
use sunrise_domain::{SunriseTime, TodayGroup};
use sunrise_id::EntityRef;

use super::{files, read_task, task_id, CmdResult, Ctx};

/// What followed `sunrise plan`.
#[derive(Debug, Default, PartialEq, Eq)]
struct Args {
    /// `<id>...`: tasks planned as well as the day's own.
    add: Vec<EntityRef>,
    /// `--skip <id>`: tasks of the day left out.
    skip: Vec<EntityRef>,
    /// `--at <id> <time>`: tasks given a time by hand, which adds them too.
    at: Vec<(EntityRef, String)>,
    /// `--undated`: list the tasks with no date.
    undated: bool,
    /// `--yes`: apply without asking.
    yes: bool,
}

fn args(rest: &[String]) -> CmdResult<Args> {
    let mut out = Args::default();
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().ok_or_else(strings::plan::usage);
        match a.as_str() {
            "--yes" => out.yes = true,
            "--undated" => out.undated = true,
            "--skip" => out.skip.push(task_id(value()?)?),
            "--at" => {
                let id = task_id(value()?)?;
                out.at.push((id, value()?.clone()));
            }
            flag if flag.starts_with("--") => return Err(strings::plan::usage().into()),
            id => out.add.push(task_id(id)?),
        }
    }
    Ok(out)
}

/// `plan [<id>...] [--skip <id>]... [--at <id> <time>]... [--undated] [--yes]`.
pub(super) async fn plan(ctx: &Ctx<'_>, rest: &[String]) -> CmdResult {
    let args = args(rest)?;
    let files = files::counts(ctx).await?;
    let mut agreed = None;
    loop {
        let now_ms = ctx.core.now_ms();
        let QueryResult::DayToPlan(day) = ctx.core.query(Query::DayToPlan { now_ms }).await? else {
            return Err(strings::general::unexpected_result().into());
        };
        let Some(intent) = day_intent(ctx, &args, &day)? else {
            if ctx.json {
                let none = json!([]);
                sunrise_cli::json::print(&day_json(ctx, &day, &files, (&none, &none), false));
            } else {
                println!("{}", strings::plan::nothing(&day.date.to_string()));
                print_undated(&day, &files, args.undated);
            }
            return Ok(());
        };
        let diff = ctx.core.plan_preview(&intent)?;
        let titles = titles(ctx, &diff).await?;
        if !ctx.json {
            println!("{}", strings::plan::heading(&day.date.to_string()));
            print_diff(ctx, &diff, &titles, Some(&day));
            print_undated(&day, &files, args.undated);
        }
        let label = strings::undo::plan_day(i64::try_from(diff.moves.len()).unwrap_or(i64::MAX));
        let Some(applied) = decide(ctx, &diff, args.yes, label, &mut agreed).await? else {
            continue;
        };
        if ctx.json {
            let (placed, unplaced) = diff_json(ctx, &diff, &titles, Some(&day));
            sunrise_cli::json::print(&day_json(ctx, &day, &files, (&placed, &unplaced), applied));
        }
        return Ok(());
    }
}

/// The day's tasks and those `args` adds, less those it leaves out, placed on
/// `day`; `None` when that is none.
fn day_intent(ctx: &Ctx<'_>, args: &Args, day: &DayToPlan) -> CmdResult<Option<PlanIntent>> {
    let mut pinned: Vec<PlanPin> = Vec::new();
    for (task, phrase) in &args.at {
        let Some(When::At(at)) = when::read(phrase, ctx.now(), &ctx.reader()) else {
            return Err(strings::plan::needs_time(phrase).into());
        };
        pinned.retain(|p| p.task != *task);
        pinned.push(PlanPin { task: *task, at });
    }
    let own = day.tasks.iter().map(|t| t.task.id);
    let mut tasks: Vec<EntityRef> = Vec::new();
    for id in own
        .chain(args.add.iter().copied())
        .chain(pinned.iter().map(|p| p.task))
    {
        if !args.skip.contains(&id) && !tasks.contains(&id) {
            tasks.push(id);
        }
    }
    pinned.retain(|p| tasks.contains(&p.task));
    Ok((!tasks.is_empty()).then_some(PlanIntent::AutoPlace {
        tasks,
        day: day.date,
        not_before: None,
        pinned,
    }))
}

/// `defer <id>... spread [--yes]`: defer the tasks into the free time of the
/// coming days, and list what did not fit. It asks before it writes, as
/// `plan` does.
pub(super) async fn spread(ctx: &Ctx<'_>, mut tasks: Vec<EntityRef>, yes: bool) -> CmdResult {
    let mut agreed: Option<Vec<PlanMove>> = None;
    loop {
        let at_ms = ctx.core.now_ms();
        let QueryResult::DaySchedule(today) = ctx.core.query(Query::DaySchedule { at_ms }).await?
        else {
            return Err(strings::general::unexpected_result().into());
        };
        if agreed.is_some() {
            // One finished or deleted while the question was open is no longer
            // deferred.
            let mut open = Vec::with_capacity(tasks.len());
            for id in tasks {
                if read_task(ctx.core, id).await.is_ok_and(|t| t.is_open()) {
                    open.push(id);
                }
            }
            tasks = open;
            if tasks.is_empty() {
                println!("{}", strings::plan::not_applied());
                return Ok(());
            }
        }
        let intent = PlanIntent::Spread {
            tasks: tasks.clone(),
            from: today.date,
        };
        let diff = ctx.core.plan_preview(&intent)?;
        let titles = titles(ctx, &diff).await?;
        if !ctx.json {
            print_diff(ctx, &diff, &titles, None);
        }
        let moved = diff.moves.iter().map(|m| titles[&m.item].as_str());
        let label = strings::undo::defer(&moved.collect::<Vec<_>>().join(", "));
        let Some(applied) = decide(ctx, &diff, yes, label, &mut agreed).await? else {
            continue;
        };
        if ctx.json {
            let (placed, unplaced) = diff_json(ctx, &diff, &titles, None);
            sunrise_cli::json::print(
                &json!({ "placed": placed, "unplaced": unplaced, "applied": applied }),
            );
        }
        return Ok(());
    }
}

/// Ask whether to write the plan on screen, and write it on a yes. Says
/// whether it was written, or `None` when something changed since it was
/// made, which leaves a new one to show.
///
/// `agreed` keeps what was said yes to: the same moves again need no second
/// answer, and any others do.
async fn decide(
    ctx: &Ctx<'_>,
    diff: &PlanDiff,
    yes: bool,
    label: String,
    agreed: &mut Option<Vec<PlanMove>>,
) -> CmdResult<Option<bool>> {
    if diff.is_empty() {
        return Ok(Some(false));
    }
    let same = agreed.as_ref() == Some(&diff.moves);
    if !(yes || same || (!ctx.json && confirmed()?)) {
        if !ctx.json {
            println!("{}", strings::plan::not_applied());
        }
        return Ok(Some(false));
    }
    let done = ctx.history.commit_plan(ctx.core, diff, label.clone()).await;
    let not_undoable = match done {
        Ok((_, not_undoable)) => not_undoable,
        Err(PlanError::Stale) => {
            eprintln!("{}", strings::general::note(&strings::plan::changed()));
            *agreed = Some(diff.moves.clone());
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    };
    ctx.dirty.set(true);
    if not_undoable.is_some() {
        let why = strings::undo::not_undoable(&label);
        eprintln!("{}", strings::general::note(&why));
    }
    if !ctx.json {
        println!("{}", strings::plan::applied());
    }
    Ok(Some(true))
}

/// Ask on stderr, and read the answer from stdin; no answer is a no.
fn confirmed() -> CmdResult<bool> {
    eprint!("{} ", strings::plan::confirm());
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(matches!(line.trim().to_lowercase().as_str(), "y" | "yes"))
}

/// The title of every task `diff` names.
async fn titles(ctx: &Ctx<'_>, diff: &PlanDiff) -> CmdResult<BTreeMap<EntityRef, String>> {
    let mut out = BTreeMap::new();
    let moved = diff.moves.iter().map(|m| m.item);
    let left = diff.unplaced.iter().flat_map(|u| {
        let on = match u.reason {
            UnplacedReason::WaitsOn(on) => Some(on),
            _ => None,
        };
        std::iter::once(u.item).chain(on)
    });
    for id in moved.chain(left) {
        if let std::collections::btree_map::Entry::Vacant(e) = out.entry(id) {
            // A blocker can be a task this device does not hold.
            let title = read_task(ctx.core, id).await.map(|t| t.title);
            e.insert(title.unwrap_or_else(|_| id.to_str()));
        }
    }
    Ok(out)
}

/// Each task `diff` gives a time, in the order of the day.
fn slots<'a>(
    ctx: &Ctx<'_>,
    diff: &'a PlanDiff,
) -> Vec<(EntityRef, &'a SunriseTime, &'a SunriseTime)> {
    let reader = ctx.reader();
    let mut out: Vec<_> = diff
        .moves
        .iter()
        .filter_map(|m| match &m.after {
            PlanPosition::Slot { start, end } => Some((m.item, start, end)),
            _ => None,
        })
        .collect();
    out.sort_by_key(|(id, start, _)| (start.resolve_in(&reader), *id));
    out
}

fn print_diff(
    ctx: &Ctx<'_>,
    diff: &PlanDiff,
    titles: &BTreeMap<EntityRef, String>,
    day: Option<&DayToPlan>,
) {
    let reader = ctx.reader();
    for (id, start, end) in slots(ctx, diff) {
        let mut notes = Vec::new();
        if let Some(row) = day.and_then(|d| row_of(d, id)) {
            notes.extend(row.why.map(why_text));
            if !row.places.is_empty() {
                notes.push(strings::plan::at_place(&row.places.join(", ")));
            }
        }
        if diff.violations.iter().any(|v| v.item == id && v.introduced) {
            notes.push(strings::plan::breaks_a_limit());
        }
        let notes = if notes.is_empty() {
            String::new()
        } else {
            format!("  ({})", notes.join("; "))
        };
        println!(
            "  {} -> {}  {}  {}{notes}",
            when::describe(start, &reader),
            when::describe(end, &reader),
            id.to_str(),
            titles[&id],
        );
    }
    if !diff.unplaced.is_empty() {
        println!("{}", strings::plan::did_not_fit());
    }
    for u in &diff.unplaced {
        println!(
            "  {}  {}  ({})",
            u.item.to_str(),
            titles[&u.item],
            reason_text(u.reason, titles)
        );
    }
    if diff.truncated {
        println!("{}", strings::plan::truncated());
    }
}

/// How many tasks have no date, or each of them when asked.
fn print_undated(day: &DayToPlan, files: &BTreeMap<EntityRef, u32>, list: bool) {
    let count = i64::try_from(day.undated.len()).unwrap_or(i64::MAX);
    if count == 0 {
        return;
    }
    if list {
        println!("{}", strings::plan::undated());
        for t in &day.undated {
            let mark = files::mark(files, t.task.id);
            println!("  {}  {}{mark}", t.task.id.to_str(), t.task.title);
        }
    } else {
        println!("{}", strings::plan::undated_count(count));
    }
}

fn row_of(day: &DayToPlan, id: EntityRef) -> Option<&sunrise_core::TaskToPlan> {
    day.tasks
        .iter()
        .chain(&day.undated)
        .find(|t| t.task.id == id)
}

fn why_text(why: TodayGroup) -> String {
    match why {
        TodayGroup::Planned => strings::today::planned(),
        TodayGroup::CarriedOver => strings::today::carried_over(),
        TodayGroup::DueToday => strings::today::due_today(),
        TodayGroup::Late => strings::today::late(),
    }
}

fn reason_text(reason: UnplacedReason, titles: &BTreeMap<EntityRef, String>) -> String {
    match reason {
        UnplacedReason::NoRoom => strings::plan::no_room(),
        UnplacedReason::PastDeadline => strings::plan::past_deadline(),
        UnplacedReason::Constraint => strings::plan::constraint(),
        UnplacedReason::WaitsOn(on) => strings::plan::waits_on(&titles[&on]),
        UnplacedReason::PlannedLater => strings::plan::planned_later(),
        UnplacedReason::NotSearched => strings::plan::not_searched(),
    }
}

/// The token `--json` gives a reason.
const fn reason_token(reason: UnplacedReason) -> &'static str {
    match reason {
        UnplacedReason::NoRoom => "no_room",
        UnplacedReason::PastDeadline => "past_deadline",
        UnplacedReason::Constraint => "constraint",
        UnplacedReason::WaitsOn(_) => "waits_on",
        UnplacedReason::PlannedLater => "planned_later",
        UnplacedReason::NotSearched => "not_searched",
    }
}

/// `placed` and `unplaced`, as `--json` prints them.
fn diff_json(
    ctx: &Ctx<'_>,
    diff: &PlanDiff,
    titles: &BTreeMap<EntityRef, String>,
    day: Option<&DayToPlan>,
) -> (Value, Value) {
    let reader = ctx.reader();
    let placed = slots(ctx, diff)
        .into_iter()
        .map(|(id, start, end)| {
            let row = day.and_then(|d| row_of(d, id));
            json!({
                "id": id.to_str(),
                "title": titles[&id],
                "why": row.and_then(|r| r.why).map(TodayGroup::as_str),
                "places": row.map_or(&[][..], |r| &r.places),
                "starts_at": sunrise_cli::json::time(start, &reader),
                "ends_at": sunrise_cli::json::time(end, &reader),
            })
        })
        .collect();
    let unplaced = diff
        .unplaced
        .iter()
        .map(|u| {
            let on = match u.reason {
                UnplacedReason::WaitsOn(on) => Some(on.to_str()),
                _ => None,
            };
            json!({
                "id": u.item.to_str(),
                "title": titles[&u.item],
                "reason": reason_token(u.reason),
                "waits_on": on,
            })
        })
        .collect();
    (placed, unplaced)
}

fn day_json(
    ctx: &Ctx<'_>,
    day: &DayToPlan,
    files: &BTreeMap<EntityRef, u32>,
    (placed, unplaced): (&Value, &Value),
    applied: bool,
) -> Value {
    let reader = ctx.reader();
    let undated: Vec<_> = day.undated.iter().map(|t| t.task.clone()).collect();
    json!({
        "date": day.date.to_string(),
        "placed": placed,
        "unplaced": unplaced,
        "undated": sunrise_cli::json::tasks(&undated, &reader, Some(files)),
        "applied": applied,
    })
}
