//! Time blocks and the blocks an import writes.

use super::*;

// ---- time blocks (docs/02-domain/time-blocks.md) ----

#[test]
fn create_block_round_trips_and_lands_on_the_day_grid() {
    let mut db = db();
    write_full_state(&db);
    let e = engine();
    let res = e
        .apply(
            &mut db,
            Command::CreateBlock(block_draft(9, 1, Some("Gym"))),
        )
        .unwrap();
    assert_eq!(res.entity.kind(), EntityKind::Block);

    let rows = day_rows(&e, &db, day_ms());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].block.id, res.entity);
    assert_eq!(rows[0].title.as_deref(), Some("Gym"));
    assert!(rows[0].block.tasks.is_empty());

    // The op is a real sealed `BlockCreate`.
    assert_eq!(inner_op_variant(&e, &db, &res.op_id), "BlockCreate");
}

#[test]
fn an_inverted_block_is_rejected() {
    let mut db = db();
    let e = engine();
    let (starts_at, ends_at) = block_at(10, 1);
    let bad = BlockDraft {
        starts_at: ends_at,
        ends_at: starts_at,
        ..block_draft(9, 1, Some("backwards"))
    };
    assert!(matches!(
        e.apply(&mut db, Command::CreateBlock(bad)),
        Err(EngineError::Validation(ValidationError::Field {
            field: "block.ends_at",
            ..
        }))
    ));
}

/// The grid asks "what overlaps this day", so a block that started
/// yesterday and runs into today is on today's grid — and one that ends
/// exactly at midnight is not.
#[test]
fn the_day_grid_returns_overlaps_not_containments() {
    let mut db = db();
    let e = engine();
    let midnight = jiff::civil::date(2026, 3, 4).at(0, 0, 0, 0);
    let spans_into_today = BlockDraft {
        starts_at: SunriseTime::floating(jiff::civil::date(2026, 3, 3).at(23, 0, 0, 0)),
        ends_at: SunriseTime::floating(jiff::civil::date(2026, 3, 4).at(1, 0, 0, 0)),
        ..block_draft(9, 1, Some("overnight"))
    };
    let ends_at_midnight = BlockDraft {
        starts_at: SunriseTime::floating(jiff::civil::date(2026, 3, 3).at(22, 0, 0, 0)),
        ends_at: SunriseTime::floating(midnight),
        ..block_draft(9, 1, Some("yesterday only"))
    };
    e.apply(&mut db, Command::CreateBlock(spans_into_today))
        .unwrap();
    e.apply(&mut db, Command::CreateBlock(ends_at_midnight))
        .unwrap();

    let titles: Vec<_> = day_rows(&e, &db, day_ms())
        .into_iter()
        .filter_map(|r| r.title)
        .collect();
    assert_eq!(titles, vec!["overnight".to_string()]);
}

/// The titles `Query::WeekBlocks` returns for the week of `day_ms()`.
fn week_titles(e: &Engine, db: &Db) -> Vec<String> {
    match e
        .query(
            db,
            Query::WeekBlocks {
                week_ms: day_ms(), // Wednesday 2026-03-04
            },
        )
        .unwrap()
    {
        QueryResult::Blocks(rows) => rows.into_iter().filter_map(|r| r.title).collect(),
        other => panic!("expected blocks, got {other:?}"),
    }
}

/// A week starts on the `week_start` preference, Sunday by default
/// (`docs/10-cross-cutting/time.md` §4), and a device that says Monday gets
/// Monday. Nothing hard-codes a first weekday. 2026-03-04 is a Wednesday.
#[test]
fn the_week_grid_starts_on_the_week_start_preference() {
    let mut db = db();
    let e = engine();
    for (date, title) in [
        ((2026, 3, 1), "sunday"),           // in a Sunday week
        ((2026, 3, 2), "monday"),           // in both
        ((2026, 3, 7), "saturday"),         // in both
        ((2026, 3, 8), "next_sunday"),      // in a Monday week
        ((2026, 3, 9), "next_monday"),      // in neither
        ((2026, 2, 28), "saturday_before"), // in neither
    ] {
        let d = jiff::civil::date(date.0, date.1, date.2);
        e.apply(
            &mut db,
            Command::CreateBlock(BlockDraft {
                starts_at: SunriseTime::floating(d.at(9, 0, 0, 0)),
                ends_at: SunriseTime::floating(d.at(10, 0, 0, 0)),
                ..block_draft(9, 1, Some(title))
            }),
        )
        .unwrap();
    }
    assert_eq!(week_titles(&e, &db), ["sunday", "monday", "saturday"]);
    e.apply(
        &mut db,
        Command::SetPreference {
            key: "week_start".into(),
            value: sunrise_domain::PrefValue::Weekday(sunrise_domain::Weekday::Mo),
            target: sunrise_domain::PrefTarget::Vault,
        },
    )
    .unwrap();
    assert_eq!(week_titles(&e, &db), ["monday", "saturday", "next_sunday"]);
}

