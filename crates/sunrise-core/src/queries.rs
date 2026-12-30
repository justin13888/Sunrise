//! Read queries.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use sunrise_domain::search::{Highlighted, NoticeKind, SearchKind};
use sunrise_domain::AwaySummary;
use sunrise_domain::{
    ActivityEvent, Attachment, Block, Context, DailyReview, EffectiveTaskState, EndOfDayPlan,
    Energy, EnergyFit, ExportDataset, ExportFormat, FocusSession, FocusStats, MorningSummary,
    Place, ResolvedPref, ReviewSnapshot, RoutineView, SavedView, SessionPlan, Shift, Stream,
    StreamColor, Task, Trends, UnblockCascade, WeeklyReview,
};
use sunrise_id::EntityRef;

use crate::alerts::RemovedBy;

/// Read query.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Query {
    /// Today view: every open task planned, or with a deadline of either
    /// kind, on or before the planner day containing `now_ms` in the
    /// device's zone (`docs/10-cross-cutting/time.md` §4), by resolved time.
    /// [`Query::TodayView`] is the same set grouped as ADR-0047 composes
    /// Today, with each task's lateness.
    Today {
        /// "Now" (ms since epoch).
        now_ms: u64,
        /// Filter to these contexts (empty means all).
        contexts: Vec<EntityRef>,
    },
    /// The Inbox view (ADR-0046 §3): the open, live tasks with no stream, no
    /// plan, no deadline and no `triaged_at`
    /// ([`sunrise_domain::Task::in_inbox`]), in manual order, as
    /// [`Query::StreamTasks`] is.
    Inbox,
    /// All tasks in a single Stream, in manual order: every task placed by
    /// `Command::MoveTasks` first, by `sort_order` and then by id, and then
    /// the rest, unplanned first and by when each lands
    /// ([`sunrise_domain::task_order`], #340). The legacy Inbox reference
    /// ([`sunrise_domain::inbox_stream_ref`]) lists the tasks of no stream,
    /// triaged or not: the set a manual order is kept within beside the
    /// streams'.
    StreamTasks(EntityRef),
    /// All live tasks carrying one Context.
    ///
    /// The Context counterpart of [`Query::StreamTasks`]. Streams partition
    /// tasks and Contexts cut across them
    /// (`docs/02-domain/contexts-and-tags.md`), so "everything tagged
    /// `@errands`" is a first-class listing, not a filter over one Stream —
    /// and without it a Context is only ever reachable as a capture token,
    /// never as a place to stand.
    ///
    /// In manual order, as [`Query::StreamTasks`] is: the tasks' keys are
    /// one order per task, so a Context listing interleaves its Streams'
    /// arrangements by key.
    ContextTasks(EntityRef),
    /// One entity by id.
    EntityById(EntityRef),
    /// Connected device list.
    DeviceList,
    /// The account's identity chain, as this replica folds it.
    ///
    /// Answers the question every other membership answer is relative to: who
    /// is this account, how many times has it changed hands, and does *this*
    /// device still speak for it. Without it a user shown `current: false` on
    /// a device list has no way to tell "that device was excluded" from "this
    /// replica has fallen behind the chain".
    IdentityStatus,
    /// Snapshot of sync status.
    SyncStatus,
    /// All live streams, with open-task counts. The Inbox is a view, not a
    /// stream, and has no row here (ADR-0046 §3); [`Query::Inbox`] counts it.
    StreamList,
    /// All live (non-deleted) contexts, with the count of tasks carrying each.
    Contexts,
    /// All live (non-deleted) routines.
    Routines,
    /// Open tasks with their derived dependency state, ordered actionable-first
    /// and then by how much finishing each one would unblock.
    ///
    /// This is the read path for the derived `blocked` / `blocks_others` pair
    /// from `docs/02-domain/tasks.md`: neither is stored on the Task, both are
    /// recomputed here from the dependency index against the blockers' *current*
    /// states, so a blocker completing anywhere (locally or via a merge) flips
    /// its dependents without any repair pass.
    Actionable {
        /// Restrict to one Stream; `None` spans every stream.
        stream: Option<EntityRef>,
        /// Maximum number of rows.
        limit: u32,
    },
    /// **Focus Planner**: the ranked queue of what to work on next
    /// (`docs/08-features/focus-mode.md` §Focus Planner).
    ///
    /// Three stacked criteria, all derived and none stored:
    /// 1. **actionable only** — anything with an open blocker never appears,
    ///    so the planner is never a dead end;
    /// 2. **energy-matched** against the session's declared budget, so deep
    ///    work lands in deep-work windows; and
    /// 3. **ranked by leverage** — how much open work finishing it releases —
    ///    then `due_at`, `priority`, `scheduled_at`.
    ///
    /// Shares the dependency walk with [`Query::Actionable`]; the ranking
    /// itself is the pure `sunrise_domain::focus::rank_focus_plan`.
    FocusPlan {
        /// Restrict to one Stream; `None` spans every stream.
        stream: Option<EntityRef>,
        /// The session's declared energy budget. `None` means "no signal" and
        /// energy drops out of the ranking entirely.
        energy: Option<Energy>,
        /// How the proposed session would be sized, used to fill each row's
        /// `suggested` plan (chunk N-of-M included).
        length: sunrise_domain::SessionLength,
        /// Maximum number of rows.
        limit: u32,
    },
    /// Focus sessions for one Task, newest first — including any that are
    /// **still running** (a `start` with no `end`).
    TaskFocusSessions {
        /// Target task.
        task: EntityRef,
        /// Maximum number of rows.
        limit: u32,
    },
    /// Every focus session that has not ended yet, across all tasks.
    ///
    /// A client resuming after a crash reads this to find the session it left
    /// running; a dangling start is a valid state, not a repair case.
    RunningFocusSessions,
    /// **Estimate calibration** and focus totals: a pure fold over the
    /// immutable session log (`docs/08-features/focus-mode.md` §Estimate
    /// calibration), bucketed per Stream and per energy.
    FocusStats {
        /// Restrict to one Stream; `None` spans every stream.
        stream: Option<EntityRef>,
        /// Only fold sessions started at or after this instant (ms since
        /// epoch); `None` folds the whole log.
        since_ms: Option<u64>,
        /// "Now" (ms since epoch), from the injected clock — the only time
        /// that enters the fold, and only to price sessions still running.
        now_ms: u64,
    },
    /// **Unblock cascade**: what completing `task` released
    /// (`docs/08-features/focus-mode.md` §Unblock cascade).
    ///
    /// Recomputes the graph frontier around the task against the blockers'
    /// *current* states, so it is correct whether the completion happened here
    /// or merged in from another device. Informational; it keeps no score.
    UnblockCascade(EntityRef),
    /// **Weekly review** (`docs/08-features/reviews-and-stats.md` §Weekly
    /// review): every step's list, in one read.
    ///
    /// Assembled by the pure `sunrise_domain::build_weekly_review` from four
    /// folds the engine feeds it — the activity feed, the trend fold, the focus
    /// fold and the per-Routine drift measure — so the review can never
    /// disagree with the timeline or the stats screens about what happened.
    WeeklyReview {
        /// Start of the week to review; `None` reviews the week containing
        /// `now_ms`.
        week_start_ms: Option<u64>,
        /// "Now" (ms since epoch), from the injected clock. Fixes the week
        /// grid and prices any still-running focus session.
        now_ms: u64,
    },
    /// **Daily review** (spec §Daily review, off by default): the 60-second
    /// glance — recent captures, today's plan, and which of it is blocked.
    DailyReview {
        /// Start of the glance window (typically yesterday evening).
        since_ms: u64,
        /// "Now" (ms since epoch).
        now_ms: u64,
    },
    /// **Per-Stream trends** (spec §Stats): completed / deferred / created per
    /// week for the last `weeks` civil weeks, whole-vault and per Stream.
    ///
    /// Folded from the op log rather than from `tasks.completed_at`, because
    /// the spec's stability rule ("a re-open decrements the week of the
    /// *original* completion") needs an instant the materialized register no
    /// longer holds.
    StreamTrends {
        /// How many weeks back to report; clamped to a sane maximum.
        weeks: u32,
        /// "Now" (ms since epoch).
        now_ms: u64,
    },
    /// **Activity timeline** for one Task or Stream (spec §Activity timeline):
    /// user-visible ops only, newest first.
    ActivityTimeline {
        /// Task or Stream whose feed to read.
        entity: EntityRef,
        /// Maximum number of rows.
        limit: u32,
    },
    /// Saved review snapshots, newest window first — the spec's "queryable in
    /// History".
    ReviewHistory {
        /// Maximum number of rows.
        limit: u32,
    },
    /// **Export** one stats dataset as JSON or CSV (spec §Export).
    ExportStats {
        /// Which dataset.
        dataset: ExportDataset,
        /// Serialization format.
        format: ExportFormat,
        /// Weeks of history for the trend dataset.
        weeks: u32,
        /// "Now" (ms since epoch).
        now_ms: u64,
    },
    /// **Calendar grid, one day**: every live Block overlapping the civil day
    /// that contains `day_ms`, in the device's zone.
    ///
    /// Overlap, not containment — a block that started yesterday evening and
    /// runs past midnight belongs on today's grid. A recurring block is one
    /// row per occurrence, each with its key ([`BlockRow::occurrence_key`]).
    DayBlocks {
        /// Any instant inside the day to show (ms since epoch).
        day_ms: u64,
    },
    /// **Calendar grid, one week**: every live Block overlapping the seven
    /// civil days of the week containing `week_ms`.
    ///
    /// The week begins on the `week_start` preference, as `WeekGrid` and every
    /// other weekly fold does (`docs/10-cross-cutting/time.md` §4). The
    /// window is built from civil dates rather than by adding 7 x 86_400_000,
    /// so a week containing a DST transition is still exactly seven days.
    WeekBlocks {
        /// Any instant inside the week to show (ms since epoch).
        week_ms: u64,
    },
    /// **Morning summary** (issue #9): what got done since the previous
    /// calendar date, and what still needs a decision today.
    ///
    /// The read behind the morning notification's dedicated view. Everything
    /// it reports is computed on-device after decryption — the relay only ever
    /// sends a content-less wake-up.
    MorningSummary {
        /// "Now" (ms since epoch), from the injected clock. Fixes the civil
        /// day in the device's zone.
        now_ms: u64,
    },
    /// **End-of-day planning** (issue #9): today's still-open tasks, the week
    /// ahead, and the unscheduled backlog to plan from.
    EndOfDayPlan {
        /// "Now" (ms since epoch).
        now_ms: u64,
    },
    /// **Upcoming** (`docs/08-features/planning-views.md` §Upcoming, #351):
    /// the next 7, 14 or 30 civil days from the reader's today, day by day,
    /// and a no-date lane per Stream.
    ///
    /// Days are civil days in the device's zone, each with its own bounds, so
    /// a DST day is 23 or 25 hours and a floating time stays on its wall-clock
    /// day wherever the reader is. The fold is the pure
    /// `sunrise_domain::build_upcoming`.
    Upcoming {
        /// "Now" (ms since epoch), from the injected clock. Fixes today.
        now_ms: u64,
        /// 7, 14 or 30; any other span is refused. `None` reads the
        /// device-local `views.upcoming.span_days` preference.
        span_days: Option<u32>,
        /// Filter tasks to these contexts (empty means all). Blocks are not
        /// filtered.
        contexts: Vec<EntityRef>,
    },
    /// Live Attachments on one Task, oldest first.
    ///
    /// Metadata only — the bytes are fetched separately from the blob store
    /// and opened with the `blob_key` each row carries.
    TaskAttachments(EntityRef),
    /// How many live Attachments each Task has, for the marker on its row.
    ///
    /// One read for a whole list, however many rows it has. A Task with none
    /// is not in the answer, and a removed Attachment is not counted.
    AttachmentCounts,
    /// Search, answered as the tasks it finds, best match first.
    ///
    /// The query language of [`Query::SearchGrouped`]: `text` is parsed by
    /// [`sunrise_domain::search::parse`], so operators work here too, and
    /// only the Tasks group is returned.
    Search {
        /// Raw query text, in the search grammar.
        text: String,
        /// Maximum number of tasks to return.
        limit: u32,
        /// Also match the last bare word as a prefix, for a field the user is
        /// still typing in, as [`Query::SearchGrouped`]'s `prefix` does.
        prefix: bool,
    },
    /// Search every indexed kind, answered grouped by kind with highlights
    /// (`docs/08-features/search.md` §Results, ADR-0052).
    ///
    /// `text` is parsed by [`sunrise_domain::search::parse`], which never
    /// fails: what it cannot read as an operator is searched for as text, and
    /// [`SearchResults::notices`] says why. Date operators resolve in the
    /// device's zone at `now_ms`, with the week starting on `week_start`.
    SearchGrouped {
        /// Raw query text, in the search grammar.
        text: String,
        /// "Now" (ms since epoch), which date operators resolve against.
        now_ms: u64,
        /// Also match the last bare word as a prefix, for a field the user is
        /// still typing in. Saved searches and the CLI leave it off.
        prefix: bool,
        /// Hits per group. `None` is the spec's: 50 tasks and 10 of every
        /// other kind. A "Show all" re-runs the query with `kind:` set and a
        /// larger limit.
        per_group: Option<u32>,
    },
    /// How many ops this replica holds parked, by reason (ADR-0045 §4,
    /// "Visibility").
    ///
    /// A parked op is one this build cannot apply yet, most often because a
    /// newer device wrote a kind this build does not know. It is kept, counted
    /// toward the sync cursor, and replayed after an upgrade, so nothing is
    /// lost — but until this query it was visible only as a log event.
    ParkedOpsSummary,
    /// Every preference key except the bootstrap ones, resolved
    /// (`docs/02-domain/preferences.md` §Scope and resolution), each with
    /// where its value came from. Bootstrap keys are read without the vault,
    /// through `BootstrapPreferences`.
    Preferences,
    /// The day schedule (`docs/02-domain/day-schedule.md`) and the reader's
    /// planner day holding `at_ms`: its bounds, the window it resolved to, and
    /// its plannable span. Resolved in the device's zone at the time of the
    /// read, so a zone change moves the bounds and never the stored times.
    DaySchedule {
        /// Any instant inside the planner day to describe (ms since epoch).
        at_ms: u64,
    },
    /// The unresolved conflicts (ADR-0065 §4): per entity and field, the
    /// winning write and every concurrent write that lost to it, and for a
    /// winning delete, the branches that edited the entity without seeing
    /// it. One entity's, or every entity's when `entity` is `None`.
    Conflicts {
        /// Only this entity's.
        entity: Option<EntityRef>,
        /// Also the quiet fields', whose losers are kept but not shown by
        /// default.
        include_quiet: bool,
    },
    /// Every live saved view (#341), in the saved-views list's order: placed
    /// ones by `sort_order` and id, then the rest by name and id.
    SavedViews,
    /// Evaluate one saved view now, in the reader's zone, over the vault as
    /// it is: the tasks it matches, in its order. The result is never stored
    /// (`docs/08-features/planning-views.md` §Saved views).
    SavedView(EntityRef),
    /// Every live Place (ADR-0051), by name and then id. Holds no presence:
    /// whether the user is at one is `Core`'s, in memory only.
    Places,
    /// Every live context shift (ADR-0073 §1), by start and then id: the
    /// ones that ended and the ones still to come included.
    Shifts,
    /// The one shift in force now ([`sunrise_domain::active_shift`]), if any.
    ActiveShift,
    /// "While you were away" over a shift's window (ADR-0073 §6): the
    /// routine occurrences missed, the deadlines that passed and the tasks
    /// captured, read now in this device's zone.
    AwaySummary(EntityRef),
    /// Today as ADR-0047 composes it (`docs/08-features/planning-views.md`
    /// §Today): each task in Today with its [`sunrise_domain::TodayGroup`]
    /// (planned, carried over, due today, late) and its lateness for the
    /// reader now, in group order. A client renders the groups; it never
    /// decides them.
    TodayView {
        /// "Now" (ms since epoch).
        now_ms: u64,
        /// Filter to these contexts (empty means all).
        contexts: Vec<EntityRef>,
    },
    /// What "Plan My Day" plans (`docs/08-features/planner.md` §Plan My Day):
    /// today's tasks with no time yet, and the undated ones a user may add.
    /// The client sends the first, less what the user took out and with what
    /// they added, as a [`sunrise_domain::planner::PlanIntent::AutoPlace`].
    DayToPlan {
        /// "Now" (ms since epoch).
        now_ms: u64,
    },
    /// Each named task's lateness for the reader now (ADR-0047 §2), in the
    /// order asked: what a list that is not Today or the triage queue shows
    /// a lateness badge from. Refused with `NotFound` for a task this
    /// replica does not hold.
    Lateness {
        /// The tasks.
        ids: Vec<EntityRef>,
    },
    /// The triage queue (ADR-0047 §3): every open task that is `LateHard`,
    /// `LateSoft` or `Stale` for the reader now, not kept since that state
    /// began and not in a paused stream, with its lateness, `LateHard` first,
    /// then `LateSoft`, then `Stale`, each oldest first, then by id.
    ///
    /// Every open task whose plan breaks a `hard` scheduling constraint in
    /// the reader's zone now is in it too, flagged
    /// ([`TriageRow::hard_violation`]), whatever its lateness and whether or
    /// not it was kept, unless its stream is paused or it is a lapsed
    /// occurrence; flagged rows come first
    /// (`docs/02-domain/scheduling-constraints.md` §Hard and soft, #1084).
    Triage,
    /// Every open task that waits on at least one task still open, by id:
    /// what a list marks as blocked (#1477). A task whose blockers are all
    /// done, cancelled or deleted is not in it.
    Blocked,
    /// Every task the named one was told to wait on, open ones first, each
    /// with whether it still holds it back.
    Blockers(EntityRef),
    /// The open tasks the named one could be made to wait on: what a
    /// blocker picker lists. The hits of `text`, or with none the tasks
    /// touched last. One that would close a cycle is listed and says so, so
    /// the picker can explain why it cannot be chosen.
    BlockerChoices {
        /// The task that would wait.
        task: EntityRef,
        /// What was typed, read as `Search` reads it, the last word as a
        /// prefix.
        text: String,
        /// The most to return.
        limit: u32,
    },
    /// The routine occurrences the catch-up policy lapses now: past, open
    /// and untouched occurrences that Today, the stream and context lists
    /// leave out (`docs/02-domain/routines-and-recurrence.md` §Catch-up for
    /// occurrences already materialized), as `Tasks`, in Today's order.
    /// Derived at read time; nothing is written.
    LapsedOccurrences {
        /// "Now" (ms since epoch).
        now_ms: u64,
    },
    /// The Unplanned lane (#1386): every open, live task with no
    /// `planned_at`, no `target_at` and no `hard_due_at`, whatever its stream
    /// and whether or not it was triaged — the tasks no dated view lists, so
    /// they never slip. Newest first (by `created_at`, then by id, both
    /// descending), with the total beside the first `limit`.
    ///
    /// Today and Upcoming pin it above their rows; the sidebar counts it.
    ///
    /// Not the search filter `is:unplanned`, which means no `planned_at`
    /// only and so also matches a task with a deadline; this lane applies
    /// the date rule of `is:unplanned -has:deadline`
    /// (`docs/08-features/planning-views.md` §Unplanned).
    Unplanned {
        /// How many tasks to return; `None` returns them all. The total
        /// counts every one either way.
        limit: Option<u32>,
        /// Filter to these contexts (empty means all), as
        /// [`Query::Today`] filters.
        contexts: Vec<EntityRef>,
    },
}

