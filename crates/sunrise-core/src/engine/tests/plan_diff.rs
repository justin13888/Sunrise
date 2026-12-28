//! The planner's seam: a preview is solved from the vault, and a commit
//! writes exactly the previewed diff or refuses (`docs/08-features/planner.md`,
//! #343).

use super::*;
use crate::engine::PlanError;
use crate::inner_op::InnerOp;
use sunrise_domain::planner::{PlanIntent, PlanPosition, PlanRule, PlanSeverity, SlotTarget};
use sunrise_domain::{BlockKind, BlockSource};

mod clock_properties;
mod crowded;

const NOW_MS: u64 = 1_700_000_000_000;

fn at(h: i8, m: i8) -> SunriseTime {
    SunriseTime::floating(jiff::civil::date(2026, 3, 4).at(h, m, 0, 0))
}

fn planned_task(e: &Engine, db: &mut Db, title: &str, start: SunriseTime, min: u64) -> EntityRef {
    task_with(
        e,
        db,
        title,
        TaskDraft {
            planned_at: Some(start),
            estimated_duration_s: Some(min * 60),
            ..Default::default()
        },
    )
}

fn block(e: &Engine, db: &mut Db, hour: i8) -> EntityRef {
    e.apply(
        db,
        Command::CreateBlock(block_draft(hour, 1, Some("standup"))),
    )
    .unwrap()
    .entity
}

fn read_block_row(db: &Db, id: EntityRef) -> sunrise_domain::Block {
    super::super::block::read_block(db.conn(), id.bytes())
        .unwrap()
        .unwrap()
}

/// A block from `start` to `end` on the test date, rewritten to carry `kind`
/// and `source` as a newer writer or an importer would.
fn block_of_kind(
    e: &Engine,
    db: &mut Db,
    start: SunriseTime,
    end: SunriseTime,
    kind: Option<BlockKind>,
    source: Option<BlockSource>,
) -> EntityRef {
    let mut draft = block_draft(9, 1, Some("held"));
    draft.starts_at = start;
    draft.ends_at = end;
    let id = e.apply(db, Command::CreateBlock(draft)).unwrap().entity;
    let block = sunrise_domain::Block {
        kind,
        source,
        ..read_block_row(db, id)
    };
    let stream = crate::engine::ids::domain_bytes(block.stream_id);
    let now_ms = e.clock.now_ms();
    let op = InnerOp::BlockUpdate(Box::new(block));
    db.with_tx(|tx| e.append_and_fold(tx, &op, &stream, now_ms).map(|_| ()))
        .unwrap();
    id
}

/// Moves the block at 09:00 onto 11:00, where `other` sits, and returns
/// whether the diff moves `other`.
fn moving_onto_moves(kind: Option<BlockKind>, source: Option<BlockSource>) -> bool {
    let e = engine();
    let mut db = db();
    let b = block(&e, &mut db, 9);
    let other = block_of_kind(&e, &mut db, at(11, 0), at(12, 0), kind, source);
    let diff = e.plan_preview(&db, &move_to_eleven(b), NOW_MS).unwrap();
    assert!(diff.moves.iter().any(|m| m.item == b), "{diff:#?}");
    diff.moves.iter().any(|m| m.item == other)
}

fn move_to_eleven(b: EntityRef) -> PlanIntent {
    PlanIntent::MoveBlock {
        occurrence: None,
        block: b,
        to_start: at(11, 0),
    }
}

#[test]
fn a_committed_preview_writes_exactly_its_moves_and_previews_again_as_empty() {
    let e = engine();
    let mut db = db();
    let b = block(&e, &mut db, 9);
    let t = planned_task(&e, &mut db, "write", at(11, 0), 30);

    let diff = e.plan_preview(&db, &move_to_eleven(b), NOW_MS).unwrap();
    assert_eq!(diff.moves.len(), 2, "{diff:#?}");
    assert!(diff.committable);
    let moved = e.plan_apply(&mut db, &diff, NOW_MS).unwrap().0;
    assert_eq!(moved, 2);

    let written = read_block_row(&db, b);
    assert_eq!(written.starts_at, at(11, 0));
    assert_eq!(written.ends_at, at(12, 0));
    // The task kept its floating kind and took the nearest free slot.
    assert_eq!(task_of(&e, &db, t).planned_at, Some(at(10, 30)));

    let again = e.plan_preview(&db, &move_to_eleven(b), NOW_MS).unwrap();
    assert!(again.is_empty(), "{again:#?}");
}

#[test]
fn a_changed_input_refuses_the_commit_as_stale_and_writes_nothing() {
    let e = engine();
    let mut db = db();
    let b = block(&e, &mut db, 9);
    let t = planned_task(&e, &mut db, "write", at(11, 0), 30);
    let diff = e.plan_preview(&db, &move_to_eleven(b), NOW_MS).unwrap();

    e.apply(
        &mut db,
        Command::UpdateTask {
            id: t,
            patch: TaskPatch {
                estimated_duration_s: Some(Some(45 * 60)),
                ..Default::default()
            },
        },
    )
    .unwrap();
    let ops = op_count(&db);
    assert!(matches!(
        e.plan_apply(&mut db, &diff, NOW_MS),
        Err(PlanError::Stale)
    ));
    assert_eq!(op_count(&db), ops, "a stale commit wrote nothing");
    assert_eq!(read_block_row(&db, b).starts_at, at(9, 0));
}

#[test]
fn a_bulk_defer_counts_a_deferral_on_each_task_and_moves_nothing_else() {
    let e = engine();
    let mut db = db();
    let a = planned_task(&e, &mut db, "a", at(9, 0), 30);
    let c = planned_task(&e, &mut db, "c", at(10, 0), 30);
    let to = jiff::civil::date(2026, 3, 5);
    let intent = PlanIntent::BulkDefer {
        tasks: vec![a, c],
        to,
        place: false,
    };
    let diff = e.plan_preview(&db, &intent, NOW_MS).unwrap();
    assert_eq!(e.plan_apply(&mut db, &diff, NOW_MS).unwrap().0, 2);
    for id in [a, c] {
        let task = task_of(&e, &db, id);
        assert_eq!(task.planned_at, Some(SunriseTime::all_day(to)));
        assert_eq!(task.deferred_count, 1);
        assert_eq!(task.hard_due_at, None);
    }
}

#[test]
fn a_task_moved_to_a_day_is_committed_date_only_and_not_deferred() {
    let e = engine();
    let mut db = db();
    let t = planned_task(&e, &mut db, "write", at(9, 0), 30);
    let to = jiff::civil::date(2026, 3, 6);
    let intent = PlanIntent::MoveTask {
        task: t,
        to: SlotTarget::Day(to),
    };
    let diff = e.plan_preview(&db, &intent, NOW_MS).unwrap();
    assert_eq!(diff.moves.len(), 1, "{diff:#?}");
    assert_eq!(diff.moves[0].after, PlanPosition::Day(to));
    assert!(diff.committable);
    assert_eq!(e.plan_apply(&mut db, &diff, NOW_MS).unwrap().0, 1);
    let task = task_of(&e, &db, t);
    assert_eq!(task.planned_at, Some(SunriseTime::all_day(to)));
    // Only a bulk defer counts a deferral.
    assert_eq!(task.deferred_count, 0);
    assert!(e.plan_preview(&db, &intent, NOW_MS).unwrap().is_empty());
}

#[test]
fn a_placing_bulk_defer_writes_a_slot_on_the_day_and_counts_a_deferral() {
    let e = engine();
    let mut db = db();
    let a = planned_task(&e, &mut db, "a", at(9, 0), 30);
    let c = planned_task(&e, &mut db, "c", at(10, 0), 30);
    let to = jiff::civil::date(2026, 3, 5);
    let intent = PlanIntent::BulkDefer {
        tasks: vec![a, c],
        to,
        place: true,
    };
    let diff = e.plan_preview(&db, &intent, NOW_MS).unwrap();
    assert_eq!(diff.moves.len(), 2, "{diff:#?}");
    assert!(diff.unscheduled.is_empty(), "{diff:#?}");
    assert_eq!(e.plan_apply(&mut db, &diff, NOW_MS).unwrap().0, 2);
    let utc = jiff::tz::TimeZone::UTC;
    let mut starts = Vec::new();
    for id in [a, c] {
        let moved = diff.moves.iter().find(|m| m.item == id).unwrap();
        let PlanPosition::Slot { start, .. } = &moved.after else {
            panic!("{diff:#?}");
        };
        let task = task_of(&e, &db, id);
        // Exactly the previewed slot, written through the deferral.
        assert_eq!(task.planned_at.as_ref(), Some(start));
        assert_eq!(task.deferred_count, 1);
        let instant = start.resolve_in(&utc).unwrap();
        assert_eq!(instant.to_zoned(utc.clone()).date(), to);
        starts.push(instant);
    }
    // In the order named: `c` takes the next free slot after `a`'s.
    assert!(starts[0] + jiff::SignedDuration::from_mins(30) <= starts[1]);
}