/// A week window is built from civil dates, so it is exactly seven days
/// whatever the transitions inside it. 2026-03-04 is a Wednesday.
#[test]
fn the_week_grid_runs_monday_to_sunday() {
    let mut db = db();
    let e = engine();
    e.apply(
        &mut db,
        Command::SetPreference {
            key: "week_start".into(),
            value: sunrise_domain::PrefValue::Weekday(sunrise_domain::Weekday::Mo),
            target: sunrise_domain::PrefTarget::Vault,
        },
    )
    .unwrap();
    for (date, title) in [
        ((2026, 3, 2), "monday"),        // in
        ((2026, 3, 8), "sunday"),        // in
        ((2026, 3, 1), "sunday_before"), // out
        ((2026, 3, 9), "next_monday"),   // out
    ] {
        let d = jiff::civil::date(date.0, date.1, date.2);
        e.apply(
            &mut db,
            Command::CreateBlock(BlockDraft {
                starts_at: SunriseTime::floating(d.at(9, 0, 0, 0)),
                ends_at: SunriseTime::floating(d.at(10, 0, 0, 0)),
                ..block_draft(9, 1, Some(title))
            }),
        )
        .unwrap();
    }
    let rows = match e
        .query(
            &db,
            Query::WeekBlocks {
                week_ms: day_ms(), // Wednesday of that week
            },
        )
        .unwrap()
    {
        QueryResult::Blocks(rows) => rows,
        other => panic!("expected blocks, got {other:?}"),
    };
    let titles: Vec<_> = rows.into_iter().filter_map(|r| r.title).collect();
    assert_eq!(titles, vec!["monday".to_string(), "sunday".to_string()]);
}

#[test]
fn binding_a_task_updates_task_blocks_symmetrically() {
    let mut db = db();
    let e = engine();
    let task = new_task(&e, &mut db, "Write the report");
    let block = e
        .apply(
            &mut db,
            Command::CreateBlock(block_draft(9, 2, Some("Deep work"))),
        )
        .unwrap()
        .entity;

    e.apply(
        &mut db,
        Command::BindTask {
            block,
            task,
            occurrence: None,
        },
    )
    .unwrap();

    // Forward: the block carries the task.
    let rows = day_rows(&e, &db, day_ms());
    assert_eq!(
        rows[0].block.tasks.iter().copied().collect::<Vec<_>>(),
        vec![task]
    );
    assert_eq!(rows[0].task_titles, vec!["Write the report".to_string()]);
    // Reverse: the task carries the block, with no second op.
    let t = read_task(db.conn(), task.bytes()).unwrap().unwrap();
    assert_eq!(t.blocks.iter().copied().collect::<Vec<_>>(), vec![block]);

    // Unbinding takes both halves back down.
    e.apply(
        &mut db,
        Command::UnbindTask {
            block,
            task,
            occurrence: None,
        },
    )
    .unwrap();
    let t = read_task(db.conn(), task.bytes()).unwrap().unwrap();
    assert!(t.blocks.is_empty());
    assert!(day_rows(&e, &db, day_ms())[0].block.tasks.is_empty());
}

/// The spec's shadow copy: the title is taken at bind time and does NOT
/// follow a later rename of the task.
#[test]
fn an_untitled_block_shadow_copies_the_bound_task_title() {
    let mut db = db();
    let e = engine();
    let task = new_task(&e, &mut db, "Original title");
    let block = e
        .apply(&mut db, Command::CreateBlock(block_draft(9, 1, None)))
        .unwrap()
        .entity;
    e.apply(
        &mut db,
        Command::BindTask {
            block,
            task,
            occurrence: None,
        },
    )
    .unwrap();
    assert_eq!(
        day_rows(&e, &db, day_ms())[0].title.as_deref(),
        Some("Original title")
    );

    e.apply(
        &mut db,
        Command::UpdateTask {
            id: task,
            patch: TaskPatch {
                title: Some("Renamed later".into()),
                ..Default::default()
            },
        },
    )
    .unwrap();
    assert_eq!(
        day_rows(&e, &db, day_ms())[0].title.as_deref(),
        Some("Original title"),
        "a shadow copy does not follow the task"
    );
}

