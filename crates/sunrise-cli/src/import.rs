//! `sunrise import tasks`: rows of a JSONL or CSV file, read and compared
//! with the vault's tasks without touching it.
//!
//! The schema is `docs/07-clients/importing.md`'s, version [`SCHEMA`]. Every
//! decision here is a pure function of the file and of what the vault holds,
//! so the command in `cmd/import.rs` only reads the vault, calls these, and
//! writes what they say:
//!
//! * [`parse`] turns the file into [`Row`]s and the [`Refusal`]s of the rows
//!   it cannot read, before any row is resolved, so a file is refused as a
//!   whole rather than half imported.
//! * [`lookup`] resolves a stream or context name exactly (case aside):
//!   unlike a capture line's `#wor`, an imported name is not a prefix.
//! * [`draft`] is the Task a new row creates, and [`patch`] what a re-import
//!   changes on the Task the row already made. A field the row leaves out,
//!   or states as `null` or empty, is not stated: a new task does not have
//!   it, and a re-import leaves what the task holds.
//!
//! The title is the title, verbatim: no `#stream`, `@context` or `!1` in it
//! is read as a token, which is the whole difference from `sunrise capture`.

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil;
use jiff::Timestamp;
use serde_json::{json, Map, Value};
use sunrise_domain::{SunriseTime, Task, TaskDraft, TaskPatch, TaskState};
use sunrise_id::{EntityKind, EntityRef};

use crate::i18n::strings;

/// The version of the row schema this build reads.
pub const SCHEMA: u32 = 1;

/// The source a run names when `--source` is left out.
pub const DEFAULT_SOURCE: &str = "import";

/// The longest title a task holds, in characters.
const MAX_TITLE: usize = sunrise_domain::MAX_TASK_TITLE_LEN;

/// The schema's fields, in the order the docs list them.
pub const FIELDS: [&str; 12] = [
    "external_id",
    "title",
    "note",
    "stream",
    "contexts",
    "priority",
    "estimate",
    "planned_at",
    "target_at",
    "due_at",
    "done",
    "schema",
];

/// How the file is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// One JSON object per line.
    Jsonl,
    /// RFC 4180 CSV with a header row.
    Csv,
}

impl Format {
    /// The format `--format` names.
    #[must_use]
    pub fn named(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "jsonl" | "ndjson" | "json" => Some(Self::Jsonl),
            "csv" => Some(Self::Csv),
            _ => None,
        }
    }

    /// The format a file's extension implies; stdin (`-`) is JSONL.
    #[must_use]
    pub fn of_path(path: &str) -> Option<Self> {
        if path == "-" {
            return Some(Self::Jsonl);
        }
        let ext = std::path::Path::new(path).extension()?.to_str()?;
        Self::named(ext)
    }
}

/// One row, read and checked against the schema.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Row {
    /// 1-based line the row starts on.
    pub line: usize,
    /// The row's id in its source.
    pub external_id: String,
    /// The title, trimmed and never token-parsed.
    pub title: String,
    /// The note, as plain text.
    pub note: Option<String>,
    /// A stream name or `str_…` id.
    pub stream: Option<String>,
    /// Context names or `ctx_…` ids; empty when not stated.
    pub contexts: Vec<String>,
    /// 1 to 5.
    pub priority: Option<u8>,
    /// Whole minutes, in seconds.
    pub estimate_s: Option<u64>,
    /// The plan.
    pub planned_at: Option<SunriseTime>,
    /// The soft deadline.
    pub target_at: Option<SunriseTime>,
    /// The hard deadline.
    pub due_at: Option<SunriseTime>,
    /// Whether the task is done.
    pub done: Option<bool>,
}

