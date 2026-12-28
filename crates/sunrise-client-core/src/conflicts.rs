//! A kept conflict (ADR-0065 §4) as a client shows it and settles it.
//!
//! `Query::Conflicts` answers with each write's value as the CBOR it was written
//! in. [`shown`] reads one into something a client can draw, and [`choices`] are the
//! values a user picks between, each with the command that keeps it. A client that puts its own `switch` over
//! a field's name in either place would disagree with the next one about what is
//! being kept.

use serde::de::DeserializeOwned;
use sunrise_cbor::CborValue;
use sunrise_core::conflicts::{ConflictClass, EntityConflict};
use sunrise_core::Command;
use sunrise_domain::{NoteBody, ScheduleConstraint, SunriseTime, TaskState};
use sunrise_id::EntityRef;

/// A written value, as something to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictValue {
    /// The write left the field empty.
    Unset,
    /// Text: a title, or a note's words without their formatting.
    Text(String),
    /// A time.
    Time(SunriseTime),
    /// A task's state.
    State(TaskState),
    /// `deleted`.
    Deleted(bool),
    /// Another entity, such as the stream a task is in.
    Entity(EntityRef),
    /// The rules about when and where it may be done. Never empty: no rules is
    /// [`ConflictValue::Unset`].
    Rules(Vec<ScheduleConstraint>),
    /// A value this build has no way to draw: it can be kept, and is said to be
    /// another value.
    Other,
}

fn read<T: DeserializeOwned>(value: &CborValue) -> Option<T> {
    let bytes = sunrise_cbor::encode_canonical(value).ok()?;
    sunrise_cbor::decode_lenient(&bytes).ok()
}

/// What `value`, written to `field`, looks like. `field` is the wire name that
/// [`EntityConflict::field`] holds.
#[must_use]
pub fn shown(field: &str, value: Option<&CborValue>) -> ConflictValue {
    let Some(value) = value.filter(|v| !v.0.is_null()) else {
        return ConflictValue::Unset;
    };
    let read = match field {
        "title" | "name" | "location" => read(value).map(ConflictValue::Text),
        "body" | "notes" | "description" => read::<NoteBody>(value)
            .map(|body| {
                let doc = sunrise_domain::decode_note_body(&body);
                ConflictValue::Text(sunrise_domain::note_body_to_plain_text(&doc))
            })
            .or_else(|| read(value).map(ConflictValue::Text)),
        "scheduled_at" | "target_at" | "due_at" | "starts_at" | "ends_at" => {
            read(value).map(ConflictValue::Time)
        }
        "state" => read(value).map(ConflictValue::State),
        "deleted" => read(value).map(ConflictValue::Deleted),
        "stream_id" | "assignee" | "blocked_by" | "parent_id" => {
            read(value).map(ConflictValue::Entity)
        }
        "scheduling_constraints" => read::<Vec<ScheduleConstraint>>(value).map(|rules| {
            if rules.is_empty() {
                ConflictValue::Unset
            } else {
                ConflictValue::Rules(rules)
            }
        }),
        _ => None,
    };
    read.unwrap_or(ConflictValue::Other)
}

/// One value a user can keep.
#[derive(Debug, Clone)]
pub struct Choice {
    /// Tells the choices of one conflict apart: the version that wrote it, or
    /// `restore`.
    pub id: String,
    /// The value.
    pub value: ConflictValue,
    /// Whether it is the one shown now.
    pub is_shown: bool,
    /// Keeps it on every device, and so settles the conflict. Keeping the one
    /// shown now is a command too.
    pub keep: Command,
}

