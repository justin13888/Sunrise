//! What a notification's button does to the vault.
//!
//! A button can be pressed long after the notification rang, on a device that
//! was offline since, or twice. So the press names which firing it was on, and
//! acts only while that firing is still what the vault says is due: the
//! second press, or one on a task since done, does nothing.
//!
//! A snooze counts from when it runs, as a snooze link does
//! (`docs/07-clients/interaction-patterns.md`): one pressed on a locked vault
//! is five minutes after the unlock.

use jiff::{SignedDuration, Timestamp};
use sunrise_core::{Command, Core, CoreError, FocusStartDraft, Query, QueryResult};
use sunrise_domain::{
    occurrence_token, violations_by_severity, FocusKind, NotificationAction as Action,
    NotificationKind, OccurrenceKey, PlannedFor, PrefTarget, PrefValue, SessionLength, SnoozeKey,
    SnoozeSpan, SunriseTime, TaskState,
};
use sunrise_id::EntityRef;

use super::ledger::NotificationLedger;
use super::plan::{put_off, snoozed};
use super::schedule::{read_inputs, read_policy, Inputs};
use super::sources::{is_dated, Candidate};
use super::{identifier, ClockStyle};
use crate::schedule::reminder_snoozed_to;

/// How long a snooze is kept after it fired, for a device that was offline to
/// read; older ones are dropped by the next snooze.
const KEPT_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// How far past now a press looks for its firing. One can be ahead of the
/// clock: a 09:00 reminder that rang in Tokyo is due again at 09:00 once the
/// reader lands in Toronto, and its buttons still mean the same task.
const AHEAD_MS: u64 = 2 * 24 * 60 * 60 * 1000;

/// One press of a button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Press {
    /// The notification's [`super::PlannedNotification::identifier`].
    pub identifier: String,
    /// Its [`super::PlannedNotification::occurrence`].
    pub occurrence: String,
    /// The button.
    pub action: Action,
}

/// What a press did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PressOutcome {
    /// What the button says, or as much of it as there was to do.
    Done,
    /// Nothing: the notification no longer stands.
    Stale,
    /// The caller completes this task itself, as its lists do, through the
    /// history that can undo it.
    CompleteTask(EntityRef),
    /// The reminder is put off, and its task has to move with it. The caller
    /// defers it to this plan itself, as its lists do, through the history that
    /// can undo it.
    MoveTask(EntityRef, SunriseTime),
    /// The caller skips this occurrence itself, as its routines screen does,
    /// through the history that can undo it.
    SkipOccurrence {
        /// The routine.
        routine: EntityRef,
        /// The occurrence's key.
        key: OccurrenceKey,
        /// The routine's title, for the undo label.
        title: String,
        /// When the occurrence was due, for the undo label.
        at: Timestamp,
    },
}