/// Query result. (Not `Deserialize`: some inner types use Cow/static
/// references in their `serde` impls. Query results are one-direction
/// across the FFI seam.)
#[derive(Debug, Clone, Serialize)]
pub enum QueryResult {
    /// `Today` returns a flat list of tasks (UI groups them).
    Tasks(Vec<Task>),
    /// `Inbox` and `StreamTasks` return tasks.
    StreamTasks(Vec<Task>),
    /// `EntityById` may return a stream.
    Stream(Box<Stream>),
    /// `EntityById` may return a task.
    Task(Box<Task>),
    /// `EntityById` may return a routine.
    Routine(Box<RoutineView>),
    /// `EntityById` may return a context.
    Context(Box<Context>),
    /// `Routines` returns all live routines.
    Routines(Vec<RoutineView>),
    /// `DeviceList` returns one [`DeviceRow`] per device this replica knows
    /// of, revoked ones included.
    Devices(Vec<DeviceRow>),
    /// `IdentityStatus` returns the account's identity chain as this replica
    /// folds it. Boxed to keep the enum small.
    Identity(Box<IdentityStatus>),
    /// Sync status snapshot.
    SyncStatus(crate::events::SyncStatus),
    /// `StreamList` returns stream rows.
    Streams(Vec<StreamRow>),
    /// `Contexts` returns context rows, ordered by name.
    Contexts(Vec<ContextRow>),
    /// `Actionable` returns open tasks plus their derived dependency counts.
    Actionable(Vec<ActionableTask>),
    /// `FocusPlan` returns the ranked planner queue, best pick first.
    FocusPlan(Vec<FocusPlanRow>),
    /// `TaskFocusSessions` / `RunningFocusSessions` return session views.
    FocusSessions(Vec<FocusSessionRow>),
    /// `FocusStats` returns the folded calibration + totals.
    FocusStats(Box<FocusStats>),
    /// `UnblockCascade` returns what a completion released.
    UnblockCascade(Box<UnblockCascade>),
    /// `WeeklyReview` returns the assembled five-step review.
    WeeklyReview(Box<WeeklyReview>),
    /// `DailyReview` returns the 60-second glance.
    DailyReview(Box<DailyReview>),
    /// `StreamTrends` returns the folded weekly trends.
    Trends(Box<Trends>),
    /// `ActivityTimeline` returns one entity's feed, newest first.
    Activity(Vec<ActivityEvent>),
    /// `ReviewHistory` returns saved snapshots, newest window first.
    ReviewSnapshots(Vec<ReviewSnapshot>),
    /// `DayBlocks` / `WeekBlocks` return the calendar grid's rows. So does
    /// `EntityById` on a `blk_` id, as a single-element list — a Block is only
    /// ever useful with its resolved title and bound task titles attached, and
    /// a second one-Block variant would be the same row under another name.
    Blocks(Vec<BlockRow>),
    /// `TaskAttachments` returns one Task's attachment metadata.
    Attachments(Vec<Attachment>),
    /// `AttachmentCounts` returns the Tasks that have any, with how many.
    AttachmentCounts(BTreeMap<EntityRef, u32>),
    /// `MorningSummary` returns the morning view.
    MorningSummary(Box<MorningSummary>),
    /// `EndOfDayPlan` returns the end-of-day view.
    EndOfDayPlan(Box<EndOfDayPlan>),
    /// `Upcoming` returns the days and the no-date lane. Boxed to keep the
    /// enum small.
    Upcoming(Box<Upcoming>),
    /// `ExportStats` returns the rendered document.
    Export(String),
    /// `ParkedOpsSummary` returns one row per reason with at least one parked
    /// op, in reason order. Empty when nothing is parked.
    ParkedOps(Vec<ParkedOpCount>),
    /// `Preferences` returns every non-bootstrap key, in key-table order.
    Preferences(Vec<ResolvedPref>),
    /// `SearchGrouped` returns its groups, in the fixed kind order. Boxed to
    /// keep the enum small.
    Search(Box<SearchResults>),
    /// `Conflicts` returns one row per conflicted field, by entity id and
    /// then field name. Empty when nothing is in conflict.
    Conflicts(Vec<crate::conflicts::EntityConflict>),
    /// `DaySchedule` returns the schedule and one planner day. Boxed to keep
    /// the enum small.
    DaySchedule(Box<PlannerDay>),
    /// `SavedViews` returns the live views; `EntityById` of a `svw_` id
    /// returns the one view, deleted or not.
    SavedViews(Vec<SavedView>),
    /// `SavedView` returns the view and what it matches. Boxed to keep the
    /// enum small.
    SavedView(Box<SavedViewResult>),
    /// `TodayView` returns Today's rows, in group order.
    TodayView(Vec<TodayRow>),
    /// `DayToPlan` returns the day and its tasks. Boxed to keep the enum
    /// small.
    DayToPlan(Box<DayToPlan>),
    /// `Lateness` returns one row per task asked for, in that order.
    Lateness(Vec<TaskLateness>),
    /// `Triage` returns the queue, in its order.
    Triage(Vec<TriageRow>),
    /// `Blocked` returns the ids.
    Blocked(Vec<EntityRef>),
    /// `Blockers` returns one row per blocker, open ones first.
    Blockers(Vec<BlockerRow>),
    /// `BlockerChoices` returns the tasks that can be picked.
    BlockerChoices(Vec<BlockerChoice>),
    /// `Places` returns the live places; `EntityById` of a `plc_` id returns
    /// the one place, deleted or not.
    Places(Vec<Place>),
    /// `Shifts` returns the live shifts; `EntityById` of a `shf_` id returns
    /// the one shift, deleted or not.
    Shifts(Vec<Shift>),
    /// `ActiveShift` returns the shift in force now, if any.
    ActiveShift(Option<Shift>),
    /// `AwaySummary` returns what accrued during the shift.
    AwaySummary(AwaySummary),
    /// `Unplanned` returns the lane's total and its newest tasks.
    Unplanned(Unplanned),
}