#[test]
fn a_drop_outside_a_hard_window_is_refused_at_commit() {
    let e = engine();
    let mut db = db();
    let t = task_with(
        &e,
        &mut db,
        "mornings only",
        TaskDraft {
            planned_at: Some(at(9, 0)),
            scheduling_constraints: vec![ScheduleConstraint {
                time_of_day: Some(sunrise_domain::TimeOfDayRange::new(
                    jiff::civil::time(8, 0, 0, 0),
                    jiff::civil::time(12, 0, 0, 0),
                )),
                days_of_week: sunrise_domain::WeekdaySet::default(),
                date_range: None,
                at_place: Vec::new(),
                severity: sunrise_domain::ConstraintSeverity::Hard,
                unknown: Unknowns::default(),
            }],
            ..Default::default()
        },
    );
    let intent = PlanIntent::MoveTask {
        task: t,
        to: SlotTarget::At(at(15, 0)),
    };
    let diff = e.plan_preview(&db, &intent, NOW_MS).unwrap();
    assert!(!diff.committable);
    assert!(matches!(
        e.plan_apply(&mut db, &diff, NOW_MS),
        Err(PlanError::NotCommittable)
    ));
    assert_eq!(task_of(&e, &db, t).planned_at, Some(at(9, 0)));
}

#[test]
fn an_auto_place_slots_unplanned_tasks_into_the_first_free_time() {
    let e = engine();
    let mut db = db();
    block(&e, &mut db, 0);
    let t = task_with(&e, &mut db, "loose", TaskDraft::default());
    let intent = PlanIntent::AutoPlace {
        tasks: vec![t],
        day: jiff::civil::date(2026, 3, 4),
        not_before: None,
        pinned: Vec::new(),
    };
    let diff = e.plan_preview(&db, &intent, NOW_MS).unwrap();
    let PlanPosition::Slot { start, .. } = &diff.moves[0].after else {
        panic!("{diff:#?}");
    };
    // The reader's zone is UTC; the block holds midnight to 01:00.
    assert_eq!(
        start.resolve_in(&jiff::tz::TimeZone::UTC),
        at(1, 0).resolve_in(&jiff::tz::TimeZone::UTC)
    );
    e.plan_apply(&mut db, &diff, NOW_MS).unwrap();
    assert!(task_of(&e, &db, t).planned_at.is_some());
}

/// An edit since the commit to a field the commit did not write leaves the
/// commit's fields restorable: the undo is per field, not per item.
#[test]
fn an_edit_to_another_field_since_does_not_skip_the_undo() {
    let e = engine();
    let mut db = db();
    let t = planned_task(&e, &mut db, "write", at(9, 0), 30);
    let intent = PlanIntent::MoveTask {
        task: t,
        to: SlotTarget::At(at(13, 0)),
    };
    let diff = e.plan_preview(&db, &intent, NOW_MS).unwrap();
    let (_, commit) = e.plan_apply(&mut db, &diff, NOW_MS).unwrap();
    e.apply(
        &mut db,
        Command::UpdateTask {
            id: t,
            patch: TaskPatch {
                title: Some("rewrite".into()),
                ..TaskPatch::default()
            },
        },
    )
    .unwrap();

    let undone = e.plan_undo(&mut db, commit).unwrap();
    assert_eq!((undone.restored, undone.skipped.len()), (1, 0));
    let task = task_of(&e, &db, t);
    assert_eq!(task.planned_at, Some(at(9, 0)));
    assert_eq!(task.title, "rewrite");
}

/// A task deleted since the commit is left deleted, its field reported.
#[test]
fn an_item_deleted_since_is_skipped() {
    let e = engine();
    let mut db = db();
    let t = planned_task(&e, &mut db, "write", at(9, 0), 30);
    let intent = PlanIntent::MoveTask {
        task: t,
        to: SlotTarget::At(at(13, 0)),
    };
    let diff = e.plan_preview(&db, &intent, NOW_MS).unwrap();
    let (_, commit) = e.plan_apply(&mut db, &diff, NOW_MS).unwrap();
    e.apply(&mut db, Command::DeleteTask(t)).unwrap();

    let undone = e.plan_undo(&mut db, commit).unwrap();
    assert_eq!(undone.restored, 0);
    assert_eq!(
        undone.skipped,
        vec![crate::engine::PlanUndoSkip {
            item: t,
            field: crate::engine::PlanField::PlannedAt,
        }]
    );
    assert!(undone.items.is_empty());
}

/// The planner reads each block's effective kind (#1184): a flexible block
/// ripples out of the way, a fixed one never moves.
#[test]
fn a_flexible_block_in_the_way_is_moved() {
    assert!(moving_onto_moves(Some(BlockKind::Flexible), None));
    // A Sunrise-created block with no kind reads as flexible.
    assert!(moving_onto_moves(None, None));
}

#[test]
fn a_fixed_block_in_the_way_is_not_moved() {
    assert!(!moving_onto_moves(Some(BlockKind::Fixed), None));
}

#[test]
fn an_imported_block_with_no_kind_is_not_moved() {
    assert!(!moving_onto_moves(None, Some(BlockSource::ImportIcs)));
}

/// The import path itself marks what it writes, so a block an `.ics` import
/// wrote, which states no kind, is held fixed.
#[test]
fn a_block_written_by_an_ics_import_is_not_moved() {
    let e = engine();
    let mut db = db();
    let b = block(&e, &mut db, 9);
    let other = e
        .apply(
            &mut db,
            import(
                "ics",
                "meeting@example.com",
                block_draft(11, 1, Some("meeting")),
            ),
        )
        .unwrap()
        .entity;
    let written = read_block_row(&db, other);
    assert_eq!(written.source, Some(BlockSource::ImportIcs));
    assert_eq!(written.kind, None);
    let diff = e.plan_preview(&db, &move_to_eleven(b), NOW_MS).unwrap();
    assert!(diff.moves.iter().any(|m| m.item == b), "{diff:#?}");
    assert!(!diff.moves.iter().any(|m| m.item == other), "{diff:#?}");
}

/// A block already under way is fixed whatever its kind.
#[test]
fn an_in_progress_flexible_block_is_not_moved() {
    let e = engine();
    let mut db = db();
    let b = block(&e, &mut db, 12);
    let other = block_of_kind(
        &e,
        &mut db,
        at(9, 30),
        at(10, 30),
        Some(BlockKind::Flexible),
        None,
    );
    let now_ms = at(10, 0)
        .resolve_in(&jiff::tz::TimeZone::UTC)
        .unwrap()
        .as_millisecond()
        .cast_unsigned();
    let intent = PlanIntent::MoveBlock {
        occurrence: None,
        block: b,
        to_start: at(10, 0),
    };
    let diff = e.plan_preview(&db, &intent, now_ms).unwrap();
    assert!(diff.moves.iter().any(|m| m.item == b), "{diff:#?}");
    assert!(!diff.moves.iter().any(|m| m.item == other), "{diff:#?}");
}

#[test]
fn an_intent_naming_nothing_is_invalid() {
    let e = engine();
    let db = db();
    let ghost = EntityRef::new(EntityKind::Task, [7; 16]);
    let intent = PlanIntent::MoveTask {
        task: ghost,
        to: SlotTarget::At(at(9, 0)),
    };
    assert!(matches!(
        e.plan_preview(&db, &intent, NOW_MS),
        Err(PlanError::Invalid(_))
    ));
}

// ---- a recurring block (#1213, #1276) ----

mod recurring {
    use super::super::block_recurrence::{at as on, key, march, recur, scoped_update, weekly};
    use super::*;
    use crate::feature::BLOCK_OCCURRENCE_TASKS_FEATURE;
    use sunrise_domain::planner::{OccurrenceScope, PlanOccurrence};
    use sunrise_domain::{EditScope, OccurrenceBinding};

    type Row = (Option<String>, Option<String>, Vec<String>);

    /// The weekly standup with week 11 cancelled, week 18 retitled "Retro",
    /// and a task bound to week 25, in a vault that requires
    /// `block.occurrence_tasks`.
    fn standup(e: &Engine, db: &mut Db) -> (EntityRef, EntityRef) {
        let id = weekly(e, db);
        e.require_features(db, &[BLOCK_OCCURRENCE_TASKS_FEATURE], true)
            .unwrap();
        e.apply(
            db,
            Command::DeleteBlock {
                id,
                scope: EditScope::This { key: key(11) },
            },
        )
        .unwrap();
        let retitle = BlockPatch {
            title: Some(Some("Retro".into())),
            ..BlockPatch::default()
        };
        e.apply(
            db,
            scoped_update(id, EditScope::This { key: key(18) }, retitle),
        )
        .unwrap();
        let task = new_task(e, db, "Demo");
        e.apply(
            db,
            Command::BindTask {
                block: id,
                task,
                occurrence: Some(key(25)),
            },
        )
        .unwrap();
        (id, task)
    }