/// Run `press` against the vault. A button that only opens something is the
/// client's own, and answers [`PressOutcome::Done`] while it stands.
///
/// # Errors
/// A failed read, or a write the core refuses.
pub async fn press(core: &Core, now_ms: u64, press: &Press) -> Result<PressOutcome, CoreError> {
    let policy = read_policy(core).await?.with_every_kind();
    let ahead_ms = now_ms.saturating_add(AHEAD_MS);
    let inputs = read_inputs(core, policy, now_ms, ahead_ms, ClockStyle::H24).await?;
    let found = inputs
        .candidates(&mut NotificationLedger::new())
        .into_iter()
        .filter(|c| c.identifier == press.identifier)
        .flat_map(|c| {
            // One snoozed that has rung and is due again is on screen under
            // the snooze, and rings next without it.
            let shown = [
                snoozed(c.clone(), &inputs.snoozes, inputs.now).0,
                put_off(c.clone(), &inputs.snoozes).0,
            ];
            shown.map(|shown| (c.clone(), shown))
        })
        .find(|(_, c)| c.occurrence == press.occurrence);
    let Some((as_stored, as_shown)) = found else {
        return Ok(PressOutcome::Stale);
    };
    let after = |span: SignedDuration| inputs.now.checked_add(span).ok();
    let until = match press.action {
        Action::SnoozeOneHour | Action::SnoozeTomorrow
            if as_stored.kind == NotificationKind::TaskReminder =>
        {
            let span = if press.action == Action::SnoozeOneHour {
                SnoozeSpan::OneHour
            } else {
                SnoozeSpan::Tomorrow
            };
            return snooze_task(core, &inputs, &as_stored, span).await;
        }
        Action::SnoozeFiveMinutes => after(SignedDuration::from_mins(5)),
        Action::SnoozeFifteenMinutes => after(SignedDuration::from_mins(15)),
        Action::SnoozeOneHour => after(SignedDuration::from_hours(1)),
        Action::SnoozeTomorrow => tomorrow(&inputs, as_stored.due),
        Action::AddFiveMinutes => as_shown
            .due
            .max(inputs.now)
            .checked_add(SignedDuration::from_mins(5))
            .ok(),
        Action::MarkDone => {
            return Ok(as_stored
                .entity
                .map_or(PressOutcome::Stale, PressOutcome::CompleteTask))
        }
        Action::Skip => return skip(core, &as_stored).await,
        Action::StartFocus => return focus(core, &inputs, &as_stored).await,
        Action::StartBreak | Action::EndSession => {
            return end_session(core, &inputs, &as_stored, press.action).await
        }
        _ => return Ok(PressOutcome::Done),
    };
    let Some(until) = until else {
        return Ok(PressOutcome::Stale);
    };
    snooze(core, &inputs, &as_stored, None, until).await?;
    Ok(PressOutcome::Done)
}

/// Put the reminder `c` off by `span`, for every device of the account, and
/// say where its task goes, for the caller to move it
/// ([`reminder_snoozed_to`]).
///
/// The snooze names the firing the task has once it is moved. That is written
/// first: until the move follows it names no firing, and does nothing. A task
/// whose own `hard` constraints refuse that time stays where it is, and only
/// its reminder is snoozed.
async fn snooze_task(
    core: &Core,
    inputs: &Inputs,
    c: &Candidate,
    span: SnoozeSpan,
) -> Result<PressOutcome, CoreError> {
    let Some((id, plan)) = c.entity.zip(c.plan.as_ref()) else {
        return Ok(PressOutcome::Stale);
    };
    let Ok(mut z) = reminder_snoozed_to(
        plan,
        c.due,
        span,
        inputs.now,
        &inputs.tz,
        &inputs.schedule,
        inputs.policy.morning_offset_s,
    ) else {
        return Ok(PressOutcome::Stale);
    };
    if let Some(to) = &z.moves_to {
        let Some(t) = task(core, id).await? else {
            return Ok(PressOutcome::Stale);
        };
        let refused =
            PlannedFor::new(Some(to), t.routine_id.is_some(), &inputs.tz).is_some_and(|at| {
                !violations_by_severity(&t.scheduling_constraints, &at)
                    .0
                    .is_empty()
            });
        if refused {
            z.moves_to = None;
        }
    }
    let of = z.moves_to.as_ref().map(occurrence_token);
    snooze(core, inputs, c, of.as_deref(), z.rings_at).await?;
    Ok(z.moves_to
        .map_or(PressOutcome::Done, |to| PressOutcome::MoveTask(id, to)))
}

/// The day after `now`, at the time of day `due` had.
fn tomorrow(inputs: &Inputs, due: Timestamp) -> Option<Timestamp> {
    let date = inputs
        .now
        .to_zoned(inputs.tz.clone())
        .date()
        .tomorrow()
        .ok()?;
    let time = due.to_zoned(inputs.tz.clone()).time();
    Some(
        date.to_datetime(time)
            .to_zoned(inputs.tz.clone())
            .ok()?
            .timestamp(),
    )
}

