//! Migration 0060 (#1246, ADR-0078) over the committed v59 vault.
//!
//! Its own module because `later_migrations.rs` is past its package's file
//! size threshold.

use super::{fixture_name, open_migrated, row_count};

/// Every read bound the fixture holds survives as this replica's own and
/// unclaimed, which is what lets a vault that diverged before the migration
/// claim it at its next fold; the claim ledger starts empty, keeps one row per
/// `(sender, device, basis)`, and a flag that is neither 0 nor 1 is refused.
#[test]
fn a_v59_vaults_read_bounds_are_unclaimed_and_its_claim_ledger_is_empty_after_0060() {
    let (_dir, db) = open_migrated(&fixture_name(59));
    let bounds = row_count(&db, "device_read_bounds");
    assert!(bounds > 0, "the fixture's read bounds survive");
    let unmarked: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM device_read_bounds WHERE from_claim = 0 AND claim_sent = 0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        unmarked, bounds,
        "no bound was written by a claim or claimed"
    );
    assert_eq!(row_count(&db, "device_read_bound_claims"), 0);

    let claim = |hlc_ms: i64| {
        db.conn().execute(
            "INSERT OR IGNORE INTO device_read_bound_claims
                 (sender, device_id, basis, op_hlc_ms, op_hlc_logical, recorded_at_ms)
             VALUES (x'01', x'02', x'03', ?1, 0, 1)",
            rusqlite::params![hlc_ms],
        )
    };
    assert_eq!(claim(5).unwrap(), 1);
    assert_eq!(
        claim(6).unwrap(),
        0,
        "a triple is one row whatever its stamp"
    );

    // A plain `UPDATE`, because `OR IGNORE` skips a CHECK failure silently.
    for column in ["from_claim", "claim_sent"] {
        let bad = db
            .conn()
            .execute(&format!("UPDATE device_read_bounds SET {column} = 2"), []);
        assert!(bad.is_err(), "{column} is 0 or 1");
    }
}