#[test]
fn title_track_task_follows_the_rename() {
    let mut db = db();
    let e = engine();
    let task = new_task(&e, &mut db, "Original title");
    let block = e
        .apply(
            &mut db,
            Command::CreateBlock(BlockDraft {
                title_track_task: true,
                tasks: vec![task],
                ..block_draft(9, 1, None)
            }),
        )
        .unwrap()
        .entity;
    assert_eq!(
        day_rows(&e, &db, day_ms())[0].title.as_deref(),
        Some("Original title")
    );

    e.apply(
        &mut db,
        Command::UpdateTask {
            id: task,
            patch: TaskPatch {
                title: Some("Renamed later".into()),
                ..Default::default()
            },
        },
    )
    .unwrap();
    assert_eq!(
        day_rows(&e, &db, day_ms())[0].title.as_deref(),
        Some("Renamed later")
    );

    // A second bound task takes the flag out of play: there is no single
    // task title left to shadow, so the STORED title stands — which is the
    // shadow copy taken when the block was created, not the rename.
    let other = new_task(&e, &mut db, "Something else");
    e.apply(
        &mut db,
        Command::BindTask {
            block,
            task: other,
            occurrence: None,
        },
    )
    .unwrap();
    assert_eq!(
        day_rows(&e, &db, day_ms())[0].title.as_deref(),
        Some("Original title"),
        "the stored title stands once two tasks are bound"
    );
}

#[test]
fn updating_a_block_moves_it_on_the_grid() {
    let mut db = db();
    let e = engine();
    let block = e
        .apply(
            &mut db,
            Command::CreateBlock(block_draft(9, 1, Some("Gym"))),
        )
        .unwrap()
        .entity;
    let (starts_at, ends_at) = block_at(18, 1);
    e.apply(
        &mut db,
        Command::UpdateBlock {
            id: block,
            scope: sunrise_domain::EditScope::All,
            patch: BlockPatch {
                starts_at: Some(starts_at.clone()),
                ends_at: Some(ends_at),
                title: Some(Some("Evening gym".into())),
                ..Default::default()
            },
        },
    )
    .unwrap();
    let rows = day_rows(&e, &db, day_ms());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title.as_deref(), Some("Evening gym"));
    assert_eq!(rows[0].block.starts_at, starts_at);
}

#[test]
fn a_patch_that_inverts_the_range_is_rejected() {
    let mut db = db();
    let e = engine();
    let block = e
        .apply(
            &mut db,
            Command::CreateBlock(block_draft(9, 1, Some("Gym"))),
        )
        .unwrap()
        .entity;
    let (before_start, _) = block_at(8, 1);
    assert!(matches!(
        e.apply(
            &mut db,
            Command::UpdateBlock {
                id: block,
                scope: sunrise_domain::EditScope::All,
                patch: BlockPatch {
                    ends_at: Some(before_start),
                    ..Default::default()
                },
            },
        ),
        Err(EngineError::Validation(ValidationError::Field {
            field: "block.ends_at",
            constraint: "after_starts_at",
        }))
    ));
}

#[test]
fn deleting_a_block_clears_it_from_the_grid_and_from_its_tasks() {
    let mut db = db();
    write_full_state(&db);
    let e = engine();
    let task = new_task(&e, &mut db, "Write the report");
    let block = e
        .apply(
            &mut db,
            Command::CreateBlock(BlockDraft {
                tasks: vec![task],
                ..block_draft(9, 1, Some("Deep work"))
            }),
        )
        .unwrap()
        .entity;
    assert_eq!(day_rows(&e, &db, day_ms()).len(), 1);

    let res = e
        .apply(
            &mut db,
            Command::DeleteBlock {
                id: block,
                scope: sunrise_domain::EditScope::All,
            },
        )
        .unwrap();
    assert_eq!(inner_op_variant(&e, &db, &res.op_id), "BlockDelete");
    assert!(day_rows(&e, &db, day_ms()).is_empty());
    // The Task survives; only the binding stops being visible.
    let t = read_task(db.conn(), task.bytes()).unwrap().unwrap();
    assert!(!t.deleted);
    assert!(t.blocks.is_empty());
}

