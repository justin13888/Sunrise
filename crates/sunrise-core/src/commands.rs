//! Command type submitted via [`crate::Core::submit`].

use crate::control_op::RevokeReason;
use crate::events::DomainEvent;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use sunrise_domain::rrule::RRule;
use sunrise_domain::{
    AttachmentDraft, BlockDraft, BlockException, BlockPatch, ContextDraft, ContextPatch,
    Disposition, EditScope, Energy, InterruptionReason, NoteBody, OccurrenceKey, PlaceDraft,
    PlacePatch, PrefTarget, PrefValue, ReviewSnapshotDraft, RoutineDraft, RoutinePatch,
    RoutineScope, SavedViewDraft, SavedViewPatch, ScheduleConstraint, SessionLength, ShiftDraft,
    ShiftPatch, StreamDraft, StreamPatch, SunriseTime, TaskDraft, TaskPatch, TaskState,
};
use sunrise_id::EntityRef;

/// Mutating commands. Today these cover Tasks and Streams; deeper entity types
/// expand the surface in follow-up phases.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
    /// Create a Task in a Stream, or in no stream when `stream_id` is `None`
    /// (ADR-0046 §1).
    CreateTask(TaskDraft),
    /// Create the Task one external row maps onto, keyed by `(source,
    /// external_id)` instead of by a freshly minted id: the create half of
    /// `sunrise import tasks` (`docs/07-clients/importing.md`).
    ///
    /// The id is derived by [`sunrise_domain::imported_task_id`], so a second
    /// import of the same row names the Task the first one made, and two
    /// devices importing the same file converge on one Task per row. The
    /// caller names the pair, never the id, for the reason
    /// [`Command::ImportBlock`] gives: a create that took an arbitrary id
    /// could be pointed at any Task.
    ///
    /// Create only. A task already at the derived id, deleted or not, is
    /// refused with `Invalid`; a re-import writes what changed as an ordinary
    /// [`Command::UpdateTask`], so its edits merge per field like any other.
    /// Otherwise it is [`Command::CreateTask`] at that id.
    ImportTask {
        /// Import source label, e.g. the app the file came from.
        source: String,
        /// The row's identifier in that source.
        external_id: String,
        /// The Task to create.
        draft: TaskDraft,
    },
    /// Mutate an existing Task.
    UpdateTask {
        /// Target task.
        id: EntityRef,
        /// Patch.
        patch: TaskPatch,
    },
    /// Make a Task wait on `blocker`, or stop it waiting on it (#1477).
    ///
    /// One edge, read and written in the command, so an edge another device
    /// added stays whatever the caller last saw; an [`Command::UpdateTask`]
    /// that sets `blocked_by` replaces the whole set. Refused as that is for a
    /// task waiting on itself or a cycle. An edge already as asked is a
    /// success that logs nothing.
    SetBlocker {
        /// The task that waits.
        id: EntityRef,
        /// The task it waits on.
        blocker: EntityRef,
        /// Whether it waits.
        waits: bool,
    },
    /// Set Task state to `Done`.
    CompleteTask(EntityRef),
    /// Defer a Task: set `planned_at` to `to`, keeping the kind it was
    /// given, and add one to `deferred_count` (ADR-0047 §1). It never writes
    /// either deadline.
    ///
    /// Validated as any edit of `planned_at` is: the structural invariants,
    /// then the `hard` scheduling constraints in the reader's zone, which
    /// reject; the orderings against the deadlines ride back on the result
    /// as warnings ([`CommandResult::ordering_warnings`]).
    /// [`sunrise_domain::shift_civil_days`] computes a "+N days" target that
    /// keeps the kind of the time it moves.
    DeferTaskTo {
        /// Target task.
        id: EntityRef,
        /// New `planned_at`.
        to: SunriseTime,
    },
    /// Soft-delete a Task.
    DeleteTask(EntityRef),
    /// Bring back a deleted Task, Stream, Context, Routine or Block: a later
    /// write of `deleted = false` (ADR-0065 §3, "restore is an ordinary later
    /// write"). It also resolves the entity's tombstone conflict, and is what
    /// undo of a delete submits.
    ///
    /// It is one `Patch` of `deleted` naming every head of the entity, so it
    /// descends from every branch edited while deleted (ADR-0065 §4). Refused
    /// with `NotFound` for an entity this replica does not hold, and `Invalid`
    /// for one that is not deleted or of another kind.
    Restore(EntityRef),
    /// Bring back a deleted Stream, and put `items` back in it, in one commit
    /// (ADR-0065 §6): what undo of a [`Self::DeleteStream`] submits. A Task,
    /// a Block and a routine template go back into the stream, a child Stream
    /// back under it. An occurrence that one of the routines generated while
    /// the stream was gone, and nobody has edited, goes with its routine.
    ///
    /// Refused whole for a stream that is not deleted, and for an item that
    /// is deleted, unknown, named twice or of a kind no stream holds. Where
    /// the items are now is not looked at: an undo history asks only for the
    /// ones still where the deletion put them ([`crate::Facet::Home`]).
    RestoreStream {
        /// The Stream.
        id: EntityRef,
        /// What goes back into it. None restores the stream alone, as
        /// [`Self::Restore`] does.
        items: Vec<EntityRef>,
    },
    /// Settle one field's conflict (ADR-0065 §4): write `value` to `field`
    /// as a version that descends from every version this device has applied,
    /// which clears the field's unresolved set wherever it is applied.
    /// `value` may be the winner's, a loser's or a new one; `field` is the
    /// wire name (`template.title` for a nested field), and `value` its
    /// canonical CBOR. Resolving `deleted` to `true` acknowledges a delete,
    /// and to `false` is a [`Self::Restore`].
    ///
    /// It is one `Patch` of `field` naming every head of the entity, written
    /// even when `value` is the winner's, since the write is what settles the
    /// set. Refused with
    /// `Invalid` for a field that is not a register (a set, counter, map,
    /// identity or derived field) or a value it cannot hold.
    ResolveConflict {
        /// The entity.
        entity: EntityRef,
        /// The field, by wire name.
        field: String,
        /// The value to settle on.
        value: sunrise_cbor::CborValue,
    },
    /// Apply one action to each of several Tasks, all or nothing: the
    /// "bulk is atomic" rule of ADR-0047 §Triage
    /// (`docs/11-adr/0047-deadlines-and-lateness.md`, #335), over the actions
    /// this build has; [`Self::Triage`] is ADR-0047's own.
    ///
    /// Every item is validated against the vault as it stands before any is
    /// written, exactly as the single command it names would be, and one
    /// refusal refuses the whole batch with nothing written. The writes are
    /// then one commit (ADR-0065 §6): each task still gets its own op, and
    /// every replica shows all of them or none. A routine's streak advances
    /// once per occurrence completed, in the same commit. A task may appear
    /// once; an empty batch is refused, and one that changes nothing is a
    /// success that logs nothing ([`CommandResult::logged_nothing`]).
    BulkTasks(Vec<BulkTaskItem>),
    /// Apply one triage action to each of several tasks, all or nothing
    /// (ADR-0047 §4, issue #335): Defer (`planned_at` and one more
    /// `deferred_count`, to a time or to the next free slot), Already done
    /// (`done` with a backdated `completed_at`, not after now and not before
    /// the task was created), Drop (`cancelled`, with an optional reason),
    /// Keep (`late_acknowledged_at` set to now, so the task leaves the queue
    /// until its next lateness transition) or Never stale (`never_stale` set,
    /// so a task with no deadline leaves it for good; refused for one with a
    /// deadline).
    ///
    /// Any selection, not only the queue's. Every id is checked and every
    /// write planned before any is logged: an empty batch, a repeated,
    /// unknown or deleted id, or one task the action cannot apply to refuses
    /// the whole command with nothing written. The writes are one commit
    /// (ADR-0065 §6), each task with its own per-field ops, and the routine
    /// streaks a completion advances are in it.
    Triage {
        /// The tasks.
        ids: Vec<EntityRef>,
        /// What to do to each.
        action: sunrise_domain::TriageAction,
    },
    /// Move a Task between Streams. The legacy Inbox reference
    /// ([`sunrise_domain::inbox_stream_ref`]) moves it to no stream.
    PromoteToStream {
        /// Task to move.
        id: EntityRef,
        /// New owning stream.
        stream: EntityRef,
    },
    /// Acknowledge tasks that have no stream and no date, so they leave the
    /// Inbox (ADR-0046 §3): `triaged_at` is set to now on each. One commit;
    /// a task already triaged is left as it is, and the batch is refused
    /// whole on an unknown or repeated id.
    MarkTriaged {
        /// The tasks.
        ids: Vec<EntityRef>,
    },
    /// Undo [`Self::MarkTriaged`]: clear `triaged_at` on each task. A task
    /// re-enters the Inbox only if it also has no stream and no date.
    ReturnToInbox {
        /// The tasks.
        ids: Vec<EntityRef>,
    },
    /// Create a Stream.
    CreateStream(StreamDraft),
    /// Mutate a Stream.
    UpdateStream {
        /// Target stream.
        id: EntityRef,
        /// Patch.
        patch: StreamPatch,
    },
    /// Soft-delete a Stream, and re-home everything it held, in one commit
    /// (ADR-0046 §4): every live Task, Block and routine template that names
    /// it goes to `disposition`'s target, every child Stream becomes
    /// top-level, and the tombstone records the target as `rehomed_to`. The
    /// dependents are re-homed, never deleted, and a dependent written on
    /// another device after the delete reads as re-homed too.
    DeleteStream {
        /// The Stream.
        id: EntityRef,
        /// Where its dependents go.
        disposition: Disposition,
    },
    /// Create a Context (cross-cutting tag). Rejected if a live Context
    /// already carries the same name, compared case-insensitively.
    CreateContext(ContextDraft),
    /// Mutate a Context (rename, re-describe, archive/unarchive).
    ///
    /// Archiving is *not* deletion: per
    /// `docs/02-domain/contexts-and-tags.md` an archived Context stays on the
    /// Tasks that carry it and only drops out of pickers and `@name` capture
    /// resolution.
    UpdateContext {
        /// Target context.
        id: EntityRef,
        /// Patch.
        patch: ContextPatch,
    },
    /// Soft-delete a Context, **removing it from every Task that carries it**
    /// in the same transaction (spec: "Deleting a Context removes it from all
    /// Tasks").
    DeleteContext(EntityRef),
    /// Create a Routine and materialize its near-horizon occurrences.
    CreateRoutine(RoutineDraft),
    /// Mutate a Routine, as far as `scope` reaches
    /// (`docs/02-domain/routines-and-recurrence.md` §Edit scope).
    ///
    /// - [`RoutineScope::All`] edits the routine. An rrule or anchor change
    ///   takes back the untouched future occurrences the new rule no longer
    ///   has, and a template or constraint change propagates to every
    ///   untouched open occurrence.
    /// - [`RoutineScope::This`] writes the edit onto that occurrence's task
    ///   only, generating it first if it is not yet. Only the template, the
    ///   anchor's time and the constraint list may be set; the result names
    ///   the task.
    UpdateRoutine {
        /// Target routine.
        id: EntityRef,
        /// How far the edit reaches. `All` when absent.
        #[serde(default)]
        scope: RoutineScope,
        /// Patch.
        patch: RoutinePatch,
    },
    /// Soft-delete a Routine (tombstone). Stops generation and takes back its
    /// untouched future occurrences; the others remain.
    DeleteRoutine(EntityRef),
    /// Skip a single occurrence of a Routine. Refused for a key that names
    /// none of its occurrences.
    SkipRoutineOccurrence {
        /// Target routine.
        id: EntityRef,
        /// The occurrence, by a key the core supplied (`Query::Routines`).
        occurrence_key: OccurrenceKey,
    },
    /// Undo [`Command::SkipRoutineOccurrence`]: the routine has the
    /// occurrence again, and its task is generated when it is due or ahead.
    /// Refused when the user did not skip it.
    UnskipRoutineOccurrence {
        /// Target routine.
        id: EntityRef,
        /// The occurrence, by the key it was skipped under.
        occurrence_key: OccurrenceKey,
    },
    /// Create a time Block (`docs/02-domain/time-blocks.md`).
    ///
    /// A Block given no title of its own and exactly one Task takes that
    /// Task's title as a **shadow copy** — the value as it is now, not a live
    /// binding. `BlockDraft::title_track_task` opts into live tracking instead.
    CreateBlock(BlockDraft),
    /// Create **or update** the Block that one external calendar item maps
    /// onto, keyed by `(source, uid)` instead of by a freshly minted id.
    ///
    /// This is the write half of `docs/09-integrations/icalendar.md` §Import:
    /// "the same UID from the same source on a subsequent import is treated as
    /// an update". The id is derived — not random — by
    /// [`sunrise_domain::imported_block_id`], so a second import of the same
    /// file lands on the Block the first one made, and two devices importing
    /// the same file converge instead of ending up with two copies of every
    /// event. See that function's module docs for why the pair lives in the id
    /// rather than in an `external_id` column.
    ///
    /// Not the same command as [`Command::CreateBlock`], and deliberately so:
    /// a create mints an identity and this one *adopts* one. Giving
    /// `CreateBlock` an optional id would let any caller overwrite an
    /// arbitrary Block through a command whose name says it makes a new one.
    ///
    /// What an update preserves, because the importer does not own it:
    ///
    /// * `created_at` — the Block was created when it was first imported.
    /// * Task bindings — a user who bound a task to an imported Block keeps
    ///   the binding; the draft's tasks are unioned in, never substituted.
    ///
    /// What it marks: a Block holding no `source` gets `import:<source>`
    /// (`import:ics` for a file import), so with no `kind` it reads as fixed
    /// and the planner never moves it (`docs/02-domain/time-blocks.md`
    /// §Migration default).
    ///
    /// What it overwrites: the times, the title and every field of
    /// [`ImportedFields`] (the series, the location, the notes and the
    /// foreign id), which are the imported calendar's to state
    /// (`docs/09-integrations/icalendar.md`: "Imported entities are
    /// read-only"). A draft that states a series makes the vault require
    /// `block.recurrence` first, and is refused with
    /// [`crate::EngineError::FeatureUnsupportedByDevices`] while a paired
    /// device lacks it.
    ///
    /// Reaches [`crate::DomainEvent`] as `Updated` in both cases. A change
    /// notification is a prompt to re-read (see [`crate::DomainEvent`]), and
    /// which of the two it was is not something a listener can act on
    /// differently.
    ImportBlock {
        /// Import source id. `("ics")` for a one-shot file import; a
        /// subscription would name itself.
        source: String,
        /// The external item's `UID`.
        uid: String,
        /// The Block to write.
        draft: BlockDraft,
        /// The external item's fields beyond the draft's. All absent when
        /// left out, which clears them on the Block.
        #[serde(default)]
        fields: ImportedFields,
    },
    /// Mutate a Block: move it, retitle it, or change title tracking, as far
    /// as `scope` reaches (`docs/02-domain/time-blocks.md` §Recurring
    /// blocks).
    ///
    /// - [`EditScope::All`] edits the block; for a recurring block, its
    ///   series.
    /// - [`EditScope::This`] writes the edit into the exception of that
    ///   occurrence of a recurring block, over what it already holds. Only
    ///   the start, the end and a title may be set.
    /// - [`EditScope::ThisAndFuture`] splits a recurring block's series at
    ///   the key ([`sunrise_domain::BlockSeries::split_at`]): the block ends
    ///   before it and the block at
    ///   [`sunrise_domain::split_block_id`]`(series root, key)` continues it
    ///   with the edit applied, the two written as one group (ADR-0065 §6).
    ///   The result names the continuation. At the series' first occurrence
    ///   it is an edit of the whole series, and where the series was already
    ///   split at the key it edits the block that continues it.
    ///
    /// A scope with a key is refused for a block with no rule.
    UpdateBlock {
        /// Target block.
        id: EntityRef,
        /// How far the edit reaches. `All` when absent.
        #[serde(default)]
        scope: EditScope,
        /// Patch.
        patch: BlockPatch,
    },
    /// Soft-delete a Block, as far as `scope` reaches. Bound Tasks are
    /// untouched — a Block is a plan for when to do the work, never the work
    /// itself.
    ///
    /// - [`EditScope::All`] tombstones the block.
    /// - [`EditScope::This`] cancels that occurrence of a recurring block
    ///   (iCal `EXDATE`), replacing any exception it held.
    /// - [`EditScope::ThisAndFuture`] ends a recurring block's series before
    ///   the key, or tombstones the block when the key is its first
    ///   occurrence.
    DeleteBlock {
        /// Target block.
        id: EntityRef,
        /// How far the delete reaches. `All` when absent.
        #[serde(default)]
        scope: EditScope,
    },
    /// Merge two Blocks into one (`docs/02-domain/time-blocks.md`
    /// §Conflicts): create their union ([`sunrise_domain::merge_blocks`],
    /// read in the reader's zone) and tombstone both, as one commit
    /// (ADR-0065 §6). No replica ever shows the union beside an original, or
    /// the originals gone with no union.
    ///
    /// Refused with `NotFound` for a block this replica does not hold, and
    /// `Invalid` for a deleted one, for `a == b`, and for a union that does
    /// not validate. Returns the union.
    MergeBlocks {
        /// One block.
        a: EntityRef,
        /// The other.
        b: EntityRef,
    },
    /// Bind a Task to a Block.
    ///
    /// Maintains the spec's symmetry ("Bound Task's `blocks` field updates
    /// symmetrically") with **one** op rather than two: the binding lives in
    /// the `block_tasks` index and `Task.blocks` is derived from it on read,
    /// so a concurrent edit of the Task on another device cannot lose the
    /// binding to a full-state write of the Task.
    ///
    /// A recurring block binds the Task to one occurrence
    /// (`docs/02-domain/time-blocks.md` §Recurring blocks), so `occurrence`
    /// is required for one, and refused for a block with no rule. A key the
    /// series does not produce, or a cancelled occurrence, is not found.
    BindTask {
        /// Target block.
        block: EntityRef,
        /// Task to bind.
        task: EntityRef,
        /// The occurrence key of a recurring block's occurrence to bind it
        /// to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        occurrence: Option<String>,
    },
    /// Unbind a Task from a Block. The Block survives with no Tasks bound:
    /// an empty Block is a legitimate calendar entry.
    ///
    /// With `occurrence`, the Task's binding to that occurrence of a
    /// recurring block, refused for a block with no rule; without, its
    /// binding to the whole block.
    UnbindTask {
        /// Target block.
        block: EntityRef,
        /// Task to unbind.
        task: EntityRef,
        /// The occurrence key of a recurring block's occurrence to unbind it
        /// from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        occurrence: Option<String>,
    },
    /// Record an Attachment against a Task
    /// (`docs/02-domain/attachments.md`).
    ///
    /// The bytes are uploaded first, sealed under a per-blob key the client
    /// generated: the file has to be encrypted to be uploadable at all, so the
    /// core cannot mint that key after the fact. This command writes the
    /// metadata op that makes the blob findable, and is the only thing about
    /// an attachment that ever reaches the op log.
    AttachFile(AttachmentDraft),
    /// Tombstone Attachment metadata.
    ///
    /// Step 1 of the spec's §Deletion, and all of it that belongs in the core:
    /// reclaiming the blob needs the device-cursor quorum and the 30-day grace
    /// period, which are the relay's job.
    DetachFile(EntityRef),
    /// Run materialization for every live Routine using `now_ms` as the clock.
    /// Emitted by `Core::open` and the periodic core timer.
    MaterializeRoutines {
        /// Wall clock (ms since epoch) from the injected clock.
        now_ms: u64,
    },
    /// Revoke a device and rotate every Stream key it could read.
    ///
    /// Replaces `TrustDevice`, which had no inverse: trust was a local upsert
    /// of any self-signed cert, so there was nothing to withdraw and nothing
    /// that would converge if you did. A device now becomes known by
    /// publishing an identity-signed cert as an op, and stops being known the
    /// same way.
    ///
    /// Emits a `device_revoke` op into the vault-meta stream and, in the same
    /// transaction, a fresh epoch plus `key_envelope` ops for every stream in
    /// the rotation set — the vault-meta stream and the Inbox included.
    ///
    /// # What this now does, and what it still does not
    ///
    /// The shape is unchanged and the meaning is not. It records the
    /// revocation, rotates every Stream key, **and rotates the account
    /// identity**, leaving the revoked device out of the new roster. That last
    /// part is ADR-0032 and it is what makes the first part stick: revocation
    /// names a device id, while the capability it needs to take away is
    /// `ID_S_priv`, which the departing device holds and no register touches.
    /// Before the identity rotated, the revoked device certified itself back in
    /// under a fresh id the register had never heard of
    /// ([#105](https://github.com/justin13888/Sunrise/issues/105)). Now the
    /// head has moved and it holds no share of the successor, so the fresh id
    /// is certified under an identity that is no longer the account and is a
    /// recipient of nothing.
    ///
    /// Still not cut off: **writes**. No replica refuses a revoked device's
    /// ops, because refusing at apply time does not converge — see
    /// `Engine::apply_remote` step 2. That is `#82`, behind `#80`.
    ///
    /// The user's **recovery code survives by default**: the successor is
    /// sealed to the outgoing `ID_D_pub` as well, so the existing code keeps
    /// working. The exception is the device that holds `ID_D_priv` — the
    /// account's creator. Revoking *that* device cannot carry the successor
    /// forward, because the carry share is sealed to the very key being
    /// excluded, and the user must be told their recovery code no longer opens
    /// anything (`core.identity.recovery_code_invalidated`).
    ///
    /// The cut recorded is the HLC of the op this emits, not a value the caller
    /// nominates; see [`crate::DeviceRevokePayload`] for why there is no
    /// `effective_at` to pass.
    RevokeDevice {
        /// The device to revoke.
        device_id: EntityRef,
        /// Why, for the device list to show later.
        reason: RevokeReason,
    },
    /// Withdraw this device's own revocation of a device (ADR-0056).
    ///
    /// Only the device that made a revocation withdraws it: the op names the
    /// target and the authenticated sender is its author, so it can change
    /// nothing but this device's own claim (§3). It is emitted only into a
    /// vault that requires `core.revoke_withdraw`, and refused with
    /// [`crate::EngineError::FeatureUnsupportedByDevices`] while any device
    /// that is not revoked, or the device being reinstated, does not
    /// advertise it; there is no override (§7).
    ///
    /// A revocation this device signed as the account identity is withdrawn
    /// by the identity in force (ADR-0058 §6): on the device that holds the
    /// head's `ID_S_priv`, the command signs a `device_revoke_withdraw_by_identity`
    /// too, behind `core.revoke_withdraw_authority`. While some device lacks
    /// that feature it withdraws the ordinary claim alone, and it is refused
    /// only where the authority claim is the one it holds.
    ///
    /// In the same transaction it cancels this device's unsent telling of
    /// the relay, and, where this replica releases the device's read bound,
    /// seals it every epoch this device holds (§4). [`Withdrawal`] on the
    /// result says which of these happened and whether the device is back.
    WithdrawRevocation {
        /// The device whose revocation by this device is withdrawn.
        device_id: EntityRef,
    },
    /// Follow this replacement of the account identity on this device, where there are
    /// several (ADR-0089). It is the person's choice, and nothing else makes a device
    /// leave the one it follows. Naming the one it follows keeps that one, and the person
    /// is not asked again.
    ///
    /// It writes no op: every device is asked. Where the replacement does not name this
    /// device, it has to be paired again. The result says whether the recovery code
    /// may have stopped working.
    FollowIdentity {
        /// [`crate::queries::IdentitySide::identity_id`].
        identity: EntityRef,
        /// The ones that the person was shown as they are now. They are not asked about these
        /// again, and are asked about any other. Without `identity` among them, what is new
        /// about that one is still told.
        shown: Vec<EntityRef>,
    },
    /// Rename **this** device.
    ///
    /// A device's name lives in its `DeviceCert`, which is signed by the
    /// account identity, so a rename is a re-issue: this device signs itself
    /// a new cert with the same keys under `nickname`, records it, and
    /// publishes it as a `device.cert` op, which every replica's device list
    /// takes the name from. Only a device holding `ID_S_priv` — the one that
    /// created the account, or one restored from its recovery code — can
    /// issue it; elsewhere this is refused with [`crate::EngineError::Invalid`]
    /// and writes nothing, as it is on a device this replica calls revoked.
    ///
    /// `nickname` is trimmed, and refused when empty or longer than
    /// [`sunrise_crypto::MAX_NICKNAME_BYTES`] bytes. The result names the
    /// device.
    RenameDevice {
        /// The new name.
        nickname: String,
    },
    /// Replace the account identity, keeping every current device.
    ///
    /// The user-requested form of what a revocation does as a side effect
    /// (`docs/03-crypto/key-rotation.md` §Identity rotation): suspected
    /// recovery-code compromise, or suspected extraction of `ID_S_priv` itself.
    /// Every current, unrevoked device is in the new roster and receives a
    /// share, so nobody is excluded and nothing needs re-pairing.
    ///
    /// What it does to the recovery code is the one choice, and ADR-0070
    /// records it:
    ///
    /// - **`keep_recovery_code: true`** seals the successor to the outgoing
    ///   `ID_D_pub` as well (the carry share), so the user's existing BIP-39
    ///   code keeps working: a vault restored from it walks each rotation's
    ///   carry share to the identity in force and certifies itself there.
    ///   Stream keys are **not** rotated. The carry reaches **every** holder
    ///   of the outgoing `ID_D_priv` — the creator, every device restored from
    ///   the code, whoever else holds the code — so it is never what to use
    ///   when one of them is the reason for rotating.
    /// - **`keep_recovery_code: false`** retires the code. No carry share; the
    ///   vault-meta epoch the transition is sealed under is minted first and
    ///   sealed to the devices alone, so no holder of the old code can seal a
    ///   competing transition above it; then every Stream rotates, so the
    ///   epochs written from now on are not ones the old identity holds. The
    ///   rotating device keeps the successor's `ID_D_priv` and is expected to
    ///   seal a new recovery blob (`Core::seal_recovery_blob`) and replace the
    ///   relay's, which is what `sunrise identity rotate` does.
    RotateIdentity {
        /// Seal the successor to the outgoing `ID_D_pub` so the existing
        /// recovery code still opens the account.
        keep_recovery_code: bool,
    },
    /// Mint a new epoch for one Stream and seal it to every current device.
    ///
    /// The narrow form of a revocation's rotation, for a key believed exposed
    /// with no device at fault.
    RotateStreamKey {
        /// The Stream to rotate.
        stream: EntityRef,
    },
    /// Open a focus session on a Task (ADR-0013's `start` op).
    ///
    /// Mints a fresh `fcs_` id and writes an **append-only** record; it does
    /// not touch the Task. Two devices starting a session concurrently mint
    /// different ids, so both survive and both count — that is the whole
    /// multi-device story, and it needs no OR-Set.
    ///
    /// Nothing about the running timer is persisted: the planned length is
    /// stored, the elapsed time is derived on read from the injected clock.
    StartFocus(FocusStartDraft),
    /// Close a focus session (ADR-0013's `end` op) — a *separate* record
    /// addressed to the same session id, never an edit of the start.
    ///
    /// Rejected if the session is unknown or has already ended: a session is
    /// immutable once closed.
    EndFocus {
        /// Session to close.
        session: EntityRef,
        /// Focused time to freeze. `None` freezes the derived elapsed time
        /// (`now - started_at`), which is what a session with no pauses ran
        /// for; a client that tracked pauses passes the smaller real figure.
        actual_focused_ms: Option<u64>,
        /// Whether the Task was completed in this session.
        ///
        /// `true` **auto-completes the Task** if it is still open (issue #10).
        /// This is not an inference: the focus screen's three actions are
        /// complete, defer and capture-aside, so the flag is the user saying
        /// they finished it, and the register simply never moved before.
        ///
        /// The session log still does not become a second writer of task
        /// state. The completion is derived once, on this device, and emitted
        /// as an ordinary `task.update` op that merges through the same
        /// path as a hand-edit; a replica applying the
        /// `focus.end` op derives nothing. An already-`done` or `cancelled`
        /// Task is left alone.
        completed_task: bool,
    },
    /// Log one interruption against a running session
    /// (`docs/08-features/focus-mode.md` §Interruption capture).
    ///
    /// Grow-only: the `(session, at_ms, reason)` triple is the key, so
    /// re-delivery is idempotent and two devices' interruptions both survive.
    LogInterruption {
        /// Session interrupted.
        session: EntityRef,
        /// One-tap reason.
        reason: InterruptionReason,
    },
    /// Record that a weekly review was completed
    /// (`docs/08-features/reviews-and-stats.md` §Weekly review step 5).
    ///
    /// Mints a fresh `rvw_` id and writes an **append-only** record. This is
    /// the one fact about a review that is not recomputable from the op log —
    /// the lists and counts can be re-derived for any past week, but "a human
    /// sat down and reviewed week W" cannot. Two devices each finishing a
    /// review of the same week mint different ids, so both survive.
    SaveReviewSnapshot(ReviewSnapshotDraft),
    /// Set one preference (`docs/02-domain/preferences.md`).
    ///
    /// `target` names the store: `Vault` emits a `Patch` setting the key in
    /// the vault's synced `Preferences`, `Device` writes this device's
    /// overlay and emits nothing. A target the key's scope does not permit
    /// is refused with `VALIDATION_PREFERENCE_SCOPE`; an unknown key, a
    /// bootstrap key (written through `BootstrapPreferences`) or a value
    /// that does not fit the key is refused with `VALIDATION_FIELD`.
    SetPreference {
        /// The key, e.g. `"week_start"`.
        key: String,
        /// The value.
        value: PrefValue,
        /// Which store to write.
        target: PrefTarget,
    },
    /// Clear one preference from one store, so it resolves from the next
    /// store down: the vault value, then the default. Checked as
    /// [`Self::SetPreference`] is.
    ClearPreference {
        /// The key.
        key: String,
        /// Which store to clear it from.
        target: PrefTarget,
    },
    /// Place `ids`, in the order given, between `after` and `before` in
    /// manual order (`Task.sort_order`, `docs/02-domain/tasks.md`, #340).
    ///
    /// The core computes every key, strictly between the two anchors' keys,
    /// so a multi-row drag keeps its rows' relative order, and nothing but the
    /// moved tasks is written: a move of one task rewrites one key. `after:
    /// None` is the top of the list and `before: None` the bottom; with both
    /// `None` the keys spread over the whole key space, which is what a move
    /// into a list with no placed task wants.
    ///
    /// A list in manual order puts its placed tasks first, so an anchor must
    /// be placed itself: a client dropping a run below an unplaced row moves
    /// the unplaced rows above it too, in the order it shows them
    /// (`sunrise_client_core::task_order::plan_move` does this). Refused with
    /// `Invalid` for an empty or repeated `ids`, an anchor among `ids`, an
    /// anchor that is not placed, and anchors whose keys are not strictly
    /// increasing (two equal keys, which concurrent moves can leave, have no
    /// key between them: move the later anchor too). Refused with `NotFound`
    /// for a task this replica does not hold.
    ///
    /// More than one task is one commit (ADR-0065 §6), as
    /// [`Self::BulkTasks`] is: each task gets its own op, and every replica
    /// shows the whole move or none of it.
    MoveTasks {
        /// The tasks to place, in the order they will be in.
        ids: Vec<EntityRef>,
        /// The task they land below, or `None` for the top of the list.
        after: Option<EntityRef>,
        /// The task they land above, or `None` for the bottom of the list.
        before: Option<EntityRef>,
    },
    /// Save a view (`docs/08-features/planning-views.md` §Saved views,
    /// #341): a new `svw_` entity, last in the saved-views list.
    ///
    /// Written as one `Patch` on the vault-meta stream, which needs the vault
    /// to require `saved_view.entity`: refused with
    /// `FeatureUnsupportedByDevices` while a paired device lacks it.
    CreateSavedView(SavedViewDraft),
    /// Edit a saved view: one `Patch` writing exactly the fields the patch
    /// names, so an edit of one field never overwrites a concurrent edit of
    /// another. Refused with `NotFound` for a view this replica does not hold
    /// or holds deleted, and `Invalid` for an edit that changes nothing.
    UpdateSavedView {
        /// The view.
        id: EntityRef,
        /// The fields to write.
        patch: SavedViewPatch,
    },
    /// Delete a saved view. [`Self::Restore`] brings it back.
    DeleteSavedView(EntityRef),
    /// Create a Place (ADR-0051, `docs/02-domain/places.md` §Commands): a
    /// new `plc_` entity, only ever from an explicit user act.
    ///
    /// Written as one `Patch` on the vault-meta stream, which needs the vault
    /// to require `place.entity`: refused with `FeatureUnsupportedByDevices`
    /// while a paired device lacks it.
    CreatePlace(PlaceDraft),
    /// Edit a Place: one `Patch` writing exactly the fields the patch names.
    /// Refused with `NotFound` for a place this replica does not hold or
    /// holds deleted, and `Invalid` for an edit that changes nothing.
    UpdatePlace {
        /// The place.
        id: EntityRef,
        /// The fields to write.
        patch: PlacePatch,
    },
    /// Delete a Place: a tombstone, and nothing else. A task that names it
    /// keeps the ref, which then evaluates `Unknown`. [`Self::Restore`]
    /// brings it back.
    DeletePlace(EntityRef),
    /// Start a context shift (ADR-0073 §1): a new `shf_` entity, written as
    /// one `Patch` on the vault-meta stream. Needs the vault to require
    /// `shift.entity`: refused with `FeatureUnsupportedByDevices` while a
    /// paired device lacks it, and with `Invalid` for a shift
    /// [`sunrise_domain::Shift::validate`] refuses.
    CreateShift(ShiftDraft),
    /// Edit a shift: one `Patch` writing exactly the fields the patch names.
    /// Refused with `NotFound` for a shift this replica does not hold or
    /// holds deleted, and `Invalid` for an edit that changes nothing or
    /// leaves a shift that does not validate.
    UpdateShift {
        /// The shift.
        id: EntityRef,
        /// The fields to write.
        patch: ShiftPatch,
    },
    /// End a shift: a `Patch` of its `ends_at` and nothing else, so a rename
    /// on another device survives it (ADR-0073 §6). Nothing else is
    /// restored, because nothing the shift covered was rewritten.
    EndShift {
        /// The shift.
        id: EntityRef,
        /// When it ends; the moment of the command when `None`.
        at: Option<Timestamp>,
    },
    /// Delete a shift: a tombstone, and nothing else. A deleted shift is in
    /// force nowhere. [`Self::Restore`] brings it back.
    DeleteShift(EntityRef),
}