/// Why a row, or the file, is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// A JSONL line that is not JSON.
    Unreadable(String),
    /// A JSONL line that is JSON but not an object.
    NotAnObject,
    /// A required field is missing or empty.
    Missing(&'static str),
    /// A field of the wrong type.
    WrongType {
        /// The field.
        field: &'static str,
        /// The type it must be.
        expected: &'static str,
    },
    /// A field the schema does not have, or a `schema` this build does not
    /// read.
    UnknownField(String),
    /// A priority outside 1-5.
    Priority(String),
    /// An estimate that is not a duration.
    Estimate(String),
    /// A time that is neither a date nor RFC 3339.
    Time {
        /// The field.
        field: &'static str,
        /// What it held.
        text: String,
    },
    /// A `done` that is not a boolean.
    Done(String),
    /// An empty or overlong title.
    Title,
    /// The `external_id` of an earlier row.
    Duplicate {
        /// The earlier row's line.
        first_line: usize,
    },
    /// No stream has this name.
    UnknownStream(String),
    /// No context has this name.
    UnknownContext(String),
    /// More than one stream or context has this name.
    Ambiguous(String),
    /// `--create-missing` cannot make a stream or context of this name.
    BadName(String),
    /// The row's task was deleted in this vault.
    Deleted(EntityRef),
    /// A CSV file with no header.
    CsvNoHeader,
    /// A CSV quoted cell that never closes.
    CsvUnterminated,
    /// A CSV header with no column for a required field.
    CsvMissingColumn(&'static str),
    /// A CSV header naming a column the schema does not have.
    CsvUnknownColumn(String),
    /// A CSV row with more cells than the header.
    CsvShortRow,
    /// The vault refused a write after every row had passed.
    Write(String),
}

impl Problem {
    /// The reason as the report prints it.
    #[must_use]
    pub fn message(&self) -> String {
        use strings::import as s;
        match self {
            Self::Unreadable(d) => s::unreadable_line(d),
            Self::NotAnObject => s::not_an_object(),
            Self::Missing(f) => s::missing_field(f),
            Self::WrongType { field, expected } => s::wrong_type(field, expected),
            Self::UnknownField(f) => s::unknown_field(f),
            Self::Priority(t) => s::bad_priority(t),
            Self::Estimate(t) => s::bad_estimate(t),
            Self::Time { field, text } => s::bad_time(field, text),
            Self::Done(t) => s::bad_done(t),
            Self::Title => s::bad_title(),
            Self::Duplicate { first_line } => {
                s::duplicate(i64::try_from(*first_line).unwrap_or(i64::MAX))
            }
            Self::UnknownStream(n) => s::unknown_stream(n),
            Self::UnknownContext(n) => s::unknown_context(n),
            Self::Ambiguous(n) => s::ambiguous(n),
            Self::BadName(n) => s::bad_name(n),
            Self::Deleted(id) => s::deleted(&id.to_str()),
            Self::CsvNoHeader => s::csv_no_header(),
            Self::CsvUnterminated => s::csv_unterminated(),
            Self::CsvMissingColumn(c) => s::csv_missing_column(c),
            Self::CsvUnknownColumn(c) => s::csv_unknown_column(c),
            Self::CsvShortRow => s::csv_short_row(),
            Self::Write(d) => s::write_refused(d),
        }
    }
}

/// A row, or the file, refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The line it starts on.
    pub line: usize,
    /// Its `external_id`, when it could be read.
    pub external_id: Option<String>,
    /// Why.
    pub problem: Problem,
}

/// Read `text` as `format`: the rows that pass the schema, and a refusal for
/// each that does not. A repeated `external_id` refuses every row after the
/// first that holds it.
#[must_use]
pub fn parse(text: &str, format: Format) -> (Vec<Row>, Vec<Refusal>) {
    let (objects, mut refused) = match format {
        Format::Jsonl => jsonl_objects(text),
        Format::Csv => csv_objects(text),
    };
    let mut rows = Vec::new();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for (line, obj) in objects {
        match row(line, &obj) {
            Ok(r) => {
                if let Some(&first_line) = seen.get(&r.external_id) {
                    refused.push(Refusal {
                        line,
                        external_id: Some(r.external_id),
                        problem: Problem::Duplicate { first_line },
                    });
                } else {
                    seen.insert(r.external_id.clone(), line);
                    rows.push(r);
                }
            }
            Err(problem) => refused.push(Refusal {
                line,
                external_id: id_of(&obj),
                problem,
            }),
        }
    }
    refused.sort_by_key(|r| r.line);
    (rows, refused)
}

/// The `external_id` an object holds, for a refusal's report.
fn id_of(obj: &Map<String, Value>) -> Option<String> {
    match obj.get("external_id")? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

type Objects = (Vec<(usize, Map<String, Value>)>, Vec<Refusal>);

/// Each non-blank line as a JSON object.
fn jsonl_objects(text: &str) -> Objects {
    let mut objects = Vec::new();
    let mut refused = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        if raw.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(obj)) => objects.push((line, obj)),
            Ok(_) => refused.push(Refusal {
                line,
                external_id: None,
                problem: Problem::NotAnObject,
            }),
            Err(e) => refused.push(Refusal {
                line,
                external_id: None,
                problem: Problem::Unreadable(e.to_string()),
            }),
        }
    }
    (objects, refused)
}

/// Each CSV record after the header as an object of its non-empty cells,
/// `contexts` split on `;`. A structural fault refuses the file at line 1.
fn csv_objects(text: &str) -> Objects {
    let file = |problem| (Vec::new(), vec![refusal_at_1(problem)]);
    let Some(records) = csv_records(text) else {
        return file(Problem::CsvUnterminated);
    };
    let mut records = records.into_iter();
    let Some((_, header)) = records.next() else {
        return file(Problem::CsvNoHeader);
    };
    let header: Vec<String> = header
        .iter()
        .map(|h| h.trim().trim_start_matches('\u{feff}').to_owned())
        .collect();
    if let Some(unknown) = header
        .iter()
        .find(|h| !h.is_empty() && !FIELDS.contains(&h.as_str()))
    {
        return file(Problem::CsvUnknownColumn(unknown.clone()));
    }
    for required in ["external_id", "title"] {
        if !header.iter().any(|h| h == required) {
            return file(Problem::CsvMissingColumn(required));
        }
    }
    let mut objects = Vec::new();
    let mut refused = Vec::new();
    for (line, cells) in records {
        if cells.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        if cells.len() > header.len() {
            refused.push(Refusal {
                line,
                external_id: None,
                problem: Problem::CsvShortRow,
            });
            continue;
        }
        let mut obj = Map::new();
        for (name, cell) in header.iter().zip(cells) {
            if name.is_empty() || cell.trim().is_empty() {
                continue;
            }
            let value = if name == "contexts" {
                Value::Array(
                    cell.split(';')
                        .map(str::trim)
                        .filter(|c| !c.is_empty())
                        .map(|c| Value::String(c.to_owned()))
                        .collect(),
                )
            } else {
                Value::String(cell)
            };
            obj.insert(name.clone(), value);
        }
        objects.push((line, obj));
    }
    (objects, refused)
}