    /// A drag of the series' first event, 2026-03-04, reaching `scope`.
    fn first_event(scope: OccurrenceScope) -> PlanOccurrence {
        PlanOccurrence { key: key(4), scope }
    }

    /// Commit the planner's move of every event of block `id`, dragged by
    /// its first, to `to_start`.
    fn commit_move(
        e: &Engine,
        db: &mut Db,
        id: EntityRef,
        to_start: SunriseTime,
    ) -> Result<crate::engine::PlanCommitId, PlanError> {
        let intent = PlanIntent::MoveBlock {
            occurrence: Some(first_event(OccurrenceScope::All)),
            block: id,
            to_start,
        };
        let diff = e.plan_preview(db, &intent, NOW_MS).unwrap();
        assert!(diff.moves.iter().any(|m| m.item == id), "{diff:#?}");
        e.plan_apply(db, &diff, NOW_MS).map(|(_, commit)| commit)
    }

    /// What the day grid of 2026-03-`day` shows: each row's title, key, and
    /// the titles of the tasks listed on it.
    fn grid(e: &Engine, db: &Db, day: i8) -> Vec<Row> {
        day_rows(e, db, march(day))
            .into_iter()
            .map(|r| (r.title, r.occurrence_key, r.task_titles))
            .collect()
    }

    fn row(title: &str, key: &str, tasks: &[&str]) -> Row {
        (
            Some(title.into()),
            Some(key.into()),
            tasks.iter().map(|t| (*t).to_owned()).collect(),
        )
    }

    /// The block's exception keys and occurrence binding keys.
    fn keys(block: &sunrise_domain::Block) -> (Vec<String>, Vec<String>) {
        (
            block.exceptions.keys().cloned().collect(),
            block
                .occurrence_tasks
                .iter()
                .map(|b| b.key().to_owned())
                .collect(),
        )
    }

    /// A planner move of the series an hour later moves its exceptions and
    /// its occurrence binding with their weeks, as an edit of the whole
    /// block does; its undo moves them back to the keys they had.
    #[test]
    fn a_planner_move_carries_exceptions_and_bindings_and_its_undo_restores_them() {
        let e = engine();
        let mut db = db();
        let (id, task) = standup(&e, &mut db);
        let before = read_block_row(&db, id);

        let commit = commit_move(&e, &mut db, id, at(10, 0)).unwrap();
        assert!(grid(&e, &db, 11).is_empty(), "the cancelled week stays so");
        assert_eq!(grid(&e, &db, 18), [row("Retro", "2026-03-18T10:00", &[])]);
        assert_eq!(
            grid(&e, &db, 25),
            [row("Standup", "2026-03-25T10:00", &["Demo"])]
        );
        let moved = read_block_row(&db, id);
        assert_eq!(
            keys(&moved),
            (
                vec!["2026-03-11T10:00".into(), "2026-03-18T10:00".into()],
                vec!["2026-03-25T10:00".into()],
            )
        );
        assert_eq!(
            moved.occurrence_tasks,
            BTreeSet::from([OccurrenceBinding::new("2026-03-25T10:00", task)])
        );

        let undone = e.plan_undo(&mut db, commit).unwrap();
        assert_eq!((undone.restored, undone.skipped.len()), (2, 0));
        let after = read_block_row(&db, id);
        assert_eq!(keys(&after), keys(&before));
        assert_eq!(after.occurrence_tasks, before.occurrence_tasks);
        assert!(grid(&e, &db, 11).is_empty());
        assert_eq!(grid(&e, &db, 18), [row("Retro", &key(18), &[])]);
        assert_eq!(grid(&e, &db, 25), [row("Standup", &key(25), &["Demo"])]);
        e.assert_rebuild_identity(&db);
    }

    fn thursday() -> SunriseTime {
        SunriseTime::floating(jiff::civil::date(2026, 3, 5).at(9, 0, 0, 0))
    }

    fn move_to_thursday(id: EntityRef) -> PlanIntent {
        PlanIntent::MoveBlock {
            occurrence: Some(first_event(OccurrenceScope::All)),
            block: id,
            to_start: thursday(),
        }
    }

    /// A rule that holds the weekday (`BYDAY=WE`) does not follow an anchor
    /// the planner moves to Thursday, so neither could its cancelled week:
    /// the preview flags the move as a Blocking `Invalid` violation the diff
    /// introduces, so the diff is not committable, and its commit writes
    /// nothing.
    #[test]
    fn a_planner_move_that_would_strand_an_exception_is_not_committable() {
        let e = engine();
        let mut db = db();
        let (id, _) = standup(&e, &mut db);
        recur(&e, &mut db, id, "FREQ=WEEKLY;BYDAY=WE");
        let before = read_block_row(&db, id);
        let ops = op_count(&db);

        let diff = e.plan_preview(&db, &move_to_thursday(id), NOW_MS).unwrap();
        assert!(diff.moves.iter().any(|m| m.item == id), "{diff:#?}");
        assert!(!diff.committable, "{diff:#?}");
        assert!(
            diff.violations.iter().any(|v| v.item == id
                && v.rule == PlanRule::Invalid
                && v.severity == PlanSeverity::Blocking
                && v.introduced),
            "{diff:#?}"
        );
        assert_eq!(
            e.plan_preview(&db, &move_to_thursday(id), NOW_MS)
                .unwrap()
                .id,
            diff.id,
            "the flagged diff's id is deterministic"
        );
        assert!(matches!(
            e.plan_apply(&mut db, &diff, NOW_MS),
            Err(PlanError::NotCommittable)
        ));
        assert_eq!(read_block_row(&db, id), before);
        assert_eq!(op_count(&db), ops, "a refused commit writes nothing");
        assert!(grid(&e, &db, 11).is_empty());
    }

    /// The same drag of a series with only a bound week (no exception): the
    /// `BYDAY=WE` rule would not produce the binding's week once moved to
    /// Thursday, so the preview flags a Blocking `Invalid` violation, the
    /// commit is refused and the block is unchanged (#1275).
    #[test]
    fn a_planner_move_that_would_strand_a_binding_is_not_committable() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        e.require_features(&mut db, &[BLOCK_OCCURRENCE_TASKS_FEATURE], true)
            .unwrap();
        recur(&e, &mut db, id, "FREQ=WEEKLY;BYDAY=WE");
        let task = new_task(&e, &mut db, "Demo");
        e.apply(
            &mut db,
            Command::BindTask {
                block: id,
                task,
                occurrence: Some(key(25)),
            },
        )
        .unwrap();
        let before = read_block_row(&db, id);
        let ops = op_count(&db);

