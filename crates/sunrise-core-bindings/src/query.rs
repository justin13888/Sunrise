//! The read surface: every [`sunrise_core::Query`] and its result.
//!
//! Same rule as [`crate::command`] — one variant per query, no aggregation.
//! Anything a client can ask the core, it can ask across the seam.

use sunrise_core::{Query, QueryResult};
use sunrise_domain::{Energy, ExportDataset, ExportFormat, SessionLength};
use sunrise_id::EntityRef;

use crate::conflicts::ConflictItem;
use crate::dto::{
    hex16, ActionableTaskRow, ActivityRow, AttachmentItem, BlockGridRow, Cascade, ContextItem,
    ContextListRow, DailyReviewReport, DeviceListRow, EveningReport, FocusTotals, MorningReport,
    NotificationSettings, ParkedReasonCount, PlanRow, PreferenceItem, Reminder, RoutineItem,
    SessionRow, Snapshot, StreamItem, StreamListRow, SyncSnapshot, TaskItem, TrendReport,
    UnplannedReport, WeeklyReviewReport,
};
use crate::search::SearchReport;
use crate::upcoming::UpcomingReport;

/// A read query.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum CoreQuery {
    /// Today: what is scheduled, due, or pulled in for today.
    Today {
        /// "Now" (epoch ms), from [`crate::SunriseCore::now_ms`].
        now_ms: u64,
        /// Narrow to these contexts; empty means all.
        contexts: Vec<EntityRef>,
    },
    /// The Inbox.
    Inbox,
    /// Every task in one stream.
    StreamTasks {
        /// The stream.
        stream: EntityRef,
    },
    /// Every live task carrying one context.
    ContextTasks {
        /// The context.
        context: EntityRef,
    },
    /// One entity by id.
    EntityById {
        /// The entity.
        id: EntityRef,
    },
    /// Paired devices.
    DeviceList,
    /// The account's identity chain: its stable name, the identity in force,
    /// how many rotations separate them, and whether this device still speaks
    /// for it.
    IdentityStatus,
    /// Sync health.
    SyncStatus,
    /// Streams, with open counts, and a synthetic Inbox row first, counting
    /// the Inbox view, for a client that predates the Inbox being one.
    StreamList,
    /// Contexts, with task counts, by name.
    Contexts,
    /// Live routines.
    Routines,
    /// Open tasks with their derived dependency state, actionable first.
    Actionable {
        /// Narrow to one stream.
        stream: Option<EntityRef>,
        /// Row cap.
        limit: u32,
    },
    /// The focus planner's ranked queue.
    FocusPlan {
        /// Narrow to one stream.
        stream: Option<EntityRef>,
        /// The session's energy budget; absent drops energy from the ranking.
        energy: Option<Energy>,
        /// How a session would be sized.
        length: SessionLength,
        /// Row cap.
        limit: u32,
    },
    /// Focus sessions for one task, newest first, running ones included.
    TaskFocusSessions {
        /// The task.
        task: EntityRef,
        /// Row cap.
        limit: u32,
    },
    /// Every session that has not ended yet.
    RunningFocusSessions,
    /// Focus totals and estimate calibration.
    FocusStats {
        /// Narrow to one stream.
        stream: Option<EntityRef>,
        /// Only fold sessions started at or after this instant (epoch ms).
        since_ms: Option<u64>,
        /// "Now" (epoch ms) — used only to price sessions still running.
        now_ms: u64,
    },
    /// What completing a task released.
    UnblockCascade {
        /// The completed task.
        task: EntityRef,
    },
    /// The weekly review, every step's list in one read.
    WeeklyReview {
        /// Week to review (epoch ms); the week containing `now_ms` when absent.
        week_start_ms: Option<u64>,
        /// "Now" (epoch ms).
        now_ms: u64,
    },
    /// The 60-second daily glance.
    DailyReview {
        /// Start of the glance window (epoch ms).
        since_ms: u64,
        /// "Now" (epoch ms).
        now_ms: u64,
    },
    /// Per-stream weekly trends.
    StreamTrends {
        /// How many weeks back.
        weeks: u32,
        /// "Now" (epoch ms).
        now_ms: u64,
    },
    /// One entity's activity feed, newest first.
    ActivityTimeline {
        /// Task or stream.
        entity: EntityRef,
        /// Row cap.
        limit: u32,
    },
    /// Saved review snapshots, newest window first.
    ReviewHistory {
        /// Row cap.
        limit: u32,
    },
    /// Render one stats dataset as JSON or CSV.
    ExportStats {
        /// Which dataset.
        dataset: ExportDataset,
        /// Which format.
        format: ExportFormat,
        /// Weeks of history for the trend dataset.
        weeks: u32,
        /// "Now" (epoch ms).
        now_ms: u64,
    },
    /// The morning notification's view: what got done since the previous
    /// calendar date, and what still needs a decision today.
    MorningSummary {
        /// "Now" (epoch ms).
        now_ms: u64,
    },
    /// The evening notification's view: today's still-open tasks, the week
    /// ahead, and the unscheduled backlog to plan from.
    EndOfDayPlan {
        /// "Now" (epoch ms).
        now_ms: u64,
    },
    /// The local notifications to schedule with the OS in this window.
    ///
    /// `settings` is the per-device half — global lead time, quiet hours,
    /// primary-device flag — which is never synced and so is supplied here.
    ReminderIntents {
        /// "Now" (epoch ms).
        now_ms: u64,
        /// End of the scheduling window (epoch ms).
        horizon_ms: u64,
        /// This device's settings.
        settings: NotificationSettings,
    },
    /// Live attachments on one task, oldest first. Metadata only: the bytes
    /// come from the blob store and open with each row's `blob_key`.
    TaskAttachments {
        /// The task.
        task: EntityRef,
    },
    /// How many live attachments each task has: the marker on a list's rows,
    /// in one read.
    AttachmentCounts,
    /// The calendar grid for one civil day, in the device's zone. Overlap,
    /// not containment: a block running past midnight is on both days.
    DayBlocks {
        /// Any instant inside the day (epoch ms).
        day_ms: u64,
    },
    /// The calendar grid for one week, starting on the `week_start`
    /// preference, in the device's zone.
    WeekBlocks {
        /// Any instant inside the week (epoch ms).
        week_ms: u64,
    },
    /// Search, answered as the tasks it finds, best first. The text is in
    /// the search grammar, so operators work; only tasks come back.
    Search {
        /// Raw query text.
        text: String,
        /// Row cap.
        limit: u32,
        /// Also match the last bare word as a prefix, for a field the user
        /// is still typing in; a stored or scripted query leaves it off.
        prefix: bool,
    },
    /// How many ops this device holds parked, by reason: ops it keeps but
    /// cannot apply yet, most often because a newer device wrote them.
    ParkedOpsSummary,
    /// Every preference but the bootstrap ones, resolved, each with where
    /// its value came from. The bootstrap keys are read without the vault,
    /// by `bootstrap_preferences`.
    Preferences,
    /// Upcoming: the next 7, 14 or 30 civil days from today in the device's
    /// zone, day by day, then a no-date lane per stream.
    Upcoming {
        /// "Now" (epoch ms), from [`crate::SunriseCore::now_ms`].
        now_ms: u64,
        /// 7, 14 or 30; any other span is an error. Absent reads the
        /// device's `views.upcoming.span_days` preference.
        span_days: Option<u32>,
        /// Narrow tasks to these contexts; empty means all.
        contexts: Vec<EntityRef>,
    },
    /// Search every kind, grouped by kind in a fixed order, with highlight
    /// ranges and the notices the query raised. The text is parsed in the
    /// core; operators (`#stream`, `@context`, `is:late`, `due<fri`, …) are
    /// ASCII on every locale.
    SearchGrouped {
        /// Raw query text.
        text: String,
        /// "Now" (epoch ms), from [`crate::SunriseCore::now_ms`]; date
        /// operators resolve against it in the device's zone.
        now_ms: u64,
        /// Also match the last word as a prefix: set while the user types.
        prefix: bool,
        /// Hits per group; absent is 50 tasks and 10 of every other kind.
        per_group: Option<u32>,
    },
    /// The unresolved conflicts (ADR-0065 §4), one row per conflicted field.
    Conflicts {
        /// Only this entity's; every entity's when absent.
        entity: Option<EntityRef>,
        /// Also the quiet fields', which are kept but not shown by default.
        include_quiet: bool,
    },
    /// The day schedule and the reader's planner day holding `at_ms`
    /// (`docs/02-domain/day-schedule.md`).
    DaySchedule {
        /// Any instant inside the planner day to describe (epoch ms).
        at_ms: u64,
    },
    /// Every live saved view, in the saved-views list's order.
    SavedViews,
    /// Evaluate one saved view now: the tasks it matches, in its order.
    SavedView {
        /// The view.
        id: EntityRef,
    },
    /// Today as ADR-0047 composes it: each task with its group (planned,
    /// carried over, due today, late) and its lateness, in group order.
    TodayView {
        /// "Now" (epoch ms), from [`crate::SunriseCore::now_ms`].
        now_ms: u64,
        /// Narrow to these contexts; empty means all.
        contexts: Vec<EntityRef>,
    },
    /// What "Plan My Day" plans: today's tasks with no time yet, and the
    /// undated ones a user may add.
    DayToPlan {
        /// "Now" (epoch ms), from [`crate::SunriseCore::now_ms`].
        now_ms: u64,
    },
    /// Each named task's lateness for the reader now, in the order asked.
    Lateness {
        /// The tasks.
        ids: Vec<EntityRef>,
    },
    /// The triage queue (ADR-0047 §3), in its order.
    Triage,
    /// The open tasks that wait on at least one task still open.
    Blocked,
    /// What one task was told to wait on, open blockers first.
    Blockers {
        /// The task.
        task: EntityRef,
    },
    /// The open tasks one task could be made to wait on.
    BlockerChoices {
        /// The task that would wait.
        task: EntityRef,
        /// What was typed; empty lists the tasks touched last.
        text: String,
        /// The most to return.
        limit: u32,
    },
    /// Every live Place, by name. Holds no presence.
    Places,
    /// Every live context shift, by start (ADR-0073).
    Shifts,
    /// The shift in force now, if any.
    ActiveShift,
    /// "While you were away" over a shift's window (ADR-0073 §6).
    AwaySummary {
        /// The shift.
        id: EntityRef,
    },
    /// The Unplanned lane (#1386): open tasks with no plan and no deadline,
    /// newest first, with their total.
    Unplanned {
        /// How many tasks to return; `None` for all of them. `Some(0)` is
        /// the count alone.
        limit: Option<u32>,
        /// Narrow to these contexts; empty means all.
        contexts: Vec<EntityRef>,
    },
}

