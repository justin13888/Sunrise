//! The full-text rows: what every indexed entity's projection writes to the
//! two search indexes (ADR-0052 §1–§2, `docs/08-features/search.md`).
//!
//! An entity is indexed under one `search_docs` row, keyed `(kind, id)`, and
//! its `doc` is the rowid of its row in `search_words` (the ranked word
//! index) and in `search_tri` (the trigram index, over folded text). Each row
//! writer of an indexed kind calls [`index_doc`] or [`unindex`] in the
//! transaction that writes the entity's row, so the index is always the
//! projection of the rows beside it, and a tombstone removes the entity's
//! row from both.
//!
//! What each kind contributes is [`doc_of_task`] and its siblings, which the
//! rebuild from rows ([`index_all_rows`], which `engine::search` calls once
//! it has re-created the indexes) uses too, so the two ways of writing the
//! index cannot write different text.
//!
//! Beside the indexes, `search_terms` counts how many entities hold each word
//! a typo is looked past in ([`typo_words`]), in each spelling: the vocabulary
//! `engine::search` corrects a misspelt word to. [`index_doc`] and [`unindex`]
//! move the counts by the words the entity gained and lost.
//!
//! While a background re-index for a new content language runs
//! (`engine::search`), every write to a doc it has already copied is also
//! made to the index it is building, `search_words_next`.

use crate::engine::attachment::read_attachment;
use crate::engine::block::read_block;
use crate::engine::context::read_context;
use crate::engine::ids::blob16;
use crate::engine::merge::to_sql;
use crate::engine::stream::read_stream;
use crate::engine::task::read_task;
use crate::engine::EngineError;
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::BTreeSet;
use sunrise_domain::search::{fold, typo_words, SearchKind, TypoWord};
use sunrise_domain::{
    decode_note_body, note_body_to_plain_text, Attachment, Block, Context, NoteBody, Place,
    SavedView, Stream, Task,
};

/// How much of a body the trigram index holds, in bytes of folded text
/// (ADR-0052 §2). Past it a body is found by whole words only.
pub(in crate::engine) const TRIGRAM_BODY_BYTES: usize = 4096;

/// One entity's text, as both indexes hold it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::engine) struct SearchDoc {
    pub(in crate::engine) kind: SearchKind,
    pub(in crate::engine) id: [u8; 16],
    /// The title or name: weighted highest, and trigram-indexed in full.
    pub(in crate::engine) title: String,
    /// A task's context names or a block's location, weighted between title
    /// and body.
    pub(in crate::engine) aux: String,
    /// The note text, as plain text.
    pub(in crate::engine) body: String,
}

fn plain(body: Option<&NoteBody>) -> String {
    body.filter(|b| !b.is_empty())
        .map(|b| note_body_to_plain_text(&decode_note_body(b)))
        .unwrap_or_default()
}

