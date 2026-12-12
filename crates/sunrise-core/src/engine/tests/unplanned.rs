//! The Unplanned lane (#1386): which tasks are in it, its newest-first
//! order, the total beside a limited page, and the context filter.

use super::*;
use crate::queries::Unplanned;

fn clocked() -> (Engine, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock(PLMutex::new(NOW as u64)));
    (engine_clocked(clock.clone()), clock)
}

fn add(e: &Engine, db: &mut Db, draft: TaskDraft) -> EntityRef {
    e.apply(db, Command::CreateTask(draft)).unwrap().entity
}

fn titled(title: &str) -> TaskDraft {
    TaskDraft {
        title: title.into(),
        ..Default::default()
    }
}

fn patch(e: &Engine, db: &mut Db, id: EntityRef, patch: TaskPatch) {
    e.apply(db, Command::UpdateTask { id, patch }).unwrap();
}

fn unplanned(e: &Engine, db: &Db, limit: Option<u32>, contexts: Vec<EntityRef>) -> Unplanned {
    match e.query(db, Query::Unplanned { limit, contexts }).unwrap() {
        QueryResult::Unplanned(u) => u,
        other => panic!("expected Unplanned, got {other:?}"),
    }
}

fn titles(u: &Unplanned) -> Vec<String> {
    u.tasks.iter().map(|t| t.title.clone()).collect()
}

fn at(ms: i64) -> SunriseTime {
    ms_to_ts(ms).into()
}

/// Only an open, live task with no plan and no deadline of either kind is
/// unplanned: a stream, a triage or being in progress does not take it out,
/// and any one date, a completion, a cancellation, an archive or a delete
/// does.
#[test]
fn the_lane_holds_open_live_tasks_with_no_date_of_any_kind() {
    let mut db = db();
    let (e, _) = clocked();
    let s = e
        .apply(
            &mut db,
            Command::CreateStream(StreamDraft {
                name: "Work".into(),
                ..Default::default()
            }),
        )
        .unwrap()
        .entity;

    add(&e, &mut db, titled("loose"));
    add(
        &e,
        &mut db,
        TaskDraft {
            stream_id: Some(s),
            ..titled("in a stream")
        },
    );
    let started = add(&e, &mut db, titled("started"));
    patch(
        &e,
        &mut db,
        started,
        TaskPatch {
            state: Some(TaskState::InProgress),
            ..Default::default()
        },
    );
    add(
        &e,
        &mut db,
        TaskDraft {
            planned_at: Some(at(NOW + DAY_MS)),
            ..titled("planned")
        },
    );
    add(
        &e,
        &mut db,
        TaskDraft {
            target_at: Some(at(NOW + 40 * DAY_MS)),
            ..titled("targeted")
        },
    );
    add(
        &e,
        &mut db,
        TaskDraft {
            hard_due_at: Some(at(NOW + 40 * DAY_MS)),
            ..titled("due")
        },
    );
    let done = add(&e, &mut db, titled("done"));
    e.apply(&mut db, Command::CompleteTask(done)).unwrap();
    let cancelled = add(&e, &mut db, titled("cancelled"));
    patch(
        &e,
        &mut db,
        cancelled,
        TaskPatch {
            state: Some(TaskState::Cancelled),
            ..Default::default()
        },
    );
    let archived = add(&e, &mut db, titled("archived"));
    patch(
        &e,
        &mut db,
        archived,
        TaskPatch {
            archived: Some(true),
            ..Default::default()
        },
    );
    let deleted = add(&e, &mut db, titled("deleted"));
    e.apply(&mut db, Command::DeleteTask(deleted)).unwrap();

    let lane = unplanned(&e, &db, None, vec![]);
    let mut got = titles(&lane);
    got.sort();
    assert_eq!(got, vec!["in a stream", "loose", "started"]);
    assert_eq!(lane.total, 3);
}

/// Newest first by creation, then id descending; a limit trims the page and
/// never the total; a limit of zero is the count alone.
#[test]
fn the_lane_is_newest_first_and_counts_past_its_limit() {
    let mut db = db();
    let (e, clock) = clocked();
    for (i, title) in ["oldest", "middle", "newest"].iter().enumerate() {
        set_clock(&clock, NOW as u64 + (i as u64) * 60_000);
        add(&e, &mut db, titled(title));
    }

    let all = unplanned(&e, &db, None, vec![]);
    assert_eq!(titles(&all), vec!["newest", "middle", "oldest"]);
    assert_eq!(all.total, 3);

    let page = unplanned(&e, &db, Some(2), vec![]);
    assert_eq!(titles(&page), vec!["newest", "middle"]);
    assert_eq!(page.total, 3);

    let count = unplanned(&e, &db, Some(0), vec![]);
    assert!(count.tasks.is_empty());
    assert_eq!(count.total, 3);
}

/// Tasks created in the same millisecond still come back in one order: by
/// id, descending.
#[test]
fn ties_on_creation_fall_back_to_the_id() {
    let mut db = db();
    let (e, _) = clocked();
    let a = add(&e, &mut db, titled("a"));
    let b = add(&e, &mut db, titled("b"));
    let lane = unplanned(&e, &db, None, vec![]);
    let mut want = vec![a, b];
    want.sort();
    want.reverse();
    assert_eq!(lane.tasks.iter().map(|t| t.id).collect::<Vec<_>>(), want);
}

/// Dating a task takes it out of the lane with no other command, and
/// clearing the date puts it back.
#[test]
fn dating_a_task_moves_it_out_and_undating_moves_it_back() {
    let mut db = db();
    let (e, _) = clocked();
    let t = add(&e, &mut db, titled("drift"));
    assert_eq!(unplanned(&e, &db, None, vec![]).total, 1);

    patch(
        &e,
        &mut db,
        t,
        TaskPatch {
            planned_at: Some(Some(at(NOW + DAY_MS))),
            ..Default::default()
        },
    );
    assert_eq!(unplanned(&e, &db, None, vec![]).total, 0);

    patch(
        &e,
        &mut db,
        t,
        TaskPatch {
            planned_at: Some(None),
            ..Default::default()
        },
    );
    assert_eq!(unplanned(&e, &db, None, vec![]).total, 1);
}

/// A context filter keeps the tasks carrying at least one of the contexts,
/// and the total counts only those.
#[test]
fn a_context_filter_narrows_the_lane_and_its_total() {
    let mut db = db();
    let (e, _) = clocked();
    let errands = new_context(&e, &mut db, "errands");
    let home = new_context(&e, &mut db, "home");
    add(
        &e,
        &mut db,
        TaskDraft {
            contexts: vec![errands],
            ..titled("post parcel")
        },
    );
    add(
        &e,
        &mut db,
        TaskDraft {
            contexts: vec![home],
            ..titled("water plants")
        },
    );
    add(&e, &mut db, titled("think"));

    let lane = unplanned(&e, &db, None, vec![errands]);
    assert_eq!(titles(&lane), vec!["post parcel"]);
    assert_eq!(lane.total, 1);
    assert_eq!(unplanned(&e, &db, None, vec![errands, home]).total, 2);
    assert_eq!(unplanned(&e, &db, None, vec![]).total, 3);
}