        let diff = e.plan_preview(&db, &move_to_thursday(id), NOW_MS).unwrap();
        assert!(!diff.committable, "{diff:#?}");
        assert!(
            diff.violations.iter().any(|v| v.item == id
                && v.rule == PlanRule::Invalid
                && v.severity == PlanSeverity::Blocking
                && v.introduced),
            "{diff:#?}"
        );
        assert!(matches!(
            e.plan_apply(&mut db, &diff, NOW_MS),
            Err(PlanError::NotCommittable)
        ));
        assert_eq!(read_block_row(&db, id), before);
        assert_eq!(op_count(&db), ops, "a refused commit writes nothing");
        assert_eq!(grid(&e, &db, 25), [row("Standup", &key(25), &["Demo"])]);
    }

    /// A rule changed after the preview, in a way the diff's base does not
    /// digest, is still caught at commit: the move that now strands the
    /// cancelled week is refused as invalid and writes nothing.
    #[test]
    fn a_strand_the_preview_could_not_see_is_refused_at_commit() {
        let e = engine();
        let mut db = db();
        let (id, _) = standup(&e, &mut db);
        let diff = e.plan_preview(&db, &move_to_thursday(id), NOW_MS).unwrap();
        assert!(diff.committable, "{diff:#?}");
        recur(&e, &mut db, id, "FREQ=WEEKLY;BYDAY=WE");
        let before = read_block_row(&db, id);
        let ops = op_count(&db);

        assert!(matches!(
            e.plan_apply(&mut db, &diff, NOW_MS),
            Err(PlanError::Invalid(_))
        ));
        assert_eq!(read_block_row(&db, id), before);
        assert_eq!(op_count(&db), ops, "a refused commit writes nothing");
    }

    // ---- a drag of one event (#1224) ----

    /// A drag of the standup on 2026-03-`day` to `hour`:00, reaching `scope`.
    fn drag(id: EntityRef, day: i8, scope: OccurrenceScope, hour: i8) -> PlanIntent {
        PlanIntent::MoveBlock {
            block: id,
            occurrence: Some(PlanOccurrence {
                key: key(day),
                scope,
            }),
            to_start: on(day, hour),
        }
    }

    /// A flexible block on 2026-03-`day` from 10:00 to 11:00.
    fn flexible(e: &Engine, db: &mut Db, day: i8) -> EntityRef {
        block_of_kind(e, db, on(day, 10), on(day, 11), None, None)
    }

    fn slot(db: &Db, id: EntityRef) -> (SunriseTime, SunriseTime) {
        let b = read_block_row(db, id);
        (b.starts_at, b.ends_at)
    }

    /// The weekly standup's event on the 11th dragged an hour later, this
    /// event alone: the flexible block it lands on that day moves out of its
    /// way, the one at the same time a week later does not, and the commit
    /// writes the event's exception and leaves the series alone. One undo
    /// restores both.
    #[test]
    fn a_dragged_event_ripples_its_day_alone_and_one_undo_restores_both() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        let (here, next_week) = (flexible(&e, &mut db, 11), flexible(&e, &mut db, 18));
        let series = read_block_row(&db, id);
        let (here_was, next_was) = (slot(&db, here), slot(&db, next_week));

        let intent = drag(id, 11, OccurrenceScope::This, 10);
        let diff = e.plan_preview(&db, &intent, NOW_MS).unwrap();
        assert!(diff.committable, "{diff:#?}");
        let subject = &diff.moves[0];
        assert_eq!(
            (subject.item, subject.occurrence.as_deref()),
            (id, Some(key(11).as_str()))
        );
        assert_eq!(
            subject.after,
            PlanPosition::Slot {
                start: on(11, 10),
                end: on(11, 11)
            }
        );
        assert!(diff.moves.iter().any(|m| m.item == here), "{diff:#?}");
        assert!(!diff.moves.iter().any(|m| m.item == next_week), "{diff:#?}");
        assert_eq!(diff.moves.len(), 2, "{diff:#?}");

        let (moved, commit) = e.plan_apply(&mut db, &diff, NOW_MS).unwrap();
        assert_eq!(moved, 2);
        let written = read_block_row(&db, id);
        assert_eq!(
            (&written.starts_at, &written.ends_at, &written.rrule),
            (&series.starts_at, &series.ends_at, &series.rrule),
            "the series is not moved"
        );
        let x = &written.exceptions[&key(11)];
        assert_eq!(
            (x.starts_at.clone(), x.ends_at.clone()),
            (Some(on(11, 10)), Some(on(11, 11)))
        );
        assert_eq!(grid(&e, &db, 11)[0].1.as_deref(), Some(key(11).as_str()));
        assert_ne!(slot(&db, here), here_was);
        assert_eq!(slot(&db, next_week), next_was);
        assert_eq!(grid(&e, &db, 18).len(), 2, "next week's event stays");
        assert!(e.plan_preview(&db, &intent, NOW_MS).unwrap().is_empty());

        let undone = e.plan_undo(&mut db, commit).unwrap();
        assert_eq!(
            (undone.restored, undone.skipped.len()),
            (4, 0),
            "{undone:?}"
        );
        assert_eq!(
            read_block_row(&db, id).exceptions,
            series.exceptions,
            "the undo leaves no exception under the event's key"
        );
        assert_eq!(slot(&db, here), here_was);
        let rows = day_rows(&e, &db, march(11));
        let standup = rows.iter().find(|r| r.block.id == id).unwrap();
        assert_eq!(standup.block.starts_at, on(11, 9));
        e.assert_rebuild_identity(&db);
    }

    /// Two events of one series dragged one after the other each keep their
    /// own undo: the second drag's write leaves the first one's exception as
    /// it was, so undoing the first restores it.
    #[test]
    fn dragging_a_second_event_keeps_the_first_drags_undo() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        let first = e
            .plan_preview(&db, &drag(id, 11, OccurrenceScope::This, 10), NOW_MS)
            .unwrap();
        let first = e.plan_apply(&mut db, &first, NOW_MS).unwrap().1;
        let second = e
            .plan_preview(&db, &drag(id, 18, OccurrenceScope::This, 12), NOW_MS)
            .unwrap();
        let second = e.plan_apply(&mut db, &second, NOW_MS).unwrap().1;

        let undone = e.plan_undo(&mut db, first).unwrap();
        assert_eq!(
            (undone.restored, undone.skipped.len()),
            (2, 0),
            "{undone:?}"
        );
        let block = read_block_row(&db, id);
        assert!(!block.exceptions.contains_key(&key(11)));
        assert_eq!(block.exceptions[&key(18)].starts_at, Some(on(18, 12)));
        let undone = e.plan_undo(&mut db, second).unwrap();
        assert_eq!(
            (undone.restored, undone.skipped.len()),
            (2, 0),
            "{undone:?}"
        );
        assert!(read_block_row(&db, id).exceptions.is_empty());
    }

    /// An undone drag of an event leaves no exception under its key, so a
    /// later anchor move a `BYDAY` rule cannot follow, which a moved event
    /// would refuse as stranded, succeeds as it would have before the drag.
    #[test]
    fn an_undone_drag_leaves_the_event_the_rules_again() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        recur(&e, &mut db, id, "FREQ=WEEKLY;BYDAY=WE");
        let diff = e
            .plan_preview(&db, &drag(id, 11, OccurrenceScope::This, 10), NOW_MS)
            .unwrap();
        let commit = e.plan_apply(&mut db, &diff, NOW_MS).unwrap().1;
        assert!(
            !e.plan_preview(&db, &move_to_thursday(id), NOW_MS)
                .unwrap()
                .committable
        );

        e.plan_undo(&mut db, commit).unwrap();
        assert!(read_block_row(&db, id).exceptions.is_empty());
        let diff = e.plan_preview(&db, &move_to_thursday(id), NOW_MS).unwrap();
        assert!(diff.committable, "{diff:#?}");
        e.plan_apply(&mut db, &diff, NOW_MS).unwrap();
        e.assert_rebuild_identity(&db);
    }

    /// The same event dragged twice keeps both drags' undos: undone
    /// newest-first, the second's undo restores the override the first drag
    /// wrote, and the first's then leaves the event the rule's again.
    #[test]
    fn a_twice_dragged_event_undoes_newest_first_to_its_earlier_override() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        let mut commit_drag = |hour| {
            let diff = e
                .plan_preview(&db, &drag(id, 11, OccurrenceScope::This, hour), NOW_MS)
                .unwrap();
            assert!(diff.committable, "{diff:#?}");
            e.plan_apply(&mut db, &diff, NOW_MS).unwrap().1
        };
        let first = commit_drag(10);
        let second = commit_drag(12);
        let x = &read_block_row(&db, id).exceptions[&key(11)];
        assert_eq!(
            (x.starts_at.clone(), x.ends_at.clone()),
            (Some(on(11, 12)), Some(on(11, 13)))
        );

        let undone = e.plan_undo(&mut db, second).unwrap();
        assert_eq!(
            (undone.restored, undone.skipped.len()),
            (2, 0),
            "{undone:?}"
        );
        let x = &read_block_row(&db, id).exceptions[&key(11)];
        assert_eq!(
            (x.starts_at.clone(), x.ends_at.clone()),
            (Some(on(11, 10)), Some(on(11, 11))),
            "the first drag's override is back"
        );
        assert_eq!(grid(&e, &db, 11)[0].1.as_deref(), Some(key(11).as_str()));

        let undone = e.plan_undo(&mut db, first).unwrap();
        assert_eq!(
            (undone.restored, undone.skipped.len()),
            (2, 0),
            "{undone:?}"
        );
        assert!(read_block_row(&db, id).exceptions.is_empty());
        e.assert_rebuild_identity(&db);
    }

    /// A resize of one event's bottom edge writes that event's end into its
    /// exception; a resize of every event's moves the anchor's end alone.
    #[test]
    fn a_resized_event_writes_its_exception_or_the_anchors_end() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        let resize = |scope| PlanIntent::ResizeBlock {
            block: id,
            occurrence: Some(PlanOccurrence {
                key: key(11),
                scope,
            }),
            edge: sunrise_domain::planner::Edge::End,
            to: on(11, 11),
        };
        let diff = e
            .plan_preview(&db, &resize(OccurrenceScope::This), NOW_MS)
            .unwrap();
        assert!(diff.committable, "{diff:#?}");
        let commit = e.plan_apply(&mut db, &diff, NOW_MS).unwrap().1;
        let x = &read_block_row(&db, id).exceptions[&key(11)];
        assert_eq!(
            (x.starts_at.clone(), x.ends_at.clone()),
            (Some(on(11, 9)), Some(on(11, 11)))
        );
        assert_eq!(slot(&db, id), (on(4, 9), on(4, 10)));
        assert_eq!(e.plan_undo(&mut db, commit).unwrap().restored, 2);

        let diff = e
            .plan_preview(&db, &resize(OccurrenceScope::All), NOW_MS)
            .unwrap();
        assert!(diff.committable, "{diff:#?}");
        e.plan_apply(&mut db, &diff, NOW_MS).unwrap();
        assert_eq!(slot(&db, id), (on(4, 9), on(4, 11)));
    }

    /// A drag of every event from a later one moves the series' anchor by
    /// as much as that event moved.
    #[test]
    fn a_drag_of_every_event_moves_the_anchor_by_as_much() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        let diff = e
            .plan_preview(&db, &drag(id, 18, OccurrenceScope::All, 11), NOW_MS)
            .unwrap();
        assert!(diff.committable, "{diff:#?}");
        let commit = e.plan_apply(&mut db, &diff, NOW_MS).unwrap().1;
        assert_eq!(slot(&db, id), (on(4, 11), on(4, 12)));
        assert!(read_block_row(&db, id).exceptions.is_empty());
        assert_eq!(grid(&e, &db, 25)[0].1.as_deref(), Some("2026-03-25T11:00"));
        let undone = e.plan_undo(&mut db, commit).unwrap();
        assert_eq!(undone.restored, 2);
        assert_eq!(slot(&db, id), (on(4, 9), on(4, 10)));
    }

    /// A recurring block is dragged by one of its events, which must be
    /// there; a block with no rule has none to name.
    #[test]
    fn a_drag_names_an_event_the_series_has() {
        let e = engine();
        let mut db = db();
        let (id, _) = standup(&e, &mut db);
        let whole = PlanIntent::MoveBlock {
            block: id,
            occurrence: None,
            to_start: on(4, 10),
        };
        let cancelled = drag(id, 11, OccurrenceScope::This, 10);
        let missing = PlanIntent::MoveBlock {
            block: id,
            occurrence: Some(PlanOccurrence {
                key: "2026-03-12T09:00".into(),
                scope: OccurrenceScope::This,
            }),
            to_start: on(12, 10),
        };
        let plain = block(&e, &mut db, 9);
        let keyed = PlanIntent::MoveBlock {
            block: plain,
            occurrence: Some(first_event(OccurrenceScope::This)),
            to_start: at(10, 0),
        };
        for intent in [whole, cancelled, missing, keyed] {
            assert!(
                matches!(
                    e.plan_preview(&db, &intent, NOW_MS),
                    Err(PlanError::Invalid(_))
                ),
                "{intent:?}"
            );
        }
    }

    /// An event an exception already moved on its own cannot carry a drag
    /// of every event: the anchor would move and the event would not. The
    /// preview refuses the drop.
    #[test]
    fn a_drag_of_every_event_from_one_moved_alone_is_refused() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        let alone = e
            .plan_preview(&db, &drag(id, 11, OccurrenceScope::This, 10), NOW_MS)
            .unwrap();
        e.plan_apply(&mut db, &alone, NOW_MS).unwrap();
        let mut every = drag(id, 11, OccurrenceScope::All, 12);
        if let PlanIntent::MoveBlock { to_start, .. } = &mut every {
            *to_start = on(11, 12);
        }
        let diff = e.plan_preview(&db, &every, NOW_MS).unwrap();
        assert!(!diff.committable, "{diff:#?}");
        assert!(diff
            .violations
            .iter()
            .any(|v| v.item == id && v.rule == PlanRule::Invalid && v.introduced));
    }

    // ---- a drag of this and the following events (#1324) ----

    /// What a split leaves and its undo restores: the series' anchor, rule,
    /// exceptions and occurrence bindings.
    type Series = (
        SunriseTime,
        SunriseTime,
        Option<sunrise_domain::rrule::RRule>,
        Vec<String>,
        BTreeSet<OccurrenceBinding>,
    );

    fn series_of(block: &sunrise_domain::Block) -> Series {
        (
            block.starts_at.clone(),
            block.ends_at.clone(),
            block.rrule.clone(),
            block.exceptions.keys().cloned().collect(),
            block.occurrence_tasks.clone(),
        )
    }

    /// Commit a drag of the standup's event on 2026-03-`day` and the ones
    /// after it to `hour`:00.
    fn commit_following(
        e: &Engine,
        db: &mut Db,
        id: EntityRef,
        day: i8,
        hour: i8,
    ) -> crate::engine::PlanCommitId {
        let diff = e
            .plan_preview(
                db,
                &drag(id, day, OccurrenceScope::ThisAndFollowing, hour),
                NOW_MS,
            )
            .unwrap();
        assert!(diff.committable, "{diff:#?}");
        e.plan_apply(db, &diff, NOW_MS).unwrap().1
    }

    /// The standup's week 18, retitled, dragged an hour later with the weeks
    /// after it: the series ends before it, and the block that continues it
    /// from there runs an hour later and carries the retitled week and the
    /// bound week 25 with it. The weeks before stay. One undo joins the
    /// series back as it was and tombstones the continuation.
    #[test]
    fn a_drag_of_this_and_following_events_splits_the_series_and_its_undo_joins_it() {
        let e = engine();
        let mut db = db();
        let (id, task) = standup(&e, &mut db);
        let before = series_of(&read_block_row(&db, id));
        let ops = op_count(&db);

        let commit = commit_following(&e, &mut db, id, 18, 10);
        assert_eq!(
            op_count(&db),
            ops + 2,
            "the ended series and its continuation"
        );
        let ended = read_block_row(&db, id);
        assert!(ended.rrule.as_ref().unwrap().until.is_some());
        assert_eq!(keys(&ended), (vec![key(11)], Vec::new()));
        let next = sunrise_domain::split_block_id(&id, &key(18));
        let continuation = read_block_row(&db, next);
        assert_eq!(slot(&db, next), (on(18, 10), on(18, 11)));
        assert_eq!(continuation.split_from, Some(id));
        assert_eq!(
            continuation.occurrence_tasks,
            BTreeSet::from([OccurrenceBinding::new("2026-03-25T10:00", task)])
        );
        assert_eq!(grid(&e, &db, 4), [row("Standup", &key(4), &[])]);
        assert!(grid(&e, &db, 11).is_empty(), "the cancelled week stays so");
        assert_eq!(grid(&e, &db, 18), [row("Retro", "2026-03-18T10:00", &[])]);
        assert_eq!(
            grid(&e, &db, 25),
            [row("Standup", "2026-03-25T10:00", &["Demo"])]
        );

        let undone = e.plan_undo(&mut db, commit).unwrap();
        assert_eq!(
            (undone.restored, undone.skipped.len()),
            (3, 0),
            "{undone:?}"
        );
        assert_eq!(series_of(&read_block_row(&db, id)), before);
        assert!(
            read_block_row(&db, next).deleted,
            "the continuation is gone"
        );
        assert_eq!(grid(&e, &db, 4), [row("Standup", &key(4), &[])]);
        assert!(grid(&e, &db, 11).is_empty());
        assert_eq!(grid(&e, &db, 18), [row("Retro", &key(18), &[])]);
        assert_eq!(grid(&e, &db, 25), [row("Standup", &key(25), &["Demo"])]);
        assert!(matches!(
            e.plan_undo(&mut db, commit),
            Err(PlanError::Unknown)
        ));
        e.assert_rebuild_identity(&db);
    }

    /// The preview of a drag of this and the following events moves the
    /// event alone and sees the later ones moving with it: the event a week
    /// later is not in its way.
    #[test]
    fn the_later_events_are_not_in_the_way_of_this_and_following() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        let mut onto_next_week = drag(id, 11, OccurrenceScope::ThisAndFollowing, 9);
        if let PlanIntent::MoveBlock { to_start, .. } = &mut onto_next_week {
            *to_start = on(18, 9);
        }
        let diff = e.plan_preview(&db, &onto_next_week, NOW_MS).unwrap();
        assert!(diff.committable, "{diff:#?}");
        assert_eq!(diff.moves.len(), 1, "{diff:#?}");
        let mut onto_last_week = drag(id, 11, OccurrenceScope::ThisAndFollowing, 9);
        if let PlanIntent::MoveBlock { to_start, .. } = &mut onto_last_week {
            *to_start = on(4, 9);
        }
        let diff = e.plan_preview(&db, &onto_last_week, NOW_MS).unwrap();
        assert!(
            diff.violations
                .iter()
                .any(|v| v.item == id && v.with == Some(id) && v.rule == PlanRule::OverlapsFixed),
            "{diff:#?}"
        );
    }

    /// A drag of the earlier events' block after the split writes its rule
    /// again and leaves it as it was, so the split's undo still joins the
    /// series; the later drag's own undo then restores its event.
    #[test]
    fn a_later_drag_of_an_earlier_event_keeps_the_splits_undo() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        let before = series_of(&read_block_row(&db, id));
        let split = commit_following(&e, &mut db, id, 18, 10);
        let diff = e
            .plan_preview(&db, &drag(id, 4, OccurrenceScope::This, 11), NOW_MS)
            .unwrap();
        let alone = e.plan_apply(&mut db, &diff, NOW_MS).unwrap().1;

        let undone = e.plan_undo(&mut db, split).unwrap();
        assert_eq!(
            (undone.restored, undone.skipped.len()),
            (3, 0),
            "{undone:?}"
        );
        assert_eq!(grid(&e, &db, 18)[0].1.as_deref(), Some(key(18).as_str()));
        let undone = e.plan_undo(&mut db, alone).unwrap();
        assert_eq!(
            (undone.restored, undone.skipped.len()),
            (2, 0),
            "{undone:?}"
        );
        assert_eq!(series_of(&read_block_row(&db, id)), before);
        e.assert_rebuild_identity(&db);
    }

    /// A continuation edited since the split is left as it is, and so is the
    /// ended series: the undo joins both or neither, and reports every field
    /// it left.
    #[test]
    fn a_split_whose_continuation_was_edited_since_is_left_split() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        let split = commit_following(&e, &mut db, id, 18, 10);
        let next = sunrise_domain::split_block_id(&id, &key(18));
        let retitle = BlockPatch {
            title: Some(Some("Retro".into())),
            ..BlockPatch::default()
        };
        e.apply(&mut db, scoped_update(next, EditScope::All, retitle))
            .unwrap();
        let ended = read_block_row(&db, id);

        let undone = e.plan_undo(&mut db, split).unwrap();
        assert_eq!(
            (undone.restored, undone.skipped.len()),
            (0, 3),
            "{undone:?}"
        );
        assert_eq!(read_block_row(&db, id), ended);
        assert!(!read_block_row(&db, next).deleted);
        assert_eq!(grid(&e, &db, 18), [row("Retro", "2026-03-18T10:00", &[])]);
    }

    /// The standup split at week 18 and moved to 10:00, then its
    /// continuation's week 25 dragged to 11:00 with the weeks after it: the
    /// two commits, and the second continuation, the one from week 25.
    fn split_twice(
        e: &Engine,
        db: &mut Db,
        id: EntityRef,
    ) -> (
        crate::engine::PlanCommitId,
        crate::engine::PlanCommitId,
        EntityRef,
    ) {
        let first = commit_following(e, db, id, 18, 10);
        let next = sunrise_domain::split_block_id(&id, &key(18));
        let again = PlanIntent::MoveBlock {
            block: next,
            occurrence: Some(PlanOccurrence {
                key: "2026-03-25T10:00".into(),
                scope: OccurrenceScope::ThisAndFollowing,
            }),
            to_start: on(25, 11),
        };
        let diff = e.plan_preview(db, &again, NOW_MS).unwrap();
        assert!(diff.committable, "{diff:#?}");
        let second = e.plan_apply(db, &diff, NOW_MS).unwrap().1;
        let last = sunrise_domain::split_block_id(&id, "2026-03-25T10:00");
        assert_eq!(slot(db, last), (on(25, 11), on(25, 12)));
        (first, second, last)
    }

    /// A continuation split again since, by a drag of its own later events,
    /// still holds the anchor the first split's undo would restore, but its
    /// rule is no longer the one the split gave it: joining the first split
    /// would restore the whole series beside the second continuation, every
    /// event from week 25 shown twice. The undo leaves all three blocks as
    /// they are and reports every row skipped; the second split's own undo
    /// still joins its series.
    #[test]
    fn a_split_whose_continuation_was_split_again_is_left_split() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        let (first, second, last) = split_twice(&e, &mut db, id);
        let next = sunrise_domain::split_block_id(&id, &key(18));
        let (ended, continuation) = (read_block_row(&db, id), read_block_row(&db, next));

        let undone = e.plan_undo(&mut db, first).unwrap();
        assert_eq!(
            (undone.restored, undone.skipped.len()),
            (0, 3),
            "{undone:?}"
        );
        assert_eq!(read_block_row(&db, id), ended);
        assert_eq!(read_block_row(&db, next), continuation);
        assert!(!read_block_row(&db, last).deleted);
        assert_eq!(grid(&e, &db, 18), [row("Standup", "2026-03-18T10:00", &[])]);
        assert_eq!(grid(&e, &db, 25), [row("Standup", "2026-03-25T11:00", &[])]);
        assert_eq!(grid(&e, &db, 4), [row("Standup", &key(4), &[])]);

        let undone = e.plan_undo(&mut db, second).unwrap();
        assert_eq!(
            (undone.restored, undone.skipped.len()),
            (3, 0),
            "{undone:?}"
        );
        assert!(read_block_row(&db, last).deleted);
        assert_eq!(grid(&e, &db, 25), [row("Standup", "2026-03-25T10:00", &[])]);
        e.assert_rebuild_identity(&db);
    }

    /// Undone newest first, the second split joins the continuation back as
    /// the first split gave it, so the first split's undo then joins the
    /// whole series.
    #[test]
    fn two_splits_undone_newest_first_join_the_whole_series() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        let before = series_of(&read_block_row(&db, id));
        let (first, second, last) = split_twice(&e, &mut db, id);

        for commit in [second, first] {
            let undone = e.plan_undo(&mut db, commit).unwrap();
            assert_eq!(
                (undone.restored, undone.skipped.len()),
                (3, 0),
                "{undone:?}"
            );
        }
        assert_eq!(series_of(&read_block_row(&db, id)), before);
        assert!(read_block_row(&db, last).deleted);
        let next = sunrise_domain::split_block_id(&id, &key(18));
        assert!(read_block_row(&db, next).deleted);
        assert_eq!(grid(&e, &db, 25), [row("Standup", &key(25), &[])]);
        e.assert_rebuild_identity(&db);
    }

    /// A continuation bound to a task as a whole since the split is left as
    /// it is, and so is the ended series: joining would tombstone the block
    /// the task is bound to and drop the binding with it. No command binds a
    /// task to a recurring block as a whole, so another build writes it, in
    /// a vault of field ops: the `Patch` adds to `tasks` alone, and the
    /// continuation's anchor rows are still held.
    #[test]
    fn a_split_whose_continuation_was_bound_to_a_task_is_left_split() {
        let e = engine();
        let mut db = db();
        let id = e
            .apply(
                &mut db,
                Command::CreateBlock(block_draft(9, 1, Some("Standup"))),
            )
            .unwrap()
            .entity;
        e.require_features(&mut db, &[crate::feature::BLOCK_RECURRENCE_FEATURE], true)
            .unwrap();
        recur(&e, &mut db, id, "FREQ=WEEKLY");
        let split = commit_following(&e, &mut db, id, 18, 10);
        let next = sunrise_domain::split_block_id(&id, &key(18));
        let task = new_task(&e, &mut db, "Demo");
        let mut bound = read_block_row(&db, next);
        bound.tasks.insert(task);
        let stream = crate::engine::ids::domain_bytes(bound.stream_id);
        let op = InnerOp::BlockUpdate(Box::new(bound));
        db.with_tx(|tx| e.append_and_fold(tx, &op, &stream, NOW_MS).map(|_| ()))
            .unwrap();
        let (ended, continuation) = (read_block_row(&db, id), read_block_row(&db, next));
        assert!(continuation.tasks.contains(&task));

        let undone = e.plan_undo(&mut db, split).unwrap();
        assert_eq!(
            (undone.restored, undone.skipped.len()),
            (0, 3),
            "{undone:?}"
        );
        assert_eq!(read_block_row(&db, id), ended);
        assert_eq!(read_block_row(&db, next), continuation);
    }

    /// A drag of this and the following events at a key the series was
    /// split at already, whose continuation is live, is refused: here
    /// another build wrote the ended block's rule back without its `UNTIL`,
    /// so the series produces the key again.
    #[test]
    fn this_and_following_where_the_series_was_split_already_is_refused() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        commit_following(&e, &mut db, id, 18, 10);
        recur(&e, &mut db, id, "FREQ=WEEKLY");

        let diff = e
            .plan_preview(
                &db,
                &drag(id, 18, OccurrenceScope::ThisAndFollowing, 11),
                NOW_MS,
            )
            .unwrap();
        assert!(!diff.committable, "{diff:#?}");
        assert!(diff
            .violations
            .iter()
            .any(|v| v.item == id && v.rule == PlanRule::Invalid && v.introduced));
    }

    /// From the series' first event nothing is left before it: the drag
    /// moves every event, as a drag of all of them does, and splits nothing.
    #[test]
    fn this_and_following_from_the_first_event_moves_the_whole_series() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        let commit = commit_following(&e, &mut db, id, 4, 11);
        assert_eq!(slot(&db, id), (on(4, 11), on(4, 12)));
        assert!(read_block_row(&db, id).rrule.unwrap().until.is_none());
        let undone = e.plan_undo(&mut db, commit).unwrap();
        assert_eq!(undone.restored, 2);
        assert_eq!(slot(&db, id), (on(4, 9), on(4, 10)));
    }

    /// An event an exception already moved on its own cannot carry the
    /// following ones, as it cannot carry every event.
    #[test]
    fn this_and_following_from_an_event_moved_alone_is_refused() {
        let e = engine();
        let mut db = db();
        let id = weekly(&e, &mut db);
        let alone = e
            .plan_preview(&db, &drag(id, 11, OccurrenceScope::This, 10), NOW_MS)
            .unwrap();
        e.plan_apply(&mut db, &alone, NOW_MS).unwrap();
        let mut following = drag(id, 11, OccurrenceScope::ThisAndFollowing, 12);
        if let PlanIntent::MoveBlock { to_start, .. } = &mut following {
            *to_start = on(11, 12);
        }
        let diff = e.plan_preview(&db, &following, NOW_MS).unwrap();
        assert!(!diff.committable, "{diff:#?}");
        assert!(diff
            .violations
            .iter()
            .any(|v| v.item == id && v.rule == PlanRule::Invalid && v.introduced));
    }
}