/// What [`Query::Unplanned`] returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unplanned {
    /// How many tasks the lane holds in all; `total - tasks.len()` is what a
    /// "Show all" adds.
    pub total: u32,
    /// The newest of them, at most the `limit` asked for.
    pub tasks: Vec<Task>,
}

/// One row of [`Query::Blockers`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BlockerRow {
    /// The blocker.
    pub task: EntityRef,
    /// Its title, or `None` when it was deleted or this replica does not hold
    /// it.
    pub title: Option<String>,
    /// Whether it still holds the task back. A done, cancelled or deleted
    /// blocker does not; one this replica does not hold yet does.
    pub open: bool,
}

/// One row of [`Query::BlockerChoices`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BlockerChoice {
    /// The task that can be waited on.
    pub task: EntityRef,
    /// Its title.
    pub title: String,
    /// Whether waiting on it would close a cycle, which the core refuses.
    pub cycles: bool,
}

/// One row of [`Query::Triage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TriageRow {
    /// The task.
    pub task: Task,
    /// Its lateness for the reader now: why it needs a decision, and since
    /// when.
    pub lateness: sunrise_domain::LatenessState,
    /// Whether its plan breaks a `hard` scheduling constraint for the reader
    /// now, recomputed on this read in the reader's zone. Only a re-plan, a
    /// completion or a drop clears it; Keep does not.
    pub hard_violation: bool,
}

