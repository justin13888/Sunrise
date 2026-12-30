//! What the notification catalog reads from a vault besides the planner's
//! intents (`docs/08-features/notifications.md` #2, #12–#15, #347).
//!
//! Each is a read of rows this replica already holds; none writes anything.
//! The client layer turns them into notifications
//! (`sunrise_client_core::reminders`), and decides which it has already
//! shown.

use serde::{Deserialize, Serialize};
use sunrise_domain::SunriseTime;
use sunrise_id::EntityRef;

/// An open task with a hard deadline: what a deadline reminder (#2) is
/// planned from. A target date never is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadlineCandidate {
    /// The task.
    pub task: EntityRef,
    /// Its title, to show.
    pub title: String,
    /// Its `hard_due_at`.
    pub hard_due_at: SunriseTime,
}

/// Which security event a [`SecurityEvent`] is (§Security events).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecurityEventKind {
    /// Another device's certificate was applied: it joined the account (#13).
    DeviceJoined,
    /// A device is revoked, this one included (#14).
    DeviceRevoked,
    /// An identity rotation retired the recovery code: it carried no share
    /// to the code's holders (#15, ADR-0070 §1).
    RecoveryCodeRetired,
    /// Another device replaced the account identity, and the recovery code still
    /// works (ADR-0089).
    IdentityReplaced,
    /// Another replacement of an account identity exists beside the one this device
    /// follows, and the person has to choose (ADR-0089).
    IdentityContested,
    /// A device that was removed replaced the account identity, and this device did not
    /// take it (ADR-0089).
    IdentityRefused,
    /// The device whose replacement this one follows was removed after the person chose it,
    /// so they are asked again (ADR-0089).
    IdentityDoubted,
    /// A device was removed and may still hold the secret of the account identity. This
    /// device can finish the removal by removing it again (ADR-0089).
    RemovalUnfinished,
}

/// Who removed a device, as far as this one knows.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Removal {
    /// The device that did it, by name and the start of its id, where that is another one.
    pub by: Option<String>,
    /// Whether the person did it on this device.
    pub here: bool,
    /// Whether the device that did it was removed as well. Then this device cannot tell
    /// which of the two is the person's.
    pub remover_removed: bool,
}

/// What one device on the list of a replacement removed, where that does not count here
/// (ADR-0089).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedBy {
    /// The device that did it, by name and the start of its id.
    pub by: String,
    /// Whether that is the device which made the replacement.
    pub by_maker: bool,
    /// The devices it removed, by name and the start of their ids.
    pub devices: Vec<String>,
}

/// One security event this replica knows of, from after this device joined.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityEvent {
    /// Which event.
    pub kind: SecurityEventKind,
    /// What it is about: the device that joined or was revoked, or the
    /// identity the rotation installed.
    pub subject: [u8; 16],
    /// When it happened by its own record, epoch ms: the certificate's
    /// creation, the revocation's cut, the rotation's HLC.
    pub at_ms: u64,
    /// The device's nickname, for a device event.
    pub nickname: Option<String>,
    /// The device that did it, where that was another one: which device removed this
    /// one, replaced the account identity, or made the replacement that is in question.
    /// The last two are named with the start of the device's id, since a removed device
    /// can make one up under any name.
    pub by: Option<String>,
    /// For a replacement by a removed device: how it came to be removed.
    pub removal: Option<Removal>,
    /// For a replacement this device does not follow: the devices that its list removed,
    /// where that does not count here.
    pub removed: Vec<RemovedBy>,
    /// For a replacement this device does not follow: how many of those the person was
    /// shown before. It grows with each answer, so it tells a later question from one
    /// that was answered.
    pub removals_answered: usize,
    /// Whether the event is about this device: its own revocation, or an identity it
    /// replaced itself.
    pub this_device: bool,
}

/// A task a peer changed in a stream shared with this account (#17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedChange {
    /// The owner's stream.
    pub stream_id: [u8; 16],
    /// Its name.
    pub stream: String,
    /// The task.
    pub task: EntityRef,
    /// Its title now.
    pub title: String,
    /// Whether it is done now.
    pub done: bool,
    /// When the change reached this device, epoch ms.
    pub received_ms: u64,
}
