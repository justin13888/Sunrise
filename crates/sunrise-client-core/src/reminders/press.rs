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
    FocusKind, InterruptionLevel, NotificationAction as Action, NotificationKind, OccurrenceKey,
    PrefTarget, PrefValue, SessionLength, SnoozeKey, SnoozeSpan, TaskState,
};
use sunrise_id::EntityRef;

use super::ledger::NotificationLedger;
use super::plan::{past_a_day, snoozed};
use super::schedule::{read_inputs, read_policy, Inputs};
use super::sources::{is_dated, Candidate};
use super::{identifier, ClockStyle, PlannedNotification};
use super::{AFTER_TOMORROW_NOTE, ON_TOMORROW_NOTE, TOMORROW_ELSEWHERE_NOTE};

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
    /// Nothing: the notification no longer stands, or has still to ring.
    Stale,
    /// Nothing in the vault, which already says what the button asks for. The
    /// caller posts this at once in the pressed one's place, so that the press
    /// is answered where it was made: it has the same identifier and firing,
    /// and is taken down when that one would be.
    Answer(Box<PlannedNotification>),
    /// The caller completes this task itself, as its lists do, through the
    /// history that can undo it.
    CompleteTask(EntityRef),
    /// The caller moves the task's plan by this span itself, as its lists do.
    SnoozeTask(EntityRef, SnoozeSpan),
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
        .map(|c| (c.clone(), snoozed(c, &inputs.snoozes).0))
        .find(|(_, c)| c.identifier == press.identifier && c.occurrence == press.occurrence);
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
            return Ok(snooze_task(&inputs, as_stored, span));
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
    snooze(core, &inputs, &as_stored, until).await?;
    Ok(PressOutcome::Done)
}

/// The task whose plan the caller moves by `span`, or the answer where a
/// snooze until tomorrow has nowhere to move it ([`past_a_day`]).
///
/// The button is not offered there, but one can be on screen with it: a build
/// from before that rule scheduled it, or the time zone changed after it rang.
/// The OS takes a notification down as its button is pressed, so to do nothing
/// would look like a snooze that worked.
fn snooze_task(inputs: &Inputs, c: Candidate, span: SnoozeSpan) -> PressOutcome {
    let Some(id) = c.entity else {
        return PressOutcome::Stale;
    };
    let now = inputs.now;
    let stays = span == SnoozeSpan::Tomorrow
        && c.plan
            .as_ref()
            .is_some_and(|plan| past_a_day(plan, now, &inputs.tz));
    if !stays {
        return PressOutcome::SnoozeTask(id, span);
    }
    // It has still to ring, for a reader who went west since it did.
    if c.due > now {
        return PressOutcome::Stale;
    }
    PressOutcome::Answer(Box::new(answer(inputs, c)))
}

/// The reminder `c` again, now and without a sound, saying which day its task
/// is on, with the buttons that still do something.
///
/// The day is the reader's. [`past_a_day`] goes by the plan's own date, and a
/// task written in a zone ahead can be on tomorrow's date there and still come
/// today: it is said to be neither tomorrow nor later.
fn answer(inputs: &Inputs, mut c: Candidate) -> PlannedNotification {
    let day = |at: Timestamp| at.to_zoned(inputs.tz.clone()).date();
    let plan = c.plan.as_ref().and_then(|plan| plan.resolve_in(&inputs.tz));
    let days = plan.and_then(|at| day(at).since(day(inputs.now)).ok());
    c.actions = c.kind.other_actions().to_vec();
    let note = match days.map(|span| span.get_days()) {
        Some(..=0) => TOMORROW_ELSEWHERE_NOTE,
        Some(1) => ON_TOMORROW_NOTE,
        _ => AFTER_TOMORROW_NOTE,
    };
    PlannedNotification {
        level: InterruptionLevel::Passive,
        deferred_from_ms: None,
        ..PlannedNotification::of(c, note, inputs.now)
    }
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

/// Write that `c` fires at `until` instead, for every device of the account,
/// and drop the snoozes that fired long ago.
async fn snooze(
    core: &Core,
    inputs: &Inputs,
    c: &Candidate,
    until: Timestamp,
) -> Result<(), CoreError> {
    let key = SnoozeKey {
        kind: c.kind,
        entity: c.entity.filter(|_| !is_dated(c.kind)),
    };
    core.submit(Command::SetPreference {
        key: key.key(),
        value: PrefValue::Snooze {
            of: c.occurrence.clone(),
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
