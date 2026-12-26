//! What the log says of a gap no snapshot record closes
//! (`docs/10-cross-cutting/log-events.md`, `sync.gap`).

use super::*;
use crate::snapshot_sync::{recover_gaps, GapRecovery};

/// A gap whose record does not help is said once, and not again when the relay
/// reports it again with the same pin. The state is `Degraded` after each
/// report: the ops are still missing.
///
/// Not a `tokio::test`, because the events are captured on the thread the
/// recovery runs on (`events_emitted_by`), which this runtime is.
#[test]
fn a_gap_no_record_closes_is_said_once() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let core = runtime.block_on(open_arc(dir.path()));
    let shared = core.sync_shared();
    let (mut transport, _relay) = duplex();
    transport.serves_snapshots = true;
    transport.pinned = Some(b"SR\x04\x00\x01not a record".to_vec());
    let mut recovery = GapRecovery::default();
    let mut sends = Vec::new();

    for (report, said) in [("the first", 1), ("the second", 0)] {
        shared.set_state(SyncState::CatchingUp);
        let events = sunrise_log::test_util::events_emitted_by(|| {
            let resubscribed = runtime.block_on(recover_gaps(
                &core,
                shared,
                &mut transport,
                &mut vec![sunrise_domain::INBOX_STREAM_BYTES],
                &mut recovery,
                &mut sends,
                &mut HashSet::new(),
            ));
            assert!(!resubscribed, "nothing was applied to subscribe from");
        });
        let gaps = events.iter().filter(|ev| *ev == "sync.gap").count();
        assert_eq!(gaps, said, "{report} report");
        assert_eq!(shared.current_state(), SyncState::Degraded, "{report}");
    }
    assert!(sends.is_empty());
}
