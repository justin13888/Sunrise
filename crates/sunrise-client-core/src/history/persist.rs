//! An undo history written down, for a client whose session outlives its
//! process.
//!
//! The Apple apps keep [`UndoHistory`](super::UndoHistory) in memory for as
//! long as the window is open. The CLI has no window: every command is its own
//! process, so `sunrise undo` runs in a process that did not make the step it
//! reverses. The stacks therefore have to cross a process boundary, and this
//! is the one encoding of them.
//!
//! # Why not `serde_json` over [`Command`]
//!
//! The domain patches say "clear this field" as `Some(None)` and "leave it" as
//! `None`, and plain serde writes both as `null`. A step that undoes setting a
//! priority on a task that had none is exactly `priority: Some(None)`, so a
//! round trip through the derived impls would turn the undo into a no-op and
//! report success. Each patch here has a mirror whose double options are
//! written as *absent* versus `null`, and a mirror is a `serde(remote)` of the
//! domain type, so a field added to a patch fails this crate's build until it
//! is given an encoding.
//!
//! # What is kept
//!
//! Only the commands an [`UndoEntry`] can hold: the ones
//! [`crate::undo::invert`] inverts, the creates it inverts, and the inverses
//! it builds. A step holding anything else is dropped from the written
//! history rather than written lossily ([`to_json`] reports how many).
//! `AttachFile` is among the dropped: its draft carries the blob key, and a
//! history file is not where a key belongs.
//!
//! The encoding is plain JSON and carries task content (labels, titles,
//! notes). Where it is stored is the caller's decision, and a caller that
//! keeps it beside a vault seals it first (the CLI does; see
//! `sunrise_cli::undo_file`).

use serde::{Deserialize, Serialize};
use sunrise_core::{BulkTaskAction, BulkTaskItem, Command};
use sunrise_domain::{
    BlockDraft, ContextDraft, ContextPatch, Disposition, EditScope, Energy, NoteBody,
    OccurrenceKey, PlaceDraft, PlacePatch, RRule, RoutineCatchupPolicy, RoutineDraft, RoutinePatch,
    RoutineScope, SavedViewDraft, SavedViewPatch, ScheduleConstraint, ShiftDraft, ShiftPatch,
    StreamColor, StreamDraft, StreamPatch, StreamReviewCadence, SunriseTime, TaskDraft, TaskPatch,
    TaskState, TaskTemplate,
};
use sunrise_id::EntityRef;

use super::UndoStacks;
use crate::undo::{Held, UndoEntry};

/// The version of the written form. A file of another version is not read.
pub const PERSIST_VERSION: u32 = 1;

/// Why a written history could not be read back.
#[derive(Debug, thiserror::Error)]
pub enum PersistError {
    /// Not JSON, or not this shape.
    #[error("undo history: {0}")]
    Malformed(String),
    /// Written by a build with another [`PERSIST_VERSION`].
    #[error("undo history version {0} is not one this build reads")]
    Version(u32),
}

/// The stacks as JSON, and how many steps were left out because they hold a
/// command this encoding does not carry.
///
/// # Errors
/// Only if `serde_json` cannot write a value, which none of these produce.
pub fn to_json(stacks: &UndoStacks) -> Result<(String, usize), PersistError> {
    let mut dropped = 0;
    let mut keep = |entries: &[UndoEntry]| -> Vec<Step> {
        entries
            .iter()
            .filter_map(|e| {
                let step = Step::of(e);
                dropped += usize::from(step.is_none());
                step
            })
            .collect()
    };
    let file = File {
        version: PERSIST_VERSION,
        done: keep(&stacks.done),
        undone: keep(&stacks.undone),
    };
    let json = serde_json::to_string(&file).map_err(|e| PersistError::Malformed(e.to_string()))?;
    Ok((json, dropped))
}

/// The stacks [`to_json`] wrote.
///
/// # Errors
/// [`PersistError::Malformed`] for text that is not this shape, and
/// [`PersistError::Version`] for one written by another version.
pub fn from_json(text: &str) -> Result<UndoStacks, PersistError> {
    #[derive(Deserialize)]
    struct Header {
        version: u32,
    }
    let header: Header =
        serde_json::from_str(text).map_err(|e| PersistError::Malformed(e.to_string()))?;
    if header.version != PERSIST_VERSION {
        return Err(PersistError::Version(header.version));
    }
    let file: File =
        serde_json::from_str(text).map_err(|e| PersistError::Malformed(e.to_string()))?;
    Ok(UndoStacks {
        done: file.done.into_iter().map(Step::into_entry).collect(),
        undone: file.undone.into_iter().map(Step::into_entry).collect(),
    })
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    done: Vec<Step>,
    undone: Vec<Step>,
}