/// What [`Command::ImportBlock`] writes beyond its [`BlockDraft`]: the fields
/// of `docs/02-domain/time-blocks.md` §Fields an external calendar item
/// states (`docs/09-integrations/icalendar.md` §Mapping rules).
///
/// Each one is the importing calendar's, so an import writes it whole, and
/// an absent one clears what the Block held.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedFields {
    /// The rule of a recurring item (`RRULE`). The draft's bounds are then
    /// the series anchor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rrule: Option<RRule>,
    /// Per-occurrence changes, keyed by occurrence key: each `EXDATE` a
    /// cancelled exception, each `RECURRENCE-ID` override the fields it
    /// changes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub exceptions: BTreeMap<String, BlockException>,
    /// Free-text location (`LOCATION`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// Notes (`DESCRIPTION`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<NoteBody>,
    /// The foreign id (`UID`), carried back out on export. Never the dedup
    /// key: the Block's id is (§`external_id` is not the dedup key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
}

impl ImportedFields {
    /// Whether these fields state a series, which needs the vault to
    /// require `block.recurrence` before it is written.
    #[must_use]
    pub fn has_series(&self) -> bool {
        self.rrule.is_some() || !self.exceptions.is_empty()
    }
}

/// One item of [`Command::BulkTasks`]: a task, and what to do to it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BulkTaskItem {
    /// The task.
    pub id: EntityRef,
    /// The action.
    pub action: BulkTaskAction,
}