/// A task: its title, the names of the live contexts it carries, and its
/// note. Context names are read from their rows, in name order, so a rename
/// is a rewrite of every task that carries the context ([`reindex_tasks_of`]).
pub(in crate::engine) fn doc_of_task(
    tx: &Transaction<'_>,
    t: &Task,
) -> rusqlite::Result<SearchDoc> {
    let mut names = Vec::with_capacity(t.contexts.len());
    let mut stmt = tx.prepare("SELECT name FROM contexts WHERE id = ? AND deleted = 0")?;
    for c in &t.contexts {
        if let Some(name) = stmt
            .query_row(params![&c.bytes()[..]], |r| r.get::<_, String>(0))
            .optional()?
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(SearchDoc {
        kind: SearchKind::Task,
        id: *t.id.bytes(),
        title: t.title.clone(),
        aux: names.join(" "),
        body: plain(t.body.as_ref()),
    })
}

/// A stream: its name and description.
pub(in crate::engine) fn doc_of_stream(s: &Stream) -> SearchDoc {
    SearchDoc {
        kind: SearchKind::Stream,
        id: *s.id.bytes(),
        title: s.name.clone(),
        aux: String::new(),
        body: plain(s.description.as_ref()),
    }
}

/// A context: its name, and its description as body text.
pub(in crate::engine) fn doc_of_context(c: &Context) -> SearchDoc {
    SearchDoc {
        kind: SearchKind::Context,
        id: *c.id.bytes(),
        title: c.name.clone(),
        aux: String::new(),
        body: c.description.clone().unwrap_or_default(),
    }
}

/// A block: its own title, its location and its notes. A block that takes its
/// title from its task is found through the task, and by its filters.
pub(in crate::engine) fn doc_of_block(b: &Block) -> SearchDoc {
    SearchDoc {
        kind: SearchKind::Block,
        id: *b.id.bytes(),
        title: b.title.clone().unwrap_or_default(),
        aux: b.location.clone().unwrap_or_default(),
        body: plain(b.notes.as_ref()),
    }
}

/// A place: its name. Where it is stays out of the index, and so does the
/// address the user wrote beside it.
pub(in crate::engine) fn doc_of_place(p: &Place) -> SearchDoc {
    SearchDoc {
        kind: SearchKind::Place,
        id: *p.id.bytes(),
        title: p.name.clone(),
        aux: String::new(),
        body: String::new(),
    }
}

/// An attachment: its filename, never its contents.
pub(in crate::engine) fn doc_of_attachment(a: &Attachment) -> SearchDoc {
    SearchDoc {
        kind: SearchKind::Attachment,
        id: *a.id.bytes(),
        title: a.filename.clone(),
        aux: String::new(),
        body: String::new(),
    }
}

/// A saved view: its name, and its filter's free text as body text.
pub(in crate::engine) fn doc_of_saved_view(v: &SavedView) -> SearchDoc {
    SearchDoc {
        kind: SearchKind::View,
        id: *v.id.bytes(),
        title: v.name.clone(),
        aux: String::new(),
        body: v.filter.text.clone(),
    }
}

/// Index a saved view.
pub(in crate::engine) fn index_saved_view(
    tx: &Transaction<'_>,
    v: &SavedView,
) -> rusqlite::Result<()> {
    index_doc(tx, &doc_of_saved_view(v))
}

/// `text` folded, cut to at most `max` bytes on a character boundary.
fn folded_prefix(text: &str, max: usize) -> String {
    let mut f = fold(text);
    if f.len() > max {
        let mut cut = max;
        while !f.is_char_boundary(cut) {
            cut -= 1;
        }
        f.truncate(cut);
    }
    f
}

/// Whether a background re-index is building `search_words_next`, and the
/// last doc it has copied into it.
fn reindex_cursor(tx: &Transaction<'_>) -> rusqlite::Result<Option<i64>> {
    tx.prepare(
        "SELECT reindex_cursor FROM search_meta
         WHERE id = 1 AND reindex_stemmed IS NOT NULL",
    )?
    .query_row([], |r| r.get(0))
    .optional()
}

fn doc_id(tx: &Transaction<'_>, kind: SearchKind, id: &[u8; 16]) -> rusqlite::Result<Option<i64>> {
    tx.prepare("SELECT doc FROM search_docs WHERE kind = ? AND id = ?")?
        .query_row(params![kind.as_str(), &id[..]], |r| r.get(0))
        .optional()
}

/// The text `rowid` is indexed under, as `(title, aux, body)`.
fn indexed_text(
    tx: &Transaction<'_>,
    rowid: i64,
) -> rusqlite::Result<Option<(String, String, String)>> {
    tx.prepare("SELECT title, aux, body FROM search_words WHERE rowid = ?")?
        .query_row([rowid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
}

/// Every word a typo is looked past in, over one entity's text.
fn words_of(text: Option<&(String, String, String)>) -> BTreeSet<TypoWord> {
    text.map_or_else(BTreeSet::new, |(title, aux, body)| {
        let mut words = typo_words(title);
        words.extend(typo_words(aux));
        words.extend(typo_words(body));
        words
    })
}

/// Count an entity's words again after its text changed from `was` to `now`.
/// A word already at none is left alone: the vocabulary of a vault indexed in
/// an older layout is empty until the next open writes it.
fn recount(
    tx: &Transaction<'_>,
    was: &BTreeSet<TypoWord>,
    now: &BTreeSet<TypoWord>,
) -> rusqlite::Result<()> {
    let mut fewer =
        tx.prepare("UPDATE search_terms SET docs = docs - 1 WHERE term = ? AND written = ?")?;
    let mut gone =
        tx.prepare("DELETE FROM search_terms WHERE term = ? AND written = ? AND docs <= 0")?;
    for word in was.difference(now) {
        fewer.execute([&word.folded, &word.written])?;
        gone.execute([&word.folded, &word.written])?;
    }
    let mut more = tx.prepare(
        "INSERT INTO search_terms (term, written, docs) VALUES (?, ?, 1)
         ON CONFLICT (term, written) DO UPDATE SET docs = docs + 1",
    )?;
    for word in now.difference(was) {
        more.execute([&word.folded, &word.written])?;
    }
    Ok(())
}

fn delete_text(tx: &Transaction<'_>, doc: i64, mirrored: bool) -> rusqlite::Result<()> {
    tx.prepare("DELETE FROM search_words WHERE rowid = ?")?
        .execute([doc])?;
    tx.prepare("DELETE FROM search_tri WHERE rowid = ?")?
        .execute([doc])?;
    if mirrored {
        tx.prepare("DELETE FROM search_words_next WHERE rowid = ?")?
            .execute([doc])?;
    }
    Ok(())
}

/// Write `doc` to both indexes, replacing what its entity had there. A write
/// that left the entity's text as it was, as completing a task does, writes
/// nothing.
pub(in crate::engine) fn index_doc(tx: &Transaction<'_>, doc: &SearchDoc) -> rusqlite::Result<()> {
    let cursor = reindex_cursor(tx)?;
    let text = Some((doc.title.clone(), doc.aux.clone(), doc.body.clone()));
    let rowid = if let Some(rowid) = doc_id(tx, doc.kind, &doc.id)? {
        let had = indexed_text(tx, rowid)?;
        if had == text {
            return Ok(());
        }
        recount(tx, &words_of(had.as_ref()), &words_of(text.as_ref()))?;
        delete_text(tx, rowid, cursor.is_some_and(|c| rowid <= c))?;
        rowid
    } else {
        tx.prepare("INSERT INTO search_docs (kind, id) VALUES (?, ?)")?
            .execute(params![doc.kind.as_str(), &doc.id[..]])?;
        let rowid = tx.last_insert_rowid();
        recount(tx, &BTreeSet::new(), &words_of(text.as_ref()))?;
        rowid
    };
    tx.prepare("INSERT INTO search_words (rowid, title, aux, body) VALUES (?, ?, ?, ?)")?
        .execute(params![rowid, doc.title, doc.aux, doc.body])?;
    tx.prepare("INSERT INTO search_tri (rowid, title, body) VALUES (?, ?, ?)")?
        .execute(params![
            rowid,
            fold(&doc.title),
            folded_prefix(&doc.body, TRIGRAM_BODY_BYTES)
        ])?;
    if cursor.is_some_and(|c| rowid <= c) {
        tx.prepare("INSERT INTO search_words_next (rowid, title, aux, body) VALUES (?, ?, ?, ?)")?
            .execute(params![rowid, doc.title, doc.aux, doc.body])?;
    }
    Ok(())
}

/// Remove an entity from both indexes. Idempotent.
pub(in crate::engine) fn unindex(
    tx: &Transaction<'_>,
    kind: SearchKind,
    id: &[u8; 16],
) -> rusqlite::Result<()> {
    if let Some(rowid) = doc_id(tx, kind, id)? {
        let cursor = reindex_cursor(tx)?;
        let had = indexed_text(tx, rowid)?;
        recount(tx, &words_of(had.as_ref()), &BTreeSet::new())?;
        delete_text(tx, rowid, cursor.is_some_and(|c| rowid <= c))?;
        tx.prepare("DELETE FROM search_docs WHERE doc = ?")?
            .execute([rowid])?;
    }
    Ok(())
}

/// Index a task, or remove it when it is tombstoned.
pub(in crate::engine) fn index_task(tx: &Transaction<'_>, t: &Task) -> rusqlite::Result<()> {
    if t.deleted {
        unindex(tx, SearchKind::Task, t.id.bytes())
    } else {
        index_doc(tx, &doc_of_task(tx, t)?)
    }
}

/// Index a stream, or remove it when it is tombstoned.
pub(in crate::engine) fn index_stream(tx: &Transaction<'_>, s: &Stream) -> rusqlite::Result<()> {
    if s.deleted {
        unindex(tx, SearchKind::Stream, s.id.bytes())
    } else {
        index_doc(tx, &doc_of_stream(s))
    }
}

/// Index a context, or remove it when it is tombstoned, and rewrite every
/// task carrying it, whose text holds its name.
pub(in crate::engine) fn index_context(tx: &Transaction<'_>, c: &Context) -> rusqlite::Result<()> {
    if c.deleted {
        unindex(tx, SearchKind::Context, c.id.bytes())?;
    } else {
        index_doc(tx, &doc_of_context(c))?;
    }
    reindex_tasks_of(tx, c.id.bytes())
}

/// Index a block, or remove it when it is tombstoned.
pub(in crate::engine) fn index_block(tx: &Transaction<'_>, b: &Block) -> rusqlite::Result<()> {
    if b.deleted {
        unindex(tx, SearchKind::Block, b.id.bytes())
    } else {
        index_doc(tx, &doc_of_block(b))
    }
}

/// Index a place, or remove it when it is tombstoned.
pub(in crate::engine) fn index_place(tx: &Transaction<'_>, p: &Place) -> rusqlite::Result<()> {
    if p.deleted {
        unindex(tx, SearchKind::Place, p.id.bytes())
    } else {
        index_doc(tx, &doc_of_place(p))
    }
}

/// Index an attachment, or remove it when it is tombstoned.
pub(in crate::engine) fn index_attachment(
    tx: &Transaction<'_>,
    a: &Attachment,
) -> rusqlite::Result<()> {
    if a.deleted {
        unindex(tx, SearchKind::Attachment, a.id.bytes())
    } else {
        index_doc(tx, &doc_of_attachment(a))
    }
}

/// Rewrite the index rows of every task carrying `context`, from their
/// rows: its name is part of their text.
pub(in crate::engine) fn reindex_tasks_of(
    tx: &Transaction<'_>,
    context: &[u8; 16],
) -> rusqlite::Result<()> {
    let tasks: Vec<Vec<u8>> = {
        let mut stmt =
            tx.prepare("SELECT task_id FROM task_contexts WHERE context_id = ? ORDER BY 1")?;
        let rows = stmt.query_map(params![&context[..]], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for raw in tasks {
        reindex_task_row(tx, &blob16(&raw))?;
    }
    Ok(())
}

/// Rewrite one task's index rows from its row.
pub(in crate::engine) fn reindex_task_row(
    tx: &Transaction<'_>,
    id: &[u8; 16],
) -> rusqlite::Result<()> {
    match read_task(tx, id).map_err(to_sql)? {
        Some(t) => index_task(tx, &t),
        None => unindex(tx, SearchKind::Task, id),
    }
}

fn ids(tx: &Transaction<'_>, sql: &str) -> rusqlite::Result<Vec<[u8; 16]>> {
    let mut stmt = tx.prepare(sql)?;
    let rows = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
    rows.map(|r| r.map(|raw| blob16(&raw))).collect()
}

/// Index every entity row into the emptied indexes, and return how many
/// docs it wrote. What the fold would write for the same rows: every live
/// entity of an indexed kind, and no placeholder stream, which no op wrote
/// and so no fold indexed. `engine::search` empties and re-creates the
/// indexes first; it owns their layout.
pub(in crate::engine) fn index_all_rows(tx: &Transaction<'_>) -> Result<u64, EngineError> {
    let mut n = 0u64;
    for id in ids(tx, "SELECT id FROM tasks WHERE deleted = 0 ORDER BY id")? {
        if let Some(t) = read_task(tx, &id)? {
            index_task(tx, &t)?;
            n += 1;
        }
    }
    for id in ids(tx, "SELECT id FROM blocks WHERE deleted = 0 ORDER BY id")? {
        if let Some(b) = read_block(tx, &id)? {
            index_block(tx, &b)?;
            n += 1;
        }
    }
    for id in ids(
        tx,
        "SELECT stream_id FROM streams
         WHERE deleted = 0 AND lww_device IS NOT NULL ORDER BY stream_id",
    )? {
        if let Some(s) = read_stream(tx, &id)? {
            index_stream(tx, &s)?;
            n += 1;
        }
    }
    for id in ids(tx, "SELECT id FROM contexts WHERE deleted = 0 ORDER BY id")? {
        if let Some(c) = read_context(tx, &id)? {
            index_doc(tx, &doc_of_context(&c))?;
            n += 1;
        }
    }
    for id in ids(
        tx,
        "SELECT id FROM attachments WHERE deleted = 0 ORDER BY id",
    )? {
        if let Some(a) = read_attachment(tx, &id)? {
            index_attachment(tx, &a)?;
            n += 1;
        }
    }
    for v in crate::engine::saved_view::read_saved_views(tx)? {
        index_saved_view(tx, &v)?;
        n += 1;
    }
    for p in crate::engine::place::read_places(tx)? {
        index_place(tx, &p)?;
        n += 1;
    }
    Ok(n)
}
