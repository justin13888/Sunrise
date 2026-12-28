//! The conflicts of ADR-0065 §4 across the seam: what `CoreQuery::Conflicts`
//! returns, one [`ConflictItem`] per conflicted field.
//!
//! A write's value crosses as its canonical CBOR, opaque to the client, as
//! `extra` does (ADR-0045 §6). [`ConflictItem::choices`] is what a screen draws:
//! the values read into a type, each with the command that keeps it. The class and the origin are strings, so a newer
//! build's class reaches an older client as a name it can show rather than a
//! case its `switch` lacks.

use sunrise_client_core::conflicts::{self, ConflictValue};
use sunrise_core::conflicts::{ConflictClass, ConflictWrite, DeletedEdit, EntityConflict};
use sunrise_core::{Command, WriteOrigin};
use sunrise_domain::TaskState;
use sunrise_id::EntityRef;

use crate::command::CoreCommand;
use crate::dto::{hex16, Constraint, TimeValue};

/// One write to a conflicted field: the winner, or a loser.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ConflictWriteItem {
    /// The version that wrote it, `<stream hex>.<device hex>.<seq>`.
    pub version: String,
    /// Its stamp's physical time (epoch ms).
    pub hlc_ms: u64,
    /// Its stamp's logical counter.
    pub hlc_logical: u32,
    /// The writing device, as hex.
    pub device_id: String,
    /// `user` or `generated`.
    pub origin: String,
    /// The value as canonical CBOR; absent when the write left the field
    /// unset.
    pub value: Option<Vec<u8>>,
}

/// A branch that edited a deleted entity without having seen the delete.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ConflictEditItem {
    /// The branch's newest version.
    pub version: String,
    /// Its device, as hex.
    pub device_id: String,
    /// The fields that version wrote.
    pub fields: Vec<String>,
}

/// One conflicted field of one entity.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ConflictItem {
    /// The entity.
    pub entity: EntityRef,
    /// The field's wire name (`template.title` for a nested one).
    pub field: String,
    /// `tracked`, `state`, `tombstone`, `dependency_cycle`, or with quiet
    /// ones asked for, `quiet` or `merge`.
    pub class: String,
    /// The write the entity shows.
    pub winner: ConflictWriteItem,
    /// The concurrent writes that lost, oldest first.
    pub losers: Vec<ConflictWriteItem>,
    /// For `deleted` when the delete won: the branches that edited the
    /// entity without seeing it.
    pub edited_while_deleted: Vec<ConflictEditItem>,
    /// For `dependency_cycle`: the loop the set-aside edge would close,
    /// from `entity` back to `entity`. The `winner` is then that edge's
    /// own write, the one no read shows (ADR-0065 §5). Empty otherwise.
    #[uniffi(default = [])]
    pub cycle: Vec<EntityRef>,
    /// The values to pick between, ready to draw, the one shown now first.
    /// Empty for `dependency_cycle`.
    #[uniffi(default = [])]
    pub choices: Vec<ConflictChoice>,
}

const fn class_name(c: ConflictClass) -> &'static str {
    match c {
        ConflictClass::Quiet => "quiet",
        ConflictClass::Tracked => "tracked",
        ConflictClass::State => "state",
        ConflictClass::Tombstone => "tombstone",
        ConflictClass::Merge => "merge",
        ConflictClass::DependencyCycle => "dependency_cycle",
    }
}

impl From<&ConflictWrite> for ConflictWriteItem {
    fn from(w: &ConflictWrite) -> Self {
        Self {
            version: w.version.to_string(),
            hlc_ms: w.hlc_ms,
            hlc_logical: w.hlc_logical,
            device_id: hex16(&w.device),
            origin: match w.origin {
                WriteOrigin::User => "user",
                WriteOrigin::Generated => "generated",
            }
            .to_owned(),
            value: w
                .value
                .as_ref()
                .and_then(|v| sunrise_cbor::encode_canonical(v).ok()),
        }
    }
}

impl From<&DeletedEdit> for ConflictEditItem {
    fn from(e: &DeletedEdit) -> Self {
        Self {
            version: e.version.to_string(),
            device_id: hex16(&e.device),
            fields: e.fields.clone(),
        }
    }
}

impl From<&EntityConflict> for ConflictItem {
    fn from(c: &EntityConflict) -> Self {
        Self {
            entity: c.entity,
            field: c.field.clone(),
            class: class_name(c.class).to_owned(),
            winner: ConflictWriteItem::from(&c.winner),
            losers: c.losers.iter().map(ConflictWriteItem::from).collect(),
            edited_while_deleted: c
                .edited_while_deleted
                .iter()
                .map(ConflictEditItem::from)
                .collect(),
            cycle: c.cycle.clone(),
            choices: choices_of(c),
        }
    }
}