/// What [`Command::BulkTasks`] does to one task. Each is the single command
/// of the same name, checked and written as that command is.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BulkTaskAction {
    /// [`Command::CompleteTask`].
    Complete,
    /// [`Command::DeferTaskTo`].
    DeferTo(SunriseTime),
    /// [`Command::UpdateTask`]: a stream move, a drop (`state: Cancelled`)
    /// or any other patch.
    Update(Box<TaskPatch>),
    /// [`Command::DeleteTask`].
    Delete,
    /// [`Command::Restore`].
    Restore,
}

impl BulkTaskItem {
    /// The single command this item is.
    #[must_use]
    pub fn as_command(&self) -> Command {
        let id = self.id;
        match &self.action {
            BulkTaskAction::Complete => Command::CompleteTask(id),
            BulkTaskAction::DeferTo(to) => Command::DeferTaskTo { id, to: to.clone() },
            BulkTaskAction::Update(patch) => Command::UpdateTask {
                id,
                patch: (**patch).clone(),
            },
            BulkTaskAction::Delete => Command::DeleteTask(id),
            BulkTaskAction::Restore => Command::Restore(id),
        }
    }

    /// The item a single task command is, or `None` for a command that is
    /// not one: what lets an undo of a bulk command be one bulk command.
    #[must_use]
    pub fn of_command(cmd: &Command) -> Option<Self> {
        let (id, action) = match cmd {
            Command::CompleteTask(id) => (*id, BulkTaskAction::Complete),
            Command::DeferTaskTo { id, to } => (*id, BulkTaskAction::DeferTo(to.clone())),
            Command::UpdateTask { id, patch } => {
                (*id, BulkTaskAction::Update(Box::new(patch.clone())))
            }
            Command::PromoteToStream { id, stream } => (
                *id,
                BulkTaskAction::Update(Box::new(TaskPatch {
                    stream_id: Some(sunrise_domain::home_stream(Some(*stream))),
                    ..TaskPatch::default()
                })),
            ),
            Command::DeleteTask(id) => (*id, BulkTaskAction::Delete),
            Command::Restore(id) if id.kind() == sunrise_id::EntityKind::Task => {
                (*id, BulkTaskAction::Restore)
            }
            _ => return None,
        };
        Some(Self { id, action })
    }
}

