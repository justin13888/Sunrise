//! What the core does for search: the second, read-only connection a search
//! runs on, and the background re-index.
//!
//! # The connection
//!
//! Every other call into the vault takes the one read-write connection and
//! holds it while it runs. A search may hold it for as long as its own budget
//! allows (100 ms over 10k tasks), and a capture committed meanwhile would
//! wait that long against a budget of 50
//! (`docs/10-cross-cutting/performance-budgets.md` §Capture commit). The
//! vault is in WAL mode, where a reader on another connection neither waits
//! for a writer nor makes one wait, so a search gets a connection of its own.
//!
//! It is opened by the first search and kept, so a vault nobody searches pays
//! nothing for it. Searches queue behind one another on it.
//!
//! It is an optimisation and never a requirement: where it cannot be had, a
//! search runs on the read-write connection as every other query does. That
//! is a snapshot's view, which takes no write a search could hold up; the web
//! build, whose storage takes one connection and has no WAL; and a vault the
//! second open fails on, which is logged once.

use super::{Core, CoreError};
use crate::engine::EngineError;
use crate::events::DomainEvent;
use crate::queries::{Query, QueryResult};
use std::sync::Arc;
use sunrise_storage::Db;
use tokio::sync::broadcast::{error::RecvError, Receiver};

/// Wait for a change that may have moved a preference: one naming the
/// preferences entity, or changes this receiver fell too far behind to see.
/// `false` once the vault has gone.
async fn preferences_changed(changes: &mut Receiver<DomainEvent>) -> bool {
    let preferences = sunrise_domain::preferences_ref();
    loop {
        match changes.recv().await {
            Ok(
                DomainEvent::Created(e)
                | DomainEvent::Updated(e)
                | DomainEvent::Deleted(e)
                | DomainEvent::Forgotten(e),
            ) if e == preferences => return true,
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => return true,
            Err(RecvError::Closed) => return false,
        }
    }
}

/// The connection, and whether opening it has been tried.
#[derive(Debug, Default)]
pub(super) enum SearchReader {
    /// No search has run yet.
    #[default]
    Unopened,
    /// Open, on the vault's file.
    Open(Db),
    /// This vault has none: searches use the read-write connection.
    Unavailable,
}

impl Core {
    /// Answer a search on the connection of its own, or `None` where the
    /// vault has none and the read-write connection must answer it.
    ///
    /// The whole search reads one state of the vault: every command and
    /// delivery that committed before it started, and none that commits while
    /// it runs.
    pub(super) fn search_apart(&self, q: &Query) -> Option<Result<QueryResult, EngineError>> {
        if cfg!(target_family = "wasm") {
            return None;
        }
        let mut reader = self.search_reader.lock();
        if self.read_only.is_some() {
            if matches!(*reader, SearchReader::Unopened) {
                self.index_snapshot_copy();
                *reader = SearchReader::Unavailable;
            }
            return None;
        }
        if matches!(*reader, SearchReader::Unopened) {
            *reader = self.open_search_reader();
        }
        let SearchReader::Open(db) = &*reader else {
            return None;
        };
        Some(answer_in_one_read(&self.engine, db, q.clone()))
    }

    /// Bring the word index of search into line with the vault's content
    /// language (`search.content_language`, ADR-0052 §6), in the background:
    /// it is re-tokenized into a shadow index a batch at a time, each batch
    /// its own transaction with the vault released between them, and swapped
    /// in with the last. Search answers from the old index until the swap,
    /// and a re-index cut short resumes where it stopped at the next call.
    ///
    /// Cheap when the index already suits the language, which is the common
    /// case, so a client may call it after every open and after the language
    /// changes, here or on another device. Returns the last step's progress.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage failures, after which the
    /// index is the old one and the next call resumes.
    pub async fn reindex_search(&self) -> Result<crate::engine::SearchReindex, CoreError> {
        loop {
            self.ensure_open()?;
            self.ensure_writable()?;
            let step = {
                let mut db = self.db.lock();
                self.engine.reindex_search_step(&mut db)?
            };
            if step.finished {
                return Ok(step);
            }
            tracing::debug!(
                ev = "core.search.reindex_progress",
                n_docs = step.copied,
                n_total = step.total,
                "the word index re-index is part way through"
            );
            tokio::task::yield_now().await;
        }
    }

    /// Keep the word index in the vault's content language for as long as the
    /// vault is open: [`Self::reindex_search`] now, and again after every
    /// change to the preferences, whether this device wrote it or another did
    /// and the sync driver applied it.
    ///
    /// Every client that shows search starts it once after open, so no screen
    /// has to remember to re-index. A failed re-index is logged and leaves
    /// the old index answering; the next change to the preferences, or the
    /// next open, tries again.
    ///
    /// Idempotent. Requires a tokio runtime, as [`Self::start_routine_timer`]
    /// does, and like it holds the vault only while it works.
    ///
    /// # Errors
    /// [`CoreError::ReadOnlySnapshot`] on a snapshot's view.
    pub fn start_search_upkeep(self: &Arc<Self>) -> Result<(), CoreError> {
        self.ensure_writable()?;
        let mut guard = self.search_upkeep.lock();
        if guard.is_some() {
            return Ok(());
        }
        // Subscribed before the first pass, so a change made during it is
        // seen after it.
        let mut changes = self.changes();
        let weak = Arc::downgrade(self);
        *guard = Some(tokio::spawn(async move {
            loop {
                let Some(core) = weak.upgrade() else { return };
                match core.reindex_search().await {
                    Ok(_) => {}
                    Err(CoreError::Closed) => return,
                    Err(e) => tracing::warn!(
                        ev = "core.search.reindex_failed",
                        cause = %e,
                        "the word index could not follow the content language; the old one still answers"
                    ),
                }
                drop(core);
                if !preferences_changed(&mut changes).await {
                    return;
                }
            }
        }));
        Ok(())
    }

    /// Write the search indexes of the temporary copy this view reads an older
    /// snapshot through, when a build with another layout wrote them, as
    /// [`Core::open`] does for the vault. The first search does it rather than
    /// the open, so a view nobody searches does not pay for it. A failure is
    /// logged, and searches answer from what the snapshot held.
    fn index_snapshot_copy(&self) {
        let mut db = self.db.lock();
        if let Err(e) = db.write_temp_copy(|db| self.engine.ensure_search_index(db)) {
            tracing::warn!(
                ev = "core.search.index_failed",
                cause = %e,
                "an older snapshot's search indexes could not be written; searches answer from the ones it holds"
            );
        }
    }

    fn open_search_reader(&self) -> SearchReader {
        let path = self.cfg.vault_dir.join("vault.db");
        match self.engine.keychain().open_search_reader(&path) {
            Ok(Some(db)) => SearchReader::Open(db),
            Ok(None) => SearchReader::Unavailable,
            Err(e) => {
                tracing::warn!(
                    ev = "core.search.reader_failed",
                    cause = %e,
                    "searches share the vault's one connection: a second could not be opened"
                );
                SearchReader::Unavailable
            }
        }
    }
}

/// Run `q` inside one read transaction, which only reads and so is dropped
/// rather than committed.
fn answer_in_one_read(
    engine: &crate::engine::Engine,
    db: &Db,
    q: Query,
) -> Result<QueryResult, EngineError> {
    let read = db.conn().unchecked_transaction()?;
    let answer = engine.query(db, q);
    drop(read);
    answer
}