/// The delete-wins case, forced rather than raced.
///
/// A `BlockDelete` that beats a concurrent `BlockUpdate` has to replace the
/// **whole** row on the receiving replica, not just flip its tombstone. The
/// old id-only shape left B holding its own title under A's winning stamp,
/// and because both sides then carried that same stamp neither would ever
/// accept a correction (ADR-0014).
///
/// The e2e probes reproduce this only when the delete happens to land last.
/// Here the two stamps are chosen so it always does, which is what makes a
/// single run conclusive — and makes reverting the fix fail every time
/// rather than one run in four.
#[test]
fn a_block_delete_that_wins_lww_replaces_the_whole_row() {
    let ca = Arc::new(FakeClock(PLMutex::new(T0)));
    let cb = Arc::new(FakeClock(PLMutex::new(T0)));
    let ea = engine_seeded(ROOT, [1u8; 32], ca.clone());
    let eb = engine_seeded(ROOT, [2u8; 32], cb.clone());
    let mut dba = db_root(ROOT);
    write_full_state(&dba);
    let mut dbb = db_root(ROOT);
    write_full_state(&dbb);
    trust(&eb, &mut dbb, &ea);
    trust(&ea, &mut dba, &eb);

    let block = ea
        .apply(
            &mut dba,
            Command::CreateBlock(block_draft(9, 1, Some("contested"))),
        )
        .unwrap()
        .entity;
    eb.apply_remote(&mut dbb, &env_for_kind(&dba, block.bytes(), "block.create"))
        .unwrap();

    // B renames it...
    set_clock(&cb, T0 + 1_000);
    eb.apply(
        &mut dbb,
        Command::UpdateBlock {
            id: block,
            scope: sunrise_domain::EditScope::All,
            patch: BlockPatch {
                title: Some(Some("renamed".into())),
                ..Default::default()
            },
        },
    )
    .unwrap();

    // ...and A deletes it strictly later, so the delete wins on both sides.
    set_clock(&ca, T0 + 2_000);
    ea.apply(
        &mut dba,
        Command::DeleteBlock {
            id: block,
            scope: sunrise_domain::EditScope::All,
        },
    )
    .unwrap();

    eb.apply_remote(&mut dbb, &env_for_kind(&dba, block.bytes(), "block.delete"))
        .unwrap();
    ea.apply_remote(&mut dba, &env_for_kind(&dbb, block.bytes(), "block.update"))
        .unwrap();

    let ra = read_block(dba.conn(), block.bytes()).unwrap().unwrap();
    let rb = read_block(dbb.conn(), block.bytes()).unwrap().unwrap();
    assert!(ra.deleted && rb.deleted, "both replicas tombstoned it");
    assert_eq!(
        ra.title, rb.title,
        "and agree on the rest of the row, not just the tombstone"
    );
    assert_eq!(
        ra.title.as_deref(),
        Some("contested"),
        "the deleting replica's state is what replaced it"
    );
    assert_eq!(
        row_stamp(&dba, "blocks", "id", &block),
        row_stamp(&dbb, "blocks", "id", &block),
    );
}