/// Draft for [`Command::StartFocus`]. The core fills the session id, the
/// owning Stream, the start time, the planned length and the chunk marker —
/// all of which are derived, not caller-supplied, so two clients starting the
/// same kind of session record the same shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FocusStartDraft {
    /// Task to focus on.
    pub task_id: EntityRef,
    /// Work or break.
    pub kind: sunrise_domain::FocusKind,
    /// How long this session should run.
    pub length: SessionLength,
    /// The session's declared **energy budget** — what the user has in the
    /// tank. Defaults to the Task's own `energy` facet when `None`.
    pub energy: Option<Energy>,
}

/// What [`crate::Core::on_time_zone_changed`] did: the one core entry point a
/// client calls when the OS reports a new zone
/// (`docs/10-cross-cutting/time.md` §7).
///
/// It is not a [`Command`]: a zone change is not an edit, writes no op and
/// rewrites nothing stored. Everything derived from the reader's zone — Today,
/// lateness and the triage queue, the calendar windows, the reminder schedule
/// — is computed on read, so it is re-evaluated by being read again, and the
/// core says so on [`crate::Core::changes`] with
/// [`crate::DomainEvent::TimeZoneChanged`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeZoneChange {
    /// The reader's zone before the call.
    pub previous: String,
    /// The reader's zone now.
    pub zone: String,
    /// Whether the zone resolves times differently from `previous`; a name
    /// that differs only in spelling (an alias) is no change. A client that reports
    /// the zone on every foreground gets `false` most of the time, and
    /// nothing else happens.
    pub changed: bool,
    /// Open tasks whose resolved time or lateness the change moved: a
    /// floating or all-day `scheduled_at` or `due_at` now resolves elsewhere,
    /// or a deadline is overdue in one zone and not the other. A `zoned` or
    /// `instant` value never counts; it does not move.
    pub affected_tasks: u32,
    /// Whether the client should post the one local notification naming the
    /// new zone and `affected_tasks`: the zone changed and the
    /// `notifications.timezone_changed.enabled` preference, off by default,
    /// is on.
    pub notify: bool,
    /// Open planned tasks whose plan violates a `hard` scheduling constraint
    /// in the new zone, by id (#333, time.md §7): re-evaluated on every
    /// change, flagged, and never moved. Empty when nothing changed.
    pub hard_violations: Vec<sunrise_id::EntityRef>,
}

