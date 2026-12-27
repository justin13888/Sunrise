//! What an undo history asks of the engine beyond a plain write: which write
//! an ending or a deletion comes from, and a replay that is made only while
//! the vault still holds what its step wrote.
//!
//! A value does not say who wrote it: a task dropped, reopened and dropped
//! again by another device reads exactly as it did before. The stamp the merge
//! stored beside the value does (`merge_registers`), so that is what a step
//! remembers and what a replay compares.

use super::{Engine, EngineError};
use crate::commands::{BulkTaskItem, Command, CommandResult};
use rusqlite::{params, OptionalExtension, Statement};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use sunrise_id::EntityRef;
use sunrise_storage::Db;

/// A part of an entity a step takes back only while it is the step's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Facet {
    /// A task's state, with its completion time and drop reason.
    Ending,
    /// Whether the entity is deleted.
    Deletion,
}

impl Facet {
    /// The registers the facet is stored in.
    const fn registers(self) -> &'static [&'static str] {
        match self {
            Self::Ending => &["state", "completed_at", "cancel_reason"],
            Self::Deletion => &["deleted"],
        }
    }
}

/// Which writes a facet's stored values come from. Opaque: two are equal
/// exactly when no write has replaced any of the values between them. The
/// default is the mark of values no write has set, so it never equals one
/// taken after a step wrote them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Mark(String);

/// One facet of one entity, and the mark it carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marked {
    /// The entity.
    pub id: EntityRef,
    /// The facet.
    pub facet: Facet,
    /// Its mark.
    pub mark: Mark,
}

/// What [`Core::submit_marked`](crate::Core::submit_marked) did.
#[derive(Debug, Clone)]
pub struct Submitted {
    /// The command's result.
    pub result: CommandResult,
    /// The facets asked for, as they were before it.
    pub before: Vec<Marked>,
    /// The same facets after it, in the same order.
    pub after: Vec<Marked>,
}

/// What [`Core::replay`](crate::Core::replay) did.
#[derive(Debug, Clone)]
pub enum Replay {
    /// The command was applied.
    Applied {
        /// Its result.
        result: Box<CommandResult>,
        /// The expected facets after it, in the same order.
        marks: Vec<Marked>,
        /// The watched facets it changed: each as it was before, and the mark
        /// it carries now. A routine's deletion takes its occurrences back.
        moved: Vec<(Marked, Mark)>,
    },
    /// Another write has replaced these facets since. Nothing was written.
    Superseded(Vec<(EntityRef, Facet)>),
    /// The vault, as it stands, refuses the command. Nothing was written.
    Refused {
        /// The rows it is refused for, of a command over several tasks.
        /// Empty when the refusal is of the command as a whole.
        rows: Vec<EntityRef>,
    },
}

/// Whether a command that failed can succeed when it is only tried again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureClass {
    /// The command does not fit the vault's present state: an entity is
    /// deleted, a name is taken, a rule would break.
    Refused,
    /// The command was not judged, or not by the vault's contents: storage, a
    /// key, a build that has to be updated.
    Failed,
}

impl EngineError {
    /// Which kind of failure this is. Every variant is named, so a new one
    /// does not compile until it is classified.
    #[must_use]
    pub const fn class(&self) -> FailureClass {
        match self {
            Self::Validation(_) | Self::NotFound(_) | Self::Invalid(_) | Self::ReservedStream => {
                FailureClass::Refused
            }
            Self::Storage(_)
            | Self::Sqlite(_)
            | Self::OpLog(_)
            | Self::Cbor(_)
            | Self::InnerOp(_)
            | Self::NewerBuild(_)
            | Self::RemoteOpInvalid(_)
            | Self::RemoteOpWrongKey
            | Self::SnapshotRefused { .. }
            | Self::UnknownDevice
            | Self::Keychain(_)
            | Self::FeatureMissing { .. }
            | Self::FeatureUnsupportedByDevices { .. } => FailureClass::Failed,
        }
    }
}