impl CoreQuery {
    /// Lower into the core's own query type. Infallible, for the same reason
    /// [`crate::command::CoreCommand::into_core`] is.
    pub(crate) fn into_core(self) -> Query {
        match self {
            Self::Today { now_ms, contexts } => Query::Today { now_ms, contexts },
            Self::Inbox => Query::Inbox,
            Self::StreamTasks { stream } => Query::StreamTasks(stream),
            Self::ContextTasks { context } => Query::ContextTasks(context),
            Self::EntityById { id } => Query::EntityById(id),
            Self::DeviceList => Query::DeviceList,
            Self::IdentityStatus => Query::IdentityStatus,
            Self::SyncStatus => Query::SyncStatus,
            Self::StreamList => Query::StreamList,
            Self::Contexts => Query::Contexts,
            Self::Routines => Query::Routines,
            Self::Actionable { stream, limit } => Query::Actionable { stream, limit },
            Self::FocusPlan {
                stream,
                energy,
                length,
                limit,
            } => Query::FocusPlan {
                stream,
                energy,
                length,
                limit,
            },
            Self::TaskFocusSessions { task, limit } => Query::TaskFocusSessions { task, limit },
            Self::RunningFocusSessions => Query::RunningFocusSessions,
            Self::FocusStats {
                stream,
                since_ms,
                now_ms,
            } => Query::FocusStats {
                stream,
                since_ms,
                now_ms,
            },
            Self::UnblockCascade { task } => Query::UnblockCascade(task),
            Self::WeeklyReview {
                week_start_ms,
                now_ms,
            } => Query::WeeklyReview {
                week_start_ms,
                now_ms,
            },
            Self::DailyReview { since_ms, now_ms } => Query::DailyReview { since_ms, now_ms },
            Self::StreamTrends { weeks, now_ms } => Query::StreamTrends { weeks, now_ms },
            Self::ActivityTimeline { entity, limit } => Query::ActivityTimeline { entity, limit },
            Self::ReviewHistory { limit } => Query::ReviewHistory { limit },
            Self::ExportStats {
                dataset,
                format,
                weeks,
                now_ms,
            } => Query::ExportStats {
                dataset,
                format,
                weeks,
                now_ms,
            },
            Self::MorningSummary { now_ms } => Query::MorningSummary { now_ms },
            Self::EndOfDayPlan { now_ms } => Query::EndOfDayPlan { now_ms },
            Self::ReminderIntents {
                now_ms,
                horizon_ms,
                settings,
            } => Query::ReminderIntents {
                now_ms,
                horizon_ms,
                settings: settings.into(),
            },
            Self::TaskAttachments { task } => Query::TaskAttachments(task),
            Self::AttachmentCounts => Query::AttachmentCounts,
            Self::DayBlocks { day_ms } => Query::DayBlocks { day_ms },
            Self::WeekBlocks { week_ms } => Query::WeekBlocks { week_ms },
            Self::Search {
                text,
                limit,
                prefix,
            } => Query::Search {
                text,
                limit,
                prefix,
            },
            Self::ParkedOpsSummary => Query::ParkedOpsSummary,
            Self::Preferences => Query::Preferences,
            Self::Upcoming {
                now_ms,
                span_days,
                contexts,
            } => Query::Upcoming {
                now_ms,
                span_days,
                contexts,
            },
            Self::SearchGrouped {
                text,
                now_ms,
                prefix,
                per_group,
            } => Query::SearchGrouped {
                text,
                now_ms,
                prefix,
                per_group,
            },
            Self::Conflicts {
                entity,
                include_quiet,
            } => Query::Conflicts {
                entity,
                include_quiet,
            },
            Self::DaySchedule { at_ms } => Query::DaySchedule { at_ms },
            Self::SavedViews => Query::SavedViews,
            Self::SavedView { id } => Query::SavedView(id),
            Self::TodayView { now_ms, contexts } => Query::TodayView { now_ms, contexts },
            Self::DayToPlan { now_ms } => Query::DayToPlan { now_ms },
            Self::Lateness { ids } => Query::Lateness { ids },
            Self::Triage => Query::Triage,
            Self::Blocked => Query::Blocked,
            Self::Blockers { task } => Query::Blockers(task),
            Self::BlockerChoices { task, text, limit } => {
                Query::BlockerChoices { task, text, limit }
            }
            Self::Places => Query::Places,
            Self::Shifts => Query::Shifts,
            Self::ActiveShift => Query::ActiveShift,
            Self::AwaySummary { id } => Query::AwaySummary(id),
            Self::Unplanned { limit, contexts } => Query::Unplanned { limit, contexts },
        }
    }
}