/// Whether a `WithdrawRevocation` reinstated its device, and if not, why not
/// (ADR-0056 §4 and §6).
///
/// The first three are the cases in which the device is **not** back, and a
/// caller must not print "reinstated" over any of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WithdrawalOutcome {
    /// This device holds no live revocation of the device, so there was
    /// nothing of its own to withdraw, and nothing was emitted. Not returned
    /// for a device it already withdrew its revocation of and that is back:
    /// that one is sent its keys again and is `Reinstated`. A device
    /// withdraws only its own claims (ADR-0056 §1); another device's
    /// revocation is withdrawn by that device, or the device is paired again.
    NotAuthor,
    /// The withdrawal was emitted, and another device's revocation of the
    /// device is still live, so it stays revoked or read-bounded until that
    /// device withdraws too.
    StillClaimed,
    /// The withdrawal was emitted and nothing else claims the device, but
    /// its certificate names an identity the account has rotated away from,
    /// so it is not a member and must be paired again (ADR-0056 §4).
    RepairRequired,
    /// The device is a current member again on this replica. Where
    /// [`CommandResult::logged_nothing`] is true no withdrawal was written:
    /// this device had already withdrawn, and only sent the keys again.
    Reinstated,
}

impl WithdrawalOutcome {
    /// The wire spelling, `not_author` and so on.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotAuthor => "not_author",
            Self::StillClaimed => "still_claimed",
            Self::RepairRequired => "repair_required",
            Self::Reinstated => "reinstated",
        }
    }
}