#[derive(Serialize, Deserialize)]
struct Step {
    label: String,
    forward: Vec<Cmd>,
    backward: Vec<Cmd>,
    /// Absent in a step written before it was kept: the endings and
    /// deletions of such a step are left as they are. One written before
    /// homes were kept holds none, and its stream comes back alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    held: Vec<Held>,
}

impl Step {
    fn of(e: &UndoEntry) -> Option<Self> {
        Some(Self {
            label: e.label.clone(),
            forward: e.forward.iter().map(Cmd::of).collect::<Option<_>>()?,
            backward: e.backward.iter().map(Cmd::of).collect::<Option<_>>()?,
            held: e.held.clone(),
        })
    }

    fn into_entry(self) -> UndoEntry {
        UndoEntry {
            label: self.label,
            forward: self.forward.into_iter().map(Cmd::into_command).collect(),
            backward: self.backward.into_iter().map(Cmd::into_command).collect(),
            held: self.held,
        }
    }
}

/// The commands an undo step can hold, each with a lossless encoding.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Cmd {
    CreateTask(TaskDraft),
    UpdateTask {
        id: EntityRef,
        #[serde(with = "TaskPatchDef")]
        patch: TaskPatch,
    },
    SetBlocker {
        id: EntityRef,
        blocker: EntityRef,
        waits: bool,
    },
    CompleteTask(EntityRef),
    /// Read, never written: a build before the instant-based defer was
    /// removed kept its steps this way, as `DeferTaskTo` an instant.
    DeferTask {
        id: EntityRef,
        to_ms: u64,
    },
    DeferTaskTo {
        id: EntityRef,
        to: SunriseTime,
    },
    DeleteTask(EntityRef),
    BulkTasks(Vec<BulkItem>),
    /// Of a stream, only in a step an earlier build recorded, which does not
    /// say what the deletion moved out: it is brought back alone.
    Restore(EntityRef),
    /// A stream brought back with what its deletion moved out of it.
    RestoreStream {
        id: EntityRef,
        items: Vec<EntityRef>,
    },
    PromoteToStream {
        id: EntityRef,
        stream: EntityRef,
    },
    CreateStream(StreamDraft),
    UpdateStream {
        id: EntityRef,
        #[serde(with = "StreamPatchDef")]
        patch: StreamPatch,
    },
    /// A delete that detaches what the stream held: the only form a file
    /// written before ADR-0046 holds.
    DeleteStream(EntityRef),
    /// A delete that moves what the stream held `into` another stream.
    DeleteStreamInto {
        id: EntityRef,
        into: EntityRef,
    },
    MarkTriaged(Vec<EntityRef>),
    ReturnToInbox(Vec<EntityRef>),
    /// A triage action (ADR-0047 §4) over its tasks.
    Triage {
        ids: Vec<EntityRef>,
        action: sunrise_domain::TriageAction,
    },
    CreateContext(ContextDraft),
    UpdateContext {
        id: EntityRef,
        #[serde(with = "ContextPatchDef")]
        patch: ContextPatch,
    },
    DeleteContext(EntityRef),
    CreateRoutine(RoutineDraft),
    UpdateRoutine {
        id: EntityRef,
        /// Absent in an entry written before edit scopes (#331): `All`.
        #[serde(default, skip_serializing_if = "is_all")]
        scope: RoutineScope,
        #[serde(with = "RoutinePatchDef")]
        patch: RoutinePatch,
    },
    DeleteRoutine(EntityRef),
    SkipOccurrence {
        id: EntityRef,
        key: OccurrenceKey,
    },
    UnskipOccurrence {
        id: EntityRef,
        key: OccurrenceKey,
    },
    CreateBlock(BlockDraft),
    DeleteBlock(EntityRef),
    DetachFile(EntityRef),
    MoveTasks {
        ids: Vec<EntityRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<EntityRef>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<EntityRef>,
    },
    CreateSavedView(Cbor<SavedViewDraft>),
    UpdateSavedView {
        id: EntityRef,
        patch: Cbor<SavedViewPatch>,
    },
    DeleteSavedView(EntityRef),
    CreatePlace(PlaceDraft),
    UpdatePlace {
        id: EntityRef,
        patch: PlacePatch,
    },
    DeletePlace(EntityRef),
    CreateShift(ShiftDraft),
    UpdateShift {
        id: EntityRef,
        patch: ShiftPatch,
    },
    EndShift {
        id: EntityRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<jiff::Timestamp>,
    },
    DeleteShift(EntityRef),
}