fn refusal_at_1(problem: Problem) -> Refusal {
    Refusal {
        line: 1,
        external_id: None,
        problem,
    }
}

/// RFC 4180 records, each with the line it starts on. A quoted cell may
/// hold commas, newlines and `""` for a quote. `None` when a quote never
/// closes.
fn csv_records(text: &str) -> Option<Vec<(usize, Vec<String>)>> {
    let mut out = Vec::new();
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut line = 1;
    let mut start = 1;
    let mut chars = text.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    cell.push('"');
                }
                '"' => quoted = false,
                '\n' => {
                    line += 1;
                    cell.push('\n');
                }
                _ => cell.push(c),
            }
            continue;
        }
        match c {
            '"' if cell.is_empty() => {
                quoted = true;
                any = true;
            }
            ',' => {
                cells.push(std::mem::take(&mut cell));
                any = true;
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                cells.push(std::mem::take(&mut cell));
                out.push((start, std::mem::take(&mut cells)));
                line += 1;
                start = line;
                any = false;
            }
            _ => {
                cell.push(c);
                any = true;
            }
        }
    }
    if quoted {
        return None;
    }
    if any || !cell.is_empty() || !cells.is_empty() {
        cells.push(cell);
        out.push((start, cells));
    }
    Some(out)
}

/// A value that states nothing: `null`, an empty or blank string, or an
/// empty list.
fn unstated(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

/// One object as a [`Row`].
fn row(line: usize, obj: &Map<String, Value>) -> Result<Row, Problem> {
    if let Some(unknown) = obj.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(Problem::UnknownField(unknown.clone()));
    }
    let get = |f: &str| obj.get(f).filter(|v| !unstated(v));
    if let Some(v) = get("schema") {
        let version = match v {
            Value::Number(n) => n.as_u64(),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        };
        if version != Some(u64::from(SCHEMA)) {
            return Err(Problem::UnknownField(format!("schema={v}")));
        }
    }
    let external_id = match get("external_id") {
        None => return Err(Problem::Missing("external_id")),
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(Value::Number(n)) => n.to_string(),
        Some(_) => {
            return Err(Problem::WrongType {
                field: "external_id",
                expected: "string",
            })
        }
    };
    let title = match get("title") {
        None => return Err(Problem::Missing("title")),
        Some(v) => text(v, "title")?.trim().to_owned(),
    };
    if title.is_empty() || title.chars().count() > MAX_TITLE {
        return Err(Problem::Title);
    }
    let note = get("note").map(|v| text(v, "note")).transpose()?;
    let stream = get("stream")
        .map(|v| text(v, "stream").map(|s| s.trim().to_owned()))
        .transpose()?;
    let contexts = match get("contexts") {
        None => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .filter(|v| !unstated(v))
            .map(|v| text(v, "contexts").map(|s| s.trim().trim_start_matches('@').to_owned()))
            .collect::<Result<_, _>>()
            .map_err(|_| Problem::WrongType {
                field: "contexts",
                expected: "list of strings", // i18n-exempt: a JSON type, as the import format names it
            })?,
        Some(_) => {
            return Err(Problem::WrongType {
                field: "contexts",
                expected: "list of strings", // i18n-exempt: a JSON type, as the import format names it
            });
        }
    };
    Ok(Row {
        line,
        external_id,
        title,
        note,
        stream,
        contexts,
        priority: get("priority").map(priority).transpose()?,
        estimate_s: get("estimate").map(estimate).transpose()?,
        planned_at: get("planned_at")
            .map(|v| time(v, "planned_at"))
            .transpose()?,
        target_at: get("target_at").map(|v| time(v, "target_at")).transpose()?,
        due_at: get("due_at").map(|v| time(v, "due_at")).transpose()?,
        done: get("done").map(done).transpose()?,
    })
}

fn text(v: &Value, field: &'static str) -> Result<String, Problem> {
    match v {
        Value::String(s) => Ok(s.clone()),
        _ => Err(Problem::WrongType {
            field,
            expected: "string",
        }),
    }
}

/// The value as written, for a refusal that quotes it.
fn shown(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn priority(v: &Value) -> Result<u8, Problem> {
    let n = match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    };
    n.and_then(|n| u8::try_from(n).ok())
        .filter(|p| (1..=5).contains(p))
        .ok_or_else(|| Problem::Priority(shown(v)))
}