/// A written value as something to draw. See
/// [`sunrise_client_core::conflicts::ConflictValue`].
#[derive(Debug, Clone, uniffi::Enum)]
pub enum ConflictValueItem {
    /// The write left the field empty.
    Unset,
    /// Text: a title, or a note's words without their formatting.
    Text {
        /// The text.
        text: String,
    },
    /// A time.
    Time {
        /// The time, of the kind it was written in.
        at: TimeValue,
    },
    /// A task's state.
    State {
        /// The state.
        state: TaskState,
    },
    /// `deleted`.
    Deleted {
        /// Whether that write deletes.
        deleted: bool,
    },
    /// Another entity, such as the stream a task is in.
    Entity {
        /// The entity.
        id: EntityRef,
    },
    /// The rules about when and where it may be done, worded by
    /// [`crate::place_editing::constraint_phrase`]. Never empty.
    Rules {
        /// The whole list.
        rules: Vec<Constraint>,
    },
    /// A value this build cannot draw.
    Other,
}

/// One value of a conflict to pick, with the command that keeps it. See
/// [`sunrise_client_core::conflicts::Choice`].
#[derive(Debug, Clone, uniffi::Record)]
pub struct ConflictChoice {
    /// Tells the choices of one conflict apart.
    pub id: String,
    /// The value.
    pub value: ConflictValueItem,
    /// Whether it is the one shown now.
    pub is_shown: bool,
    /// What to submit to keep it on every device.
    pub keep: CoreCommand,
}

impl From<ConflictValue> for ConflictValueItem {
    fn from(v: ConflictValue) -> Self {
        match v {
            ConflictValue::Unset => Self::Unset,
            ConflictValue::Text(text) => Self::Text { text },
            ConflictValue::Time(at) => Self::Time { at: (&at).into() },
            ConflictValue::State(state) => Self::State { state },
            ConflictValue::Deleted(deleted) => Self::Deleted { deleted },
            ConflictValue::Entity(id) => Self::Entity { id },
            ConflictValue::Rules(rules) => Self::Rules {
                rules: rules.iter().map(Constraint::from).collect(),
            },
            ConflictValue::Other => Self::Other,
        }
    }
}

fn choices_of(c: &EntityConflict) -> Vec<ConflictChoice> {
    conflicts::choices(c)
        .into_iter()
        .filter_map(|choice| {
            let keep = match choice.keep {
                Command::ResolveConflict {
                    entity,
                    field,
                    value,
                } => CoreCommand::ResolveConflict {
                    entity,
                    field,
                    value: sunrise_cbor::encode_canonical(&value).ok()?,
                },
                Command::Restore(id) => CoreCommand::Restore { id },
                // A choice is one of the two.
                _ => return None,
            };
            Some(ConflictChoice {
                id: choice.id,
                value: choice.value.into(),
                is_shown: choice.is_shown,
                keep,
            })
        })
        .collect()
}

/// The value bytes a client hands to `CoreCommand::ResolveConflict`, read
/// back into the value the core writes.
///
/// # Errors
/// [`crate::BindingError::Core`] for bytes that are not canonical CBOR.
pub(crate) fn value_in(bytes: &[u8]) -> Result<sunrise_cbor::CborValue, crate::BindingError> {
    sunrise_cbor::decode_canonical(bytes).map_err(|e| {
        crate::BindingError::Core(format!("a conflict value is not canonical CBOR: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::VersionRef;

    #[test]
    fn a_conflict_crosses_with_its_value_as_canonical_cbor() {
        // A one-letter CBOR text, `0x61` and the letter.
        let text = |c: u8| value_in(&[0x61, c]).expect("canonical");
        let write = |seq, letter: u8| ConflictWrite {
            version: VersionRef {
                stream: [1; 16],
                device: [2; 16],
                seq,
            },
            hlc_ms: 7,
            hlc_logical: 1,
            device: [2; 16],
            origin: WriteOrigin::User,
            value: Some(text(letter)),
        };
        let core = EntityConflict {
            entity: EntityRef::new(sunrise_id::EntityKind::Task, [3; 16]),
            field: "title".into(),
            class: ConflictClass::Tracked,
            winner: write(2, b'b'),
            losers: vec![write(1, b'a')],
            edited_while_deleted: Vec::new(),
            cycle: Vec::new(),
        };
        let item = ConflictItem::from(&core);
        assert_eq!(item.class, "tracked");
        assert_eq!(item.winner.origin, "user");
        assert_eq!(item.losers[0].version, core.losers[0].version.to_string());
        let bytes = item.losers[0].value.clone().expect("a value");
        assert_eq!(
            value_in(&bytes).unwrap(),
            core.losers[0].value.clone().unwrap()
        );
        assert!(value_in(&[0xff]).is_err());

        let [shown, other] = &item.choices[..] else {
            panic!("two values to pick between: {:?}", item.choices)
        };
        assert!(shown.is_shown && !other.is_shown);
        assert!(matches!(&other.value, ConflictValueItem::Text { text } if text == "a"));
        let keep = other.keep.clone().into_core().unwrap();
        let sunrise_core::Command::ResolveConflict { field, value, .. } = keep else {
            panic!("{keep:?}")
        };
        assert_eq!(
            (field.as_str(), Some(value)),
            ("title", core.losers[0].value.clone())
        );
    }
}