/// The values of `conflict` a user picks between, the one shown now first: each
/// once, so two devices that wrote the same are one choice.
///
/// A task deleted on one device and edited on another has one write to
/// `deleted`, and the other choice is to restore it.
///
/// Empty for a [`ConflictClass::DependencyCycle`]. That is a loop of links and
/// no pair of values, and removing any of them ends it.
#[must_use]
pub fn choices(conflict: &EntityConflict) -> Vec<Choice> {
    if conflict.class == ConflictClass::DependencyCycle {
        return Vec::new();
    }
    let mut writes = vec![&conflict.winner];
    for loser in &conflict.losers {
        if writes.iter().all(|w| w.value != loser.value) {
            writes.push(loser);
        }
    }
    let mut out: Vec<_> = writes
        .into_iter()
        .map(|write| Choice {
            id: write.version.to_string(),
            value: shown(&conflict.field, write.value.as_ref()),
            is_shown: write.version == conflict.winner.version,
            keep: Command::ResolveConflict {
                entity: conflict.entity,
                field: conflict.field.clone(),
                value: write.value.clone().unwrap_or(CborValue::NULL),
            },
        })
        .collect();
    if !conflict.edited_while_deleted.is_empty()
        && out.iter().all(|c| c.value == ConflictValue::Deleted(true))
    {
        out.push(Choice {
            id: "restore".to_owned(),
            value: ConflictValue::Deleted(false),
            is_shown: false,
            keep: Command::Restore(conflict.entity),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::{ConflictWrite, DeletedEdit, VersionRef, WriteOrigin};
    use sunrise_id::EntityKind;

    fn cbor<T: serde::Serialize>(v: &T) -> CborValue {
        sunrise_cbor::decode_lenient(&sunrise_cbor::encode_canonical(v).unwrap()).unwrap()
    }

    fn write(seq: u64, value: Option<CborValue>) -> ConflictWrite {
        ConflictWrite {
            version: VersionRef {
                stream: [1; 16],
                device: [2; 16],
                seq,
            },
            hlc_ms: seq,
            hlc_logical: 0,
            device: [2; 16],
            origin: WriteOrigin::User,
            value,
        }
    }

    fn conflict(field: &str, class: ConflictClass, values: &[Option<&str>]) -> EntityConflict {
        let mut writes: Vec<_> = (1..)
            .zip(values)
            .map(|(seq, v)| write(seq, v.map(|v| cbor(&v))))
            .collect();
        EntityConflict {
            entity: EntityRef::new(EntityKind::Task, [3; 16]),
            field: field.into(),
            class,
            winner: writes.remove(0),
            losers: writes,
            edited_while_deleted: Vec::new(),
            cycle: Vec::new(),
        }
    }

    #[test]
    fn each_kind_of_value_reads_as_what_it_is() {
        let note = sunrise_domain::encode_note_body(&sunrise_domain::note_body_from_plain_text(
            "first\n\nsecond",
        ));
        let at = SunriseTime::AllDay {
            date: jiff::civil::date(2026, 7, 4),
        };
        let stream = EntityRef::new(EntityKind::Stream, [9; 16]);
        for (field, value, want) in [
            ("title", cbor(&"Renew"), ConflictValue::Text("Renew".into())),
            (
                "body",
                cbor(&note),
                ConflictValue::Text("first\nsecond".into()),
            ),
            ("due_at", cbor(&at), ConflictValue::Time(at.clone())),
            (
                "state",
                cbor(&TaskState::Done),
                ConflictValue::State(TaskState::Done),
            ),
            ("deleted", cbor(&true), ConflictValue::Deleted(true)),
            ("stream_id", cbor(&stream), ConflictValue::Entity(stream)),
            ("a_newer_field", cbor(&3), ConflictValue::Other),
            ("due_at", cbor(&"no time"), ConflictValue::Other),
        ] {
            assert_eq!(shown(field, Some(&value)), want, "{field}");
        }
        assert_eq!(shown("due_at", None), ConflictValue::Unset);
        assert_eq!(
            shown("due_at", Some(&CborValue::NULL)),
            ConflictValue::Unset
        );
    }

    /// A new field of a task that two devices can be found to disagree on has to
    /// be drawn, or both choices read as another value.
    #[test]
    fn every_task_field_that_is_reported_can_be_drawn() {
        use sunrise_id::registry::Conflict;
        let at = cbor(&SunriseTime::AllDay {
            date: jiff::civil::date(2026, 7, 4),
        });
        let rules = crate::constraint_rules::add_rule(
            Vec::new(),
            crate::constraint_rules::RuleKind::TimeOfDay,
            jiff::civil::date(2026, 7, 4),
        );
        let mut found = 0;
        for field in EntityKind::Task.spec().records[0].fields {
            if !matches!(
                field.conflict,
                Conflict::Tracked | Conflict::State | Conflict::Tombstone
            ) {
                continue;
            }
            found += 1;
            let value = match field.name {
                "title" | "body" => cbor(&"words"),
                "stream_id" => cbor(&EntityRef::new(EntityKind::Stream, [9; 16])),
                "assignee" => cbor(&EntityRef::new(EntityKind::Task, [9; 16])),
                "state" => cbor(&TaskState::Done),
                "scheduled_at" | "target_at" | "due_at" => at.clone(),
                "scheduling_constraints" => cbor(&rules),
                "deleted" => cbor(&true),
                other => panic!("`{other}` can be in conflict and has no value to draw"),
            };
            assert_ne!(
                shown(field.name, Some(&value)),
                ConflictValue::Other,
                "{}",
                field.name
            );
        }
        assert!(found > 0);
        assert_eq!(
            shown("scheduling_constraints", Some(&cbor(&rules))),
            ConflictValue::Rules(rules)
        );
        let none: [ScheduleConstraint; 0] = [];
        assert_eq!(
            shown("scheduling_constraints", Some(&cbor(&none))),
            ConflictValue::Unset
        );
    }

    #[test]
    fn equal_values_are_one_choice_and_the_shown_one_is_first() {
        let c = conflict(
            "title",
            ConflictClass::Tracked,
            &[Some("A"), Some("B"), Some("B"), Some("A"), Some("C")],
        );
        let found = choices(&c);
        let of = |i: usize, shown| {
            let write = if i == 0 { &c.winner } else { &c.losers[i - 1] };
            (write.version.to_string(), shown)
        };
        let got: Vec<_> = found.iter().map(|c| (c.id.clone(), c.is_shown)).collect();
        assert_eq!(got, [of(0, true), of(1, false), of(4, false)]);
        let Command::ResolveConflict {
            entity,
            field,
            value,
        } = &found[1].keep
        else {
            panic!("{:?}", found[1])
        };
        assert_eq!((*entity, field.as_str()), (c.entity, "title"));
        assert_eq!(*value, cbor(&"B"));
    }

    #[test]
    fn an_empty_field_is_kept_as_null() {
        let c = conflict("due_at", ConflictClass::Tracked, &[Some("A"), None]);
        let found = choices(&c);
        assert_eq!(found[1].value, ConflictValue::Unset);
        assert!(matches!(
            &found[1].keep,
            Command::ResolveConflict { value, .. } if *value == CborValue::NULL
        ));
    }

    #[test]
    fn a_task_edited_while_it_was_deleted_can_be_restored() {
        let mut c = conflict("deleted", ConflictClass::Tombstone, &[None]);
        c.winner.value = Some(cbor(&true));
        assert_eq!(choices(&c).len(), 1, "nobody edited it");
        c.edited_while_deleted = vec![DeletedEdit {
            version: c.winner.version,
            device: [4; 16],
            fields: vec!["title".into()],
        }];
        let found = choices(&c);
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].value, ConflictValue::Deleted(false));
        assert!(matches!(found[1].keep, Command::Restore(id) if id == c.entity));
        // Where the other device undid the delete, that is the other value.
        c.losers = vec![write(2, Some(cbor(&false)))];
        let found = choices(&c);
        assert_eq!(found.len(), 2);
        assert!(matches!(found[1].keep, Command::ResolveConflict { .. }));
    }

    #[test]
    fn a_loop_of_links_has_no_choices() {
        let c = conflict("blocked_by", ConflictClass::DependencyCycle, &[Some("x")]);
        assert!(choices(&c).is_empty());
    }
}