/// Minutes as a number, or a duration: `30`, `45m`, `2h`, `1h30m`, `1d`.
fn estimate(v: &Value) -> Result<u64, Problem> {
    let bad = || Problem::Estimate(shown(v));
    match v {
        Value::Number(n) => n
            .as_u64()
            .filter(|m| *m > 0)
            .and_then(|m| m.checked_mul(60))
            .ok_or_else(bad),
        Value::String(s) => duration_s(s).ok_or_else(bad),
        _ => Err(bad()),
    }
}

/// `30` (minutes), `45m`, `2h`, `1h30m`, `1d`, in seconds.
#[must_use]
pub fn duration_s(s: &str) -> Option<u64> {
    let s = s.trim().to_ascii_lowercase();
    if let Ok(mins) = s.parse::<u64>() {
        return mins.checked_mul(60).filter(|s| *s > 0);
    }
    let mut total = 0u64;
    let mut num = String::new();
    let mut saw_unit = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let n: u64 = num.parse().ok()?;
        num.clear();
        let unit = match c {
            'd' => 86_400,
            'h' => 3_600,
            'm' => 60,
            _ => return None,
        };
        total = total.checked_add(n.checked_mul(unit)?)?;
        saw_unit = true;
    }
    (saw_unit && num.is_empty() && total > 0).then_some(total)
}

fn time(v: &Value, field: &'static str) -> Result<SunriseTime, Problem> {
    let Value::String(s) = v else {
        return Err(Problem::WrongType {
            field,
            expected: "string",
        });
    };
    parse_time(s).ok_or_else(|| Problem::Time {
        field,
        text: s.clone(),
    })
}

/// A time as the schema states it, with the kind its spelling implies:
///
/// * `2026-05-01` — that whole day (`all_day`);
/// * `2026-05-01T09:00:00Z` or with an offset — that instant;
/// * `2026-05-01T09:00:00-04:00[America/New_York]` — 09:00 in that zone,
///   wherever the reader is (`zoned`);
/// * `2026-05-01T09:00` — 09:00 wherever the reader is (`floating`).
///
/// An instant keeps whole milliseconds and a civil time whole seconds, the
/// precision the vault stores, so a re-import compares equal to what the
/// first one wrote.
#[must_use]
pub fn parse_time(s: &str) -> Option<SunriseTime> {
    let s = s.trim();
    if s.len() == 10 {
        return s
            .parse::<civil::Date>()
            .ok()
            .map(|date| SunriseTime::AllDay { date });
    }
    if s.contains('[') {
        let z = s.parse::<jiff::Zoned>().ok()?;
        let name = z.time_zone().iana_name()?.to_owned();
        return Some(SunriseTime::zoned(whole_seconds(z.datetime())?, name));
    }
    if let Ok(at) = s.parse::<Timestamp>() {
        let at = Timestamp::from_millisecond(at.as_millisecond()).ok()?;
        return Some(SunriseTime::Instant { at });
    }
    let civil = s.parse::<civil::DateTime>().ok()?;
    Some(SunriseTime::Floating {
        civil: whole_seconds(civil)?,
    })
}

fn whole_seconds(dt: civil::DateTime) -> Option<civil::DateTime> {
    dt.with().subsec_nanosecond(0).build().ok()
}

fn done(v: &Value) -> Result<bool, Problem> {
    match v {
        Value::Bool(b) => Ok(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "y" | "1" | "x" | "done" => Ok(true),
            "false" | "no" | "n" | "0" => Ok(false),
            _ => Err(Problem::Done(s.clone())),
        },
        Value::Number(n) => match n.as_u64() {
            Some(1) => Ok(true),
            Some(0) => Ok(false),
            _ => Err(Problem::Done(n.to_string())),
        },
        _ => Err(Problem::Done(shown(v))),
    }
}

/// What a stream or context name resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// This one.
    Found(EntityRef),
    /// Nothing is called that.
    Missing,
    /// More than one live row is called that.
    Ambiguous,
}

/// Resolve `typed` among `rows`: an id of `kind` outright, otherwise the one
/// row whose name equals it, case aside. Never a prefix: a file that says
/// `Work` does not mean `Workout`.
#[must_use]
pub fn lookup(typed: &str, rows: &[(EntityRef, String)], kind: EntityKind) -> Lookup {
    if let Ok(id) = EntityRef::parse(typed, kind) {
        return Lookup::Found(id);
    }
    let want = typed.trim().to_lowercase();
    let mut hits = rows.iter().filter(|(_, n)| n.trim().to_lowercase() == want);
    match (hits.next(), hits.next()) {
        (Some((id, _)), None) => Lookup::Found(*id),
        (None, _) => Lookup::Missing,
        (Some(_), Some(_)) => Lookup::Ambiguous,
    }
}

