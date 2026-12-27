//! The undo history's seam: submit a command and learn which writes its
//! endings and deletions come from, and replay one only while the vault still
//! holds what its step wrote (`docs/07-clients/interaction-patterns.md`
//! §Undo). Each call reads and writes under one lock, so no synced write lands
//! between the comparison and the write.

use super::{Core, CoreError};
use crate::commands::Command;
use crate::engine::{Facet, Marked, Replay, Submitted};
use sunrise_id::EntityRef;

impl Core {
    /// The mark each of `facets` carries now.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage.
    pub async fn marks(&self, facets: &[(EntityRef, Facet)]) -> Result<Vec<Marked>, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.marks(&db, facets)?)
    }

    /// Whether a skip of the open occurrence `task` takes it back, or leaves
    /// it because somebody worked on it.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage.
    pub async fn skip_takes(&self, task: EntityRef) -> Result<bool, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.skip_takes(&db, task)?)
    }

    /// [`Self::submit`], with the marks of `facets` before and after it, and
    /// those of the items a stream's deletion moved out.
    ///
    /// # Errors
    /// As [`Self::submit`].
    pub async fn submit_marked(
        &self,
        cmd: Command,
        facets: &[(EntityRef, Facet)],
    ) -> Result<Submitted, CoreError> {
        self.ensure_open()?;
        self.ensure_writable()?;
        let submitted = {
            let mut db = self.db.lock();
            let before = self.engine.marks(&db, facets)?;
            let (result, rehomed) = self.engine.apply_marked(&mut db, cmd.clone())?;
            let after = self.engine.marks(&db, facets)?;
            Submitted {
                result,
                before,
                after,
                rehomed,
            }
        };
        self.applied(&cmd, &submitted.result);
        Ok(submitted)
    }

    /// Submit `cmd` if every facet of `expected` still carries its mark.
    /// A command the vault refuses as it stands is an answer, not an error:
    /// what is left of [`CoreError`] may pass, so the step is worth keeping.
    ///
    /// The answer names each facet of `watched` that `cmd` changed as well, as
    /// a routine's deletion does its occurrences.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close, and any failure that is not a
    /// refusal ([`crate::FailureClass`]).
    pub async fn replay(
        &self,
        cmd: &Command,
        expected: &[Marked],
        watched: &[(EntityRef, Facet)],
    ) -> Result<Replay, CoreError> {
        self.ensure_open()?;
        self.ensure_writable()?;
        let replay = {
            let mut db = self.db.lock();
            self.engine.replay(&mut db, cmd, expected, watched)?
        };
        if let Replay::Applied { result, .. } = &replay {
            self.applied(cmd, result);
        }
        Ok(replay)
    }
}