/// One row of [`Query::TodayView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TodayRow {
    /// The task.
    pub task: Task,
    /// Which group of Today it is in.
    pub group: sunrise_domain::TodayGroup,
    /// For [`sunrise_domain::TodayGroup::DueToday`], which deadline falls
    /// today; `None` otherwise.
    pub deadline: Option<sunrise_domain::TodayRowDeadline>,
    /// Its lateness for the reader now.
    pub lateness: sunrise_domain::LatenessState,
}

/// What [`Query::DayToPlan`] returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DayToPlan {
    /// The reader's planner day now.
    pub date: jiff::civil::Date,
    /// The open tasks to place, in Today's order: planned for the day with no
    /// time, carried over, then due that day
    /// ([`sunrise_domain::to_plan`]). One bound to a block still ahead has
    /// its time already, and is left out.
    pub tasks: Vec<TaskToPlan>,
    /// What would be in `tasks` but for the context shift in force, which sets
    /// it aside ([`sunrise_domain::Shift::sets_aside`]): shown to take in, and
    /// never placed unless taken.
    pub paused: Vec<TaskToPlan>,
    /// That shift's name; `None` where `paused` is empty.
    pub paused_for: Option<String>,
    /// The open tasks with no plan and no deadline, newest first: shown to
    /// add from, and never placed unless added.
    pub undated: Vec<TaskToPlan>,
}

