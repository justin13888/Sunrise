//! The undo of a stream's deletion puts back what the deletion moved out, but
//! for what another device has moved or deleted since, and its redo moves it
//! out again.

use super::every_command::{create, delete, NEW, OLD};
use super::*;
use sunrise_client_core::history::persist;
use sunrise_domain::{BlockPatch, Disposition, EditScope, RoutinePatch, RoutineScope, StreamPatch};

const TAKEN: (bool, usize) = (true, 0);

const ITEMS: [EntityKind; 4] = [
    EntityKind::Task,
    EntityKind::Block,
    EntityKind::Routine,
    EntityKind::Stream,
];

/// The move of `item` into `home`: under it, for a stream.
async fn moved(v: &Vault, item: EntityRef, home: Option<EntityRef>) -> Command {
    match v.core.query(Query::EntityById(item)).await.unwrap() {
        QueryResult::Task(_) => Command::UpdateTask {
            id: item,
            patch: TaskPatch {
                stream_id: Some(home),
                ..TaskPatch::default()
            },
        },
        QueryResult::Blocks(_) => Command::UpdateBlock {
            id: item,
            scope: EditScope::All,
            patch: BlockPatch {
                stream_id: Some(home),
                ..BlockPatch::default()
            },
        },
        QueryResult::Routine(r) => Command::UpdateRoutine {
            id: item,
            scope: RoutineScope::All,
            patch: RoutinePatch {
                template: Some(TaskTemplate {
                    stream_id: home,
                    ..r.routine.template.clone()
                }),
                ..RoutinePatch::default()
            },
        },
        QueryResult::Stream(_) => Command::UpdateStream {
            id: item,
            patch: StreamPatch {
                parent_id: Some(home),
                ..StreamPatch::default()
            },
        },
        other => panic!("{other:?}"),
    }
}

/// The stream `item` is in, or under.
async fn home(v: &Vault, item: EntityRef) -> Option<EntityRef> {
    match v.core.query(Query::EntityById(item)).await.unwrap() {
        QueryResult::Task(t) => t.stream_id,
        QueryResult::Blocks(b) => b[0].block.stream_id,
        QueryResult::Routine(r) => r.routine.template.stream_id,
        QueryResult::Stream(s) => s.parent_id,
        other => panic!("{other:?}"),
    }
}

async fn is_deleted(v: &Vault, id: EntityRef) -> bool {
    super::every_command::kept(v, id).await.0
}

async fn new_stream(v: &Vault, name: &str) -> EntityRef {
    v.elsewhere(create(EntityKind::Stream, name)).await
}

/// One item of each of [`ITEMS`], in `stream`.
async fn fill(v: &Vault, stream: EntityRef) -> [EntityRef; 4] {
    let mut items = [stream; 4];
    for (kind, item) in ITEMS.into_iter().zip(&mut items) {
        *item = v.elsewhere(create(kind, OLD)).await;
        v.elsewhere(moved(v, *item, Some(stream)).await).await;
        assert_eq!(home(v, *item).await, Some(stream));
    }
    items
}

/// Where a deletion sends what `kind` is: a child stream becomes top-level
/// whatever the disposition.
fn sent_to(kind: EntityKind, disposition: Disposition) -> Option<EntityRef> {
    match disposition {
        Disposition::MoveTo(to) if kind != EntityKind::Stream => Some(to),
        _ => None,
    }
}

/// Delete a stream of items either way, take it back and do it again, twice,
/// with a restart before each step or without: every item is where the step
/// leaves it.
#[tokio::test]
async fn undoing_a_streams_deletion_puts_its_items_back_and_redo_moves_them_out() {
    for restarts in [false, true] {
        for into_another in [false, true] {
            let mut v = Vault::new().await;
            let stream = new_stream(&v, OLD).await;
            let items = fill(&v, stream).await;
            let disposition = if into_another {
                Disposition::MoveTo(new_stream(&v, NEW).await)
            } else {
                Disposition::Detach
            };
            let id = stream;
            v.act(Command::DeleteStream { id, disposition }, "delete")
                .await;
            for round in 0..2 {
                let why = format!("{disposition:?}, round {round}, restarts: {restarts}");
                for item in items {
                    let to = sent_to(item.kind(), disposition);
                    assert_eq!(home(&v, item).await, to, "{item}: {why}");
                }
                if restarts {
                    v.restart();
                }
                assert_eq!(v.undo("delete").await, TAKEN, "{why}");
                assert!(!is_deleted(&v, stream).await, "{why}");
                for item in items {
                    assert_eq!(home(&v, item).await, Some(stream), "{item}: {why}");
                }
                if restarts {
                    v.restart();
                }
                assert_eq!(v.redo("delete").await, TAKEN, "{why}");
                assert!(is_deleted(&v, stream).await, "{why}");
            }
        }
    }
}