/// Where a row files its task, resolved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Homes {
    /// `None` when the row states no stream; `Some(None)` for no stream.
    pub stream: Option<Option<EntityRef>>,
    /// `None` when the row states no contexts.
    pub contexts: Option<BTreeSet<EntityRef>>,
}

/// A note as the vault stores plain text.
fn note_body(text: &str) -> sunrise_domain::NoteBody {
    sunrise_domain::encode_note_body(&sunrise_domain::note_body_from_plain_text(text))
}

/// The Task a new row creates. `done` is written after it, as an update.
#[must_use]
pub fn draft(row: &Row, homes: &Homes) -> TaskDraft {
    TaskDraft {
        title: row.title.clone(),
        body: row.note.as_deref().map(note_body),
        stream_id: homes.stream.flatten(),
        contexts: homes
            .contexts
            .as_ref()
            .map(|c| c.iter().copied().collect())
            .unwrap_or_default(),
        priority: row.priority,
        estimated_duration_s: row.estimate_s,
        planned_at: row.planned_at.clone(),
        target_at: row.target_at.clone(),
        hard_due_at: row.due_at.clone(),
        ..TaskDraft::default()
    }
}

/// What a re-import of `row` changes on `t`, the task it made: each field
/// the row states and `t` holds differently. Empty when nothing differs.
#[must_use]
pub fn patch(row: &Row, homes: &Homes, t: &Task) -> TaskPatch {
    // The stated value when the task holds another; a patch field wraps it
    // in a second `Some`, "set to this".
    fn differs<T: PartialEq + Clone>(stated: Option<&T>, held: Option<&T>) -> Option<T> {
        let s = stated?;
        (held != Some(s)).then(|| s.clone())
    }
    let mut p = TaskPatch::default();
    if row.title != t.title.trim() {
        p.title = Some(row.title.clone());
    }
    if let Some(note) = &row.note {
        let body = note_body(note);
        if t.body.as_ref() != Some(&body) {
            p.body = Some(Some(body));
        }
    }
    if let Some(stream) = homes.stream {
        if t.stream_id != stream {
            p.stream_id = Some(stream);
        }
    }
    if let Some(contexts) = &homes.contexts {
        if &t.contexts != contexts {
            p.contexts = Some(contexts.iter().copied().collect());
        }
    }
    p.priority = differs(row.priority.as_ref(), t.priority.as_ref()).map(Some);
    p.estimated_duration_s =
        differs(row.estimate_s.as_ref(), t.estimated_duration_s.as_ref()).map(Some);
    p.planned_at = differs(row.planned_at.as_ref(), t.planned_at.as_ref()).map(Some);
    p.target_at = differs(row.target_at.as_ref(), t.target_at.as_ref()).map(Some);
    p.hard_due_at = differs(row.due_at.as_ref(), t.hard_due_at.as_ref()).map(Some);
    // `done: true` completes only a task that can become done: one cancelled
    // in the app since is left cancelled, an unchanged field, rather than
    // a write the engine refuses after the other rows have landed.
    p.state = match (row.done, &t.state) {
        (Some(true), s) if *s != TaskState::Done && s.can_transition_to(&TaskState::Done) => {
            Some(TaskState::Done)
        }
        (Some(false), TaskState::Done) => Some(TaskState::Todo),
        _ => None,
    };
    p
}

/// The schema names of the fields `p` writes, in schema order.
#[must_use]
pub fn changed(p: &TaskPatch) -> Vec<&'static str> {
    [
        ("title", p.title.is_some()),
        ("note", p.body.is_some()),
        ("stream", p.stream_id.is_some()),
        ("contexts", p.contexts.is_some()),
        ("priority", p.priority.is_some()),
        ("estimate", p.estimated_duration_s.is_some()),
        ("planned_at", p.planned_at.is_some()),
        ("target_at", p.target_at.is_some()),
        ("due_at", p.hard_due_at.is_some()),
        ("done", p.state.is_some()),
    ]
    .into_iter()
    .filter_map(|(name, set)| set.then_some(name))
    .collect()
}

/// What became of one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A new task.
    Created,
    /// The task the row made before, with these fields changed.
    Updated(Vec<&'static str>),
    /// The task the row made before, already as the row states it.
    Unchanged,
    /// Nothing, and why.
    Refused(Problem),
}

/// One row's line in the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The line it starts on.
    pub line: usize,
    /// Its `external_id`, when readable.
    pub external_id: Option<String>,
    /// The task it maps onto, when readable.
    pub id: Option<EntityRef>,
    /// Its title, when readable.
    pub title: Option<String>,
    /// What became of it.
    pub outcome: Outcome,
}

/// The whole run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The `--source` the ids derive from.
    pub source: String,
    /// `--dry-run`.
    pub dry_run: bool,
    /// Whether anything was written: false on a dry run and whenever a row
    /// was refused.
    pub applied: bool,
    /// Streams `--create-missing` makes (or would make).
    pub created_streams: Vec<String>,
    /// Contexts `--create-missing` makes (or would make).
    pub created_contexts: Vec<String>,
    /// Every row, in file order.
    pub entries: Vec<Entry>,
}