/// One task of [`DayToPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TaskToPlan {
    /// The task.
    pub task: Task,
    /// Why it is planned; `None` for an undated one.
    pub why: Option<sunrise_domain::TodayGroup>,
    /// The names of the places it has to be done at, any of which will do.
    /// Shown, and never used to place it (ADR-0051 §4).
    pub places: Vec<String>,
}

/// One row of [`Query::Lateness`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TaskLateness {
    /// The task.
    pub task: EntityRef,
    /// Its lateness for the reader now.
    pub lateness: sunrise_domain::LatenessState,
}

/// What [`Query::SavedView`] returns: the view and the tasks it matches now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SavedViewResult {
    /// The view, as stored.
    pub view: SavedView,
    /// The tasks it matches, in its order. Empty for a view that opens a
    /// screen of its own (calendar, focus, …) rather than a list: the client
    /// opens that screen.
    pub tasks: Vec<Task>,
    /// Contexts the filter names that are deleted or that this replica does
    /// not hold: they match no task, and the reader should be told.
    pub missing_contexts: Vec<EntityRef>,
    /// Context names an import could not resolve, kept on the view and
    /// matched by nothing.
    pub unresolved_names: Vec<String>,
    /// Whether every part of the view is one this build evaluates. `false`
    /// when a newer build added a filter part or a view kind this one
    /// cannot read: the result then shows more than that build would.
    pub complete: bool,
}

/// What [`Query::DaySchedule`] returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerDay {
    /// The planner day's date.
    pub date: jiff::civil::Date,
    /// Where it starts: `boundary(date)`.
    pub start: jiff::Timestamp,
    /// Where it ends: `boundary(date + 1)`, the next day's start.
    pub end: jiff::Timestamp,
    /// The window the date resolved to; `None` when it has no schedule.
    pub window: Option<sunrise_domain::DayWindow>,
    /// Wake to sleep, resolved; `None` when the date has no schedule.
    pub plannable: Option<(jiff::Timestamp, jiff::Timestamp)>,
    /// Every entry of the schedule.
    pub schedule: sunrise_domain::DaySchedule,
}

/// What [`Query::SearchGrouped`] found (`docs/08-features/search.md`
/// §Results).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SearchResults {
    /// One group per kind with a hit, in the fixed order of [`SearchKind`]:
    /// tasks, notes, calendar events, blocks, streams, contexts, places,
    /// attachments, saved views, people. Ranking orders hits within a group,
    /// never the groups.
    pub groups: Vec<SearchGroup>,
    /// What the query read as text or matched nothing for, and why.
    pub notices: Vec<SearchNotice>,
    /// The query's canonical text, which parses back to the same query: what
    /// a saved search stores.
    pub canonical: String,
}

/// The hits of one kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchGroup {
    /// The kind.
    pub kind: SearchKind,
    /// Up to the group's limit, best first.
    pub hits: Vec<SearchHit>,
    /// How many there were before the limit.
    pub total: u32,
}

/// One hit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchHit {
    /// What matched.
    pub entity: EntityRef,
    /// What activating the hit opens: the entity itself, or for an
    /// attachment, the entity it is attached to.
    pub opens: EntityRef,
    /// The title or name, with the matched ranges.
    pub title: Highlighted,
    /// At most 160 scalars of the body around its first match, or `None`
    /// when the body did not match.
    pub snippet: Option<Highlighted>,
}