/// An item another device moves or deletes between the deletion and its undo
/// is left as that device left it, and said. The others go back, and out
/// again with the redo.
#[tokio::test]
async fn an_item_another_device_moved_or_deleted_since_is_left() {
    for into_another in [false, true] {
        for theirs in 0..ITEMS.len() {
            for deletes in [false, true] {
                let v = Vault::new().await;
                let (stream, third) = (new_stream(&v, OLD).await, new_stream(&v, "third").await);
                let items = fill(&v, stream).await;
                let disposition = if into_another {
                    Disposition::MoveTo(new_stream(&v, NEW).await)
                } else {
                    Disposition::Detach
                };
                let why = format!("{:?}, {disposition:?}, {deletes}", ITEMS[theirs]);
                let id = stream;
                v.act(Command::DeleteStream { id, disposition }, "delete")
                    .await;
                let item = items[theirs];
                let cmd = if deletes {
                    delete(item)
                } else {
                    moved(&v, item, Some(third)).await
                };
                v.elsewhere(cmd).await;
                let left_at = home(&v, item).await;

                assert_eq!(v.undo("delete").await, (true, 1), "{why}");
                assert_eq!(home(&v, item).await, left_at, "{why}");
                assert_eq!(is_deleted(&v, item).await, deletes, "{why}");
                for other in items.into_iter().filter(|i| *i != item) {
                    assert_eq!(home(&v, other).await, Some(stream), "{other}: {why}");
                }
                assert_eq!(v.redo("delete").await, TAKEN, "{why}");
                assert_eq!(home(&v, item).await, left_at, "{why}");
                for other in items.into_iter().filter(|i| *i != item) {
                    let to = sent_to(other.kind(), disposition);
                    assert_eq!(home(&v, other).await, to, "{other}: {why}");
                }
            }
        }
    }
}

/// An item moved out of the stream while it was back is not in it to be moved
/// out again. One put into it then leaves with it, and comes back.
#[tokio::test]
async fn a_redo_moves_out_what_the_stream_holds_and_its_undo_puts_that_back() {
    let v = Vault::new().await;
    let (stream, third) = (new_stream(&v, OLD).await, new_stream(&v, "third").await);
    let items = fill(&v, stream).await;
    v.act(delete(stream), "delete").await;
    assert_eq!(v.undo("delete").await, TAKEN);
    let gone = items[0];
    v.elsewhere(moved(&v, gone, Some(third)).await).await;
    let late = v.task("late").await;
    v.elsewhere(moved(&v, late, Some(stream)).await).await;

    assert_eq!(v.redo("delete").await, TAKEN);
    assert_eq!(home(&v, gone).await, Some(third));
    assert_eq!(home(&v, late).await, None);
    assert_eq!(v.undo("delete").await, TAKEN);
    assert_eq!(home(&v, gone).await, Some(third));
    for item in items.into_iter().skip(1).chain([late]) {
        assert_eq!(home(&v, item).await, Some(stream), "{item}");
    }
}

/// The undo of a stream's create deletes it, so its redo puts back what
/// another device had filed in it, after a restart too.
#[tokio::test]
async fn redoing_a_streams_create_puts_back_what_was_in_it() {
    let mut v = Vault::new().await;
    let stream = v.act(create(EntityKind::Stream, NEW), "create").await;
    let items = fill(&v, stream).await;
    for _ in 0..2 {
        assert_eq!(v.undo("create").await, TAKEN);
        for item in items {
            assert_eq!(home(&v, item).await, None);
        }
        v.restart();
        assert_eq!(v.redo("create").await, TAKEN);
        for item in items {
            assert_eq!(home(&v, item).await, Some(stream), "{item}");
        }
    }
}

