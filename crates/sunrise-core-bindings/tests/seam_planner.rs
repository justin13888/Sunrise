//! The planner across the seam (#343): a client sends a gesture, renders the
//! diff, commits it by id, and undoes the commit per field (#1158).
//! `flavor = "multi_thread"` for the reason `seam.rs` gives.

use sunrise_core::PlanField;
use sunrise_core_bindings::dto::{BlockDraftIn, TaskEdit, TimeValue};
use sunrise_core_bindings::lateness::TodayGroupItem;
use sunrise_core_bindings::plan_day::UnplacedReasonItem;
use sunrise_core_bindings::planner::{PlanEdge, PlanIntentItem, PlanPinItem, PlanPositionItem};
use sunrise_core_bindings::{BindingError, CoreCommand, CoreQuery, CoreQueryResult};
use sunrise_domain::planner::{MoveRole, OccurrenceScope};

mod support;
use support::{draft, open_core};

fn at(h: u8) -> TimeValue {
    TimeValue::Floating {
        civil: format!("2030-03-04T{h:02}:00:00").parse().expect("civil"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_drag_previews_a_ripple_and_commits_it_once() {
    let (_dir, core) = open_core().await;
    let block = core
        .submit(CoreCommand::CreateBlock {
            draft: BlockDraftIn {
                stream_id: sunrise_core_bindings::vocab::inbox_stream_id(),
                starts_at: at(9),
                ends_at: at(10),
                title: Some("Standup".into()),
                title_track_task: false,
                tasks: Vec::new(),
            },
        })
        .await
        .expect("block")
        .entity;
    let mut d = draft("Write");
    d.scheduled_at = Some(at(11));
    d.estimated_duration_s = Some(3600);
    let task = core
        .submit(CoreCommand::CreateTask { draft: d })
        .await
        .expect("task")
        .entity;

    let diff = core
        .plan_preview(PlanIntentItem::MoveBlock {
            block,
            to_start: at(11),
        })
        .expect("preview");
    assert_eq!(diff.id.len(), 32);
    assert!(diff.committable);
    assert_eq!(diff.moves.len(), 2);
    assert_eq!(diff.moves[0].item, block);
    assert!(matches!(diff.moves[0].role, MoveRole::Subject));
    let rippled = &diff.moves[1];
    assert_eq!(rippled.item, task);
    assert!(matches!(
        rippled.after,
        PlanPositionItem::Slot {
            start: TimeValue::Floating { .. },
            ..
        }
    ));

    let commit = core.plan_commit(diff.id.clone()).expect("commit");
    assert_eq!(commit.moved, 2);
    assert_eq!(commit.commit_id.len(), 32);
    assert!(matches!(
        core.plan_commit(diff.id),
        Err(BindingError::PlanUnknown)
    ));

    // The task is moved again by hand: its undo is skipped and reported,
    // and the block's two fields are restored.
    core.submit(CoreCommand::UpdateTask {
        id: task,
        edit: TaskEdit {
            set_scheduled_at: Some(at(15)),
            ..TaskEdit::default()
        },
    })
    .await
    .expect("edit");
    let undone = core.plan_undo(commit.commit_id.clone()).expect("undo");
    assert_eq!(undone.restored, 2);
    assert_eq!(undone.skipped.len(), 1);
    assert_eq!(undone.skipped[0].item, task);
    assert!(matches!(undone.skipped[0].field, PlanField::PlannedAt));
    assert!(matches!(
        core.plan_undo(commit.commit_id),
        Err(BindingError::PlanUnknown)
    ));
}

/// No command creates a recurring block across the seam yet, so a drag of
/// one occurrence is sent for a one-off block, which the core refuses as
/// not repeating: the refusal shows the key and scope crossed, since the
/// same drag without them previews.
#[tokio::test(flavor = "multi_thread")]
async fn a_drag_of_one_occurrence_reaches_the_core() {
    let (_dir, core) = open_core().await;
    let block = core
        .submit(CoreCommand::CreateBlock {
            draft: BlockDraftIn {
                stream_id: sunrise_core_bindings::vocab::inbox_stream_id(),
                starts_at: at(9),
                ends_at: at(10),
                title: Some("Standup".into()),
                title_track_task: false,
                tasks: Vec::new(),
            },
        })
        .await
        .expect("block")
        .entity;
    let key = "2030-03-04T09:00".to_owned();
    for scope in [
        OccurrenceScope::This,
        OccurrenceScope::All,
        OccurrenceScope::ThisAndFollowing,
    ] {
        let moved = core.plan_preview(PlanIntentItem::MoveBlockOccurrence {
            block,
            key: key.clone(),
            scope,
            to_start: at(11),
        });
        assert!(
            matches!(&moved, Err(BindingError::PlanRefused(why)) if why.contains("does not repeat")),
            "{moved:?}"
        );
        let resized = core.plan_preview(PlanIntentItem::ResizeBlockOccurrence {
            block,
            key: key.clone(),
            scope,
            edge: PlanEdge::End,
            to: at(11),
        });
        assert!(
            matches!(&resized, Err(BindingError::PlanRefused(why)) if why.contains("does not repeat")),
            "{resized:?}"
        );
    }
    assert!(core
        .plan_preview(PlanIntentItem::MoveBlock {
            block,
            to_start: at(11),
        })
        .is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_diff_id_is_a_width_error() {
    let (_dir, core) = open_core().await;
    assert!(matches!(
        core.plan_commit("not hex".into()),
        Err(BindingError::BadFixedBytes { .. })
    ));
    assert!(matches!(
        core.plan_cancel("00".into()),
        Err(BindingError::BadFixedBytes { .. })
    ));
}

/// "Plan My Day" as a client runs it: the core says which tasks, the user
/// adds an undated one at a time of their own, and the diff says where each
/// goes and what found no place.
#[tokio::test(flavor = "multi_thread")]
async fn the_days_tasks_are_listed_and_placed_around_a_pinned_one() {
    let (_dir, core) = open_core().await;
    let add = |title: &str, day: Option<jiff::civil::Date>| {
        let mut d = draft(title);
        d.scheduled_at = day.map(|date| TimeValue::AllDay { date });
        core.submit(CoreCommand::CreateTask { draft: d })
    };
    let loose = add("Loose", None).await.expect("task").entity;
    let ask = CoreQuery::DayToPlan {
        now_ms: core.now_ms(),
    };
    let CoreQueryResult::DayToPlan { day } = core.query(ask.clone()).await.expect("query") else {
        panic!("not a day");
    };
    assert!(day.tasks.is_empty());
    assert_eq!(day.undated[0].task.id, loose);
    assert!(day.undated[0].why.is_none());

    let today = add("Today", Some(day.date)).await.expect("task").entity;
    let CoreQueryResult::DayToPlan { day } = core.query(ask).await.expect("query") else {
        panic!("not a day");
    };
    assert_eq!(day.tasks[0].task.id, today);
    assert_eq!(day.tasks[0].why, Some(TodayGroupItem::Planned));

    // A day a year out, so the hour the test runs at does not matter.
    let later: jiff::civil::Date = day.date.checked_add(jiff::Span::new().days(365)).unwrap();
    let noon = TimeValue::Floating {
        civil: later.at(12, 0, 0, 0),
    };
    let diff = core
        .plan_preview(PlanIntentItem::AutoPlace {
            tasks: vec![today, loose],
            day: later,
            not_before: None,
            pinned: vec![PlanPinItem {
                task: loose,
                at: noon,
            }],
        })
        .expect("preview");
    assert!(diff.unplaced.is_empty());
    let pinned = diff.moves.iter().find(|m| m.item == loose).expect("placed");
    let PlanPositionItem::Slot {
        start: TimeValue::Floating { civil },
        ..
    } = &pinned.after
    else {
        panic!("{:?}", pinned.after);
    };
    assert_eq!(*civil, later.at(12, 0, 0, 0));

    // Waiting on a task with no time ahead, it is given none, and named.
    core.submit(CoreCommand::SetBlocker {
        id: today,
        blocker: loose,
        waits: true,
    })
    .await
    .expect("waits");
    let diff = core
        .plan_preview(PlanIntentItem::Spread {
            tasks: vec![today],
            from: later,
        })
        .expect("preview");
    assert_eq!(diff.unplaced[0].item, today);
    assert_eq!(
        diff.unplaced[0].reason,
        UnplacedReasonItem::WaitsOn { task: loose }
    );
}