/// A `BlockDelete` that overtakes its own `BlockCreate` materializes the
/// tombstone anyway. Under the old shape there was no row to tombstone, so
/// the delete was dropped, the create then landed live, and the replica sat
/// permanently out of step with the one that had deleted.
#[test]
fn a_block_delete_that_overtakes_its_create_still_lands_as_a_tombstone() {
    let ca = Arc::new(FakeClock(PLMutex::new(T0)));
    let cb = Arc::new(FakeClock(PLMutex::new(T0)));
    let ea = engine_seeded(ROOT, [1u8; 32], ca.clone());
    let eb = engine_seeded(ROOT, [2u8; 32], cb);
    let mut dba = db_root(ROOT);
    write_full_state(&dba);
    let mut dbb = db_root(ROOT);
    write_full_state(&dbb);
    trust(&eb, &mut dbb, &ea);

    let block = ea
        .apply(
            &mut dba,
            Command::CreateBlock(block_draft(9, 1, Some("Deep work"))),
        )
        .unwrap()
        .entity;
    set_clock(&ca, T0 + 1_000);
    ea.apply(
        &mut dba,
        Command::DeleteBlock {
            id: block,
            scope: sunrise_domain::EditScope::All,
        },
    )
    .unwrap();

    // Delete first, create second.
    eb.apply_remote(&mut dbb, &env_for_kind(&dba, block.bytes(), "block.delete"))
        .unwrap();
    let rb = read_block(dbb.conn(), block.bytes())
        .unwrap()
        .expect("the delete materialized a row of its own");
    assert!(rb.deleted);
    assert_eq!(rb.title.as_deref(), Some("Deep work"));

    eb.apply_remote(&mut dbb, &env_for_kind(&dba, block.bytes(), "block.create"))
        .unwrap();
    assert!(
        read_block(dbb.conn(), block.bytes())
            .unwrap()
            .unwrap()
            .deleted,
        "the older create loses LWW and does not resurrect it"
    );
    assert_eq!(
        row_stamp(&dba, "blocks", "id", &block),
        row_stamp(&dbb, "blocks", "id", &block),
    );
}

#[test]
fn block_commands_reject_a_non_block_id() {
    let mut db = db();
    let e = engine();
    let task = new_task(&e, &mut db, "not a block");
    invalid(
        e.apply(
            &mut db,
            Command::DeleteBlock {
                id: task,
                scope: sunrise_domain::EditScope::All,
            },
        ),
        "expected Block, got Task",
    );
    invalid(
        e.apply(
            &mut db,
            Command::UpdateBlock {
                id: task,
                scope: sunrise_domain::EditScope::All,
                patch: BlockPatch::default(),
            },
        ),
        "expected Block, got Task",
    );
    invalid(
        e.apply(
            &mut db,
            Command::BindTask {
                block: task,
                task,
                occurrence: None,
            },
        ),
        "expected Block, got Task",
    );
}

#[test]
fn entity_by_id_reads_one_block_as_a_grid_row() {
    let mut db = db();
    let e = engine();
    let block = e
        .apply(
            &mut db,
            Command::CreateBlock(block_draft(9, 1, Some("Gym"))),
        )
        .unwrap()
        .entity;
    match e.query(&db, Query::EntityById(block)).unwrap() {
        QueryResult::Blocks(rows) => {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].block.id, block);
        }
        other => panic!("expected blocks, got {other:?}"),
    }
}

/// A block created on one replica materializes identically on another from
/// the sealed op alone — bindings included.
#[test]
fn a_remote_block_op_materializes_with_its_bindings() {
    let clock_a = Arc::new(FakeClock(PLMutex::new(T0)));
    let clock_b = Arc::new(FakeClock(PLMutex::new(T0)));
    let ea = engine_seeded(ROOT, [1u8; 32], clock_a);
    let eb = engine_seeded(ROOT, [2u8; 32], clock_b);
    let mut dba = db_root(ROOT);
    let mut dbb = db_root(ROOT);
    trust(&eb, &mut dbb, &ea);

    let task = new_task(&ea, &mut dba, "Write the report");
    let created = ea
        .apply(
            &mut dba,
            Command::CreateBlock(BlockDraft {
                tasks: vec![task],
                ..block_draft(9, 1, Some("Deep work"))
            }),
        )
        .unwrap();

    let event = eb
        .apply_remote(&mut dbb, &env_bytes(&dba, &created.op_id))
        .unwrap();
    assert!(matches!(event, Some(DomainEvent::Created(id)) if id == created.entity));

    let rows = day_rows(&eb, &dbb, day_ms());
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].block.tasks.iter().copied().collect::<Vec<_>>(),
        vec![task],
        "the binding rides along with the full-state op"
    );
    // The bound task's own op has not arrived on this replica, so there is
    // no title to report for it — a valid state, not a repair case.
    assert!(rows[0].task_titles.is_empty());
    assert_eq!(rows[0].title.as_deref(), Some("Deep work"));
}

// ---- imported blocks (docs/09-integrations/icalendar.md §Import) ----