/// Drags on the nights a clock changes, committed (#1541): what is stored is
/// what was previewed, and a series moves by the wall clock.
mod clock_changes {
    use super::super::block_recurrence::{recur, weekly};
    use super::*;
    use crate::engine::rebuild::check;
    use jiff::civil::{date, Date};
    use sunrise_domain::planner::{Edge, OccurrenceScope, PlanOccurrence};
    use sunrise_domain::{ConstraintSeverity, TimeOfDayRange, WeekdaySet};

    const NY: &str = "America/New_York";
    const LORD_HOWE: &str = "Australia/Lord_Howe";
    const NY_SPRING: Date = date(2026, 3, 8);
    const NY_FALL: Date = date(2026, 11, 1);
    const LH_FALL: Date = date(2026, 4, 5);

    fn engine_in(zone: &'static str) -> Engine {
        check::enable();
        let keychain = Arc::new(Keychain::for_test(VaultRootKey::from_bytes([0xab; 32])));
        Engine::from_clock(Arc::new(ZonedClock(NOW_MS, zone)), seeded_rng(), keychain)
    }

    fn on(d: Date, (h, m): (i8, i8)) -> SunriseTime {
        SunriseTime::floating(d.at(h, m, 0, 0))
    }

    /// Rewrites block `id` through its full-state op, as a peer's write
    /// arrives: nothing validates it.
    fn rewrite(e: &Engine, db: &mut Db, id: EntityRef, f: impl FnOnce(&mut sunrise_domain::Block)) {
        let mut block = read_block_row(db, id);
        f(&mut block);
        let stream = crate::engine::ids::domain_bytes(block.stream_id);
        let op = InnerOp::BlockUpdate(Box::new(block));
        db.with_tx(|tx| e.append_and_fold(tx, &op, &stream, NOW_MS).map(|_| ()))
            .unwrap();
    }

