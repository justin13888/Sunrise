//! Optional stream across the seam (ADR-0046, issue #332): a task with no
//! stream, the synthetic Inbox row the shipped sidebar reads, a stream delete
//! that re-homes, and triage. `flavor = "multi_thread"` for the reason
//! `seam.rs` gives.

use sunrise_core_bindings::dto::{StreamDraftIn, StreamListRow, TaskDraftIn, TaskItem, TimeValue};
use sunrise_core_bindings::shifts::{shift_sets_aside, ShiftDraftIn};
use sunrise_core_bindings::vocab::inbox_stream_id;
use sunrise_core_bindings::{CoreCommand, CoreQuery, CoreQueryResult, SunriseCore};
use sunrise_id::EntityRef;

mod support;
use support::{draft, open_core};

async fn task(core: &SunriseCore, id: EntityRef) -> TaskItem {
    match core
        .query(CoreQuery::EntityById { id })
        .await
        .expect("read")
    {
        CoreQueryResult::Task { task } => task,
        other => panic!("expected a task, got {other:?}"),
    }
}

async fn streams(core: &SunriseCore) -> Vec<StreamListRow> {
    match core.query(CoreQuery::StreamList).await.expect("streams") {
        CoreQueryResult::Streams { streams } => streams,
        other => panic!("expected streams, got {other:?}"),
    }
}

async fn inbox(core: &SunriseCore) -> Vec<EntityRef> {
    match core.query(CoreQuery::Inbox).await.expect("inbox") {
        CoreQueryResult::Tasks { tasks } => tasks.into_iter().map(|t| t.id).collect(),
        other => panic!("expected tasks, got {other:?}"),
    }
}

fn stream(name: &str) -> StreamDraftIn {
    StreamDraftIn {
        name: name.into(),
        description: None,
        color: None,
        parent_id: None,
        review_cadence: None,
        reminder_lead_s: None,
        icon: None,
        default_context: None,
    }
}

/// A task with no stream reads `home_stream: None` and keeps the legacy Inbox
/// id in `stream_id`; the stream list leads with the synthetic Inbox row,
/// counting the view; deleting a stream into another moves its task there,
/// and a plain delete leaves it with no stream; triage takes a task out of
/// the view and returning it puts it back.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_with_no_stream_crosses_the_seam_the_shipped_client_reads() {
    let (_dir, core) = open_core().await;
    let loose = core
        .submit(CoreCommand::CreateTask {
            draft: draft("Loose"),
        })
        .await
        .expect("create")
        .entity;
    let t = task(&core, loose).await;
    assert_eq!(t.home_stream, None);
    assert_eq!(t.stream_id, inbox_stream_id());
    assert_eq!(t.triaged_at, None);

    let rows = streams(&core).await;
    assert_eq!(rows.len(), 1, "only the synthetic Inbox row: {rows:?}");
    assert_eq!(rows[0].id, inbox_stream_id());
    assert_eq!(rows[0].open_task_count, 1);

    let a = core
        .submit(CoreCommand::CreateStream { draft: stream("A") })
        .await
        .expect("create A")
        .entity;
    let b = core
        .submit(CoreCommand::CreateStream { draft: stream("B") })
        .await
        .expect("create B")
        .entity;
    let filed = core
        .submit(CoreCommand::CreateTask {
            draft: TaskDraftIn {
                stream_id: Some(a),
                ..draft("Filed")
            },
        })
        .await
        .expect("create filed")
        .entity;
    assert_eq!(task(&core, filed).await.home_stream, Some(a));
    let rows = streams(&core).await;
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(rows[0].id, inbox_stream_id(), "the Inbox row leads");

    core.submit(CoreCommand::DeleteStreamInto { id: a, into: b })
        .await
        .expect("delete A into B");
    assert_eq!(task(&core, filed).await.home_stream, Some(b));
    core.submit(CoreCommand::DeleteStream { id: b })
        .await
        .expect("delete B");
    let t = task(&core, filed).await;
    assert_eq!(t.home_stream, None);
    assert_eq!(t.stream_id, inbox_stream_id());
    let rows = streams(&core).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].open_task_count, 2);

    core.submit(CoreCommand::MarkTriaged { ids: vec![loose] })
        .await
        .expect("triage");
    assert!(task(&core, loose).await.triaged_at.is_some());
    assert_eq!(inbox(&core).await, vec![filed]);
    assert_eq!(streams(&core).await[0].open_task_count, 1);
    core.submit(CoreCommand::ReturnToInbox { ids: vec![loose] })
        .await
        .expect("untriage");
    assert_eq!(task(&core, loose).await.triaged_at, None);
    assert_eq!(inbox(&core).await.len(), 2);
    core.shutdown().await;
}