/// A value written as the hex of its canonical CBOR: a saved view's filter
/// carries fields a newer build added as CBOR values, which JSON cannot hold
/// losslessly.
struct Cbor<T>(T);

impl<T: Serialize> Serialize for Cbor<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let bytes = sunrise_cbor::encode_canonical(&self.0).map_err(serde::ser::Error::custom)?;
        s.serialize_str(&crate::ids::hex(&bytes))
    }
}

impl<'de, T: serde::de::DeserializeOwned> Deserialize<'de> for Cbor<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(d)?;
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| {
                hex.get(i..i + 2)
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                    .ok_or_else(|| serde::de::Error::custom("not hex"))
            })
            .collect::<Result<Vec<u8>, D::Error>>()?;
        sunrise_cbor::decode_lenient(&bytes)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

impl Cmd {
    fn of(cmd: &Command) -> Option<Self> {
        Some(match cmd.clone() {
            Command::CreateTask(d) => Self::CreateTask(d),
            Command::UpdateTask { id, patch } => Self::UpdateTask { id, patch },
            Command::SetBlocker { id, blocker, waits } => Self::SetBlocker { id, blocker, waits },
            Command::CompleteTask(id) => Self::CompleteTask(id),
            Command::DeferTaskTo { id, to } => Self::DeferTaskTo { id, to },
            Command::DeleteTask(id) => Self::DeleteTask(id),
            Command::BulkTasks(items) => {
                Self::BulkTasks(items.into_iter().map(BulkItem::of).collect())
            }
            Command::Restore(id) => Self::Restore(id),
            Command::RestoreStream { id, items } => Self::RestoreStream { id, items },
            Command::PromoteToStream { id, stream } => Self::PromoteToStream { id, stream },
            Command::CreateStream(d) => Self::CreateStream(d),
            Command::UpdateStream { id, patch } => Self::UpdateStream { id, patch },
            Command::DeleteStream {
                id,
                disposition: Disposition::Detach,
            } => Self::DeleteStream(id),
            Command::DeleteStream {
                id,
                disposition: Disposition::MoveTo(into),
            } => Self::DeleteStreamInto { id, into },
            Command::MarkTriaged { ids } => Self::MarkTriaged(ids),
            Command::ReturnToInbox { ids } => Self::ReturnToInbox(ids),
            Command::Triage { ids, action } => Self::Triage { ids, action },
            Command::CreateContext(d) => Self::CreateContext(d),
            Command::UpdateContext { id, patch } => Self::UpdateContext { id, patch },
            Command::DeleteContext(id) => Self::DeleteContext(id),
            Command::CreateRoutine(d) => Self::CreateRoutine(d),
            Command::UpdateRoutine { id, scope, patch } => Self::UpdateRoutine { id, scope, patch },
            Command::DeleteRoutine(id) => Self::DeleteRoutine(id),
            Command::SkipRoutineOccurrence { id, occurrence_key } => Self::SkipOccurrence {
                id,
                key: occurrence_key,
            },
            Command::UnskipRoutineOccurrence { id, occurrence_key } => Self::UnskipOccurrence {
                id,
                key: occurrence_key,
            },
            Command::CreateBlock(d) => Self::CreateBlock(d),
            // A delete of some occurrences is not undoable, so it is never
            // in the history to persist.
            Command::DeleteBlock {
                id,
                scope: EditScope::All,
            } => Self::DeleteBlock(id),
            Command::DetachFile(id) => Self::DetachFile(id),
            Command::MoveTasks { ids, after, before } => Self::MoveTasks { ids, after, before },
            Command::CreateSavedView(d) => Self::CreateSavedView(Cbor(d)),
            Command::UpdateSavedView { id, patch } => Self::UpdateSavedView {
                id,
                patch: Cbor(patch),
            },
            Command::DeleteSavedView(id) => Self::DeleteSavedView(id),
            Command::CreatePlace(d) => Self::CreatePlace(d),
            Command::UpdatePlace { id, patch } => Self::UpdatePlace { id, patch },
            Command::DeletePlace(id) => Self::DeletePlace(id),
            Command::CreateShift(d) => Self::CreateShift(d),
            Command::UpdateShift { id, patch } => Self::UpdateShift { id, patch },
            Command::EndShift { id, at } => Self::EndShift { id, at },
            Command::DeleteShift(id) => Self::DeleteShift(id),
            _ => return None,
        })
    }