    /// A block from `start` to `end` every day from the third day before `d`.
    fn daily(
        e: &Engine,
        db: &mut Db,
        d: Date,
        (start, end): ((i8, i8), (i8, i8)),
    ) -> (EntityRef, Date) {
        let first = d.checked_sub(jiff::Span::new().days(3)).unwrap();
        let id = weekly(e, db);
        rewrite(e, db, id, |b| {
            b.starts_at = on(first, start);
            b.ends_at = on(first, end);
        });
        recur(e, db, id, "FREQ=DAILY");
        (id, first)
    }

    fn occurrence(d: Date, (h, m): (i8, i8), scope: OccurrenceScope) -> PlanOccurrence {
        PlanOccurrence {
            key: format!("{d}T{h:02}:{m:02}"),
            scope,
        }
    }

    fn slot(db: &Db, id: EntityRef) -> (SunriseTime, SunriseTime) {
        let b = read_block_row(db, id);
        (b.starts_at, b.ends_at)
    }

    /// Previews `intent`, which must be committable, and commits it.
    fn commit(e: &Engine, db: &mut Db, intent: &PlanIntent) -> sunrise_domain::planner::PlanDiff {
        let diff = e.plan_preview(db, intent, NOW_MS).unwrap();
        assert!(diff.committable, "{diff:#?}");
        e.plan_apply(db, &diff, NOW_MS).unwrap();
        diff
    }