/// The rule the whole importer rests on: the same `(source, uid)` is the
/// same Block, not a second one.
#[test]
fn importing_the_same_uid_twice_writes_one_block() {
    let mut db = db();
    let e = engine();
    let first = e
        .apply(
            &mut db,
            import("ics", "ev1", block_draft(9, 1, Some("Gym"))),
        )
        .unwrap();
    let second = e
        .apply(
            &mut db,
            import("ics", "ev1", block_draft(10, 1, Some("Gym, moved"))),
        )
        .unwrap();
    assert_eq!(first.entity, second.entity);
    assert_eq!(first.entity, imported_block_id("ics", "ev1"));

    let rows = day_rows(&e, &db, day_ms());
    assert_eq!(rows.len(), 1, "one block, not two: {rows:?}");
    assert_eq!(rows[0].title.as_deref(), Some("Gym, moved"));
    assert_eq!(rows[0].block.starts_at, block_at(10, 1).0);
}

#[test]
fn the_same_uid_from_two_sources_is_two_blocks() {
    let mut db = db();
    let e = engine();
    let a = e
        .apply(&mut db, import("ics", "ev1", block_draft(9, 1, Some("A"))))
        .unwrap();
    let b = e
        .apply(
            &mut db,
            import("other", "ev1", block_draft(11, 1, Some("B"))),
        )
        .unwrap();
    assert_ne!(a.entity, b.entity);
    assert_eq!(day_rows(&e, &db, day_ms()).len(), 2);
}

/// A re-import is not a second creation, so the Block keeps the moment it
/// first appeared.
#[test]
fn a_re_import_preserves_created_at_and_moves_updated_at() {
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let e = engine_seeded(ROOT, [1u8; 32], clock.clone());
    let mut db = db_root(ROOT);
    write_full_state(&db);
    let id = e
        .apply(
            &mut db,
            import("ics", "ev1", block_draft(9, 1, Some("Gym"))),
        )
        .unwrap()
        .entity;
    set_clock(&clock, T0 + 60_000);
    e.apply(
        &mut db,
        import("ics", "ev1", block_draft(9, 1, Some("Gym"))),
    )
    .unwrap();

    let b = read_block(db.conn(), id.bytes()).unwrap().unwrap();
    assert_eq!(b.created_at.as_millisecond(), T0.cast_signed());
    assert_eq!(b.updated_at.as_millisecond(), (T0 + 60_000).cast_signed());
}

/// A task the user bound to an imported Block is theirs. A re-import
/// carries no bindings and must not take it away.
#[test]
fn a_re_import_keeps_a_task_the_user_bound() {
    let mut db = db();
    let e = engine();
    let block = e
        .apply(
            &mut db,
            import("ics", "ev1", block_draft(9, 1, Some("Gym"))),
        )
        .unwrap()
        .entity;
    let task = e
        .apply(
            &mut db,
            Command::CreateTask(TaskDraft {
                title: "Pack kit".into(),
                ..Default::default()
            }),
        )
        .unwrap()
        .entity;
    e.apply(
        &mut db,
        Command::BindTask {
            block,
            task,
            occurrence: None,
        },
    )
    .unwrap();

    e.apply(
        &mut db,
        import("ics", "ev1", block_draft(9, 1, Some("Gym"))),
    )
    .unwrap();
    let rows = day_rows(&e, &db, day_ms());
    assert_eq!(
        rows[0].block.tasks.iter().copied().collect::<Vec<_>>(),
        vec![task],
        "the user's binding survives a re-import"
    );
}

/// The op kind is what the activity feed reads: a first import is a
/// creation and a re-import is not.
#[test]
fn the_first_import_emits_a_create_and_the_second_an_update() {
    let mut db = db();
    write_full_state(&db);
    let e = engine();
    let first = e
        .apply(
            &mut db,
            import("ics", "ev1", block_draft(9, 1, Some("Gym"))),
        )
        .unwrap();
    assert_eq!(inner_op_variant(&e, &db, &first.op_id), "BlockCreate");
    let second = e
        .apply(
            &mut db,
            import("ics", "ev1", block_draft(9, 1, Some("Gym"))),
        )
        .unwrap();
    assert_eq!(inner_op_variant(&e, &db, &second.op_id), "BlockUpdate");
}