/// What `Command::WithdrawRevocation` did (ADR-0056 §4–§6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Withdrawal {
    /// Whether the device is back, and if not, why not.
    pub outcome: WithdrawalOutcome,
    /// Whether the device's read bound is released on this replica, so it is
    /// sent keys. `false` while another claim is live, and while this device
    /// is itself gated by the fold (ADR-0056 §4 (c)): a reinstatement read
    /// off the register with this `false` is the unwind state, current and
    /// sent nothing.
    pub read_bound_released: bool,
    /// How many `key_envelope`s this command sealed to the device: every key
    /// this device holds, including those of the epochs minted while it was
    /// revoked. The rotation is not undone; the
    /// device reads those epochs because it was sent them now.
    pub keys_resent: u32,
    /// Whether this replica's queued, unsent telling of the relay was
    /// cancelled. `false` means it was not: the relay was already told; the
    /// revocation never queued one; or the relay is still owed it, because
    /// the register still
    /// names the device or a live claim of this device's own (an
    /// identity-signed revocation) does, and the row stays queued. Where it
    /// is `false` and no claim of this device's own stands, a reinstatement
    /// is queued for the relay instead (ADR-0056 §5), and
    /// `Core::relay_reinstatement_pending` says whether the relay has
    /// accepted it, still owes it, or refused it.
    pub relay_intent_cancelled: bool,
}