    /// An hour moved to 01:00 is stored to 02:00, past the repeated hour, and
    /// 75 minutes moved to 00:45 are too, not cut to 01:00. Dropping either
    /// where it now is changes nothing.
    #[test]
    fn a_block_moved_across_the_repeated_hour_is_never_cut_short() {
        for (zone, d, until, to) in [
            (NY, NY_FALL, (10, 0), (1, 0)),
            (NY, NY_FALL, (10, 15), (0, 45)),
            (LORD_HOWE, LH_FALL, (10, 0), (1, 0)),
            (LORD_HOWE, LH_FALL, (9, 30), (1, 30)),
        ] {
            let e = engine_in(zone);
            let mut db = db();
            let id = block_of_kind(&e, &mut db, on(d, (9, 0)), on(d, until), None, None);
            let intent = PlanIntent::MoveBlock {
                block: id,
                occurrence: None,
                to_start: on(d, to),
            };
            commit(&e, &mut db, &intent);
            assert_eq!(slot(&db, id), (on(d, to), on(d, (2, 0))), "{zone} {to:?}");
            assert!(e.plan_preview(&db, &intent, NOW_MS).unwrap().is_empty());
        }
    }

    /// Every event of a daily series, dragged by the one on the night the
    /// clock goes back, moves by what the wall clock shows, and keeps its
    /// length: that night's extra hour, and the room its own end was given
    /// past it, reach no other day.
    #[test]
    fn a_series_dragged_on_a_fall_back_night_moves_by_the_wall_clock() {
        for (zone, d, to, ends) in [
            (NY, NY_FALL, (0, 30), (1, 30)),
            (NY, NY_FALL, (1, 30), (2, 30)),
            (LORD_HOWE, LH_FALL, (1, 0), (2, 0)),
            (LORD_HOWE, LH_FALL, (1, 45), (2, 45)),
        ] {
            for scope in [OccurrenceScope::All, OccurrenceScope::ThisAndFollowing] {
                let case = format!("{zone} {to:?} {scope:?}");
                let e = engine_in(zone);
                let mut db = db();
                let (id, first) = daily(&e, &mut db, d, ((9, 0), (10, 0)));
                let intent = PlanIntent::MoveBlock {
                    block: id,
                    occurrence: Some(occurrence(d, (9, 0), scope)),
                    to_start: on(d, to),
                };
                let diff = commit(&e, &mut db, &intent);
                // That night's event is where the preview put it.
                assert_eq!(
                    diff.moves[0].after,
                    PlanPosition::Slot {
                        start: on(d, to),
                        end: on(d, ends)
                    },
                    "{case}"
                );
                if scope == OccurrenceScope::All {
                    assert_eq!(slot(&db, id), (on(first, to), on(first, ends)), "{case}");
                } else {
                    let next = sunrise_domain::split_block_id(&id, &format!("{d}T09:00"));
                    assert_eq!(slot(&db, next), (on(d, to), on(d, ends)), "{case}");
                    assert_eq!(slot(&db, id), (on(first, (9, 0)), on(first, (10, 0))));
                }
            }
        }
    }

    /// Dragging one edge of every event moves that edge alone, by what the
    /// wall clock shows.
    #[test]
    fn a_resize_of_a_series_on_a_fall_back_night_moves_one_edge() {
        for (edge, to, want) in [
            (Edge::End, (2, 30), ((0, 30), (2, 30))),
            (Edge::Start, (0, 0), ((0, 0), (1, 0))),
        ] {
            let e = engine_in(NY);
            let mut db = db();
            let (id, first) = daily(&e, &mut db, NY_FALL, ((0, 30), (1, 0)));
            let intent = PlanIntent::ResizeBlock {
                block: id,
                occurrence: Some(occurrence(NY_FALL, (0, 30), OccurrenceScope::All)),
                edge,
                to: on(NY_FALL, to),
            };
            commit(&e, &mut db, &intent);
            assert_eq!(slot(&db, id), (on(first, want.0), on(first, want.1)));
        }
    }

