//! What a `HEAD`-only run of the same op set would hold.
//!
//! The no-loss property compares each final projection with the projection a
//! `HEAD`-only run of the same ops produces. Running `HEAD` twice does not give
//! that reference: which of two concurrent writes wins is decided by hybrid
//! logical clocks a second run cannot reproduce. So the reference is computed
//! from the ops instead, under the rule the property states — every field a
//! writer set is present unless a later concurrent write to *that field* won:
//!
//! - writes are grouped into epochs, one per settle, because a settle is when
//!   every replica has seen every earlier write;
//! - a field's expected value is the last value it was given in the last epoch
//!   that wrote it, and when more than one writer wrote it in that epoch, any
//!   of their last values is acceptable;
//! - a newer-build field write is a whole `Task`, but the harness stamps it after
//!   everything the settle before it saw and before every write issued after
//!   it, so its other fields only repeat what that settle left, and it counts
//!   as a write of the one field it changes (#1327).
//!
//! The control run (`HEAD` against `HEAD`) is what shows the reference is the
//! one `HEAD` produces: it may show no violation at all.

use std::collections::BTreeMap;

use sunrise_id::EntityRef;

use super::projection::{Field, Projection};
use super::violation::{Violation, Who};

/// Who wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Writer {
    /// Replica A: the baseline, or `HEAD` in the control run.
    A,
    /// Replica B: always `HEAD`.
    B,
    /// The newer-build writer.
    Future,
}

#[derive(Debug, Clone)]
struct Write {
    task: EntityRef,
    field: Field,
    value: Option<String>,
    writer: Writer,
    epoch: u32,
}

/// Everything the scenario did, in the order it did it.
#[derive(Debug, Default)]
pub struct Model {
    writes: Vec<Write>,
    epoch: u32,
    tasks: Vec<EntityRef>,
}

impl Model {
    /// Every settle opens a new epoch.
    pub fn settle(&mut self) {
        self.epoch += 1;
    }

    /// Every task the scenario created, in creation order.
    #[must_use]
    pub fn tasks(&self) -> &[EntityRef] {
        &self.tasks
    }

    /// Record one op by `writer` on `task` writing `fields`.
    pub fn record(&mut self, writer: Writer, task: EntityRef, fields: &[(Field, Option<String>)]) {
        if !self.tasks.contains(&task) {
            self.tasks.push(task);
        }
        for (field, value) in fields {
            self.writes.push(Write {
                task,
                field: *field,
                value: value.clone(),
                writer,
                epoch: self.epoch,
            });
        }
    }

    /// The acceptable values of `field` on `task`, or `None` where nothing
    /// wrote it.
    fn expected(&self, task: EntityRef, field: Field) -> Option<Vec<&Write>> {
        let ws: Vec<&Write> = self
            .writes
            .iter()
            .filter(|w| w.task == task && w.field == field)
            .collect();
        let last_epoch = ws.iter().map(|w| w.epoch).max()?;
        let mut last_by_writer: BTreeMap<Writer, &Write> = BTreeMap::new();
        for w in ws.into_iter().filter(|w| w.epoch == last_epoch) {
            last_by_writer.insert(w.writer, w);
        }
        Some(last_by_writer.into_values().collect())
    }

    /// Compare one replica's final state with the reference.
    #[must_use]
    pub fn check(
        &self,
        who: Who,
        finals: &BTreeMap<EntityRef, Option<Projection>>,
    ) -> Vec<Violation> {
        let mut out = Vec::new();
        for task in &self.tasks {
            let Some(Some(p)) = finals.get(task) else {
                out.push(Violation::Missing { who, task: *task });
                continue;
            };
            for field in Field::ALL {
                let Some(candidates) = self.expected(*task, field) else {
                    continue;
                };
                let got = p.get(&field).cloned().flatten();
                if candidates.iter().any(|w| w.value == got) {
                    continue;
                }
                out.push(Violation::Lost {
                    who,
                    task: *task,
                    field,
                    expected: candidates.iter().map(|w| w.value.clone()).collect(),
                    got,
                });
            }
        }
        out
    }
}