/// Why part of a query was read as text, left out, or matched nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchNotice {
    /// The reason; [`NoticeKind::code`] is its stable spelling.
    pub kind: NoticeKind,
    /// Where it starts in the query text, in Unicode scalars.
    pub start: u32,
    /// Where it ends, half-open.
    pub end: u32,
    /// What it is about, when that is a name or an operator: the stream
    /// name that matched nothing, the operator this build cannot evaluate.
    pub detail: Option<String>,
}

/// One row of [`Query::ParkedOpsSummary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParkedOpCount {
    /// The stored `parked_ops.reason`, e.g. `unknown_kind`.
    ///
    /// A string rather than [`sunrise_storage::ParkReason`]: a vault a newer
    /// build parked ops in can be opened by an older one, and a count under a
    /// reason this build has no name for is still a count to show.
    pub reason: String,
    /// How many ops are parked under it. Never zero.
    pub count: u64,
}

/// One row of [`Query::DayBlocks`] / [`Query::WeekBlocks`].
///
/// Carries the bound Tasks' titles alongside the Block so a grid can label a
/// block without a query per bound task — and because resolving the Block's
/// own title needs them anyway (`docs/02-domain/time-blocks.md` §Block title).
#[derive(Debug, Clone, Serialize)]
pub struct BlockRow {
    /// The Block.
    pub block: Block,
    /// The title to show, after the shadow-copy / `title_track_task` rules.
    pub title: Option<String>,
    /// Titles of the bound live Tasks this replica has materialized, in
    /// `block.tasks` order. Shorter than `block.tasks` when a binding names a
    /// Task whose op has not arrived yet — a valid state, not a repair case.
    pub task_titles: Vec<String>,
    /// For one occurrence of a recurring block, its key
    /// (`YYYY-MM-DDTHH:MM`, `docs/02-domain/time-blocks.md` §Recurring
    /// blocks): `block` then holds that occurrence's start, end and
    /// exception fields ([`Block::at_occurrence`]), and an edit of it names
    /// the key in its [`sunrise_domain::EditScope`]. `None` for a block that
    /// does not recur, and for a recurring block read by id, whose `block`
    /// is the series as stored.
    pub occurrence_key: Option<String>,
}

/// What [`Query::Upcoming`] returns: the domain's view, each day's blocks
/// as calendar-grid rows.
pub type Upcoming = sunrise_domain::Upcoming<BlockRow>;

/// One day of [`Upcoming`].
pub type UpcomingDay = sunrise_domain::UpcomingDay<BlockRow>;

/// One row of [`Query::FocusPlan`]: a proposal, with the two facts that put it
/// where it is and the session the core would open for it.
#[derive(Debug, Clone, Serialize)]
pub struct FocusPlanRow {
    /// The proposed task. Its `blocked_by` set is populated from the index.
    pub task: Task,
    /// How many open tasks finishing this one releases — the leverage signal.
    pub unblocks: u32,
    /// How this task's energy facet scored against the session budget.
    pub energy_fit: EnergyFit,
    /// The session the core would open: planned length and `chunk N of M`.
    pub suggested: SessionPlan,
    /// Work sessions this task has already had, which is what makes the
    /// suggested chunk read "3 of 4" rather than always "1 of 4".
    pub prior_sessions: u32,
}

/// One row of a focus-session query: the assembled
/// [`sunrise_domain::FocusSession`] view plus the two derived facts a caller
/// would otherwise have to recompute for itself.
#[derive(Debug, Clone, Serialize)]
pub struct FocusSessionRow {
    /// Start, optional end, and the union of interruptions.
    pub session: FocusSession,
    /// `true` while the session has no `end` op — a valid state.
    pub running: bool,
    /// Focused time: frozen once ended, derived from the clock while running.
    pub focused_ms: u64,
}

/// One row of [`Query::Actionable`]: a Task with the two derived dependency
/// facts that never live on the entity itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionableTask {
    /// The task. Its `blocked_by` set is populated from the dependency index.
    pub task: Task,
    /// User-set state widened with the derived `blocked` case.
    pub effective_state: EffectiveTaskState,
    /// How many of `task.blocked_by` are still open. Blockers this replica has
    /// not materialized yet count as open, so an op that arrives before the
    /// task it references still reads as blocked rather than as actionable.
    pub open_blockers: u32,
    /// How many open tasks are waiting on this one — the derived
    /// `blocks_others` cardinality, and the ranking signal a Focus Planner
    /// wants ("what does finishing this release?").
    pub unblocks: u32,
}

/// One row of [`Query::StreamList`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamRow {
    /// Stream id.
    pub id: EntityRef,
    /// Display name.
    pub name: String,
    /// Stream color.
    pub color: StreamColor,
    /// Count of open tasks (todo / in-progress, not deleted).
    pub open_task_count: u64,
    /// Whether the stream is archived.
    pub archived: bool,
    /// Whether the stream is paused.
    ///
    /// Projected alongside `archived` because a client cannot offer
    /// pause/resume without knowing which one the key means, and reading it
    /// per row through `EntityById` would cost a query per sidebar row.
    pub paused: bool,
    /// The fractional index this row is sorted on, or `""` for a row nothing
    /// has ever ordered.
    ///
    /// Projected because a client that wants to *move* a row needs the keys of
    /// the two rows it landed between, and reading them one `EntityById` at a
    /// time would cost two queries per drag. See
    /// [`sunrise_domain::sort_order::between`].
    pub sort_order: String,
}

/// One row of [`Query::Contexts`].
///
/// Mirrors [`StreamRow`]: identity plus the one count a picker actually needs,
/// so listing contexts never costs a per-row follow-up query.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextRow {
    /// Context id.
    pub id: EntityRef,
    /// Display name, without the leading `@`.
    pub name: String,
    /// Optional description.
    pub description: Option<String>,
    /// Archived contexts stay on their tasks but drop out of pickers and
    /// `@name` capture resolution.
    pub archived: bool,
    /// Number of live (non-deleted) tasks carrying this context.
    pub task_count: u64,
}