/// Write that `c`, or the firing `of` it, fires at `until` instead, for every
/// device of the account, and drop the snoozes that fired long ago.
async fn snooze(
    core: &Core,
    inputs: &Inputs,
    c: &Candidate,
    of: Option<&str>,
    until: Timestamp,
) -> Result<(), CoreError> {
    let key = SnoozeKey {
        kind: c.kind,
        entity: c.entity.filter(|_| !is_dated(c.kind)),
    };
    core.submit(Command::SetPreference {
        key: key.key(),
        value: PrefValue::Snooze {
            of: of.unwrap_or(&c.occurrence).to_owned(),
            until_ms: until.as_millisecond(),
        },
        target: PrefTarget::Vault,
    })
    .await?;
    let old = inputs.now.as_millisecond().saturating_sub(KEPT_MS);
    for (past, z) in &inputs.snoozes {
        if *past != key && z.until_ms < old {
            core.submit(Command::ClearPreference {
                key: past.key(),
                target: PrefTarget::Vault,
            })
            .await?;
        }
    }
    Ok(())
}

async fn task(core: &Core, id: EntityRef) -> Result<Option<sunrise_domain::Task>, CoreError> {
    match core.query(Query::EntityById(id)).await? {
        QueryResult::Task(t) => Ok(Some(*t)),
        _ => Ok(None),
    }
}

/// The occurrence the routine reminder is about, for the caller to skip. The
/// core takes its task back only where nobody has worked on it, so one already
/// started stays.
async fn skip(core: &Core, c: &Candidate) -> Result<PressOutcome, CoreError> {
    let Some(t) = (match c.entity {
        Some(id) => task(core, id).await?,
        None => None,
    }) else {
        return Ok(PressOutcome::Stale);
    };
    let Some((id, near)) = t.routine_id.zip(t.routine_occurrence) else {
        return Ok(PressOutcome::Stale);
    };
    let QueryResult::Routine(routine) = core.query(Query::EntityById(id)).await? else {
        return Ok(PressOutcome::Stale);
    };
    let Some(occurrence_key) = routine.occurrence_key_of(&t.id, near) else {
        return Ok(PressOutcome::Stale);
    };
    Ok(PressOutcome::SkipOccurrence {
        routine: id,
        key: occurrence_key,
        title: routine.template.title.clone(),
        at: near,
    })
}

/// The tasks bound to the occurrence of the block `c` is about.
async fn block_tasks(core: &Core, c: &Candidate) -> Result<Vec<EntityRef>, CoreError> {
    let Some(id) = c.entity else {
        return Ok(Vec::new());
    };
    let QueryResult::Blocks(rows) = core.query(Query::EntityById(id)).await? else {
        return Ok(Vec::new());
    };
    let every = format!("{}.", identifier(c.kind, Some(id), None));
    let key = c.identifier.strip_prefix(&every).unwrap_or_default();
    Ok(rows
        .first()
        .map(|r| r.block.tasks_at(key).into_iter().collect())
        .unwrap_or_default())
}

/// Start a session on the first open task of the block, unless one runs: a
/// second would hide it (`interaction-patterns.md` §URL scheme).
async fn focus(core: &Core, inputs: &Inputs, c: &Candidate) -> Result<PressOutcome, CoreError> {
    if !inputs.sessions.is_empty() {
        return Ok(PressOutcome::Done);
    }
    for id in block_tasks(core, c).await? {
        let open = task(core, id).await?.filter(|t| {
            !t.deleted && matches!(t.state.effective(), TaskState::Todo | TaskState::InProgress)
        });
        if let Some(t) = open {
            start(core, t.id, FocusKind::Work).await?;
            break;
        }
    }
    Ok(PressOutcome::Done)
}

async fn start(core: &Core, task_id: EntityRef, kind: FocusKind) -> Result<(), CoreError> {
    core.submit(Command::StartFocus(FocusStartDraft {
        task_id,
        kind,
        length: SessionLength::OnePomodoro,
        energy: None,
    }))
    .await
    .map(|_| ())
}

/// End the session, and start its break when that is what was pressed.
async fn end_session(
    core: &Core,
    inputs: &Inputs,
    c: &Candidate,
    action: Action,
) -> Result<PressOutcome, CoreError> {
    let Some(session) = inputs.sessions.iter().find(|s| Some(s.id) == c.entity) else {
        return Ok(PressOutcome::Stale);
    };
    core.submit(Command::EndFocus {
        session: session.id,
        actual_focused_ms: None,
        completed_task: false,
    })
    .await?;
    if action == Action::StartBreak {
        start(core, session.task, FocusKind::Break).await?;
    }
    Ok(PressOutcome::Done)
}