/// Result of a command, returned synchronously to the caller after the
/// in-process apply step.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is one thing a removal did or could not do, which a client says by itself"
)]
pub struct CommandResult {
    /// Stable id of the entity touched.
    pub entity: EntityRef,
    /// New state if applicable (e.g., for Task transitions).
    pub state: Option<TaskState>,
    /// Op id assigned by the core; all zeros when no op was logged.
    pub op_id: [u8; 16],
    /// Sequence number assigned by the core.
    pub seq: u64,
    /// `soft` scheduling constraints the accepted `planned_at` violates.
    ///
    /// A `soft` violation never blocks the write (a `hard` one is rejected
    /// outright with [`sunrise_domain::ValidationError::HardScheduleConstraint`]),
    /// but it must not vanish silently either: per
    /// `docs/02-domain/scheduling-constraints.md` it demotes the item in
    /// planning views and the UI surfaces *which* window was missed. Empty for
    /// every command that does not schedule.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub soft_violations: Vec<ScheduleConstraint>,
    /// The orderings of the task's three times that ADR-0047 §1 expects and
    /// the accepted write leaves broken (`target_at ≤ hard_due_at`,
    /// `planned_at ≤ hard_due_at`), read in the reader's zone.
    ///
    /// An ordering is a warning and never a rejection: concurrent per-field
    /// edits on two devices can produce any combination, and "I plan to do
    /// it after the deadline, knowingly" is a real decision. Same rule as
    /// `soft_violations`: it does not block the write and it must not
    /// vanish. Empty for every command that writes no task.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ordering_warnings: Vec<sunrise_domain::OrderingWarning>,
    /// Streams a `RevokeDevice` could **not** rotate, as lowercase hex.
    ///
    /// Empty for every command but `RevokeDevice`, and for almost every one of
    /// those. A non-empty value means the revocation is **incomplete**: the
    /// named rows carry a `stream_id` that is not 16 bytes, so there was no
    /// stream to mint a new epoch for, and the revoked device still holds the
    /// last key it was given for whatever those rows refer to.
    ///
    /// Reported rather than raised for the same reason the relay half of a
    /// revocation is queued rather than awaited (issue #160,
    /// [`Core::relay_revocation_pending`](crate::Core::relay_revocation_pending)):
    /// the device being revoked is often the one that is gone, so failing the
    /// whole operation is the worse answer — but a caller that printed
    /// "revoked" over this would be telling a user their stolen laptop was cut
    /// off when it was not. Same rule as `soft_violations` above: it does not
    /// block the write and it must not vanish.
    ///
    /// Hex rather than ids because these values are exactly the ones that are
    /// not ids; see `Keychain::rotation_set`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unrotated_streams: Vec<String>,
    /// The fold **discarded** this `RevokeDevice`'s own op, so the account
    /// records no revocation of the target.
    ///
    /// `false` for every command but `RevokeDevice`, and for almost every one
    /// of those. `true` means this device's standing is the problem rather
    /// than the target's: `device_revocations` is a fold over every
    /// `device_revoke` op, and a row whose sender the ledger revokes anywhere
    /// is stored and skipped (ADR-0041). The op is kept and the judgement is
    /// re-taken whenever another revocation lands, so this is "not believed
    /// yet" and not "thrown away".
    ///
    /// What the caller must not do is print "revoked". Nothing was cut: the
    /// target stays current on every replica, it keeps receiving new epochs,
    /// and the relay's half is deliberately not queued for it — the two
    /// halves of a revocation are different guarantees and a user is entitled
    /// to know which they have (issue #160). Same rule as
    /// `unrotated_streams` above, at the other end of the scale: that one says
    /// the revocation was incomplete, this one says there was none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub revocation_gated: bool,
    /// Devices the account **no longer calls revoked**, while still giving
    /// them no keys. Lowercase hex ids, empty for every command but
    /// `RevokeDevice`.
    ///
    /// `device_revocations` is a fold (ADR-0041), so applying a
    /// `device_revoke` can *remove* a row: a revocation stops being believed
    /// once the ledger shows its own author had been revoked first. The device
    /// then reads `current` on every device list again — and it is the only
    /// outcome of that design a user could be surprised by, which is why
    /// `core.device.revocation_unwound` is logged. This is the same fact where
    /// a user can see it, on the rule `docs/10-cross-cutting/log-events.md`
    /// states for `revoke_incomplete`: a signal that changes what the account
    /// believes comes back on the result and is not left in an operator's
    /// NDJSON.
    ///
    /// **It is the standing set, not this command's delta**, and deliberately:
    /// the hazard is not that one op unwound something, it is that the account
    /// is in a state it does not mean, and a user who was not looking the
    /// first time is entitled to be told again. Each id here is read-bounded
    /// (`DeviceRow::read_bounded`) and not revoked, so it receives nothing and
    /// looks like an ordinary member. The remedy is this family's usual one:
    /// revoke it again from a device the account still trusts.
    ///
    /// Same disclosure rule as `unrotated_streams` and `revocation_gated`: a
    /// caller must not print a bare "revoked" over a non-empty list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revocation_unwound: Vec<String>,
    /// This `RevokeDevice` was signed by the account identity, so it is an
    /// **authority revocation** (ADR-0058): only the device holding the
    /// identity that signed it can withdraw it, while that identity is in
    /// force, and a rotation carries it forward.
    ///
    /// `false` for every other command, and for a revocation from a device
    /// that does not hold the account's signing key, which is every device
    /// admitted by pairing. Such a revocation does everything ADR-0041 gives
    /// an ordinary one, and a later op can still unwind it; a caller should
    /// not describe it as permanent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub revoked_by_authority: bool,
    /// This `RevokeDevice` retired the account's recovery code: this device did not pair
    /// the one it removed, which may hold what the code opens (ADR-0089).
    ///
    /// The code the person wrote down no longer opens the account, so a caller must lead
    /// them to make a new one. [`crate::queries::DeviceRow::removal_retires_code`] says
    /// it before the removal.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recovery_code_retired: bool,
    /// This `RevokeDevice` left the account identity as it was, and the device it removed
    /// may hold its secret (ADR-0089 §5). A device that can replace the identity has to
    /// remove it too, so a caller must say where to finish.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub identity_not_replaced: bool,
    /// The devices whose build has to be updated before this device can
    /// revoke by authority, as lowercase hex ids. Empty for every other
    /// command, and for every revocation this device either signed or could
    /// never sign.
    ///
    /// Non-empty means this device holds the account's signing key and the
    /// revocation went out ordinary only because these devices, which are
    /// not revoked, have not advertised `core.revoke_authority` (ADR-0058
    /// §7). The revocation itself is not refused or delayed: the device
    /// being revoked is often the one the user lost.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authority_awaits_update: Vec<String>,
    /// The [`Withdrawal`] a `WithdrawRevocation` reports, and `None` for every
    /// other command. Its outcome says what a caller must say about each case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawal: Option<Withdrawal>,
    /// The tasks a command over several tasks named and left as they were, in
    /// the order it named them: a row already done in a completion of a
    /// selection, or already deleted in its delete. What undoes the command
    /// leaves them out, since it did not change them. Reported by
    /// `BulkTasks`, `MoveTasks`, `Triage`, `MarkTriaged` and `ReturnToInbox`;
    /// empty for every other command, whose [`Self::logged_nothing`] says the
    /// same of the one entity it names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchanged: Vec<EntityRef>,
    /// The change events this write publishes, when the command alone does
    /// not say what it changed: a recurring block's *this and future* scope
    /// can split the series, tombstone the block or only end it. Empty for
    /// every other command, whose events [`crate::Core::submit`] reads off
    /// the command itself. Not serialized: it is this process's to publish.
    #[serde(skip)]
    pub events: Vec<DomainEvent>,
}

