//! The inverses of an edit of a stream and of a context, field by field:
//! every field a patch can write is restored by its inverse, alone and all
//! together.
//!
//! The patches here are written out whole, so a field added to one does not
//! compile until it is given a value, and then fails until it has an inverse.

use super::*;
use sunrise_domain::{
    ContextPatch, NoteBody, StreamColor, StreamPatch, StreamReviewCadence, SunriseTime,
};

/// A stream holding a value in every field an edit can write.
pub(super) fn stream(n: u8) -> Stream {
    Stream {
        id: sid(n),
        created_at: jiff::Timestamp::UNIX_EPOCH,
        updated_at: jiff::Timestamp::UNIX_EPOCH,
        name: "Travel".into(),
        description: Some(NoteBody(b"before".to_vec())),
        color: StreamColor::Slate,
        icon: Some("suitcase".into()),
        parent_id: Some(sid(8)),
        sort_order: "N".into(),
        archived: false,
        paused: false,
        paused_until: Some(SunriseTime::all_day(jiff::civil::date(2026, 6, 1))),
        review_cadence: StreamReviewCadence::Weekly,
        default_context: Some(cid(8)),
        reminder_lead_s: Some(300),
        deleted: false,
        rehomed_to: None,
        unknown: Unknowns::new(),
    }
}

pub(super) fn context(n: u8) -> Context {
    Context {
        id: cid(n),
        created_at: jiff::Timestamp::UNIX_EPOCH,
        updated_at: jiff::Timestamp::UNIX_EPOCH,
        name: "home".into(),
        description: Some("before".into()),
        archived: false,
        deleted: false,
        unknown: Unknowns::new(),
    }
}

/// An edit of every field of [`stream`].
fn stream_edit() -> StreamPatch {
    StreamPatch {
        name: Some("Trips".into()),
        description: Some(Some(NoteBody(b"after".to_vec()))),
        color: Some(StreamColor::Rose),
        parent_id: Some(Some(sid(9))),
        review_cadence: Some(StreamReviewCadence::Monthly),
        sort_order: Some("T".into()),
        archived: Some(true),
        paused: Some(true),
        paused_until: Some(None),
        reminder_lead_s: Some(Some(900)),
        icon: Some(None),
        default_context: Some(Some(cid(9))),
    }
}

/// The patch that puts every field of [`stream`] back.
fn stream_as_it_was() -> StreamPatch {
    let was = stream(1);
    StreamPatch {
        name: Some(was.name),
        description: Some(was.description),
        color: Some(was.color),
        parent_id: Some(was.parent_id),
        review_cadence: Some(was.review_cadence),
        sort_order: Some(was.sort_order),
        archived: Some(was.archived),
        paused: Some(was.paused),
        paused_until: Some(was.paused_until),
        reminder_lead_s: Some(was.reminder_lead_s),
        icon: Some(was.icon),
        default_context: Some(was.default_context),
    }
}

fn undone_stream(held: Stream, patch: StreamPatch) -> Result<StreamPatch, NotUndoable> {
    let rows = Rows {
        streams: vec![held],
        ..Rows::default()
    };
    let id = sid(1);
    match invert(&rows, &[Command::UpdateStream { id, patch }])?.pop() {
        Some(Command::UpdateStream { id: of, patch }) if of == id => Ok(patch),
        other => panic!("{other:?}"),
    }
}

fn undone_context(patch: ContextPatch) -> ContextPatch {
    let rows = Rows {
        contexts: vec![context(1)],
        ..Rows::default()
    };
    let id = cid(1);
    match invert(&rows, &[Command::UpdateContext { id, patch }])
        .expect("invertible")
        .pop()
    {
        Some(Command::UpdateContext { id: of, patch }) if of == id => patch,
        other => panic!("{other:?}"),
    }
}

/// `Debug` is the comparison: the patches have no `PartialEq`, and theirs
/// prints a clear and an untouched field differently.
fn text(patch: &impl std::fmt::Debug) -> String {
    format!("{patch:?}")
}

#[test]
fn undo_puts_back_every_field_of_a_stream() {
    let back = undone_stream(stream(1), stream_edit()).expect("invertible");
    assert_eq!(text(&back), text(&stream_as_it_was()));
}

/// An edit of one field is undone by a write of that field and no other.
#[test]
fn undo_of_one_stream_field_writes_that_field_alone() {
    macro_rules! each {
        ($($field:ident),* $(,)?) => {
            // Whole, so a new field does not compile until it is listed.
            let StreamPatch { $($field: _),* } = StreamPatch::default();
            $(
                let edit = StreamPatch { $field: stream_edit().$field, ..StreamPatch::default() };
                let was = StreamPatch {
                    $field: stream_as_it_was().$field,
                    ..StreamPatch::default()
                };
                let back = undone_stream(stream(1), edit).expect("invertible");
                assert_eq!(text(&back), text(&was), stringify!($field));
            )*
        };
    }
    each!(
        name,
        description,
        color,
        parent_id,
        review_cadence,
        sort_order,
        archived,
        paused,
        paused_until,
        reminder_lead_s,
        icon,
        default_context,
    );
}

#[test]
fn undo_puts_back_every_field_of_a_context() {
    let was = context(1);
    let edit = ContextPatch {
        name: Some("house".into()),
        description: Some(None),
        archived: Some(true),
    };
    let expected = ContextPatch {
        name: Some(was.name),
        description: Some(was.description),
        archived: Some(was.archived),
    };
    assert_eq!(text(&undone_context(edit)), text(&expected));

    let one = ContextPatch {
        archived: Some(true),
        ..ContextPatch::default()
    };
    let expected = ContextPatch {
        archived: Some(false),
        ..ContextPatch::default()
    };
    assert_eq!(text(&undone_context(one)), text(&expected));
}

/// A stream nothing has ordered has no key to go back to, so an edit that
/// gives it one is refused whole. Any other edit of it is undoable.
#[test]
fn placing_a_stream_never_ordered_is_not_undoable() {
    let unplaced = Stream {
        sort_order: String::new(),
        ..stream(1)
    };
    assert_eq!(
        undone_stream(unplaced.clone(), stream_edit()).unwrap_err(),
        NotUndoable::Unsupported
    );
    let rename = StreamPatch {
        name: Some("Trips".into()),
        ..StreamPatch::default()
    };
    let back = undone_stream(unplaced, rename).expect("invertible");
    assert_eq!(back.name.as_deref(), Some("Travel"));
}
