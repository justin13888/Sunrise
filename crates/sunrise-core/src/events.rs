//! Domain events + sync status streamed to the UI.

use serde::{Deserialize, Serialize};
use sunrise_id::EntityRef;
use sunrise_sync::SyncState;

/// One domain event published to subscribers via `Core::changes()`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DomainEvent {
    /// An entity was created.
    Created(EntityRef),
    /// An entity was updated.
    Updated(EntityRef),
    /// An entity was deleted (soft-delete tombstone).
    Deleted(EntityRef),
    /// An entity is fully gone (post-compaction).
    Forgotten(EntityRef),
    /// The reader's zone changed (`docs/10-cross-cutting/time.md` §7). No
    /// entity changed, and every view derived from the zone — Today,
    /// lateness, the calendar, the reminder schedule — must be read again.
    TimeZoneChanged {
        /// The new IANA zone.
        zone: String,
    },
}

/// Snapshot of sync status. Streamed via `Core::sync_status()`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncStatus {
    /// Current state.
    pub state: SyncState,
    /// Outbound queue depth.
    pub outbox_pending: u32,
    /// `n` peer devices known.
    pub peer_devices: u32,
    /// Last successful sync time (ms since epoch); `None` if never.
    pub last_sync_ms: Option<u64>,
    /// Ops this session has received while catching up (#459). Counts every
    /// op in a replayed batch, applied or found already held, so it moves in
    /// the same unit as [`Self::replay_remaining`].
    #[serde(default)]
    pub replay_applied: u64,
    /// Ops the relay has stated it will still send before this session is
    /// caught up, summed over the streams it has stated a backlog for.
    ///
    /// Zero once the stated streams have caught up. `None` before the relay
    /// has stated anything this session, which includes a session with
    /// nothing to replay, and always against a relay that states no backlog
    /// (one that predates the `backlog` event): there is then no total to
    /// show, only [`Self::replay_applied`].
    #[serde(default)]
    pub replay_remaining: Option<u64>,
    /// Streams this session could not catch up because a newer build of
    /// Sunrise wrote their snapshot (ADR-0083 §4). Updating brings their
    /// changes. Emptied when a session starts, which asks again.
    #[serde(default)]
    pub needs_update: Vec<StreamNeedsUpdate>,
    /// Whether [`SyncState::Degraded`] stands for a gap besides the ones in
    /// [`Self::needs_update`], which no update fills.
    #[serde(default)]
    pub other_gaps: bool,
    /// Whether the relay is too old to erase a file, so that it keeps every
    /// one that was deleted until it is updated.
    #[serde(default)]
    pub relay_keeps_files: bool,
    /// Streams in which a device of the account wrote two histories, as the
    /// snapshot the relay pinned (ADR-0084 §3), or an op or a digest that arrived
    /// here (ADR-0043 §3, §6), has shown. Each holds the edits
    /// of both here. An op of either that is not one of the stream's items, such
    /// as a focus record, is only on the devices that received it.
    ///
    /// [`crate::Query::SyncStatus`] answers it. It is empty in what
    /// [`crate::Core::sync_status`] broadcasts.
    #[serde(default)]
    pub forked: Vec<ForkedStream>,
    /// Streams the relay had lost ops of, as one restored from a backup has, and
    /// what became of each since this process started (ADR-0086).
    #[serde(default)]
    pub relay_behind: Vec<RelayBehind>,
    /// Ops this vault knows exist and does not hold:
    /// [`crate::ChainIntegrity::wanted`]. Each is named by an op or a digest it
    /// does hold.
    ///
    /// [`crate::Query::SyncStatus`] answers it, as it does [`Self::skipped`].
    /// Both are zero in what [`crate::Core::sync_status`] broadcasts.
    #[serde(default)]
    pub missing_ops: u64,
    /// Places where a device skipped ahead after a restore
    /// ([`crate::ChainIntegrity::skipped`]). Nothing is missing there.
    #[serde(default)]
    pub skipped: u64,
}

/// A stream the relay had lost ops of ([`SyncStatus::relay_behind`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayBehind {
    /// The stream.
    pub stream_id: [u8; 16],
    /// Its name here, as [`ForkedStream::name`] is.
    pub name: Option<String>,
    /// How far this device is with putting them back.
    pub repair: RelayRepair,
}

/// What became of the ops a relay lost ([`RelayBehind`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RelayRepair {
    /// This device is sending them again, or a snapshot record that holds them.
    Sending,
    /// The relay has back everything this device holds.
    Restored,
    /// This device holds some it cannot put back yet, and says no more than
    /// that: another device has to send them, or a gap here has to close first.
    Stuck,
}

/// A stream a device wrote two histories in ([`SyncStatus::forked`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkedStream {
    /// The stream.
    pub stream_id: [u8; 16],
    /// Its name here, or `None` where it has none, as the vault-meta stream.
    pub name: Option<String>,
}

/// A stream whose snapshot a newer build wrote, so this build cannot catch it
/// up ([`SyncStatus::needs_update`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamNeedsUpdate {
    /// The stream.
    pub stream_id: [u8; 16],
    /// The identity that shares it with this account, or `None` for one of
    /// the account's own.
    pub granter_identity_id: Option<[u8; 16]>,
    /// Its name. `Core::query` reads it from the vault; the status broadcast
    /// leaves it `None`. Also `None` for the account's own records (the
    /// vault-meta stream) and for a stream this device has not received.
    pub name: Option<String>,
}

/// How one attachment's bytes stand on **this** device.
///
/// `docs/02-domain/attachments.md` §Lazy fetch describes three client states
/// for an attachment whose metadata is here and whose bytes may not be, and
/// this is the half of that a client cannot work out from
/// [`crate::Core::attachment_is_local`] alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttachmentFetchState {
    /// No request outstanding. With local bytes this is an attachment that
    /// opens; without them it is the placeholder with the Download button.
    Idle,
    /// A client asked for the bytes and the transfer has not finished. The
    /// state the Cancel button belongs to.
    Requested,
    /// The document's `partial: true`: a transfer was started and abandoned,
    /// by a cancel or by a relay that could not serve it. Re-asking goes on
    /// from the chunks that arrived.
    Partial,
}

/// What became of an attachment fetch a client asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttachmentFetchOutcome {
    /// Every chunk is in this device's blob store; the attachment opens.
    Fetched,
    /// A client called [`crate::Core::cancel_attachment_fetch`]. The request is
    /// now [`AttachmentFetchState::Partial`].
    Cancelled,
    /// The relay could not serve the blob within the attempt ceiling. Also
    /// [`AttachmentFetchState::Partial`]: the two are the same fact about the
    /// cache, and differ only in who stopped it.
    Unavailable,
    /// The relay answered every attempt that it does not have the blob.
    /// [`AttachmentFetchState::Partial`] as well.
    Absent,
}

/// One finished attachment fetch, broadcast inside the crate to the
/// [`crate::Core::fetch_attachment`] call waiting on it.
///
/// Only *finished* ones. How far a running one is, a client reads from
/// [`crate::Core::attachment_transfers`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AttachmentFetch {
    /// The attachment whose bytes were asked for.
    pub(crate) attachment: EntityRef,
    /// What happened to them.
    pub(crate) outcome: AttachmentFetchOutcome,
}
