//! `import tasks <path|->`: create or update one task per row of a JSONL or
//! CSV file (`docs/07-clients/importing.md`).
//!
//! Every decision is [`sunrise_cli::import`]'s; this reads the file and the
//! vault, and writes what it says. Nothing is written until every row has
//! been read, resolved and compared, so a file with one bad row imports
//! nothing. The writes are not recorded in the undo history: an import is
//! hundreds of writes, and `sunrise undo` stepping back through them one row
//! at a time would undo nothing a user means by "undo the import". A re-import
//! of a corrected file is the way back.

use std::collections::BTreeMap;
use std::io::Read as _;

use sunrise_cli::i18n::strings;
use sunrise_cli::import::{
    self, Entry, Format, Homes, Lookup, Outcome, Problem, Refusal, Report, Row,
};
use sunrise_core::{Command, CoreError, EngineError, Query, QueryResult};
use sunrise_domain::{ContextDraft, StreamDraft, Task, TaskPatch, TaskState};
use sunrise_id::{EntityKind, EntityRef};

use super::{context_names, flag_value, has, positionals, stream_names, Archived, CmdResult, Ctx};

/// What `--create-missing` made: each new stream or context by kind and
/// folded name.
type Made = BTreeMap<(EntityKind, String), EntityRef>;

/// A name as two rows that mean the same stream or context compare it.
fn fold(name: &str) -> String {
    name.trim().to_lowercase()
}

/// A stream or context a row names, before the vault is written.
#[derive(Clone)]
enum Named {
    /// One the vault holds.
    Id(EntityRef),
    /// One `--create-missing` makes, by this name.
    New(String),
}

/// What one row will do.
enum Plan {
    /// Create it, then complete it when `done`.
    Create,
    /// Update the task it made, read here.
    Update(Box<Task>),
}

/// A row that passed, with where it files its task.
struct Planned {
    row: Row,
    id: EntityRef,
    stream: Option<Named>,
    contexts: Option<Vec<Named>>,
    plan: Plan,
}

/// `import tasks <path|-> [--format jsonl|csv] [--source <name>]
/// [--create-missing] [--dry-run]`.
pub(super) async fn import(ctx: &Ctx<'_>, rest: &[String]) -> CmdResult {
    const FLAGS: &[&str] = &["--format", "--source"];
    const SWITCHES: &[&str] = &["--create-missing", "--dry-run"];
    let words = positionals(rest, FLAGS, SWITCHES);
    let [what, path] = words.as_slice() else {
        return Err(strings::import::usage().into());
    };
    if what != "tasks" {
        return Err(strings::import::usage().into());
    }
    let format = match flag_value(rest, "--format") {
        Some(f) => Format::named(&f).ok_or_else(|| strings::import::not_a_format(&f))?,
        None => Format::of_path(path).ok_or_else(|| strings::import::unknown_format(path))?,
    };
    let source = flag_value(rest, "--source").unwrap_or_else(|| import::DEFAULT_SOURCE.into());
    if source.trim().is_empty() {
        return Err(strings::import::empty_source().into());
    }
    let create_missing = has(rest, "--create-missing");
    let dry_run = has(rest, "--dry-run");

    let text = read_input(path)?;
    let (rows, refused) = import::parse(&text, format);
    let mut report = Report {
        source: source.clone(),
        dry_run,
        applied: false,
        created_streams: Vec::new(),
        created_contexts: Vec::new(),
        entries: refused.into_iter().map(refused_entry).collect(),
    };

    let streams = stream_names(ctx.core, Archived::Exclude).await?;
    let contexts = context_names(ctx.core, Archived::Exclude).await?;
    // What `--create-missing` makes, by folded name: "Home" and "home" in two
    // rows are one stream, spelled as the first row spells it.
    let mut new_streams: BTreeMap<String, String> = BTreeMap::new();
    let mut new_contexts: BTreeMap<String, String> = BTreeMap::new();
    let mut planned = Vec::new();
    for row in rows {
        match plan_row(ctx, &source, row, &streams, &contexts, create_missing).await? {
            Ok(p) => {
                if let Some(Named::New(name)) = &p.stream {
                    new_streams
                        .entry(fold(name))
                        .or_insert_with(|| name.clone());
                }
                for c in p.contexts.iter().flatten() {
                    if let Named::New(name) = c {
                        new_contexts
                            .entry(fold(name))
                            .or_insert_with(|| name.clone());
                    }
                }
                planned.push(p);
            }
            Err(entry) => report.entries.push(entry),
        }
    }
    report.created_streams = new_streams.values().cloned().collect();
    report.created_contexts = new_contexts.values().cloned().collect();

    let any_refused = report.counts()[3] > 0;
    if dry_run || any_refused {
        for p in &planned {
            report.entries.push(entry(p, outcome_before_write(p)));
        }
        return finish(ctx, report);
    }

    // Every row passed: make what is missing, then write the rows.
    let mut made: Made = BTreeMap::new();
    for (key, name) in &new_streams {
        let draft = StreamDraft {
            name: name.clone(),
            ..StreamDraft::default()
        };
        let res = ctx.core.submit(Command::CreateStream(draft)).await?;
        eprintln!("{}", strings::import::created_stream(name));
        made.insert((EntityKind::Stream, key.clone()), res.entity);
    }
    for (key, name) in &new_contexts {
        let draft = ContextDraft {
            name: name.clone(),
            description: None,
        };
        let res = ctx.core.submit(Command::CreateContext(draft)).await?;
        eprintln!("{}", strings::import::created_context(name));
        made.insert((EntityKind::Context, key.clone()), res.entity);
    }
    report.applied = true;
    for p in &planned {
        let outcome = match write_row(ctx, &source, p, &made).await {
            Ok(o) => o,
            Err(e) => Outcome::Refused(Problem::Write(e.to_string())),
        };
        report.entries.push(entry(p, outcome));
    }
    finish(ctx, report)
}