/// One task another waits on.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BlockerItem {
    /// The blocker.
    pub task: EntityRef,
    /// Its title; `None` when it was deleted or is not on this device.
    pub title: Option<String>,
    /// Whether it still holds the task back.
    pub open: bool,
}

/// One task that can be picked as a blocker.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BlockerChoiceItem {
    /// The task.
    pub task: EntityRef,
    /// Its title.
    pub title: String,
    /// Whether picking it would close a cycle, which the core refuses.
    pub cycles: bool,
}

/// What a query returned.
// The variants are the Swift enum's cases, by value: boxing the largest
// (`Routine`, grown by its four `*_time` fields in #506) would not change
// what crosses the FFI, only add an allocation on this side of it.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, uniffi::Enum)]
pub enum CoreQueryResult {
    /// A task list.
    Tasks {
        /// The tasks.
        tasks: Vec<TaskItem>,
    },
    /// One stream.
    Stream {
        /// The stream.
        stream: StreamItem,
    },
    /// One task.
    Task {
        /// The task.
        task: TaskItem,
    },
    /// One routine.
    Routine {
        /// The routine.
        routine: RoutineItem,
    },
    /// One context.
    Context {
        /// The context.
        context: ContextItem,
    },
    /// Every live routine, projected for a list.
    Routines {
        /// The rows.
        routines: Vec<RoutineItem>,
    },
    /// Paired devices.
    Devices {
        /// The rows.
        devices: Vec<DeviceListRow>,
    },
    /// The account's identity chain.
    Identity {
        /// The account's stable name: the identity it started as. Show this as
        /// "your account"; `current` is only the key that signs today.
        genesis_identity_id: String,
        /// The identity in force, which every current device cert verifies
        /// under.
        current_identity_id: String,
        /// How many rotations separate the two. `0` on an account that has
        /// never rotated.
        transitions: u32,
        /// Whether *this* device still speaks for the account.
        ///
        /// `false` is not an accusation: it means this device holds no share of
        /// the current identity, which is either "it was left out of a
        /// rotation" or "it has not applied the transition yet", and nothing
        /// here can tell those apart. Present it as a state to resolve, not a
        /// verdict.
        this_device_is_current: bool,
        /// Whether this device can seal a recovery blob.
        holds_recovery_key: bool,
    },
    /// Sync health.
    SyncStatus {
        /// The snapshot.
        status: SyncSnapshot,
    },
    /// Streams with open counts.
    Streams {
        /// The rows.
        streams: Vec<StreamListRow>,
    },
    /// Contexts with task counts.
    Contexts {
        /// The rows.
        contexts: Vec<ContextListRow>,
    },
    /// Open tasks with derived dependency counts.
    Actionable {
        /// The rows.
        tasks: Vec<ActionableTaskRow>,
    },
    /// The focus planner's ranked queue.
    FocusPlan {
        /// The rows, best pick first.
        rows: Vec<PlanRow>,
    },
    /// Focus sessions.
    FocusSessions {
        /// The rows.
        sessions: Vec<SessionRow>,
    },
    /// Folded focus totals and calibration.
    FocusStats {
        /// The totals.
        stats: FocusTotals,
    },
    /// What a completion released.
    UnblockCascade {
        /// The cascade.
        cascade: Cascade,
    },
    /// The weekly review.
    WeeklyReview {
        /// The report.
        review: WeeklyReviewReport,
    },
    /// The daily glance.
    DailyReview {
        /// The report.
        review: DailyReviewReport,
    },
    /// Weekly trends.
    Trends {
        /// The report.
        trends: TrendReport,
    },
    /// An activity feed.
    Activity {
        /// The rows, newest first.
        events: Vec<ActivityRow>,
    },
    /// Saved review snapshots.
    ReviewSnapshots {
        /// The rows, newest window first.
        snapshots: Vec<Snapshot>,
    },
    /// The calendar grid's rows. `EntityById` on a `blk_` id returns one row
    /// here rather than in a variant of its own.
    Blocks {
        /// The rows, earliest start first.
        blocks: Vec<BlockGridRow>,
    },
    /// The morning notification's view.
    MorningSummary {
        /// The report.
        report: MorningReport,
    },
    /// The evening notification's view.
    EndOfDayPlan {
        /// The report.
        plan: EveningReport,
    },
    /// What to schedule with the OS, earliest first.
    Reminders {
        /// The intents.
        reminders: Vec<Reminder>,
    },
    /// One task's attachment metadata.
    Attachments {
        /// The rows, oldest first.
        attachments: Vec<AttachmentItem>,
    },
    /// How many live attachments each task has.
    AttachmentCounts {
        /// By task id. A task with none is not in it.
        counts: std::collections::HashMap<String, u32>,
    },
    /// A rendered export document.
    Export {
        /// The document.
        body: String,
    },
    /// Parked-op counts.
    ParkedOps {
        /// One row per reason with at least one parked op, in reason order.
        /// Empty when nothing is parked.
        counts: Vec<ParkedReasonCount>,
    },
    /// Every non-bootstrap preference, resolved, in key-table order.
    Preferences {
        /// The keys.
        preferences: Vec<PreferenceItem>,
    },
    /// The Upcoming view.
    Upcoming {
        /// The days and the no-date lane.
        upcoming: UpcomingReport,
    },
    /// What `SearchGrouped` found.
    Search {
        /// The groups, notices and canonical query.
        results: SearchReport,
    },
    /// The unresolved conflicts, by entity and then field. Empty when
    /// nothing is in conflict.
    Conflicts {
        /// One row per conflicted field.
        conflicts: Vec<ConflictItem>,
    },
    /// The day schedule and one planner day.
    DaySchedule {
        /// The planner day, with every entry of the schedule.
        day: crate::day_schedule::PlannerDayItem,
    },
    /// Saved views: the live ones for `SavedViews`, the one for an
    /// `EntityById` of a `svw_` id.
    SavedViews {
        /// The views.
        views: Vec<crate::saved_views::SavedViewItem>,
    },
    /// One saved view, evaluated.
    SavedView {
        /// The view and what it matches.
        result: crate::saved_views::SavedViewResultItem,
    },
    /// Today's rows, in group order.
    TodayView {
        /// The rows.
        rows: Vec<crate::lateness::TodayRowItem>,
    },
    /// The day "Plan My Day" plans.
    DayToPlan {
        /// The day and its tasks.
        day: crate::plan_day::DayToPlanItem,
    },
    /// One row per task asked for, in that order.
    Lateness {
        /// The rows.
        rows: Vec<crate::lateness::TaskLatenessItem>,
    },
    /// The tasks that wait on something still open.
    Blocked {
        /// The tasks.
        ids: Vec<EntityRef>,
    },
    /// What a task waits on, open blockers first.
    Blockers {
        /// The rows.
        rows: Vec<BlockerItem>,
    },
    /// The tasks it could be made to wait on.
    BlockerChoices {
        /// The rows.
        rows: Vec<BlockerChoiceItem>,
    },
    /// The triage queue, in its order.
    Triage {
        /// The rows.
        rows: Vec<crate::lateness::TriageRowItem>,
    },
    /// Places: the live ones for `Places`, the one for an `EntityById` of a
    /// `plc_` id.
    Places {
        /// The places.
        places: Vec<crate::places::PlaceItem>,
    },
    /// Shifts: the live ones for `Shifts`, the one for an `EntityById` of a
    /// `shf_` id.
    Shifts {
        /// The shifts.
        shifts: Vec<crate::shifts::ShiftItem>,
    },
    /// The shift in force now, if any.
    ActiveShift {
        /// The shift.
        shift: Option<crate::shifts::ShiftItem>,
    },
    /// What accrued during a shift.
    AwaySummary {
        /// The summary.
        summary: crate::shifts::AwaySummaryItem,
    },
    /// The Unplanned lane's total and its newest tasks.
    Unplanned {
        /// The lane.
        report: UnplannedReport,
    },
}