/// Re-importing an event the user deleted locally brings it back: the file
/// is the statement of what the external calendar holds, and honouring the
/// tombstone would make the import silently incomplete.
#[test]
fn a_re_import_resurrects_a_locally_deleted_block() {
    let mut db = db();
    let e = engine();
    let id = e
        .apply(
            &mut db,
            import("ics", "ev1", block_draft(9, 1, Some("Gym"))),
        )
        .unwrap()
        .entity;
    e.apply(
        &mut db,
        Command::DeleteBlock {
            id,
            scope: sunrise_domain::EditScope::All,
        },
    )
    .unwrap();
    assert!(day_rows(&e, &db, day_ms()).is_empty());

    e.apply(
        &mut db,
        import("ics", "ev1", block_draft(9, 1, Some("Gym"))),
    )
    .unwrap();
    assert_eq!(day_rows(&e, &db, day_ms()).len(), 1);
}

#[test]
fn an_import_with_no_uid_is_refused() {
    let mut db = db();
    let e = engine();
    invalid(
        e.apply(&mut db, import("ics", "  ", block_draft(9, 1, Some("Gym")))),
        "an external item needs a UID",
    );
}

#[test]
fn an_import_validates_its_draft_like_any_other_write() {
    let mut db = db();
    let e = engine();
    let inverted = BlockDraft {
        starts_at: block_at(10, 1).0,
        ends_at: block_at(9, 1).0,
        ..block_draft(9, 1, Some("Gym"))
    };
    assert!(matches!(
        e.apply(&mut db, import("ics", "ev1", inverted)),
        Err(EngineError::Validation(ValidationError::Field {
            field: "block.ends_at",
            constraint: "after_starts_at",
        }))
    ));
}

/// The imported fields are the calendar's: an import writes them whole, a
/// series once the vault requires `block.recurrence` (which a vault with no
/// other device does by itself), and a re-import that states none clears
/// them.
#[test]
fn an_import_writes_the_items_fields_and_a_re_import_restates_them() {
    let mut db = db();
    let e = engine();
    let fields = crate::ImportedFields {
        rrule: Some(RRule::parse("FREQ=WEEKLY").unwrap()),
        exceptions: [(
            "2026-03-11T09:00".to_owned(),
            sunrise_domain::BlockException::cancelled(),
        )]
        .into(),
        location: Some("Room 4".into()),
        notes: Some(NoteBody(b"agenda".to_vec())),
        external_id: Some("standup@example.com".into()),
    };
    let id = e
        .apply(
            &mut db,
            Command::ImportBlock {
                source: "ics".into(),
                uid: "standup@example.com".into(),
                draft: block_draft(9, 1, Some("Standup")),
                fields: fields.clone(),
            },
        )
        .unwrap()
        .entity;
    let b = read_block(db.conn(), id.bytes()).unwrap().unwrap();
    assert_eq!(b.rrule, fields.rrule);
    assert_eq!(b.exceptions, fields.exceptions);
    assert_eq!(b.location, fields.location);
    assert_eq!(b.notes, fields.notes);
    assert_eq!(b.external_id, fields.external_id);
    assert_eq!(b.effective_kind(), sunrise_domain::BlockKind::Fixed);

    e.apply(
        &mut db,
        import(
            "ics",
            "standup@example.com",
            block_draft(9, 1, Some("Standup")),
        ),
    )
    .unwrap();
    let b = read_block(db.conn(), id.bytes()).unwrap().unwrap();
    assert_eq!(b.rrule, None);
    assert!(b.exceptions.is_empty());
    assert_eq!((b.location, b.notes, b.external_id), (None, None, None));
    e.assert_rebuild_identity(&db);
}

/// A series is refused while a paired device lacks `block.recurrence`, and
/// writes nothing; the same item with no series imports.
#[test]
fn an_imported_series_waits_for_every_device_to_support_it() {
    let mut db = db();
    let e = engine();
    featureless_peer(&db);
    let ops = op_count(&db);
    let err = e
        .apply(
            &mut db,
            import_series("ics", "ev1", block_draft(9, 1, Some("Gym")), "FREQ=DAILY"),
        )
        .unwrap_err();
    assert!(
        matches!(&err, EngineError::FeatureUnsupportedByDevices { feature, .. }
            if feature == crate::feature::BLOCK_RECURRENCE_FEATURE),
        "{err:?}"
    );
    assert_eq!(op_count(&db), ops, "the refused import wrote nothing");
    e.apply(
        &mut db,
        import("ics", "ev1", block_draft(9, 1, Some("Gym"))),
    )
    .unwrap();
}