    fn into_command(self) -> Command {
        match self {
            Self::CreateTask(d) => Command::CreateTask(d),
            Self::UpdateTask { id, patch } => Command::UpdateTask { id, patch },
            Self::SetBlocker { id, blocker, waits } => Command::SetBlocker { id, blocker, waits },
            Self::CompleteTask(id) => Command::CompleteTask(id),
            Self::DeferTask { id, to_ms } => Command::DeferTaskTo {
                id,
                to: SunriseTime::instant(sunrise_domain::epoch_ms::from_u64(to_ms)),
            },
            Self::DeferTaskTo { id, to } => Command::DeferTaskTo { id, to },
            Self::DeleteTask(id) => Command::DeleteTask(id),
            Self::BulkTasks(items) => {
                Command::BulkTasks(items.into_iter().map(BulkItem::into_item).collect())
            }
            Self::Restore(id) => Command::Restore(id),
            Self::RestoreStream { id, items } => Command::RestoreStream { id, items },
            Self::PromoteToStream { id, stream } => Command::PromoteToStream { id, stream },
            Self::CreateStream(d) => Command::CreateStream(d),
            Self::UpdateStream { id, patch } => Command::UpdateStream { id, patch },
            Self::DeleteStream(id) => Command::DeleteStream {
                id,
                disposition: Disposition::Detach,
            },
            Self::DeleteStreamInto { id, into } => Command::DeleteStream {
                id,
                disposition: Disposition::MoveTo(into),
            },
            Self::MarkTriaged(ids) => Command::MarkTriaged { ids },
            Self::ReturnToInbox(ids) => Command::ReturnToInbox { ids },
            Self::Triage { ids, action } => Command::Triage { ids, action },
            Self::CreateContext(d) => Command::CreateContext(d),
            Self::UpdateContext { id, patch } => Command::UpdateContext { id, patch },
            Self::DeleteContext(id) => Command::DeleteContext(id),
            Self::CreateRoutine(d) => Command::CreateRoutine(d),
            Self::UpdateRoutine { id, scope, patch } => Command::UpdateRoutine { id, scope, patch },
            Self::DeleteRoutine(id) => Command::DeleteRoutine(id),
            Self::SkipOccurrence { id, key } => Command::SkipRoutineOccurrence {
                id,
                occurrence_key: key,
            },
            Self::UnskipOccurrence { id, key } => Command::UnskipRoutineOccurrence {
                id,
                occurrence_key: key,
            },
            Self::CreateBlock(d) => Command::CreateBlock(d),
            Self::DeleteBlock(id) => Command::DeleteBlock {
                id,
                scope: EditScope::All,
            },
            Self::DetachFile(id) => Command::DetachFile(id),
            Self::MoveTasks { ids, after, before } => Command::MoveTasks { ids, after, before },
            Self::CreateSavedView(d) => Command::CreateSavedView(d.0),
            Self::UpdateSavedView { id, patch } => Command::UpdateSavedView { id, patch: patch.0 },
            Self::DeleteSavedView(id) => Command::DeleteSavedView(id),
            Self::CreatePlace(d) => Command::CreatePlace(d),
            Self::UpdatePlace { id, patch } => Command::UpdatePlace { id, patch },
            Self::DeletePlace(id) => Command::DeletePlace(id),
            Self::CreateShift(d) => Command::CreateShift(d),
            Self::UpdateShift { id, patch } => Command::UpdateShift { id, patch },
            Self::EndShift { id, at } => Command::EndShift { id, at },
            Self::DeleteShift(id) => Command::DeleteShift(id),
        }
    }
}

/// One item of a bulk command, with its patch encoded losslessly.
#[derive(Serialize, Deserialize)]
struct BulkItem {
    id: EntityRef,
    action: BulkAction,
}

// Built and dropped once per item a history file holds; boxing the patch
// would buy nothing but a `with` shim for the box.
#[allow(clippy::large_enum_variant)]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BulkAction {
    Complete,
    DeferTo(SunriseTime),
    Update(#[serde(with = "TaskPatchDef")] TaskPatch),
    Delete,
    Restore,
}

