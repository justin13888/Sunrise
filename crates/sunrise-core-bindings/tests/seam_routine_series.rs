//! A routine across the seam (issue #1465): the core supplies the keys a
//! client skips, un-skips and edits an occurrence by and refuses any other,
//! deadlines and rules that repeat after completion read back as written, and
//! an edit reaches one occurrence or the routine.
//! `flavor = "multi_thread"` for the reason `seam.rs` gives.

use sunrise_core_bindings::dto::{
    DeadlineOffset, RoutineDraftIn, RoutineEdit, RoutineItem, RoutineScopeIn, TaskItem, Template,
};
use sunrise_core_bindings::vocab::parse_recurrence;
use sunrise_core_bindings::{CoreCommand, CoreQuery, CoreQueryResult, SunriseCore};

mod support;
use support::{draft, open_core};

async fn routines(core: &SunriseCore) -> Vec<RoutineItem> {
    match core.query(CoreQuery::Routines).await.expect("routines") {
        CoreQueryResult::Routines { routines } => routines,
        other => panic!("expected routines, got {other:?}"),
    }
}

fn template(title: &str) -> Template {
    Template {
        title: title.into(),
        stream_id: sunrise_domain::inbox_stream_ref(),
        contexts: Vec::new(),
        energy: None,
        priority: None,
        estimated_duration_s: None,
        body: None,
        extra: None,
        target_offset: None,
        hard_due_offset: None,
    }
}

async fn create(core: &SunriseCore, template: Template, phrase: &str) -> RoutineItem {
    let starts = jiff::Timestamp::now()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .date()
        .tomorrow()
        .unwrap()
        .at(9, 0, 0, 0)
        .to_zoned(jiff::tz::TimeZone::UTC)
        .unwrap()
        .timestamp();
    let id = core
        .submit(CoreCommand::CreateRoutine {
            draft: RoutineDraftIn {
                template,
                rrule: parse_recurrence(phrase.into()).expect("parses"),
                timezone: "UTC".into(),
                starts_at: starts,
                ends_at: None,
                scheduling_constraints: Vec::new(),
                catchup_policy: sunrise_domain::RoutineCatchupPolicy::Skip,
                anchor: None,
                ends_at_time: None,
                shift_policy: None,
            },
        })
        .await
        .expect("create routine")
        .entity;
    one(core, id).await
}

async fn one(core: &SunriseCore, id: sunrise_id::EntityRef) -> RoutineItem {
    routines(core)
        .await
        .into_iter()
        .find(|r| r.id == id)
        .expect("the routine")
}

async fn task(core: &SunriseCore, id: sunrise_id::EntityRef) -> TaskItem {
    match core
        .query(CoreQuery::EntityById { id })
        .await
        .expect("read")
    {
        CoreQueryResult::Task { task } => task,
        other => panic!("expected a task, got {other:?}"),
    }
}

/// A skip and an un-skip hand back the key the routine came with, and a key
/// that is none of its occurrences is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_skips_and_gives_back_an_occurrence_by_the_cores_key() {
    let (_dir, core) = open_core().await;
    let r = create(&core, template("Water the plants"), "every day").await;
    let first = r.next.expect("an occurrence is coming");
    assert!(r.skipped.is_empty());

    core.submit(CoreCommand::SkipRoutineOccurrence {
        id: r.id,
        occurrence_key: first.key.clone(),
    })
    .await
    .expect("skip");
    let after = one(&core, r.id).await;
    assert_ne!(after.next.as_ref().map(|n| &n.key), Some(&first.key));
    let skipped: Vec<_> = after.skipped.iter().map(|o| (&o.key, o.at)).collect();
    assert_eq!(skipped, [(&first.key, first.at)]);

    core.submit(CoreCommand::UnskipRoutineOccurrence {
        id: r.id,
        occurrence_key: first.key.clone(),
    })
    .await
    .expect("un-skip");
    assert_eq!(one(&core, r.id).await.next, Some(first));

    for key in ["2001-01-01T09:00", "#1", "tomorrow"] {
        core.submit(CoreCommand::SkipRoutineOccurrence {
            id: r.id,
            occurrence_key: key.into(),
        })
        .await
        .expect_err(key);
    }
    core.shutdown().await;
}

/// An edit of one occurrence reaches its task alone, and an edit with no
/// scope the routine.
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_reaches_one_occurrence_or_the_routine() {
    let (_dir, core) = open_core().await;
    let r = create(&core, template("Water the plants"), "every day").await;
    let retitle = |title: &str, scope| CoreCommand::UpdateRoutine {
        id: r.id,
        edit: RoutineEdit {
            template: Some(template(title)),
            scope,
            ..RoutineEdit::default()
        },
    };
    let key = r.next.clone().expect("an occurrence is coming").key;
    let edited = core
        .submit(retitle(
            "Water the ferns",
            Some(RoutineScopeIn::This { key }),
        ))
        .await
        .expect("edit one")
        .entity;
    assert_eq!(task(&core, edited).await.title, "Water the ferns");
    assert_eq!(
        one(&core, r.id).await.template.title,
        "Water the plants",
        "the routine is as it was"
    );

    core.submit(retitle("Water the garden", None))
        .await
        .expect("edit the routine");
    assert_eq!(one(&core, r.id).await.template.title, "Water the garden");
    assert_eq!(
        task(&core, edited).await.title,
        "Water the ferns",
        "an edited occurrence is kept"
    );
    core.shutdown().await;
}

/// The deadline offsets and an after-completion rule go in and read back, and
/// completing the open occurrence brings the next.
#[tokio::test(flavor = "multi_thread")]
async fn deadlines_and_after_completion_cross_the_seam() {
    let (_dir, core) = open_core().await;
    let due = DeadlineOffset {
        days: 1,
        minute_of_day: Some(18 * 60),
        extra: None,
    };
    let mut with_due = template("Change the filter");
    with_due.hard_due_offset = Some(due.clone());
    let r = create(&core, with_due, "3 days after completion").await;
    assert_eq!(r.template.hard_due_offset, Some(due));
    assert_eq!(
        r.rrule.unit,
        Some(sunrise_domain::CompletionUnit::Day),
        "{:?}",
        r.rrule
    );
    let first = r.next.expect("the open occurrence");
    let open = core
        .submit(CoreCommand::UpdateRoutine {
            id: r.id,
            edit: RoutineEdit {
                template: Some(template("Change the filter now")),
                scope: Some(RoutineScopeIn::This {
                    key: first.key.clone(),
                }),
                ..RoutineEdit::default()
            },
        })
        .await
        .expect("the open occurrence can be edited")
        .entity;
    core.submit(CoreCommand::CompleteTask { id: open })
        .await
        .expect("complete");
    let next = one(&core, r.id).await.next.expect("the one after");
    assert_ne!(next.key, first.key);
    core.shutdown().await;
}

/// The hard-constraint flag reads back on every task, false for one no
/// routine generated.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_reads_its_hard_constraint_flag_across_the_seam() {
    let (_dir, core) = open_core().await;
    let id = core
        .submit(CoreCommand::CreateTask {
            draft: draft("Call home"),
        })
        .await
        .expect("create")
        .entity;
    match core
        .query(CoreQuery::EntityById { id })
        .await
        .expect("read")
    {
        CoreQueryResult::Task { task } => assert!(!task.hard_constraint_violated),
        other => panic!("expected a task, got {other:?}"),
    }
    core.shutdown().await;
}