    /// The hour skipped on a spring night is shown an hour on, and an edge
    /// dragged from there gives every event the time it was dropped at: from
    /// 02:00, shown as 03:00, to 03:15 is 03:15 (#1576).
    #[test]
    fn a_resize_of_a_series_on_a_spring_night_stores_the_time_dropped_at() {
        for scope in [OccurrenceScope::All, OccurrenceScope::ThisAndFollowing] {
            let e = engine_in(NY);
            let mut db = db();
            let (id, first) = daily(&e, &mut db, NY_SPRING, ((1, 0), (2, 0)));
            let intent = PlanIntent::ResizeBlock {
                block: id,
                occurrence: Some(occurrence(NY_SPRING, (1, 0), scope)),
                edge: Edge::End,
                to: SunriseTime::instant("2026-03-08T07:15:00Z".parse().unwrap()),
            };
            commit(&e, &mut db, &intent);
            if scope == OccurrenceScope::All {
                assert_eq!(slot(&db, id), (on(first, (1, 0)), on(first, (3, 15))));
            } else {
                let next = sunrise_domain::split_block_id(&id, &format!("{NY_SPRING}T01:00"));
                let want = (on(NY_SPRING, (1, 0)), on(NY_SPRING, (3, 15)));
                assert_eq!(slot(&db, next), want);
            }
        }
    }

    /// A 02:15 series is shown at 03:15 on a spring night. Dragged to 10:00
    /// from there, every event is at 10:00, not at 09:00 (#1576).
    #[test]
    fn a_series_dragged_from_the_skipped_hour_is_at_the_time_dropped_at() {
        for scope in [OccurrenceScope::All, OccurrenceScope::ThisAndFollowing] {
            let e = engine_in(NY);
            let mut db = db();
            let (id, first) = daily(&e, &mut db, NY_SPRING, ((2, 15), (2, 45)));
            let intent = PlanIntent::MoveBlock {
                block: id,
                occurrence: Some(occurrence(NY_SPRING, (2, 15), scope)),
                to_start: on(NY_SPRING, (10, 0)),
            };
            commit(&e, &mut db, &intent);
            let (moved, day) = if scope == OccurrenceScope::All {
                (id, first)
            } else {
                let next = sunrise_domain::split_block_id(&id, &format!("{NY_SPRING}T02:15"));
                (next, NY_SPRING)
            };
            assert_eq!(slot(&db, moved), (on(day, (10, 0)), on(day, (10, 30))));
        }
    }

    /// Midnight in Mexico City on 2026-11-01 is the instant New York's clock
    /// goes back. A New York block rippled in the last hour of that reader's
    /// day keeps its length once committed: it is not put to end at midnight,
    /// where it would be stored to 01:00 EDT, an hour before.
    #[test]
    fn a_ripple_at_the_end_of_another_zones_day_keeps_its_length() {
        let e = engine_in("America/Mexico_City");
        let day = date(2026, 10, 31);
        let ny = |d: Date, h, m| SunriseTime::zoned(d.at(h, m, 0, 0), NY);
        for (end, long, to, want) in [
            // 90 minutes: a drop on 21:30-22:30 leaves 22:30-24:00 free.
            ((1, 30), (10, 0), (21, 30), ((22, 0), (23, 30))),
            // 60 minutes: a drop on 21:45-23:00 leaves 23:00-24:00 free.
            ((1, 0), (10, 15), (21, 45), ((22, 45), (23, 45))),
        ] {
            let mut db = db();
            let dragged = block_of_kind(&e, &mut db, on(day, (9, 0)), on(day, long), None, None);
            let (from, until) = (ny(NY_FALL, 0, 0), ny(NY_FALL, end.0, end.1));
            let rippled = block_of_kind(&e, &mut db, from, until, Some(BlockKind::Flexible), None);
            let intent = PlanIntent::MoveBlock {
                block: dragged,
                occurrence: None,
                to_start: on(day, to),
            };
            commit(&e, &mut db, &intent);
            let (from, until) = want;
            assert_eq!(
                slot(&db, rippled),
                (ny(day, from.0, from.1), ny(day, until.0, until.1))
            );
        }
    }

    /// A block's end dragged to an instant in the second pass is stored to
    /// where the repeated hour finishes, for a block with no rule and for one
    /// event of a series. Every other night has that hour once, so a drag of
    /// every event makes them longer by as much as this one became (#1544).
    #[test]
    fn an_end_dragged_into_the_second_pass_is_never_stored_short() {
        // From 01:45 in the first pass: 15 minutes on, an hour, and half an
        // hour.
        for (zone, d, to, every) in [
            (NY, NY_FALL, "2026-11-01T06:00:00Z", (2, 0)),
            (NY, NY_FALL, "2026-11-01T06:45:00Z", (2, 45)),
            (LORD_HOWE, LH_FALL, "2026-04-04T15:15:00Z", (2, 15)),
        ] {
            let e = engine_in(zone);
            let to = SunriseTime::instant(to.parse().unwrap());
            let resize = |block, occurrence| PlanIntent::ResizeBlock {
                block,
                occurrence,
                edge: Edge::End,
                to: to.clone(),
            };
            let bounds = ((0, 30), (1, 45));
            let mut plain = db();
            let id = block_of_kind(&e, &mut plain, on(d, bounds.0), on(d, bounds.1), None, None);
            commit(&e, &mut plain, &resize(id, None));
            assert_eq!(slot(&plain, id), (on(d, (0, 30)), on(d, (2, 0))));
            for scope in [OccurrenceScope::This, OccurrenceScope::All] {
                let mut db = db();
                let (id, first) = daily(&e, &mut db, d, bounds);
                let key = occurrence(d, (0, 30), scope);
                let diff = commit(&e, &mut db, &resize(id, Some(key.clone())));
                let all = scope == OccurrenceScope::All;
                let after = PlanPosition::Slot {
                    start: on(d, (0, 30)),
                    end: on(d, if all { every } else { (2, 0) }),
                };
                assert_eq!(diff.moves[0].after, after, "{zone} {scope:?}");
                if all {
                    assert_eq!(slot(&db, id), (on(first, (0, 30)), on(first, every)));
                } else {
                    let x = &read_block_row(&db, id).exceptions[&key.key];
                    assert_eq!(x.ends_at, Some(on(d, (2, 0))));
                }
            }
        }
    }

    /// The preview flags `item` as a write the commit would refuse, and the
    /// commit writes nothing.
    #[track_caller]
    fn assert_refused(e: &Engine, db: &mut Db, intent: &PlanIntent, item: EntityRef) {
        let diff = e.plan_preview(db, intent, NOW_MS).unwrap();
        assert!(diff.moves.iter().any(|m| m.item == item), "{diff:#?}");
        assert!(!diff.committable, "{diff:#?}");
        assert!(
            diff.violations
                .iter()
                .any(|v| v.item == item && v.rule == PlanRule::Invalid && v.introduced),
            "{diff:#?}"
        );
        let ops = op_count(db);
        assert!(matches!(
            e.plan_apply(db, &diff, NOW_MS),
            Err(PlanError::NotCommittable)
        ));
        assert_eq!(op_count(db), ops);
    }

    /// A block a peer wrote with a title this build refuses, or with an end
    /// before its start, cannot be written again as it is: a drag of it says
    /// so before the drop.
    #[test]
    fn a_block_the_domain_refuses_is_flagged_in_the_preview() {
        let e = engine_in(NY);
        for break_it in [
            (|b| b.title = Some("x".repeat(sunrise_domain::MAX_BLOCK_TITLE_LEN + 1)))
                as fn(&mut sunrise_domain::Block),
            |b| b.ends_at = b.starts_at.clone(),
        ] {
            let mut db = db();
            let id = block(&e, &mut db, 9);
            rewrite(&e, &mut db, id, break_it);
            assert_refused(&e, &mut db, &move_to_eleven(id), id);
        }
    }

    /// A routine's zoned occurrence is held to its `hard` window in its own
    /// zone, which the solve reads in the reader's: a drop only the write
    /// refuses is flagged too.
    #[test]
    fn a_task_the_write_refuses_is_flagged_in_the_preview() {
        let e = engine_in(NY);
        let mut db = db();
        let tokyo = |h| SunriseTime::zoned(date(2026, 3, 4).at(h, 0, 0, 0), "Asia/Tokyo");
        let id = planned_task(&e, &mut db, "stretch", tokyo(9), 30);
        let mut task = task_of(&e, &db, id);
        task.routine_id = Some(EntityRef::new(EntityKind::Routine, [7; 16]));
        // 23:00 in Tokyo is 09:00 in New York.
        task.scheduling_constraints = vec![ScheduleConstraint {
            time_of_day: Some(TimeOfDayRange::new(
                jiff::civil::time(8, 0, 0, 0),
                jiff::civil::time(12, 0, 0, 0),
            )),
            days_of_week: WeekdaySet::default(),
            date_range: None,
            at_place: Vec::new(),
            severity: ConstraintSeverity::Hard,
            unknown: Unknowns::default(),
        }];
        let stream = crate::engine::ids::domain_bytes(task.stream_id);
        let op = InnerOp::TaskUpdate(task);
        db.with_tx(|tx| e.append_and_fold(tx, &op, &stream, NOW_MS).map(|_| ()))
            .unwrap();
        let intent = PlanIntent::MoveTask {
            task: id,
            to: SlotTarget::At(tokyo(23)),
        };
        assert_refused(&e, &mut db, &intent, id);
    }
}