/// The file's text, or stdin's for `-`.
fn read_input(path: &str) -> CmdResult<String> {
    if path == "-" {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        return Ok(buf);
    }
    std::fs::read_to_string(path)
        .map_err(|e| strings::import::unreadable_file(path, &e.to_string()).into())
}

fn refused_entry(r: Refusal) -> Entry {
    Entry {
        line: r.line,
        external_id: r.external_id,
        id: None,
        title: None,
        outcome: Outcome::Refused(r.problem),
    }
}

fn entry(p: &Planned, outcome: Outcome) -> Entry {
    Entry {
        line: p.row.line,
        external_id: Some(p.row.external_id.clone()),
        id: Some(p.id),
        title: Some(p.row.title.clone()),
        outcome,
    }
}

/// Resolve a row's names and read the task it maps onto. The outer error is
/// the vault's; the inner one is the row's refusal.
async fn plan_row(
    ctx: &Ctx<'_>,
    source: &str,
    row: Row,
    streams: &[(EntityRef, String)],
    contexts: &[(EntityRef, String)],
    create_missing: bool,
) -> CmdResult<Result<Planned, Entry>> {
    let id = sunrise_domain::imported_task_id(source, &row.external_id);
    let refuse = |row: &Row, problem| Entry {
        line: row.line,
        external_id: Some(row.external_id.clone()),
        id: Some(id),
        title: Some(row.title.clone()),
        outcome: Outcome::Refused(problem),
    };
    let resolve = |typed: &str, kind: EntityKind| -> Result<Named, Problem> {
        // `none`, `no-stream` or `-` is no stream, as everywhere a command
        // takes one (ADR-0046); `inbox` is the alias `stream_names` lists.
        if kind == EntityKind::Stream && super::names_no_stream(typed.trim()) {
            return Ok(Named::Id(sunrise_domain::inbox_stream_ref()));
        }
        let rows = if kind == EntityKind::Stream {
            streams
        } else {
            contexts
        };
        match import::lookup(typed, rows, kind) {
            Lookup::Found(id) => Ok(Named::Id(id)),
            Lookup::Ambiguous => Err(Problem::Ambiguous(typed.to_owned())),
            Lookup::Missing if create_missing => {
                let name = typed.trim().to_owned();
                let valid = if kind == EntityKind::Stream {
                    StreamDraft {
                        name: name.clone(),
                        ..StreamDraft::default()
                    }
                    .validate()
                } else {
                    ContextDraft {
                        name: name.clone(),
                        description: None,
                    }
                    .validate()
                };
                valid
                    .map(|()| Named::New(name))
                    .map_err(|_| Problem::BadName(typed.to_owned()))
            }
            Lookup::Missing if kind == EntityKind::Stream => {
                Err(Problem::UnknownStream(typed.to_owned()))
            }
            Lookup::Missing => Err(Problem::UnknownContext(typed.to_owned())),
        }
    };
    let stream = match row
        .stream
        .as_deref()
        .map(|s| resolve(s, EntityKind::Stream))
    {
        Some(Err(p)) => return Ok(Err(refuse(&row, p))),
        Some(Ok(n)) => Some(n),
        None => None,
    };
    let contexts = if row.contexts.is_empty() {
        None
    } else {
        let mut out = Vec::new();
        for c in &row.contexts {
            match resolve(c, EntityKind::Context) {
                Ok(n) => out.push(n),
                Err(p) => return Ok(Err(refuse(&row, p))),
            }
        }
        Some(out)
    };
    let plan = match ctx.core.query(Query::EntityById(id)).await {
        Ok(QueryResult::Task(t)) if t.deleted => {
            return Ok(Err(refuse(&row, Problem::Deleted(id))));
        }
        Ok(QueryResult::Task(t)) => Plan::Update(t),
        Err(CoreError::Engine(EngineError::NotFound(_))) => Plan::Create,
        Ok(_) => return Err(strings::general::unexpected_result().into()),
        Err(e) => return Err(e.into()),
    };
    Ok(Ok(Planned {
        row,
        id,
        stream,
        contexts,
        plan,
    }))
}