impl Report {
    /// How many rows had each outcome: created, updated, unchanged, refused.
    #[must_use]
    pub fn counts(&self) -> [usize; 4] {
        let mut c = [0; 4];
        for e in &self.entries {
            c[match e.outcome {
                Outcome::Created => 0,
                Outcome::Updated(_) => 1,
                Outcome::Unchanged => 2,
                Outcome::Refused(_) => 3,
            }] += 1;
        }
        c
    }

    /// The `--json` document (`docs/07-clients/importing.md` §Report).
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut lists: [Vec<Value>; 4] = Default::default();
        for e in &self.entries {
            let mut v = json!({
                "line": e.line,
                "external_id": e.external_id,
                "id": e.id.map(|id| id.to_str()),
            });
            let slot = match &e.outcome {
                Outcome::Created => 0,
                Outcome::Updated(fields) => {
                    v["changed"] = json!(fields);
                    1
                }
                Outcome::Unchanged => 2,
                Outcome::Refused(p) => {
                    v["reason"] = Value::String(p.message());
                    3
                }
            };
            lists[slot].push(v);
        }
        let [created, updated, unchanged, refused] = lists;
        json!({
            "schema": SCHEMA,
            "source": self.source,
            "dry_run": self.dry_run,
            "applied": self.applied,
            "created_streams": self.created_streams,
            "created_contexts": self.created_contexts,
            "created": created,
            "updated": updated,
            "unchanged": unchanged,
            "refused": refused,
        })
    }

    /// The text report: one tab-separated record per row,
    /// `<outcome> <line> <id> <external_id> <detail>`.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|e| {
                let (word, detail) = match &e.outcome {
                    Outcome::Created => ("created", e.title.clone().unwrap_or_default()),
                    Outcome::Updated(f) => ("updated", f.join(",")),
                    Outcome::Unchanged => ("unchanged", String::new()),
                    Outcome::Refused(p) => ("refused", p.message()),
                };
                format!(
                    "{word}\t{}\t{}\t{}\t{detail}",
                    e.line,
                    e.id.map_or_else(|| "-".to_owned(), |id| id.to_str()),
                    e.external_id.as_deref().unwrap_or("-"),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str, format: Format) -> Result<Row, Problem> {
        let (mut rows, mut refused) = parse(text, format);
        match (rows.pop(), refused.pop()) {
            (Some(r), None) => Ok(r),
            (None, Some(r)) => Err(r.problem),
            other => panic!("expected one row, got {other:?}"),
        }
    }

    #[test]
    fn a_jsonl_row_reads_every_field_and_never_parses_the_title() {
        let r = one(
            r#"{"external_id":"a1","title":" Pay #rent @home !1 ^friday ","note":"first\n\nsecond","stream":"Home","contexts":["@errands","calls"],"priority":2,"estimate":"1h30m","planned_at":"2026-05-01","target_at":"2026-05-02T09:00","due_at":"2026-05-03T17:00:00Z","done":false}"#,
            Format::Jsonl,
        )
        .unwrap();
        assert_eq!(r.line, 1);
        assert_eq!(r.external_id, "a1");
        assert_eq!(r.title, "Pay #rent @home !1 ^friday");
        assert_eq!(r.note.as_deref(), Some("first\n\nsecond"));
        assert_eq!(r.stream.as_deref(), Some("Home"));
        assert_eq!(r.contexts, vec!["errands", "calls"]);
        assert_eq!(r.priority, Some(2));
        assert_eq!(r.estimate_s, Some(5_400));
        assert_eq!(
            r.planned_at,
            Some(SunriseTime::AllDay {
                date: civil::date(2026, 5, 1)
            })
        );
        assert!(matches!(r.target_at, Some(SunriseTime::Floating { .. })));
        assert!(matches!(r.due_at, Some(SunriseTime::Instant { .. })));
        assert_eq!(r.done, Some(false));
    }

    #[test]
    fn a_number_is_an_external_id_and_unstated_fields_are_none() {
        let r = one(
            r#"{"external_id":7,"title":"t","note":null,"stream":"","contexts":[]}"#,
            Format::Jsonl,
        )
        .unwrap();
        assert_eq!(r.external_id, "7");
        assert_eq!((r.note, r.stream), (None, None));
        assert!(r.contexts.is_empty());
    }

    #[test]
    fn bad_rows_are_refused_with_their_reason() {
        let cases = [
            (r#"{"title":"t"}"#, Problem::Missing("external_id")),
            (r#"{"external_id":"a"}"#, Problem::Missing("title")),
            (
                r#"{"external_id":"a","title":"  "}"#,
                Problem::Missing("title"),
            ),
            ("[1]", Problem::NotAnObject),
            (
                r#"{"external_id":"a","title":"t","due":"x"}"#,
                Problem::UnknownField("due".into()),
            ),
            (
                r#"{"external_id":"a","title":"t","priority":6}"#,
                Problem::Priority("6".into()),
            ),
            (
                r#"{"external_id":"a","title":"t","estimate":"1h30"}"#,
                Problem::Estimate("1h30".into()),
            ),
            (
                r#"{"external_id":"a","title":"t","due_at":"next week"}"#,
                Problem::Time {
                    field: "due_at",
                    text: "next week".into(),
                },
            ),
            (
                r#"{"external_id":"a","title":"t","done":"maybe"}"#,
                Problem::Done("maybe".into()),
            ),
            (
                r#"{"external_id":"a","title":"t","contexts":"home"}"#,
                Problem::WrongType {
                    field: "contexts",
                    expected: "list of strings",
                },
            ),
            (
                r#"{"external_id":"a","title":"t","schema":2}"#,
                Problem::UnknownField("schema=2".into()),
            ),
        ];
        for (text, want) in cases {
            assert_eq!(one(text, Format::Jsonl), Err(want), "{text}");
        }
        assert!(matches!(
            one("{not json", Format::Jsonl),
            Err(Problem::Unreadable(_))
        ));
        let long = "x".repeat(MAX_TITLE + 1);
        assert_eq!(
            one(
                &format!(r#"{{"external_id":"a","title":"{long}"}}"#),
                Format::Jsonl
            ),
            Err(Problem::Title)
        );
    }

    #[test]
    fn a_repeated_external_id_refuses_the_later_row_and_lines_count_blanks() {
        let (rows, refused) = parse(
            "{\"external_id\":\"a\",\"title\":\"one\"}\n\n{\"external_id\":\"a\",\"title\":\"two\"}\n",
            Format::Jsonl,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(
            refused,
            vec![Refusal {
                line: 3,
                external_id: Some("a".into()),
                problem: Problem::Duplicate { first_line: 1 },
            }]
        );
    }

    #[test]
    fn csv_reads_quoted_cells_and_splits_contexts() {
        let text = "external_id,title,contexts,done,note\r\n\
                    1,\"Call Sam, then \"\"Ana\"\"\",home; calls ,yes,\"two\nlines\"\n\
                    2,Plain,,,\n";
        let (rows, refused) = parse(text, Format::Csv);
        assert!(refused.is_empty(), "{refused:?}");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].line, 2);
        assert_eq!(rows[0].title, "Call Sam, then \"Ana\"");
        assert_eq!(rows[0].contexts, vec!["home", "calls"]);
        assert_eq!(rows[0].done, Some(true));
        assert_eq!(rows[0].note.as_deref(), Some("two\nlines"));
        assert_eq!(rows[1].line, 4, "the quoted newline moved it down a line");
        assert_eq!(rows[1].done, None);
    }

    #[test]
    fn a_csv_header_is_checked_before_any_row() {
        let file = |text: &str| parse(text, Format::Csv).1[0].problem.clone();
        assert_eq!(file(""), Problem::CsvNoHeader);
        assert_eq!(file("title\nx\n"), Problem::CsvMissingColumn("external_id"));
        assert_eq!(
            file("external_id,title,tags\n"),
            Problem::CsvUnknownColumn("tags".into())
        );
        assert_eq!(
            file("external_id,title\n1,\"open\n"),
            Problem::CsvUnterminated
        );
        assert_eq!(
            parse("external_id,title\n1,a,b\n", Format::Csv).1[0].problem,
            Problem::CsvShortRow
        );
    }

    #[test]
    fn times_take_the_kind_their_spelling_implies() {
        assert_eq!(
            parse_time("2026-05-01T09:00:00.123456Z"),
            Some(SunriseTime::Instant {
                at: "2026-05-01T09:00:00.123Z".parse().unwrap()
            })
        );
        assert_eq!(
            parse_time("2026-05-01T09:00:00+02:00"),
            Some(SunriseTime::Instant {
                at: "2026-05-01T07:00:00Z".parse().unwrap()
            })
        );
        assert_eq!(
            parse_time("2026-05-01T09:00-04:00[America/New_York]"),
            Some(SunriseTime::zoned(
                civil::date(2026, 5, 1).at(9, 0, 0, 0),
                "America/New_York"
            ))
        );
        assert_eq!(
            parse_time("2026-05-01T09:00:30.5"),
            Some(SunriseTime::Floating {
                civil: civil::date(2026, 5, 1).at(9, 0, 30, 0)
            })
        );
        assert_eq!(parse_time("tomorrow"), None);
        assert_eq!(parse_time("2026-13-01"), None);
    }

    #[test]
    fn durations_are_minutes_or_units() {
        assert_eq!(duration_s("30"), Some(1_800));
        assert_eq!(duration_s("45m"), Some(2_700));
        assert_eq!(duration_s("1h30m"), Some(5_400));
        assert_eq!(duration_s("1d"), Some(86_400));
        assert_eq!(duration_s("0"), None);
        assert_eq!(duration_s("1h30"), None);
        assert_eq!(duration_s("90s"), None);
    }

    #[test]
    fn formats_come_from_the_flag_or_the_extension() {
        assert_eq!(Format::named("CSV"), Some(Format::Csv));
        assert_eq!(Format::named("ndjson"), Some(Format::Jsonl));
        assert_eq!(Format::of_path("tasks.csv"), Some(Format::Csv));
        assert_eq!(Format::of_path("a/b.jsonl"), Some(Format::Jsonl));
        assert_eq!(Format::of_path("-"), Some(Format::Jsonl));
        assert_eq!(Format::of_path("tasks.txt"), None);
    }

    fn sid(b: u8) -> EntityRef {
        EntityRef::new(EntityKind::Stream, [b; 16])
    }

    #[test]
    fn a_name_resolves_exactly_case_aside_never_as_a_prefix() {
        let rows = vec![
            (sid(1), "Work".to_owned()),
            (sid(2), "Workout".to_owned()),
            (sid(3), "home".to_owned()),
            (sid(4), "Home".to_owned()),
        ];
        assert_eq!(
            lookup("work", &rows, EntityKind::Stream),
            Lookup::Found(sid(1))
        );
        assert_eq!(lookup("wor", &rows, EntityKind::Stream), Lookup::Missing);
        assert_eq!(lookup("HOME", &rows, EntityKind::Stream), Lookup::Ambiguous);
        assert_eq!(
            lookup(&sid(9).to_str(), &rows, EntityKind::Stream),
            Lookup::Found(sid(9))
        );
    }

    fn task_from(row: &Row, homes: &Homes) -> Task {
        let id = EntityRef::new(EntityKind::Task, [7; 16]);
        Task::from_draft(id, Timestamp::UNIX_EPOCH, draft(row, homes))
    }

    #[test]
    fn a_row_reimported_unchanged_changes_nothing() {
        let row = one(
            r#"{"external_id":"a","title":"t","note":"n","priority":3,"estimate":30,"planned_at":"2026-05-01","due_at":"2026-05-03T17:00:00Z"}"#,
            Format::Jsonl,
        )
        .unwrap();
        let homes = Homes {
            stream: Some(Some(sid(1))),
            contexts: Some([EntityRef::new(EntityKind::Context, [2; 16])].into()),
        };
        let t = task_from(&row, &homes);
        assert!(changed(&patch(&row, &homes, &t)).is_empty());
    }

    #[test]
    fn a_reimport_writes_only_the_stated_fields_that_differ() {
        let first = one(
            r#"{"external_id":"a","title":"t","priority":3,"estimate":30}"#,
            Format::Jsonl,
        )
        .unwrap();
        let mut t = task_from(&first, &Homes::default());
        // Planned in the app since: the file does not state a plan, so the
        // re-import leaves it.
        t.planned_at = parse_time("2026-06-01");
        let second = one(
            r#"{"external_id":"a","title":"t2","priority":3,"estimate":"45m","done":true}"#,
            Format::Jsonl,
        )
        .unwrap();
        let homes = Homes {
            stream: Some(None),
            contexts: None,
        };
        let p = patch(&second, &homes, &t);
        assert_eq!(changed(&p), vec!["title", "estimate", "done"]);
        assert_eq!(p.estimated_duration_s, Some(Some(2_700)));
        assert_eq!(p.state, Some(TaskState::Done));
        assert!(p.planned_at.is_none());

        // `done: false` reopens a done task, and nothing else.
        t.state = TaskState::Done;
        let reopen = Row {
            done: Some(false),
            ..first.clone()
        };
        assert_eq!(
            patch(&reopen, &Homes::default(), &t).state,
            Some(TaskState::Todo)
        );

        // `done: true` leaves a task cancelled since as it is: the engine
        // refuses cancelled → done, so writing it would fail the row.
        t.state = TaskState::Cancelled;
        let finish = Row {
            done: Some(true),
            ..first.clone()
        };
        assert!(changed(&patch(&finish, &Homes::default(), &t)).is_empty());
    }

    #[test]
    fn the_report_sorts_rows_by_outcome() {
        let id = EntityRef::new(EntityKind::Task, [1; 16]);
        let entry = |line, outcome| Entry {
            line,
            external_id: Some(format!("e{line}")),
            id: Some(id),
            title: Some("t".into()),
            outcome,
        };
        let r = Report {
            source: "s".into(),
            dry_run: true,
            applied: false,
            created_streams: vec!["Home".into()],
            created_contexts: vec![],
            entries: vec![
                entry(1, Outcome::Created),
                entry(2, Outcome::Updated(vec!["title"])),
                entry(3, Outcome::Unchanged),
                entry(4, Outcome::Refused(Problem::Missing("title"))),
            ],
        };
        assert_eq!(r.counts(), [1, 1, 1, 1]);
        let v = r.to_json();
        assert_eq!(v["schema"], 1);
        assert_eq!(v["created"][0]["id"], id.to_str());
        assert_eq!(v["updated"][0]["changed"][0], "title");
        assert_eq!(v["unchanged"][0]["line"], 3);
        assert_eq!(v["refused"][0]["reason"], "`title` is required");
        assert_eq!(v["created_streams"][0], "Home");
        assert!(r.lines()[3].starts_with("refused\t4\t"));
    }
}
