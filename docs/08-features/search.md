---
status: accepted
---

# Search (Feature)

One field that finds anything in the vault by name or text, narrows by
structure, and behaves the same on every device.
[ADR-0052](../11-adr/0052-search-v2.md) is the decision (it amends
[ADR-0008](../11-adr/0008-search-strategy.md)); this page is the contract. The
cryptographic side — the index lives inside the SQLCipher vault and never
leaves the device — is in
[`../03-crypto/encrypted-search.md`](../03-crypto/encrypted-search.md).
[#345](https://github.com/justin13888/Sunrise/issues/345) builds it.

> **Status: built.** Both indexes, the parser, the grouped and highlighted
> results, the content-language re-index, the CLI and the Apple search view
> (groups, highlights, ⌘S, operator autocomplete and the scope token) ship;
> §[What is built](#what-is-built) says how, and where the build differs from
> this page. The Apple client saves a search to its saved-view store until it
> switches to the `SavedView` entity
> ([#341](https://github.com/justin13888/Sunrise/issues/341)).
>
> **Not built:** no figure has been measured on a phone
> ([#1502](https://github.com/justin13888/Sunrise/issues/1502)).

## What is indexed

| Kind | Indexed text | Opens |
|---|---|---|
| Task | title, body (plain text), context names | the task |
| Note | plain-text projection of the `NoteBody` | the note's parent |
| Stream | name, description | the stream |
| Block | title, notes, location | the block in the calendar |
| Context | name | the context's list |
| Attachment | filename | the parent, with the attachment selected |
| Place | name | the place's task list |
| Saved view | name | the view |
| Calendar event | title, location ([ADR-0049](../11-adr/0049-calendar-integrations-per-device-oauth.md)) | the event in the calendar |
| Person | display name | the person |

Routines are found through the tasks they generate and by `is:recurring`.
Attachment *contents* are never indexed.

## Two indexes

| Index | Tokenizer | Covers | Used for |
|---|---|---|---|
| Words (`search_words`) | `unicode61 remove_diacritics 2`, with `porter` only when the vault's content language is English | every indexed field in full | ranking, word and prefix matches, stemming |
| Trigrams (`search_tri`) | `trigram`, over text the core normalizes first (NFKD, combining marks removed, case-folded) | titles and names in full; bodies and notes up to their first 4 KiB | CJK, substrings |

Both live in the vault database, are written in the transaction that applies
the op, and drop a row on its tombstone. A free-text term matches a row if
either index matches it, or if a word one mistake away from it does
(§[Typos](#typos)). §[Ranking](#ranking) says in what order.

A term of one or two characters that contains CJK cannot use the trigram
index. It runs a bounded `LIKE` scan over titles and names only, capped at the
first 500 matches.

## Typos

A word typed with one mistake finds the word that was meant: `pasport`,
`passporrt`, `passpirt` and `passprot` all find `passport`.

- One mistake is a letter left out, added or changed, or two neighbouring
  letters swapped.
- Only a **bare word** is corrected. A quoted phrase is exact, and a negated
  word hides only what it names.
- The word meant has at least **five** letters, and at most 32. A shorter one
  is a mistake away from too many others. A typed word of four letters, which
  may be five with one left out, is corrected only when it finds nothing as it
  stands.
- A word with a digit or a CJK character in it is never corrected.
- A corrected hit **always ranks below** every hit that matches what was typed,
  substrings included, and highlights mark the word that was found.

What a word is compared with is the vault's own vocabulary, `search_terms`:
every distinct word of 5 to 32 letters in the indexed text, folded and not
stemmed, in each way it is written, with a count of the entities holding it so.
The comparison is with the folded word and the lookup with the written one,
because the word index drops a diacritic from a Latin letter only: `настрйка`
is one mistake from `настроика`, and finds `Настройка`. It is kept in the
transaction that writes the indexes, and a word leaves with the last entity
that holds it.
A query reads it once, and takes at most 64 corrections per word.

## Ranking

Within a group, hits are ordered by, in turn:

1. everything that matches as typed, then what only a corrected word reaches;
2. more of the query's words matched by the word index, a substring counting
   for less than a word;
3. more of them matched whole rather than as the start of a word being typed;
4. the text match itself: `bm25` with column weights title and name 10, location
   and filename 5, body 1;
5. open tasks before done and cancelled ones;
6. the most recently changed.

`bm25` differs in some late decimal for almost any two rows, so it is compared
in **tenths of the group's best score**. Within a tenth the text match counts
as equal and 5 and 6 decide, so a title a word longer does not put a task
finished last year above an open one. A query with no text to match (`#work`) is
ordered by 5 and 6 alone.

## Query language

Parsed in Rust by `sunrise_domain::search::parse`, which is **total**: every
string parses. What it cannot read as an operator it reads as text, and it
reports why with a `ParseNotice` (shown as a subtle underline in the field).

### Grammar

```ebnf
query     = [ ws ] [ and_expr ] [ ws ] ;
and_expr  = or_expr { ws or_expr } ;                 (* juxtaposition is AND *)
or_expr   = unary { ws "OR" ws unary } ;             (* OR binds tighter than AND *)
unary     = [ "-" ] atom ;                           (* "-" negates *)
atom      = "(" [ ws ] and_expr [ ws ] ")"
          | filter | shorthand | phrase | term ;
filter    = key cmp value ;
key       = "stream" | "context" | "state" | "kind" | "is" | "has"
          | "priority" | "planned" | "target" | "hard" | "due"
          | "created" | "done" | "place" ;
cmp       = ":" | "<" | "<=" | ">" | ">=" ;
value     = quoted | bare | date ".." date | bare { "," bare } ;
shorthand = "#" name | "@" name | "!" digit ;         (* = stream: / context: / priority: *)
phrase    = quoted ;
quoted    = '"' { any char except '"' } '"' ;
term      = bare ;
bare      = 1*( any char except ws, '"', "(", ")" ) ;
```

- `OR` is an operator only in capitals. `a b OR c` means `a AND (b OR c)`.
- Limits: 1024 characters of query text (what the terms, phrases and
  operators spell, each operator in its canonical form), 32 clauses, nesting
  depth 8. Past the clause or depth limit, the rest of the input is read as one
  phrase; past the text limit it is left out. A notice says which. Counting
  the text rather than the raw input is what keeps the canonical text, which
  can be a few characters longer than what was typed, reading back as the same
  query.
- An unknown key (`colour:red`) is text, not an error.
- While typing, the last bare term also matches as the start of a word
  (`pass` finds `passport` by word, and `s` and `sl` find `sleep`, which no
  trigram reaches under three characters). A hit that holds the whole word
  ranks above one that only starts with it. Saved searches and the CLI do not
  add the prefix.

### Operators

| Operator | Matches | Example |
|---|---|---|
| `stream:` / `#` | tasks and blocks in that stream **or any stream nested under it** | `#work deploy`, `stream:"Side project"` |
| `context:` / `@` | tasks carrying that context | `@errands milk` |
| `state:` | task state: `todo`, `in_progress`, `done`, `cancelled`, or `open` (= `todo` or `in_progress`) | `state:done retro` |
| `kind:` | restrict to kinds: `task`, `note`, `stream`, `block`, `context`, `attachment`, `place`, `view`, `event`, `person` | `kind:note,task budget` |
| `is:` | `late` (soft or hard), `late-hard`, `stale`, `blocked`, `recurring`, `unplanned` (no `planned_at`, deadlines allowed; the Unplanned lane in [`planning-views.md`](./planning-views.md) §Unplanned applies the date rule of `is:unplanned -has:deadline`), `inbox` (no stream and untriaged), `fixed`, `flexible` (blocks) | `is:late #work` |
| `has:` | `attachment`, `note`, `estimate`, `deadline`, `place`, `dependency` | `has:attachment invoice` |
| `priority:` / `!` | priority 1–5, the capture syntax's scale; comparators allowed | `!1`, `priority<=2` |
| `planned` | `planned_at` | `planned:today`, `planned<tomorrow` |
| `target` | `target_at` (soft deadline) | `target:this-week` |
| `hard` | `hard_due_at` (hard deadline) | `hard<+3d` |
| `due` | the earlier of `target_at` and `hard_due_at` | `due<friday` |
| `created`, `done` | `created_at`, `completed_at` | `done:last-week` |
| `place:` | tasks requiring that Place ([ADR-0051](../11-adr/0051-places.md)), by name, or by its `plc_…` reference | `place:office` |
| `-` | negation of any atom | `-@waiting`, `-"draft"` |
| `"…"` | exact phrase | `"quarterly report"` |
| `OR` | either side | `@home OR @errands` |

Deadline and state names come from
[ADR-0047](../11-adr/0047-deadlines-and-lateness.md); `is:late` and `is:stale`
read the same `lateness` function the triage queue reads, so search and triage
never disagree.

**Names** resolve case-insensitively: an exact name wins, then a unique prefix.
A name that resolves to nothing matches nothing and raises a notice ("No stream
named ‘wrok’"); it is not reinterpreted as text. Several values separated by
commas are OR'd (`context:home,errands`).

**Dates** resolve in the reader's zone at query time, with the week starting on
the `week_start` preference ([ADR-0050](../11-adr/0050-preferences-and-day-schedule.md)):

| Value | Means |
|---|---|
| `today`, `tomorrow`, `yesterday` | that civil day |
| `mon` … `sun`, or `monday` … `sunday` | the next such day, today included |
| `this-week`, `next-week`, `last-week`, `this-month`, `next-month`, `last-month` | that period |
| `+3d`, `-2w`, `+1m` | today plus or minus days, weeks or months |
| `2026-10-01`, `2026-10` | that day or month |
| `a..b` | from the start of `a` to the end of `b` |

With `:` a date value means "within that day or period"; `<` means before its
start, `>` after its end, and `<=`/`>=` include it. A task whose deadline is
`Floating` or `AllDay` is compared as a civil date in the reader's zone
([`../10-cross-cutting/time.md`](../10-cross-cutting/time.md)), never through
the UTC-as-civil index.

Keywords are ASCII English on every locale. The field autocompletes keys, values
and names, and each suggestion carries a localized description.

## Results

```rust
pub struct SearchResults {
    pub groups: Vec<SearchGroup>,     // fixed kind order; empty groups omitted
    pub notices: Vec<ParseNotice>,
    pub canonical: String,            // Display of the parsed query
}

pub struct SearchGroup {
    pub kind: SearchKind,
    pub hits: Vec<SearchHit>,         // up to the per-group limit, by rank
    pub total: u32,                   // before the limit
}

pub struct SearchHit {
    pub entity: EntityRef,
    pub opens: EntityRef,             // what activating the hit opens
    pub title: Highlighted,
    pub snippet: Option<Highlighted>, // ≤ 160 scalars around the first body match
}

pub struct Highlighted {
    pub text: String,
    pub ranges: Vec<(u32, u32)>,      // Unicode-scalar offsets, half-open
}
```

- **Group order is fixed**: Tasks, Notes, Calendar events, Blocks, Streams,
  Contexts, Places, Attachments, Saved views, People. A fixed order builds
  muscle memory; ranking reorders hits within a group, never the groups.
- **Per-group limit**: 50 tasks and 10 of every other kind, each with "Show all
  N" which re-runs the query with `kind:` set.
- **Highlights** are computed in Rust. Clients draw `ranges`; they never
  re-tokenize.

## Scope

Search is always over the whole vault, and scope is just an operator. Invoked
from a view, the field is prefilled with that view's scope as an editable token
(from a stream, `#work `; from a context, `@errands `), which one Backspace
removes. `⌘K` opens the field empty; `⌘F` keeps the current query.

## Saved searches

`⌘S` in the search view saves the query as a `SavedView` ([#341](https://github.com/justin13888/Sunrise/issues/341)) whose spec
is:

```rust
ViewSpec::Search { query: String /* canonical text */, grammar_v: u16 }
```

The result is recomputed on each device. Because the tokenizer follows the
vault's content language and not the device's, a saved search returns the same
hits on every device that holds the same data. A device with an older grammar
parses what it knows and reads the rest as text.

## Content language and re-indexing

The tokenizer is chosen by the synced preference `search.content_language`
([ADR-0050](../11-adr/0050-preferences-and-day-schedule.md)). Both indexes are
rebuilt, in the background, when:

- the content language changes;
- the index schema version stored in the vault differs from the build's;
- an integrity check on the index tables fails.

A rebuild streams entity rows in batches of 500, each its own transaction, into
shadow tables, then swaps them in one transaction. Search keeps answering from
the old index until the swap, and Settings shows progress. A rebuild is
resumable after a crash.

As built, a change of content language changes only whether the word index
stems, and the trigram index does not depend on it, so the re-index copies the
word index's own stored text, batch by batch, into a shadow word index with
the new tokenizer, and swaps it in (`Core::reindex_search`). A write to a doc
the copy has passed is made to both. A client that keeps a vault open calls
`Core::start_search_upkeep` once: the core then re-indexes whenever a
preference changes, set on this device or applied from another, and at the
start for one that changed while it was closed. No client shows its progress. A layout change (`search_meta.index_v`)
is the other case: the indexes are written from the entity rows at open, in
one transaction, because there is no old index worth answering from. The
integrity-check trigger is not built.

## Beside a capture

A search runs on a **read-only connection of its own**
(`crates/sunrise-core/src/core/search.rs`), opened by the first one. The
vault has one read-write connection, and a commit waits for whatever holds it;
on that connection a slow search over a large vault would hold up the capture
of a task. In WAL mode a reader and a writer do not wait for each other. A
search reads the vault as its last commit left it, the caller's own writes
included. Where a second connection cannot be opened, in the browser and in a
snapshot's view, a search shares the one there is.

A snapshot an older build took is read through a migrated temporary copy
([`../04-storage/snapshots.md`](../04-storage/snapshots.md) §Opening one
read-only), whose indexes are in that build's layout. The view's first search
writes them again in the copy, so it finds what a search of the vault would,
and takes as long as the first open after an upgrade does.

## Performance and memory

Budgets live in
[`../10-cross-cutting/performance-budgets.md`](../10-cross-cutting/performance-budgets.md)
§Search: p95 ≤ 100 ms over 10k tasks and ≤ 250 ms over 100k, and the index's
resident memory counts against each platform's ceiling (iOS 200 MB). The
Criterion bench (`crates/sunrise-bench/benches/fts.rs`) measures both vault
sizes with notes, blocks and streams in proportion (no build has calendar
events yet), prints the p95 over a mix of query shapes, the index's bytes and
the peak RSS beside Criterion's own numbers, and fails when that p95 is over
the budget. The nightly run does so at 10k tasks, and holds
`fts_query_10k_p99_ms` to a limit of its own. The measured numbers are in the
budget page.

Phone constraints this design respects:

- The rebuild's working set is bounded by its batch, not by vault size.
- App extensions (share sheet, widgets), whose memory limits are far below the
  app's, never open the search index.
- SQLite's page cache is not raised for search. The search connection has a
  cache of its own at the default size, 2 MB at most, and none until the first
  search.

## Honest limits

- **One mistake, in a word of five letters or more** (§[Typos](#typos)). Two
  mistakes find nothing, nor does a mistake in the middle of a longer word that
  was typed only in part.
- **No search inside attachments.** Filenames only.
- **No semantic search.**
- **No stemming outside English.**
- **Past 4 KiB, a body is found by whole words only**, not by substring.
- **One- and two-character CJK terms** search titles and names, not bodies.
- **Nothing across users.** A shared stream is searchable only in the copy this
  device holds.

## Privacy

- Search runs locally. No query string leaves the device, and no relay route
  takes one.
- Search history is not persisted. A saved search is persisted because the user
  saved it, and it syncs encrypted like any other entity.

## Clients

Every client of a device class offers the same search surface.

- **Desktop:** the grouped result list with highlights; ↑/↓ step through hits
  across groups, ⌘↓/⌘↑ jump between groups, Return opens, ⌘Return opens in a
  new window where the platform has windows. Operator autocomplete. ⌘S saves.
  Every action shows its shortcut hint ([`keyboard.md`](./keyboard.md)).
- **Phone and tablet:** the same groups, with "Show all" per group; the
  keyboard's search key submits; a hardware keyboard gets the desktop bindings.
  On a phone the Search tab opens without the keyboard, which would cover the
  tab bar: a tap on the field, or ⌘F or ⌘K, brings it.
- **CLI:** `sunrise search <query>` prints groups in the same order, one line
  per hit, with `--kind` and `--json`.

Empty, loading and error states follow the three-state contract in
[`../07-clients/shared-ui-system.md`](../07-clients/shared-ui-system.md#three-state-view-contract).
The empty state names the operators most likely to help ("Try `#stream` or
`is:late`").

## What is built

- **Indexes** (migration 0040): `search_docs` names each indexed entity once
  by `(kind, id)`, and its `doc` is the rowid of its row in `search_words`
  (columns `title`, `aux`, `body`, weighted 10, 5, 1) and `search_tri`
  (`title`, `body`, folded). `aux` holds a task's context names. Both are
  projections, as is `search_terms` (migration 0063), the vocabulary typos are
  corrected to: the fold's row writers in
  `crates/sunrise-core/src/engine/merge/rows/search.rs` write them in the
  transaction that applies the op, a tombstone removes the entity's row, and
  a projection rebuild clears and refolds them. `search_meta`, the record of
  how they were built, is source.
- **Kinds indexed:** tasks (title, context names, the note's plain text),
  streams (name, description), contexts (name, description), blocks (their own
  title, location and notes; a block that takes its title from its task is
  found through the task), attachments (filename), places (name, not the
  address) and saved views (name). Notes are indexed as the plain text of the
  task's or stream's `NoteBody`; a standalone `Note` entity has no projection
  in this build, so there is no Notes group. Calendar events and people have no entity to index yet;
  `kind:` accepts their names and finds nothing.
- **Parser:** `sunrise_domain::search::parse`, total, with
  `parse(display(q)) == q` held by property tests
  (`crates/sunrise-domain/tests/search_proptest.rs`). Unknown operators,
  values an operator does not take, unbalanced quotes and parentheses, and
  anything past a limit become text, with a notice.
- **Query:** `Query::SearchGrouped { text, now_ms, prefix, per_group }` returns
  `QueryResult::Search(SearchResults)`, and
  `Query::Search { text, limit, prefix }` answers the Tasks group of the same query as `QueryResult::Tasks`. Every
  operator evaluates. `is:fixed` and `is:flexible` read what a block is acted
  on as, so an imported event is fixed. `has:place` holds for a requirement on
  a place since deleted; `place:` names live places only.
  `is:late`, `is:late-hard` and `is:stale` read each task's lateness through
  `sunrise_domain::lateness` for the reader at the query's `now_ms`, with the
  day schedule and the `stale_after_days` preference
  (`crates/sunrise-core/src/engine/search.rs#lateness_of`, #334); `target:`
  reads `target_at`, `hard:` `hard_due_at`, and `due:` the earlier of the two
  deadlines' days. The date operators name calendar dates, so they compare
  civil days in the reader's zone. A hostile query never reaches FTS5
  unquoted, which a property test holds against a real index.
- **CLI:** `sunrise search [--kind <k>[,<k>…]] [--all] <query>...` prints the
  groups in order with a "… N more" line, notices on stderr, and with `--json`
  the grouped document ([`../07-clients/overview.md`](../07-clients/overview.md)
  §JSON output). It runs the content-language re-index first when one is due.
- **UniFFI:** `CoreQuery::SearchGrouped`, `CoreQueryResult::Search` and
  `SunriseCore::reindex_search`, added beside what was there.
- **Autocomplete and scope:** `sunrise_domain::search::complete` reads the
  word at the end of the field and returns each way to finish it as the
  whole field after accepting it: keys, the values of `state:`, `kind:`,
  `is:`, `has:` and `priority`, the date words, and stream and context names
  after `#`, `@`, `stream:` and `context:`, at most 8. Offsets, absolute
  dates and place names are typed, not suggested. `scope_token` spells the
  token a stream's or a context's list prefills. Both cross the seam as
  `search_completions` and `search_scope_token`, beside `search_kind_keyword`.
- **Apple clients:** `SearchView` and `SearchModel` (macOS and iOS share
  them) draw the Tasks group as the same task rows as every list, from
  `Query::Search`, with each title's ranges marked, then every other group
  from `Query::SearchGrouped` in the fixed order, titles and snippets
  highlighted, with "Show all N" appending `kind:` and lifting the limit to
  500. Both queries run with the typing prefix, so the rows and the
  groups answer the same query and `sl` finds `sleep` in both. When no
  task matches and another group has hits, the task rows and their empty state give way to the groups.
  Activating a stream or a context opens its list, a place the open tasks
  that need it, and a saved view its own rows (`Query::SavedView`), or its
  screen when it is of one that holds no list, such as the calendar; any
  other hit is revealed where it lives, as a `sunrise://entity/` link is. The field autocompletes, with a localized description per
  suggestion; Tab takes the first. ⌘S saves the canonical text as a saved
  search in the client's saved-view store (`views.toml`, which the Views
  menu reads and the one-time import carries into the `SavedView` entity),
  and recalling it puts the query back in the field. ⌘F from a stream's or
  a context's list prefills its scope token, which one Backspace on the
  bare token removes; ⌘K starts empty. Not built here: ↑/↓ across groups
  (the row keys stay on the task rows; other hits are reached with Tab),
  ⌘Return, the notice underline in the field, and the re-index progress in
  Settings.
- **Bench:** `crates/sunrise-bench/benches/fts.rs` (§Performance and memory).
