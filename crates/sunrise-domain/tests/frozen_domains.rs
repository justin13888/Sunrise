//! The three derived-id domain constants this crate owns, anchored to frozen
//! literals.
//!
//! `sunrise.import_block.v1` decides which Block an already-imported calendar
//! item maps onto, and `sunrise.routine_task.v1` decides which Task a routine
//! occurrence materialises as, and `sunrise.import_task.v1` decides which
//! Task an imported row lands on. Each is computed independently on every
//! replica and never transmitted, so a build that derived one differently
//! duplicates rows across devices while every local test passes. The task
//! vectors are literals here rather than in `sunrise-crypto-test-vectors`
//! because no other implementation derives them.
//!
//! A failure here changes which entity an existing id names. That is a data
//! migration, not a test fix.

use sunrise_crypto_test_vectors::protocol;
use sunrise_domain::{imported_block_id, imported_task_id, occurrence_task_id};
use sunrise_id::{EntityKind, EntityRef};

#[test]
fn imported_block_id_vectors_hold() {
    for v in protocol::IMPORT_BLOCK_VECTORS {
        let got = imported_block_id(v.source, v.uid);
        assert_eq!(got.kind(), EntityKind::Block);
        assert_eq!(
            *got.bytes(),
            v.block_id,
            "the sunrise.import_block.v1 derivation drifted for ({:?}, {:?}) — \
             every already-imported item would re-import as a new Block",
            v.source,
            v.uid
        );
    }
}

/// `BLAKE3("sunrise.import_task.v1" || u64_be(source.len()) || source ||
/// external_id)[..16]`, the Task `sunrise import tasks` writes a row onto.
/// Every device that imports the same file has to derive the same id, or a
/// re-import on another device duplicates every task.
const IMPORT_TASK_VECTORS: [(&str, &str, &str); 3] = [
    ("todoist", "42", "aab76d15bdd2aea755a01e34902a8c55"),
    ("things", "42", "13b4e2b0e5c13c6c21ae66c8ae916345"),
    ("", "", "2a56a132c407825bb2c3a97183f46b9b"),
];

#[test]
fn imported_task_id_vectors_hold() {
    for (source, external_id, hex) in IMPORT_TASK_VECTORS {
        let got = imported_task_id(source, external_id);
        assert_eq!(got.kind(), EntityKind::Task);
        let mut want = [0u8; 16];
        for (i, b) in want.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("hex");
        }
        assert_eq!(
            *got.bytes(),
            want,
            "the sunrise.import_task.v1 derivation drifted for ({source:?}, \
             {external_id:?}) — every already-imported task would re-import as \
             a new Task"
        );
    }
}

#[test]
fn occurrence_task_id_vectors_hold() {
    for v in protocol::OCCURRENCE_TASK_ID_VECTORS {
        let routine = EntityRef::new(EntityKind::Routine, v.routine_id);
        let got = occurrence_task_id(&routine, &v.key.into());
        assert_eq!(got.kind(), EntityKind::Task);
        assert_eq!(
            *got.bytes(),
            v.task_id,
            "the sunrise.routine_task.v1 derivation drifted for key {:?} — two \
             replicas would materialise one occurrence as two Tasks",
            v.key
        );
    }
}