/// One of several replacements of one account identity (ADR-0089).
///
/// Whoever holds the secret of the replaced identity can make one, a device that was
/// removed included. [`crate::Command::FollowIdentity`] is how the person chooses.
///
/// Its maker writes the name and the date, so neither says who it is. The rest is what this
/// device knows of the maker.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts about one device, not positions of one state"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentitySide {
    /// The identity that was replaced.
    #[serde(with = "serde_bytes")]
    pub replaced_identity_id: [u8; 16],
    /// The one it was replaced by.
    #[serde(with = "serde_bytes")]
    pub identity_id: [u8; 16],
    /// The device that made this replacement.
    #[serde(with = "serde_bytes")]
    pub maker: [u8; 16],
    /// The name that device gives itself, where this one has its certificate. Another
    /// device can have the same one: show [`Self::maker_short_id`] beside it.
    pub maker_name: Option<String>,
    /// The start of its id: 16 hex digits, or all 32 where another device here begins
    /// with the same 16.
    pub maker_short_id: String,
    /// Whether any device removed the maker, also one whose removals do not count here.
    pub maker_removed: bool,
    /// Which device removed it, by name and short id, where that was another one.
    pub maker_removed_by: Option<String>,
    /// Whether the person removed it on this device.
    pub maker_removed_here: bool,
    /// Whether the device that removed it was removed as well.
    pub remover_removed: bool,
    /// Whether this device made it.
    pub maker_is_this_device: bool,
    /// When this device first heard of the maker, epoch ms. That is the one date here which
    /// the maker does not choose. `None` of one with a name was known before the vault was
    /// upgraded to keep it.
    pub maker_first_heard_ms: Option<u64>,
    /// Whether this device first heard of the maker after a device was removed.
    pub maker_new_after_removal: bool,
    /// When, by the maker's clock, epoch ms.
    pub made_at_ms: u64,
    /// The devices it keeps, of those this device knows: each by name and short id.
    pub devices: Vec<String>,
    /// How many more devices it keeps, which this device does not know.
    pub unknown_devices: usize,
    /// What the maker or a device on its list removed, where that does not count here, by
    /// who did it: this device goes by another list, and may still give those its keys.
    /// What the person has not been shown yet comes first.
    pub removals: Vec<RemovedBy>,
    /// How many more removals there are.
    pub removals_not_shown: usize,
    /// How many of them the person was shown when they chose. It grows with each answer.
    pub removals_answered: usize,
    /// What is told here, in short: two reads with the same mark tell the person the same.
    /// It is over ids and facts. A device writes its own name, so one that renames itself
    /// does not change it, and neither does how many removals are not listed.
    pub mark: String,
    /// Whether it keeps this device. Where it does not, this device has to be paired
    /// again after it is chosen.
    pub names_this_device: bool,
    /// Whether this device follows it now.
    pub followed: bool,
    /// Whether there is nothing to ask about it. The person was shown it when they chose,
    /// or this device follows it, and no removal came since that they have to know of. It can
    /// still be chosen.
    pub answered: bool,
}

impl IdentitySide {
    /// **Whether a client asks once more before the person takes or keeps this one**, and
    /// never offers it in a single step: each that another device made.
    ///
    /// Nothing this device has heard settles which of two is honest. The list it follows
    /// can be the removed device's own, and so can what it heard before. So none is offered
    /// as the safe one, and none is called a stranger.
    #[must_use]
    pub const fn needs_care(&self) -> bool {
        !self.maker_is_this_device
    }
}

/// The account's identity chain, as one replica folds it (ADR-0032).
///
/// Everything here is derived from the op set on this replica and nothing is
/// stored as a verdict, so two replicas holding the same ops report the same
/// thing — and two that do not are *supposed* to differ, which is what makes
/// this worth surfacing rather than hiding behind a boolean.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts about the account, not positions of one state"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityStatus {
    /// The identity the account **started** as: its stable name, unchanged by
    /// every rotation, and the point the chain is folded from.
    ///
    /// This is the value to show a user as "your account", and the one to
    /// compare when asking whether two devices belong together.
    /// [`Self::current_identity_id`] is the key that signs today; this is the
    /// account.
    #[serde(with = "serde_bytes")]
    pub genesis_identity_id: [u8; 16],
    /// The identity **in force**: what every current cert verifies under and
    /// what this device must hold a share of to be a member.
    #[serde(with = "serde_bytes")]
    pub current_identity_id: [u8; 16],
    /// How many transitions separate the genesis from the head.
    ///
    /// `0` on an account that has never rotated. It goes up by one per
    /// revocation and per explicit rotation, so it is also the honest answer
    /// to "how many times has this account changed hands".
    pub transitions: usize,
    /// Whether **this** device signs under the identity in force.
    ///
    /// `false` means this device holds no share of the current identity: it
    /// was left out of a rotation's roster, or it has not yet applied the
    /// transition that moved the head. The two are indistinguishable from here
    /// and a client must not present the first as though it were established —
    /// a device that is merely behind catches up on its next sync.
    pub this_device_is_current: bool,
    /// The device that made the identity in force, `None` where it is the first one.
    pub replaced_by: Option<[u8; 16]>,
    /// The replacements of the identity that the person can choose between, each beside
    /// the one this device follows (ADR-0089). The person is asked as long as one of them
    /// is not [`IdentitySide::answered`]. Empty where there is only one.
    pub sides: Vec<IdentitySide>,
    /// How many more there are than `sides` lists.
    pub sides_not_shown: usize,
    /// Whether this device holds `ID_D_priv` and can therefore seal a recovery
    /// blob.
    ///
    /// True on the account's creator and on a device restored from the
    /// recovery code. A rotation carries it forward by default; revoking the
    /// device that holds it cannot, which is when a user needs a new code.
    pub holds_recovery_key: bool,
    /// Whether this device holds `ID_S_priv` and can therefore speak **for**
    /// the account: issue a `DeviceCert`, sponsor a pairing, rotate the
    /// identity.
    ///
    /// True on the account's creator and on a device restored from the
    /// recovery code. **False on every device admitted by pairing**, which is
    /// `#105`'s fix and not a gap — a device that cannot issue a cert is a
    /// device that cannot certify *itself* back in after being revoked.
    ///
    /// A separate question from [`Self::this_device_is_current`], and the two
    /// are easy to conflate on screen: a paired device is perfectly current —
    /// it is a member, its ops are accepted, it reads everything — and still
    /// cannot admit anybody. Deliberately not the same field as
    /// [`Self::holds_recovery_key`] either: that one is about `ID_D_priv` and
    /// bounds what this device can *read back*, this is about `ID_S_priv` and
    /// bounds what it can *say*.
    pub can_sponsor: bool,
}

