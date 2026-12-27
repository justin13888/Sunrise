//! What the vault knows is missing, forked or skipped, as a list a client words
//! (issue #1467, ADR-0086).
//!
//! The badge ([`crate::sync_status`]) says how the connection is. This says how
//! the data is, which can be bad under a healthy connection and good under
//! none. It holds data and never a sentence, as the badge does.
//!
//! What [`SyncStatus::needs_update`] names is not repeated here: each client
//! already says it, and it is known what brings it.

use sunrise_core::{RelayRepair, SyncStatus};
use sunrise_sync::SyncState;

/// One thing the user is told about their data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncFinding {
    /// The relay dropped changes this device never received, and has nothing
    /// that holds them ([`SyncStatus::other_gaps`]).
    Unfillable,
    /// Changes this device knows exist and does not hold
    /// ([`SyncStatus::missing_ops`]). They may still arrive.
    MissingOps {
        /// How many.
        count: u64,
    },
    /// A device of the account wrote two histories in a stream
    /// ([`SyncStatus::forked`]).
    Forked(Subject),
    /// The relay had lost changes of a stream that this device holds
    /// ([`SyncStatus::relay_behind`]).
    RelayBehind {
        /// The stream.
        stream: Subject,
        /// How far this device is with putting them back.
        repair: RelayRepair,
    },
    /// Places where a device skipped ahead after a restore
    /// ([`SyncStatus::skipped`]): the numbers are missing and no change is.
    Skipped {
        /// How many.
        count: u64,
    },
}

/// The stream a finding is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    /// The stream.
    pub stream_id: [u8; 16],
    /// Its name here, if it has one.
    pub name: Option<String>,
    /// Whether it is the account's own records and no Stream of the user's.
    pub is_account_records: bool,
}

impl Subject {
    fn new(stream_id: [u8; 16], name: Option<&String>) -> Self {
        Self {
            stream_id,
            name: name.cloned(),
            is_account_records: stream_id == sunrise_domain::META_DOMAIN_BYTES,
        }
    }
}

impl SyncFinding {
    /// Whether it needs no action and nothing is missing: the relay has back
    /// what it lost, or a number was skipped.
    #[must_use]
    pub const fn is_harmless(&self) -> bool {
        matches!(
            self,
            Self::Skipped { .. }
                | Self::RelayBehind {
                    repair: RelayRepair::Restored,
                    ..
                }
        )
    }
}

/// What there is to say about `status`, the most serious first.
///
/// While the relay is still replaying, what is missing is mostly what is about
/// to arrive, so [`SyncFinding::MissingOps`] waits for the replay to end.
#[must_use]
pub fn findings(status: &SyncStatus) -> Vec<SyncFinding> {
    let mut out = Vec::new();
    if status.other_gaps {
        out.push(SyncFinding::Unfillable);
    }
    if status.missing_ops > 0 && status.state != SyncState::CatchingUp {
        out.push(SyncFinding::MissingOps {
            count: status.missing_ops,
        });
    }
    let forked = status.forked.iter();
    out.extend(forked.map(|s| SyncFinding::Forked(Subject::new(s.stream_id, s.name.as_ref()))));
    let behind = status.relay_behind.iter();
    out.extend(behind.map(|s| SyncFinding::RelayBehind {
        stream: Subject::new(s.stream_id, s.name.as_ref()),
        repair: s.repair,
    }));
    if status.skipped > 0 {
        out.push(SyncFinding::Skipped {
            count: status.skipped,
        });
    }
    out
}

/// Whether a client may say that nothing is known to be missing or forked:
/// there is no finding but a harmless one, no stream needs an update, and the
/// relay is not still replaying.
///
/// "Known" is the whole of it. A device that has not been online for a week
/// knows of nothing missing either.
#[must_use]
pub fn nothing_known_missing(status: &SyncStatus) -> bool {
    status.state != SyncState::CatchingUp
        && status.needs_update.is_empty()
        && findings(status).iter().all(SyncFinding::is_harmless)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::{ForkedStream, RelayBehind, StreamNeedsUpdate};

    fn status(state: SyncState) -> SyncStatus {
        SyncStatus {
            state,
            outbox_pending: 0,
            peer_devices: 0,
            last_sync_ms: None,
            replay_applied: 0,
            replay_remaining: None,
            needs_update: Vec::new(),
            other_gaps: false,
            relay_keeps_files: false,
            forked: Vec::new(),
            relay_behind: Vec::new(),
            missing_ops: 0,
            skipped: 0,
        }
    }

    #[test]
    fn a_whole_vault_has_nothing_to_say() {
        for state in [SyncState::Live, SyncState::Disconnected] {
            assert_eq!(findings(&status(state)), []);
            assert!(nothing_known_missing(&status(state)));
        }
        assert!(!nothing_known_missing(&status(SyncState::CatchingUp)));
    }

    #[test]
    fn each_finding_is_listed_the_most_serious_first() {
        let records = sunrise_domain::META_DOMAIN_BYTES;
        let mut s = status(SyncState::Live);
        s.skipped = 1;
        s.relay_behind = vec![RelayBehind {
            stream_id: [7; 16],
            name: Some("Garden".into()),
            repair: RelayRepair::Stuck,
        }];
        s.forked = vec![ForkedStream {
            stream_id: records,
            name: None,
        }];
        s.missing_ops = 3;
        s.other_gaps = true;
        let found = findings(&s);
        assert_eq!(
            found,
            [
                SyncFinding::Unfillable,
                SyncFinding::MissingOps { count: 3 },
                SyncFinding::Forked(Subject {
                    stream_id: records,
                    name: None,
                    is_account_records: true,
                }),
                SyncFinding::RelayBehind {
                    stream: Subject {
                        stream_id: [7; 16],
                        name: Some("Garden".into()),
                        is_account_records: false,
                    },
                    repair: RelayRepair::Stuck,
                },
                SyncFinding::Skipped { count: 1 },
            ]
        );
        assert!(!nothing_known_missing(&s));
    }

    /// What a replay is about to bring is not called missing.
    #[test]
    fn a_replay_is_waited_for() {
        let mut s = status(SyncState::CatchingUp);
        s.missing_ops = 40;
        assert_eq!(findings(&s), []);
        assert!(!nothing_known_missing(&s));
    }

    #[test]
    fn a_skipped_number_and_a_repaired_relay_are_harmless() {
        let mut s = status(SyncState::Live);
        s.skipped = 2;
        s.relay_behind = vec![RelayBehind {
            stream_id: [7; 16],
            name: None,
            repair: RelayRepair::Restored,
        }];
        assert_eq!(findings(&s).len(), 2);
        assert!(nothing_known_missing(&s));
        s.relay_behind[0].repair = RelayRepair::Sending;
        assert!(!nothing_known_missing(&s));
    }

    #[test]
    fn a_stream_that_needs_an_update_is_not_nothing() {
        let mut s = status(SyncState::Live);
        s.needs_update = vec![StreamNeedsUpdate {
            stream_id: [7; 16],
            granter_identity_id: None,
            name: None,
        }];
        assert_eq!(findings(&s), [], "each client already names it");
        assert!(!nothing_known_missing(&s));
    }
}