/// An item two deletions moved in turn goes back through both, and out again.
/// So does one the user moved by hand after the deletion, once that move is
/// undone.
#[tokio::test]
async fn an_item_later_steps_moved_goes_back_through_each() {
    for by_hand in [false, true] {
        let v = Vault::new().await;
        let (first, second) = (new_stream(&v, OLD).await, new_stream(&v, NEW).await);
        let third = new_stream(&v, "third").await;
        let items = fill(&v, first).await;
        // A block's move by hand is no step (`invert`).
        let followed: Vec<_> = items
            .into_iter()
            .filter(|i| match i.kind() {
                EntityKind::Stream => by_hand,
                EntityKind::Block => !by_hand,
                _ => true,
            })
            .collect();
        let into = |id, to| Command::DeleteStream {
            id,
            disposition: Disposition::MoveTo(to),
        };
        v.act(into(first, second), "first").await;
        let mut labels = Vec::new();
        if by_hand {
            for item in &followed {
                let label = format!("move {item}");
                v.act(moved(&v, *item, Some(third)).await, &label).await;
                labels.push(label);
            }
        } else {
            v.act(into(second, third), "second").await;
            labels.push("second".to_owned());
        }
        for round in 0..2 {
            for item in &followed {
                assert_eq!(home(&v, *item).await, Some(third), "{item}, {round}");
            }
            for label in labels.iter().rev() {
                assert_eq!(v.undo(label).await, TAKEN, "{label}, {round}");
            }
            assert_eq!(v.undo("first").await, TAKEN, "{round}");
            for item in items {
                assert_eq!(home(&v, item).await, Some(first), "{item}, {round}");
            }
            assert_eq!(v.redo("first").await, TAKEN, "{round}");
            for label in &labels {
                assert_eq!(v.redo(label).await, TAKEN, "{label}, {round}");
            }
        }
    }
}

/// A stream another device has already brought back is that device's, and so
/// is where its items are: the undo leaves all of them, and counts them.
#[tokio::test]
async fn a_stream_another_device_restored_is_left_with_its_items() {
    let v = Vault::new().await;
    let stream = new_stream(&v, OLD).await;
    let items = fill(&v, stream).await;
    v.act(delete(stream), "delete").await;
    v.elsewhere(Command::Restore(stream)).await;
    // The routine's occurrences were in it too.
    let (wrote, left_out) = v.undo("delete").await;
    assert!(!wrote && left_out > items.len(), "{left_out}");
    for item in items {
        assert_eq!(home(&v, item).await, None);
    }
}

/// A step an earlier build wrote to an undo file does not say what the
/// deletion moved out: its undo brings back the stream alone, and says so. The
/// steps recorded from then on do.
#[tokio::test]
async fn a_deletion_in_an_older_file_brings_back_the_stream_alone_and_says_so() {
    let v = Vault::new().await;
    let stream = new_stream(&v, OLD).await;
    let items = fill(&v, stream).await;
    v.act(delete(stream), "delete").await;
    let (json, _) = persist::to_json(&v.history.snapshot()).unwrap();
    let mut file: serde_json::Value = serde_json::from_str(&json).unwrap();
    let step = &mut file["done"][0];
    step["backward"] = serde_json::json!([{ "restore": stream }]);
    step["held"]
        .as_array_mut()
        .unwrap()
        .retain(|held| held["facet"] == "deletion");
    let history = UndoHistory::from_stacks(persist::from_json(&file.to_string()).unwrap());

    let step = history.undo(&v.core).await.unwrap().unwrap();
    assert!(step.wrote && step.stream_alone);
    assert_eq!(step.left_out, 0);
    assert!(!is_deleted(&v, stream).await);
    for item in items {
        assert_eq!(home(&v, item).await, None);
    }
    v.elsewhere(moved(&v, items[0], Some(stream)).await).await;
    assert!(!history.redo(&v.core).await.unwrap().unwrap().stream_alone);
    let step = history.undo(&v.core).await.unwrap().unwrap();
    assert!(step.wrote && !step.stream_alone);
    assert_eq!(home(&v, items[0]).await, Some(stream));
}

/// A deletion that finds the stream empty knows that it moved nothing out.
#[tokio::test]
async fn an_empty_stream_is_not_said_to_have_lost_anything() {
    let v = Vault::new().await;
    let stream = new_stream(&v, OLD).await;
    v.act(delete(stream), "delete").await;
    let step = v.history.undo(&v.core).await.unwrap().unwrap();
    assert!(step.wrote && !step.stream_alone);
}