/// One row of [`Query::DeviceList`].
///
/// Six bools, and `struct_excessive_bools` is allowed rather than obeyed.
/// Four are independent; `revoked_by_authority` refines `revoked`, and
/// `withdrawable` is a fact about this device's own claim on the row. The lint's remedy is a state machine or two-variant enums, which is
/// the wrong shape here: these are not four positions of one state but four
/// orthogonal facts, and every pair of them is reachable in both combinations.
/// `revoked` and `read_bounded` disagreeing is the whole subject of migration
/// 0028; `current` is false for an honest device that has not applied a
/// rotation yet; `admitted_after_revocation` is a fact about when the row was
/// first seen and is independent of all three. Collapsing any of them would
/// erase a distinction a user is shown on purpose.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRow {
    /// Device id.
    pub device_id: [u8; 16],
    /// Human-readable nickname.
    pub nickname: String,
    /// Platform string.
    pub platform: String,
    /// Revoked: the account **currently** calls this device revoked.
    ///
    /// Derived, and therefore reversible. Since ADR-0041 `device_revocations`
    /// is a fold over the `device_revoke` ledger, so a revocation stops being
    /// believed once the ledger shows its author had itself been revoked, and
    /// this field goes back to `false`. Pair it with [`Self::read_bounded`],
    /// which does not.
    pub revoked: bool,
    /// Whether this device is **read-bounded**: some revocation this vault
    /// believed named it, so it receives no key this vault mints, ever.
    ///
    /// The durable half of revocation, and the one a user is entitled to see
    /// because it does not always agree with [`Self::revoked`].
    /// `read_bounded: true, revoked: false` is the unwind: the fold stopped
    /// believing the revocation and the device is called current again, while
    /// `device_read_bounds` keeps it out of every recipient set
    /// (`0028_device_read_bounds.sql`). Without this field that device reads
    /// as an ordinary member on the list while silently receiving nothing,
    /// which is the one outcome of the fold a user could be surprised by.
    ///
    /// **Word it as a state, not as an accusation, and say the remedy.** The
    /// ordinary cause is honest: retire an old laptop from the desktop, retire
    /// the desktop months later, and the laptop's revocation is unwound
    /// because its author was revoked. The fix is the one this family always
    /// has — revoke it again from a device the account still trusts — and
    /// until someone does, the device is in a state the account does not
    /// really mean.
    ///
    /// `read_bounded: false, revoked: true` cannot happen: the fold takes the
    /// bound over the register it is about to write.
    pub read_bounded: bool,
    /// Whether this device is revoked **by the account identity**: an
    /// authority row names it at the register's last fold (ADR-0058 §7).
    ///
    /// A revocation signed by the `ID_S_priv` of the identity in force is
    /// never gated and seats a revoker the discount never removes, so only
    /// the device holding that identity withdraws it, while that identity is
    /// in force, and a rotation carries it forward. Every other revocation is ordinary, and a
    /// later op can take it back off the list (ADR-0041). This is what lets a
    /// user tell the two apart.
    ///
    /// It is a fact about the register and not about the row that won it: the
    /// cut and `revoked_by` still follow the LWW rule over every ungated row,
    /// so a later ordinary revocation of the same device can win the row
    /// while this stays true. `revoked_by_authority: true, revoked: false`
    /// cannot happen.
    pub revoked_by_authority: bool,
    /// Whether removing this device from here retires the account's recovery code, which
    /// a person must be told before they confirm it (ADR-0089).
    ///
    /// The removed device may hold what the code opens, unless this device paired it.
    /// `false` on this device's own row, and where this device cannot replace the
    /// account identity.
    pub removal_retires_code: bool,
    /// Whether this device is certified under the account identity **in
    /// force**, and therefore a member.
    ///
    /// Separate from `revoked` because the two answer different questions and
    /// a device can be either without the other. `revoked` is a register entry
    /// naming this device id; `current` is whether the identity that issued
    /// this device's cert is the head of the account's transition chain
    /// (ADR-0032).
    ///
    /// A device that left and certified itself back in under a fresh id reads
    /// `revoked: false, current: false` — the register has never heard of the
    /// new id, and that is exactly the bypass
    /// ([#105](https://github.com/justin13888/Sunrise/issues/105)); `current`
    /// is the field that shows it. An honest device that has not yet applied a
    /// rotation reads the same way for a moment, so a UI should present this as
    /// "not active on this account" rather than as an accusation.
    pub current: bool,
    /// Whether this device id was **first seen after** this vault had already
    /// recorded a revocation.
    ///
    /// The durable form of `core.device.admitted_after_revocation`, written by
    /// `DeviceCertPublish` at the moment the certificate applied, because the
    /// predicate is about that moment and nothing left in the schema can
    /// reconstruct it (see `0026_device_admitted_after_revocation.sql`).
    ///
    /// **It is not an accusation, and a UI that renders it as one is wrong.**
    /// Since [#221](https://github.com/justin13888/Sunrise/pull/221) a device
    /// admitted by pairing holds no `ID_S_priv`, so it cannot certify a fresh
    /// device id at all, and the ordinary reason this is true is the innocent
    /// one: somebody paired a new device in an account that had revoked
    /// something earlier. What it is *for* is the case no other field shows —
    /// revoking the device the account was created on from a device that
    /// cannot rotate the identity (`core.identity.rotation_unavailable`) leaves
    /// that revoked device holding the head identity's signing key, so a fresh
    /// id it certifies reads `revoked: false, current: true` and looks like any
    /// other member. Present it as "joined after a device was removed" and let
    /// a human decide.
    ///
    /// Replica-local on purpose: two replicas that applied the revocation and
    /// the certificate in different orders disagree, exactly as they do about
    /// the log line. Nothing derives standing from it.
    pub admitted_after_revocation: bool,
    /// Whether **this** device holds a live revocation of this row's device
    /// that it can withdraw with `Command::WithdrawRevocation` (ADR-0056 §6):
    /// an ordinary one, or one it signed as the account identity where it
    /// still holds the identity in force, which signs the withdrawal
    /// (ADR-0058 §6).
    ///
    /// The only rows on which a client offers "Withdraw revocation". A
    /// revocation another device made is withdrawn by that device, and this
    /// is `false` for it even while `revoked` is true. So is an authority
    /// revocation on a device that no longer holds the identity in force.
    #[serde(default)]
    pub withdrawable: bool,
    /// Whether removing this device from here leaves the account identity as it is, and
    /// the device may hold its secret (ADR-0089 §5). A client says before the removal that
    /// it has to be finished on a device that can replace the identity.
    #[serde(default)]
    pub removal_leaves_identity: bool,
    /// Whether this device was removed, the account identity does not shut it out, and
    /// this device can replace that by removing it again.
    #[serde(default)]
    pub removal_unfinished: bool,
}