impl BulkItem {
    fn of(item: BulkTaskItem) -> Self {
        Self {
            id: item.id,
            action: match item.action {
                BulkTaskAction::Complete => BulkAction::Complete,
                BulkTaskAction::DeferTo(to) => BulkAction::DeferTo(to),
                BulkTaskAction::Update(patch) => BulkAction::Update(*patch),
                BulkTaskAction::Delete => BulkAction::Delete,
                BulkTaskAction::Restore => BulkAction::Restore,
            },
        }
    }

    fn into_item(self) -> BulkTaskItem {
        BulkTaskItem {
            id: self.id,
            action: match self.action {
                BulkAction::Complete => BulkTaskAction::Complete,
                BulkAction::DeferTo(to) => BulkTaskAction::DeferTo(to),
                BulkAction::Update(patch) => BulkTaskAction::Update(Box::new(patch)),
                BulkAction::Delete => BulkTaskAction::Delete,
                BulkAction::Restore => BulkTaskAction::Restore,
            },
        }
    }
}

/// `Option<Option<T>>` as absent (`None`), `null` (`Some(None)`) or a value
/// (`Some(Some(v))`). Used with `default` and `skip_serializing_if`, which is
/// what makes "absent" a third state.
mod double {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[allow(clippy::option_option, clippy::ref_option)]
    pub(super) fn serialize<T: Serialize, S: Serializer>(
        v: &Option<Option<T>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        match v {
            // Skipped by `skip_serializing_if`; written as null if not.
            None | Some(None) => s.serialize_none(),
            Some(Some(v)) => v.serialize(s),
        }
    }

    #[allow(clippy::option_option)]
    pub(super) fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(d).map(Some)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "TaskPatch")]
#[allow(clippy::option_option)]
struct TaskPatchDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    body: Option<Option<NoteBody>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    stream_id: Option<Option<EntityRef>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    contexts: Option<Vec<EntityRef>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<TaskState>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    priority: Option<Option<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    energy: Option<Option<Energy>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    estimated_duration_s: Option<Option<u64>>,
    // The plan and the hard deadline keep the names an older build wrote a
    // persisted history under (ADR-0047 C1).
    #[serde(
        default,
        rename = "scheduled_at",
        skip_serializing_if = "Option::is_none",
        with = "double"
    )]
    planned_at: Option<Option<SunriseTime>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    target_at: Option<Option<SunriseTime>>,
    #[serde(
        default,
        rename = "due_at",
        skip_serializing_if = "Option::is_none",
        with = "double"
    )]
    hard_due_at: Option<Option<SunriseTime>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scheduling_constraints: Option<Vec<ScheduleConstraint>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blocked_by: Option<Vec<EntityRef>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    assignee: Option<Option<EntityRef>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    reminder_lead_s: Option<Option<u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archived: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    sort_order: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    late_acknowledged_at: Option<Option<jiff::Timestamp>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    never_stale: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    completed_at: Option<Option<SunriseTime>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    cancel_reason: Option<Option<String>>,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "StreamPatch")]
#[allow(clippy::option_option)]
struct StreamPatchDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    description: Option<Option<NoteBody>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<StreamColor>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    parent_id: Option<Option<EntityRef>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review_cadence: Option<StreamReviewCadence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sort_order: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archived: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    paused_until: Option<Option<SunriseTime>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    reminder_lead_s: Option<Option<u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    icon: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    default_context: Option<Option<EntityRef>>,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "ContextPatch")]
#[allow(clippy::option_option)]
struct ContextPatchDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    description: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archived: Option<bool>,
}

/// `skip_serializing_if` for an edit scope that is the default, so an entry
/// of an edit of the routine encodes as one written before scopes did.
fn is_all(scope: &RoutineScope) -> bool {
    *scope == RoutineScope::All
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "RoutinePatch")]
#[allow(clippy::option_option)]
struct RoutinePatchDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    template: Option<TaskTemplate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rrule: Option<RRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    timezone: Option<String>,
    // A bare instant persisted before #506 reads as an instant `SunriseTime`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    starts_at: Option<SunriseTime>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    ends_at: Option<Option<SunriseTime>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scheduling_constraints: Option<Vec<ScheduleConstraint>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    catchup_policy: Option<RoutineCatchupPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    grace_window_s: Option<Option<u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    forgiveness_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "double")]
    paused_until: Option<Option<SunriseTime>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archived: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shift_policy: Option<sunrise_domain::ShiftPolicy>,
}

#[cfg(test)]
mod tests;