/// The ids whose plan is refused, stopping at the first other failure.
pub(super) fn refused<T>(
    planned: impl Iterator<Item = (EntityRef, Result<T, EngineError>)>,
) -> Result<Vec<EntityRef>, EngineError> {
    let mut out = Vec::new();
    for (id, plan) in planned {
        match plan {
            Ok(_) => {}
            Err(e) if e.class() == FailureClass::Refused => out.push(id),
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

impl Engine {
    /// The mark each of `facets` carries now.
    ///
    /// # Errors
    /// Storage.
    #[allow(
        clippy::unused_self,
        reason = "`Core` reads it through the engine it holds, like every other read"
    )]
    pub(crate) fn marks(
        &self,
        db: &Db,
        facets: &[(EntityRef, Facet)],
    ) -> Result<Vec<Marked>, EngineError> {
        let mut stamps = db.conn().prepare(
            "SELECT hlc_ms, hlc_logical, seq, hex(device), hex(stream) FROM merge_registers
             WHERE entity_id = ?1 AND field = ?2",
        )?;
        facets
            .iter()
            .map(|&(id, facet)| {
                let mark = mark_of(&mut stamps, id, facet)?;
                Ok(Marked { id, facet, mark })
            })
            .collect()
    }

    /// Apply `cmd` if every facet of `expected` still carries its mark, and
    /// say which of `watched` it changed with it.
    ///
    /// # Errors
    /// A failure of class [`FailureClass::Failed`]. A refusal is an answer,
    /// [`Replay::Refused`].
    pub(crate) fn replay(
        &self,
        db: &mut Db,
        cmd: &Command,
        expected: &[Marked],
        watched: &[(EntityRef, Facet)],
    ) -> Result<Replay, EngineError> {
        let facets: Vec<_> = expected.iter().map(|m| (m.id, m.facet)).collect();
        let superseded: Vec<_> = self
            .marks(db, &facets)?
            .iter()
            .zip(expected)
            .filter(|(now, then)| now.mark != then.mark)
            .map(|(now, _)| (now.id, now.facet))
            .collect();
        if !superseded.is_empty() {
            return Ok(Replay::Superseded(superseded));
        }
        let before = self.marks(db, watched)?;
        match self.apply(db, cmd.clone()) {
            Ok(result) => Ok(Replay::Applied {
                result: Box::new(result),
                marks: self.marks(db, &facets)?,
                moved: moved_marks(before, self.marks(db, watched)?),
            }),
            Err(e) => match e.class() {
                FailureClass::Refused => Ok(Replay::Refused {
                    rows: self.refused_rows(db, cmd)?,
                }),
                FailureClass::Failed => Err(e),
            },
        }
    }

    /// The rows of `cmd` it is refused for. Empty for a command over one
    /// entity, and for the commands over several that refuse only a task the
    /// vault does not hold.
    fn refused_rows(&self, db: &Db, cmd: &Command) -> Result<Vec<EntityRef>, EngineError> {
        match cmd {
            Command::BulkTasks(items) => {
                let now_ms = self.clock.now_ms();
                let plan = |i: &BulkTaskItem| self.plan_item(db.conn(), i.clone(), now_ms);
                refused(items.iter().map(|i| (i.id, plan(i))))
            }
            Command::Triage { ids, action } => self.refused_by_triage(db, ids, action),
            _ => Ok(Vec::new()),
        }
    }
}

/// The facets of `before` that carry another mark in `after`, which lists the
/// same ones in the same order: each as it was, and its new mark.
pub fn moved_marks(before: Vec<Marked>, after: Vec<Marked>) -> Vec<(Marked, Mark)> {
    let pairs = before.into_iter().zip(after);
    pairs
        .filter(|(was, now)| was.mark != now.mark)
        .map(|(was, now)| (was, now.mark))
        .collect()
}

/// The stamp of each register of `facet`, as text, read with `stamps`.
fn mark_of(stamps: &mut Statement<'_>, id: EntityRef, facet: Facet) -> rusqlite::Result<Mark> {
    let mut mark = String::new();
    for register in facet.registers() {
        let stamp = stamps
            .query_row(params![&id.bytes()[..], register], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .optional()?;
        if let Some((ms, logical, seq, device, stream)) = stamp {
            let _ = write!(mark, "{register}@{ms}.{logical}.{seq}.{device}.{stream} ");
        }
    }
    Ok(Mark(mark))
}