impl CoreQueryResult {
    /// Lift from the core's own result type.
    ///
    /// Total over `QueryResult`, and deliberately so: an unhandled variant
    /// would have to panic, and a panic in an exported method reaches Swift as
    /// a trapped `rustPanic` — an app crash rather than a thrown error.
    pub(crate) fn from_core(r: QueryResult) -> Self {
        match r {
            // `Tasks` and `StreamTasks` differ only in which query produced
            // them; a client that asked knows which it asked.
            QueryResult::Tasks(t) | QueryResult::StreamTasks(t) => Self::Tasks {
                tasks: t.iter().map(TaskItem::from).collect(),
            },
            QueryResult::Stream(s) => Self::Stream {
                stream: StreamItem::from(s.as_ref()),
            },
            QueryResult::Task(t) => Self::Task {
                task: TaskItem::from(t.as_ref()),
            },
            QueryResult::Routine(r) => Self::Routine {
                routine: RoutineItem::from(r.as_ref()),
            },
            QueryResult::Context(c) => Self::Context {
                context: ContextItem::from(c.as_ref()),
            },
            QueryResult::Routines(rs) => Self::Routines {
                routines: rs.iter().map(RoutineItem::from).collect(),
            },
            QueryResult::Devices(d) => Self::Devices {
                devices: d.iter().map(DeviceListRow::from).collect(),
            },
            QueryResult::Identity(i) => Self::Identity {
                genesis_identity_id: hex16(&i.genesis_identity_id),
                current_identity_id: hex16(&i.current_identity_id),
                transitions: u32::try_from(i.transitions).unwrap_or(u32::MAX),
                this_device_is_current: i.this_device_is_current,
                holds_recovery_key: i.holds_recovery_key,
            },
            QueryResult::SyncStatus(s) => Self::SyncStatus {
                status: SyncSnapshot::from(&s),
            },
            QueryResult::Streams(s) => Self::Streams {
                streams: s.iter().map(StreamListRow::from).collect(),
            },
            QueryResult::Contexts(c) => Self::Contexts {
                contexts: c.iter().map(ContextListRow::from).collect(),
            },
            QueryResult::Actionable(a) => Self::Actionable {
                tasks: a.iter().map(ActionableTaskRow::from).collect(),
            },
            QueryResult::FocusPlan(p) => Self::FocusPlan {
                rows: p.iter().map(PlanRow::from).collect(),
            },
            QueryResult::FocusSessions(s) => Self::FocusSessions {
                sessions: s.iter().map(SessionRow::from).collect(),
            },
            QueryResult::FocusStats(s) => Self::FocusStats {
                stats: FocusTotals::from(s.as_ref()),
            },
            QueryResult::UnblockCascade(c) => Self::UnblockCascade {
                cascade: Cascade::from(c.as_ref()),
            },
            QueryResult::WeeklyReview(w) => Self::WeeklyReview {
                review: WeeklyReviewReport::from(w.as_ref()),
            },
            QueryResult::DailyReview(d) => Self::DailyReview {
                review: DailyReviewReport::from(d.as_ref()),
            },
            QueryResult::Trends(t) => Self::Trends {
                trends: TrendReport::from(t.as_ref()),
            },
            QueryResult::Activity(a) => Self::Activity {
                events: a.iter().map(ActivityRow::from).collect(),
            },
            QueryResult::ReviewSnapshots(s) => Self::ReviewSnapshots {
                snapshots: s.iter().map(Snapshot::from).collect(),
            },
            QueryResult::Blocks(b) => Self::Blocks {
                blocks: b.iter().map(BlockGridRow::from).collect(),
            },
            QueryResult::MorningSummary(m) => Self::MorningSummary {
                report: MorningReport::from(m.as_ref()),
            },
            QueryResult::EndOfDayPlan(p) => Self::EndOfDayPlan {
                plan: EveningReport::from(p.as_ref()),
            },
            QueryResult::Reminders(r) => Self::Reminders {
                reminders: r.iter().map(Reminder::from).collect(),
            },
            QueryResult::Attachments(a) => Self::Attachments {
                attachments: a.iter().map(AttachmentItem::from).collect(),
            },
            QueryResult::AttachmentCounts(c) => Self::AttachmentCounts {
                counts: c.into_iter().map(|(t, n)| (t.to_str(), n)).collect(),
            },
            QueryResult::Export(body) => Self::Export { body },
            QueryResult::ParkedOps(c) => Self::ParkedOps {
                counts: c.iter().map(ParkedReasonCount::from).collect(),
            },
            QueryResult::Preferences(p) => Self::Preferences {
                preferences: p.into_iter().map(PreferenceItem::from).collect(),
            },
            QueryResult::Upcoming(u) => Self::Upcoming {
                upcoming: UpcomingReport::from(u.as_ref()),
            },
            QueryResult::Search(r) => Self::Search {
                results: SearchReport::from(r.as_ref()),
            },
            QueryResult::Conflicts(c) => Self::Conflicts {
                conflicts: c.iter().map(ConflictItem::from).collect(),
            },
            QueryResult::DaySchedule(d) => Self::DaySchedule {
                day: crate::day_schedule::PlannerDayItem::from(d.as_ref()),
            },
            QueryResult::SavedViews(v) => Self::SavedViews {
                views: v
                    .iter()
                    .map(crate::saved_views::SavedViewItem::from)
                    .collect(),
            },
            QueryResult::SavedView(r) => Self::SavedView {
                result: crate::saved_views::SavedViewResultItem::from(r.as_ref()),
            },
            QueryResult::TodayView(rows) => Self::TodayView {
                rows: rows
                    .iter()
                    .map(crate::lateness::TodayRowItem::from)
                    .collect(),
            },
            QueryResult::DayToPlan(day) => Self::DayToPlan {
                day: day.as_ref().into(),
            },
            QueryResult::Lateness(rows) => Self::Lateness {
                rows: rows
                    .iter()
                    .map(crate::lateness::TaskLatenessItem::from)
                    .collect(),
            },
            QueryResult::Blocked(ids) => Self::Blocked { ids: ids.clone() },
            QueryResult::Blockers(rows) => Self::Blockers {
                rows: rows
                    .iter()
                    .map(|r| BlockerItem {
                        task: r.task,
                        title: r.title.clone(),
                        open: r.open,
                    })
                    .collect(),
            },
            QueryResult::BlockerChoices(rows) => Self::BlockerChoices {
                rows: rows
                    .iter()
                    .map(|r| BlockerChoiceItem {
                        task: r.task,
                        title: r.title.clone(),
                        cycles: r.cycles,
                    })
                    .collect(),
            },
            QueryResult::Triage(rows) => Self::Triage {
                rows: rows
                    .iter()
                    .map(crate::lateness::TriageRowItem::from)
                    .collect(),
            },
            QueryResult::Places(p) => Self::Places {
                places: p.iter().map(crate::places::PlaceItem::from).collect(),
            },
            QueryResult::Shifts(s) => Self::Shifts {
                shifts: s.iter().map(crate::shifts::ShiftItem::from).collect(),
            },
            QueryResult::ActiveShift(s) => Self::ActiveShift {
                shift: s.as_ref().map(crate::shifts::ShiftItem::from),
            },
            QueryResult::AwaySummary(s) => Self::AwaySummary { summary: s.into() },
            QueryResult::Unplanned(u) => Self::Unplanned {
                report: UnplannedReport::from(&u),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Unplanned lane lowers with its limit and filter, and lifts back
    /// with its total intact when the page is shorter than it.
    #[test]
    fn the_unplanned_lane_crosses_the_seam_with_its_total() {
        let ctx = EntityRef::new(sunrise_id::EntityKind::Context, [7; 16]);
        let Query::Unplanned { limit, contexts } = (CoreQuery::Unplanned {
            limit: Some(5),
            contexts: vec![ctx],
        })
        .into_core() else {
            panic!("Unplanned lowered into another query");
        };
        assert_eq!(limit, Some(5));
        assert_eq!(contexts, vec![ctx]);

        let core = QueryResult::Unplanned(sunrise_core::Unplanned {
            total: 12,
            tasks: Vec::new(),
        });
        let CoreQueryResult::Unplanned { report } = CoreQueryResult::from_core(core) else {
            panic!("Unplanned lifted into another variant");
        };
        assert_eq!(report.total, 12);
        assert!(report.tasks.is_empty());
    }

    /// The parked-op count lowers to the core's query and lifts back with
    /// every row, a reason this build has no name for included.
    #[test]
    fn parked_op_counts_cross_the_seam_by_reason() {
        assert!(matches!(
            CoreQuery::ParkedOpsSummary.into_core(),
            Query::ParkedOpsSummary
        ));
        let core = QueryResult::ParkedOps(vec![
            sunrise_core::ParkedOpCount {
                reason: "a_reason_from_a_newer_build".into(),
                count: 2,
            },
            sunrise_core::ParkedOpCount {
                reason: "unknown_kind".into(),
                count: 3,
            },
        ]);
        let CoreQueryResult::ParkedOps { counts } = CoreQueryResult::from_core(core) else {
            panic!("ParkedOps lifted into another variant");
        };
        assert_eq!(
            counts,
            vec![
                ParkedReasonCount {
                    reason: "a_reason_from_a_newer_build".into(),
                    count: 2,
                },
                ParkedReasonCount {
                    reason: "unknown_kind".into(),
                    count: 3,
                },
            ]
        );
    }
}