/// A stream deleted through the undo history comes back with its task, and the
/// redo moves the task out again.
#[tokio::test(flavor = "multi_thread")]
async fn undoing_a_streams_deletion_puts_its_task_back() {
    let (_dir, core) = open_core().await;
    let draft_of = StreamDraftIn {
        name: "A".into(),
        description: None,
        color: None,
        parent_id: None,
        review_cadence: None,
        reminder_lead_s: None,
        icon: None,
        default_context: None,
    };
    let id = core
        .submit(CoreCommand::CreateStream { draft: draft_of })
        .await
        .expect("create A")
        .entity;
    let filed = core
        .submit(CoreCommand::CreateTask {
            draft: TaskDraftIn {
                stream_id: Some(id),
                ..draft("Filed")
            },
        })
        .await
        .expect("create filed")
        .entity;
    let out = core
        .submit_undoable(CoreCommand::DeleteStream { id }, "delete A".into())
        .await
        .expect("delete A");
    assert_eq!(out.not_undoable, None);
    assert_eq!(task(&core, filed).await.home_stream, None);
    let undone = core.undo().await.expect("undo").expect("a step");
    assert_eq!((undone.wrote, undone.left_out), (true, 0));
    assert_eq!(task(&core, filed).await.home_stream, Some(id));
    core.redo().await.expect("redo").expect("a step");
    assert_eq!(task(&core, filed).await.home_stream, None);
    core.shutdown().await;
}

/// What a shift sets aside of a list, over the rows the client holds: not a
/// task of a stream it names, the Inbox by the id the client knows it by
/// included, nor one whose deadline is due.
#[tokio::test(flavor = "multi_thread")]
async fn a_shift_sets_aside_what_it_does_not_name() {
    let (_dir, core) = open_core().await;
    let add = |title: &str, due: Option<&str>| {
        let mut d = draft(title);
        d.due_at = due.map(|date| TimeValue::AllDay {
            date: date.parse().expect("a date"),
        });
        core.submit(CoreCommand::CreateTask { draft: d })
    };
    let loose = add("Loose", None).await.expect("create").entity;
    let late = add("Late", Some("2020-01-01"))
        .await
        .expect("create")
        .entity;
    let trip = core
        .submit(CoreCommand::CreateStream {
            draft: stream("Trip"),
        })
        .await
        .expect("stream")
        .entity;
    let rows = vec![task(&core, loose).await, task(&core, late).await];

    let start = |streams: Vec<EntityRef>| ShiftDraftIn {
        name: "Tokyo".into(),
        starts_at: None,
        ends_at: None,
        zone: None,
        place: None,
        primary_streams: streams,
        primary_contexts: vec![],
    };
    let shift = |draft| async {
        core.submit(CoreCommand::CreateShift { draft })
            .await
            .expect("start");
        match core.query(CoreQuery::ActiveShift).await.expect("active") {
            CoreQueryResult::ActiveShift { shift: Some(s) } => s,
            other => panic!("expected a shift, got {other:?}"),
        }
    };
    let aside = |s| shift_sets_aside(s, rows.clone(), core.now_ms(), "UTC".into()).expect("read");
    assert_eq!(aside(shift(start(vec![trip])).await), vec![loose]);
    assert_eq!(
        aside(shift(start(vec![trip, inbox_stream_id()])).await),
        Vec::<EntityRef>::new(),
    );
}
