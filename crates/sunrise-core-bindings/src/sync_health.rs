//! What the vault knows is missing, forked or skipped, across the seam:
//! [`sunrise_client_core::sync_health`]. Data, which each surface words.

use sunrise_client_core::sync_health::{Subject, SyncFinding};
use sunrise_core::RelayRepair;
use sunrise_id::{EntityKind, EntityRef};

/// See [`sunrise_core::RelayRepair`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RelayRepairState {
    /// This device is putting them back.
    Sending,
    /// The relay has everything this device holds.
    Restored,
    /// This device cannot put them back yet.
    Stuck,
}

impl From<RelayRepair> for RelayRepairState {
    fn from(r: RelayRepair) -> Self {
        match r {
            RelayRepair::Sending => Self::Sending,
            RelayRepair::Restored => Self::Restored,
            RelayRepair::Stuck => Self::Stuck,
        }
    }
}

/// The stream a finding is about.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FindingStream {
    /// The stream, `str_…`.
    pub stream: EntityRef,
    /// Its name here, if it has one.
    pub name: Option<String>,
    /// Whether it is the account's own records and no Stream of the user's.
    pub is_account_records: bool,
}

impl From<Subject> for FindingStream {
    fn from(s: Subject) -> Self {
        Self {
            stream: EntityRef::new(EntityKind::Stream, s.stream_id),
            name: s.name,
            is_account_records: s.is_account_records,
        }
    }
}

/// See [`sunrise_client_core::sync_health::SyncFinding`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SyncFindingItem {
    /// The relay dropped changes this device never received.
    Unfillable,
    /// Changes this device knows of and does not hold.
    MissingOps {
        /// How many.
        count: u64,
    },
    /// One device wrote two histories in a stream.
    Forked {
        /// The stream.
        stream: FindingStream,
    },
    /// The relay had lost changes this device holds.
    RelayBehind {
        /// The stream.
        stream: FindingStream,
        /// How far this device is with putting them back.
        repair: RelayRepairState,
    },
    /// Places where a device skipped ahead after a restore. Nothing is missing.
    Skipped {
        /// How many.
        count: u64,
    },
}

impl From<SyncFinding> for SyncFindingItem {
    fn from(f: SyncFinding) -> Self {
        match f {
            SyncFinding::Unfillable => Self::Unfillable,
            SyncFinding::MissingOps { count } => Self::MissingOps { count },
            SyncFinding::Forked(stream) => Self::Forked {
                stream: stream.into(),
            },
            SyncFinding::RelayBehind { stream, repair } => Self::RelayBehind {
                stream: stream.into(),
                repair: repair.into(),
            },
            SyncFinding::Skipped { count } => Self::Skipped { count },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::SyncSnapshot;
    use sunrise_core::{ForkedStream, RelayBehind, SyncStatus};

    #[test]
    fn the_findings_of_a_status_cross_with_their_streams() {
        let status = SyncStatus {
            state: sunrise_sync::SyncState::Live,
            outbox_pending: 0,
            peer_devices: 0,
            last_sync_ms: None,
            replay_applied: 0,
            replay_remaining: None,
            needs_update: Vec::new(),
            other_gaps: true,
            relay_keeps_files: false,
            forked: vec![ForkedStream {
                stream_id: [4; 16],
                name: Some("Garden".into()),
            }],
            relay_behind: vec![RelayBehind {
                stream_id: sunrise_domain::META_DOMAIN_BYTES,
                name: None,
                repair: RelayRepair::Restored,
            }],
            missing_ops: 2,
            skipped: 1,
        };
        let snapshot = SyncSnapshot::from(&status);
        assert!(!snapshot.nothing_known_missing);
        assert_eq!(
            snapshot.findings,
            [
                SyncFindingItem::Unfillable,
                SyncFindingItem::MissingOps { count: 2 },
                SyncFindingItem::Forked {
                    stream: FindingStream {
                        stream: EntityRef::new(EntityKind::Stream, [4; 16]),
                        name: Some("Garden".into()),
                        is_account_records: false,
                    },
                },
                SyncFindingItem::RelayBehind {
                    stream: FindingStream {
                        stream: EntityRef::new(
                            EntityKind::Stream,
                            sunrise_domain::META_DOMAIN_BYTES
                        ),
                        name: None,
                        is_account_records: true,
                    },
                    repair: RelayRepairState::Restored,
                },
                SyncFindingItem::Skipped { count: 1 },
            ]
        );
    }
}
