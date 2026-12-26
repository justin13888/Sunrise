//! Occurrences that wait on each other (#1465). Each `blocked_by` is an edit
//! of its own, so two devices that each add one can merge into a cycle no
//! device would have written (ADR-0065 D18), and a peer can send anything.
//! Whatever the edges are, folding them ends, every replica shows the same
//! tasks, and an occurrence a person edited is kept.

use super::field_merge::{add, emit_patch, eref, patch, set};
use super::routine_merge::{
    archived, assert_settled, at, daily_pair, edit, live, rule, settle, third, touch, HOUR_MS,
};
use super::*;
use crate::inner_op::PatchPayload;
use ciborium::value::Value;

fn wait_on(e: &Engine, db: &mut Db, id: EntityRef, on: &[EntityRef]) {
    let patch = TaskPatch {
        blocked_by: Some(on.to_vec()),
        ..Default::default()
    };
    e.apply(db, Command::UpdateTask { id, patch }).unwrap();
}

/// Occurrences 1 to `n`, edited by one person while the other's rule change
/// took them back: they stand, and the write that deletes each is still the
/// engine's.
fn standing(n: usize) -> (Pair, Vec<EntityRef>) {
    let (mut p, rid, ids) = daily_pair(|_| {});
    let ids = ids[1..=n].to_vec();
    edit(&p.ea, &mut p.dba, rid, rule("FREQ=MONTHLY"));
    for id in &ids {
        touch(&p.eb, &mut p.dbb, "retitle", *id);
    }
    sync(&mut p);
    for id in &ids {
        assert!(live(&p.ea, &p.dba, *id) && live(&p.eb, &p.dbb, *id));
    }
    (p, ids)
}

/// Every replica holds `ids` live, whatever order it hears the ops in.
#[track_caller]
fn assert_all_live(p: &mut Pair, ids: &[EntityRef]) {
    let (c, mut dbc) = third(p);
    for env in all_envs(&p.dba).into_iter().rev() {
        c.apply_remote_all(&mut dbc, &env).unwrap();
    }
    c.assert_rebuild_identity(&dbc);
    for id in ids {
        assert!(live(&p.ea, &p.dba, *id) && live(&p.eb, &p.dbb, *id));
        assert!(live(&c, &dbc, *id));
    }
    assert_eq!(live_task_ids(&dbc), live_task_ids(&p.dba));
    at(p, NOW + HOUR_MS / 2);
    settle(p);
    for id in ids {
        assert!(live(&p.ea, &p.dba, *id));
    }
    assert_settled(p);
}

/// Two devices each make one of two kept occurrences wait on the other.
#[test]
fn two_occurrences_that_came_to_wait_on_each_other_are_kept() {
    let (mut p, ids) = standing(2);
    wait_on(&p.ea, &mut p.dba, ids[0], &[ids[1]]);
    wait_on(&p.eb, &mut p.dbb, ids[1], &[ids[0]]);
    sync(&mut p);
    assert_all_live(&mut p, &ids);
    // A write of either folds the cycle again.
    touch(&p.ea, &mut p.dba, "note", ids[0]);
    wait_on(&p.eb, &mut p.dbb, ids[1], &[]);
    sync(&mut p);
    assert_all_live(&mut p, &ids);
}

/// The same around a longer loop, with every occurrence of it waiting on two.
#[test]
fn a_longer_cycle_of_occurrences_is_kept() {
    let (mut p, ids) = standing(6);
    wait_on(&p.ea, &mut p.dba, ids[0], &[ids[1], ids[3]]);
    wait_on(&p.ea, &mut p.dba, ids[1], &[ids[2]]);
    wait_on(&p.ea, &mut p.dba, ids[2], &[ids[3]]);
    wait_on(&p.eb, &mut p.dbb, ids[3], &[ids[4]]);
    wait_on(&p.eb, &mut p.dbb, ids[4], &[ids[5], ids[2]]);
    wait_on(&p.eb, &mut p.dbb, ids[5], &[ids[0]]);
    sync(&mut p);
    assert_all_live(&mut p, &ids);
}

/// A task that waits on itself is refused here, and folded from a peer that
/// sent it all the same.
#[test]
fn an_occurrence_that_waits_on_itself_is_kept() {
    let (mut p, ids) = standing(1);
    let op = patch(ids[0], false, vec![("blocked_by", add(vec![eref(ids[0])]))]);
    emit_patch(&p.eb, &mut p.dbb, stream_ref(5).bytes(), &op);
    sync(&mut p);
    assert_all_live(&mut p, &ids);
}

/// The engine never writes `blocked_by`, but a peer can send one marked as
/// the engine's. What waits only by such a write keeps nothing: the
/// occurrences the routine no longer has are gone, whatever order the writes
/// come in, however long the chain or the loop is.
#[test]
fn a_cycle_nobody_edited_keeps_nothing_and_ends() {
    let generated = |target, name, value| {
        let InnerOp::Patch(mut p) = patch(target, false, vec![(name, value)]) else {
            unreachable!()
        };
        p.origin = Some(PatchPayload::GENERATED.to_owned());
        InnerOp::Patch(p)
    };
    let (mut p, rid, ids) = daily_pair(|_| {});
    let ring = &ids[1..12];
    for (i, id) in ring.iter().enumerate() {
        let on = vec![eref(ring[(i + 1) % ring.len()]), eref(*id)];
        let op = generated(*id, "blocked_by", add(on));
        emit_patch(&p.eb, &mut p.dbb, stream_ref(5).bytes(), &op);
        let gone = generated(*id, "deleted", set(Value::Bool(true)));
        emit_patch(&p.eb, &mut p.dbb, stream_ref(5).bytes(), &gone);
    }
    edit(&p.ea, &mut p.dba, rid, archived(true));
    sync(&mut p);
    let (c, mut dbc) = third(&p);
    for env in all_envs(&p.dba).into_iter().rev() {
        c.apply_remote_all(&mut dbc, &env).unwrap();
    }
    for id in ring {
        assert!(!live(&p.ea, &p.dba, *id) && !live(&p.eb, &p.dbb, *id));
        assert!(!live(&c, &dbc, *id));
    }
    p.ea.assert_rebuild_identity(&p.dba);
    c.assert_rebuild_identity(&dbc);
}