impl CommandResult {
    /// Whether the command was accepted and logged no op. For a write of an
    /// entity that means it changed nothing: a task moved to the stream it is
    /// in, a plan set to the one it had. A preference this device keeps to
    /// itself is written and logs none either.
    #[must_use]
    pub fn logged_nothing(&self) -> bool {
        self.op_id == [0u8; 16]
    }

    /// Result for a command that schedules nothing (the common case).
    #[must_use]
    pub const fn new(
        entity: EntityRef,
        state: Option<TaskState>,
        op_id: [u8; 16],
        seq: u64,
    ) -> Self {
        Self {
            entity,
            state,
            op_id,
            seq,
            soft_violations: Vec::new(),
            ordering_warnings: Vec::new(),
            unrotated_streams: Vec::new(),
            revocation_gated: false,
            revocation_unwound: Vec::new(),
            revoked_by_authority: false,
            recovery_code_retired: false,
            identity_not_replaced: false,
            authority_awaits_update: Vec::new(),
            withdrawal: None,
            unchanged: Vec::new(),
            events: Vec::new(),
        }
    }

    /// Record which of the tasks the command named it left as they were.
    #[must_use]
    pub fn with_unchanged(mut self, unchanged: Vec<EntityRef>) -> Self {
        self.unchanged = unchanged;
        self
    }

    /// Record what a withdrawal of a revocation did.
    #[must_use]
    pub const fn with_withdrawal(mut self, w: Withdrawal) -> Self {
        self.withdrawal = Some(w);
        self
    }

    /// Name the change events this write publishes, in place of those read
    /// off its command.
    #[must_use]
    pub fn with_events(mut self, events: Vec<DomainEvent>) -> Self {
        self.events = events;
        self
    }

    /// Record whether a revocation was signed by the account identity, and
    /// which devices' builds stood in the way when it was not.
    #[must_use]
    pub fn with_revocation_authority(mut self, signed: bool, awaiting: Vec<String>) -> Self {
        self.revoked_by_authority = signed;
        self.authority_awaits_update = awaiting;
        self
    }

    /// Record that a revocation retired the recovery code.
    #[must_use]
    pub const fn with_recovery_code_retired(mut self, retired: bool) -> Self {
        self.recovery_code_retired = retired;
        self
    }

    /// Record that a revocation left an identity whose secret the device may hold.
    #[must_use]
    pub const fn with_identity_not_replaced(mut self, left: bool) -> Self {
        self.identity_not_replaced = left;
        self
    }

    /// Attach the streams a revocation could not rotate.
    #[must_use]
    pub fn with_unrotated_streams(mut self, v: Vec<String>) -> Self {
        self.unrotated_streams = v;
        self
    }

    /// Record that the fold discarded this revocation's own op.
    #[must_use]
    pub const fn with_revocation_gated(mut self, v: bool) -> Self {
        self.revocation_gated = v;
        self
    }

    /// Attach the devices the account no longer calls revoked but still gives
    /// no keys.
    #[must_use]
    pub fn with_revocation_unwound(mut self, v: Vec<String>) -> Self {
        self.revocation_unwound = v;
        self
    }

    /// Attach the `soft` constraint violations observed while scheduling.
    #[must_use]
    pub fn with_soft_violations(mut self, v: Vec<ScheduleConstraint>) -> Self {
        self.soft_violations = v;
        self
    }

    /// Attach the time orderings the written task breaks (ADR-0047 §1).
    #[must_use]
    pub fn with_ordering_warnings(mut self, v: Vec<sunrise_domain::OrderingWarning>) -> Self {
        self.ordering_warnings = v;
        self
    }
}