/// The row's homes with every name resolved; `made` holds the ids of what
/// `--create-missing` made. A name still unknown is left unstated, which only
/// a dry run reaches.
fn homes(p: &Planned, made: &Made) -> Homes {
    let id_of = |n: &Named, kind| match n {
        Named::Id(id) => Some(*id),
        Named::New(name) => made.get(&(kind, fold(name))).copied(),
    };
    Homes {
        stream: p
            .stream
            .as_ref()
            .and_then(|n| id_of(n, EntityKind::Stream))
            .map(|id| sunrise_domain::home_stream(Some(id))),
        contexts: p.contexts.as_ref().map(|cs| {
            cs.iter()
                .filter_map(|c| id_of(c, EntityKind::Context))
                .collect()
        }),
    }
}

/// What a row would do, before anything is created: a name `--create-missing`
/// has yet to make is a change to the field that names it.
fn outcome_before_write(p: &Planned) -> Outcome {
    let Plan::Update(t) = &p.plan else {
        return Outcome::Created;
    };
    let mut fields = import::changed(&import::patch(&p.row, &homes(p, &BTreeMap::new()), t));
    let pending = |n: &Named| matches!(n, Named::New(_));
    if p.stream.as_ref().is_some_and(pending) && !fields.contains(&"stream") {
        fields.push("stream");
    }
    if p.contexts.iter().flatten().any(pending) && !fields.contains(&"contexts") {
        fields.push("contexts");
    }
    if fields.is_empty() {
        Outcome::Unchanged
    } else {
        Outcome::Updated(fields)
    }
}

/// Write one row.
async fn write_row(
    ctx: &Ctx<'_>,
    source: &str,
    p: &Planned,
    made: &Made,
) -> Result<Outcome, CoreError> {
    let homes = homes(p, made);
    match &p.plan {
        Plan::Create => {
            let cmd = Command::ImportTask {
                source: source.to_owned(),
                external_id: p.row.external_id.clone(),
                draft: import::draft(&p.row, &homes),
            };
            ctx.core.submit(cmd).await?;
            if p.row.done == Some(true) {
                let patch = TaskPatch {
                    state: Some(TaskState::Done),
                    ..TaskPatch::default()
                };
                let cmd = Command::UpdateTask { id: p.id, patch };
                ctx.core.submit(cmd).await?;
            }
            Ok(Outcome::Created)
        }
        Plan::Update(t) => {
            let patch = import::patch(&p.row, &homes, t);
            let fields = import::changed(&patch);
            if fields.is_empty() {
                return Ok(Outcome::Unchanged);
            }
            ctx.core
                .submit(Command::UpdateTask { id: p.id, patch })
                .await?;
            Ok(Outcome::Updated(fields))
        }
    }
}

/// Print the report, and fail when a row was refused.
fn finish(ctx: &Ctx<'_>, mut report: Report) -> CmdResult {
    report.entries.sort_by_key(|e| e.line);
    if ctx.json {
        sunrise_cli::json::print(&report.to_json());
    } else {
        for line in report.lines() {
            println!("{line}");
        }
    }
    let count = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    let [created, updated, unchanged, refused] = report.counts();
    eprintln!(
        "{}",
        strings::import::summary(
            count(created),
            count(updated),
            count(unchanged),
            count(refused)
        )
    );
    if report.dry_run {
        eprintln!("{}", strings::general::note(&strings::import::dry_run()));
    }
    if refused > 0 {
        return Err(strings::import::refused(count(refused)).into());
    }
    Ok(())
}
