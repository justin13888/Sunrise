//! The **annotate** grammar: edit any facet of an existing Task by typing.
//!
//! [`crate::capture::parse`] can set a Task's stream, contexts, priority,
//! schedule, due date and estimate in one line, but only at creation. This is
//! the other half: the same sigils, applied to a Task that already exists, so
//! every field [`TaskPatch`] carries is reachable without a form. A `~duration`
//! reads alike in both, refusals included: `~1h30` is a typo in either prompt,
//! and `tests/annotate_capture_sigils.rs` holds the two parsers to that. The
//! form a list displays, [`crate::phrase::short_duration`], is `1h30m`, so an
//! estimate copied from the CLI's task detail reads back unchanged.
//!
//! | Token | Effect |
//! |---|---|
//! | `#stream` | move to that Stream |
//! | `@ctx` | add a Context |
//! | `@-ctx` | remove a Context |
//! | `!N` | set priority (1-5) |
//! | `%low\|med\|high` | set energy |
//! | `~30m` | set the estimate |
//! | `^when` | set `planned_at` |
//! | `target:when` | set `target_at`, the soft deadline |
//! | `due:when` | set `hard_due_at`, the hard deadline |
//! | `only:9am-12pm` `only:weekdays` `only:today..` `only:at:office` | a rule for when or where it may be done |
//! | `prefer:…` | the same, for a rule it should keep and need not |
//! | `only:-…` `prefer:-…` | take that rule away |
//! | `blocked:tsk_…` | wait on that task |
//! | `blocked:-tsk_…` | stop waiting on it |
//! | `stale:never` | never ask about it for lying untouched |
//! | `!-` `%-` `~-` `^-` `target:-` `due:-` `@-` `only:-` `prefer:-` `blocked:-` `stale:-` | clear that facet |
//!
//! Two deliberate differences from [`crate::capture`]:
//!
//! * **Bare words are refused, not absorbed.** Capture's governing rule is
//!   that unrecognised text survives in the title, because a capture line *is*
//!   a title. An annotate line is not: silently appending "tomorow" to a
//!   task's name because the date failed to parse would be the opposite of
//!   helpful. Editing a title is its own operation.
//! * **Clearing is expressible.** [`TaskPatch`] distinguishes "leave alone"
//!   (`None`) from "set to nothing" (`Some(None)`), and without a `-` form the
//!   second is unreachable — a priority set by accident could never be
//!   removed.
//!
//! Like [`crate::capture::parse`] this is pure over its inputs and resolves
//! `#`/`@` against a caller-supplied candidate list, so it can run on every
//! keystroke for a live preview without touching a database. Callers pass
//! **live** rows only: an archived Stream or Context stays on the Tasks that
//! carry it but must never be a target for new input.

mod rules;

use crate::capture::{parse_energy, parse_when_time, NamedRef};
use crate::common::Energy;
use crate::constraint::{ConstraintSeverity, ScheduleConstraint};
use crate::task::{Task, TaskPatch};
use crate::time::SunriseTime;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use rules::RuleEdit;
use sunrise_id::{EntityKind, EntityRef};

/// A field the annotate line touches, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Set<T> {
    /// Set the field to this value.
    To(T),
    /// Clear the field.
    Clear,
}

/// One token the parser could not apply, kept so nothing is silently ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    /// `#name` matched no live Stream (or matched several).
    UnknownStream(String),
    /// `@name` matched no live Context (or matched several).
    UnknownContext(String),
    /// `!N` was not 1-5.
    BadPriority(String),
    /// `%x` was not a known energy level.
    BadEnergy(String),
    /// `~x` was not a duration.
    BadDuration(String),
    /// `^x` / `target:x` / `due:x` was not a date.
    BadDate(String),
    /// `at:name` matched no live Place (or matched several).
    UnknownPlace(String),
    /// `only:x` / `prefer:x` was no time of day, day, date range or place.
    BadRule(String),
    /// `blocked:x` was not a task id.
    BadBlocker(String),
    /// `stale:x` was neither `never` nor `-`.
    BadStale(String),
    /// A bare word: an annotate line is not a title.
    NotAToken(String),
}

impl EditError {
    /// Human phrasing for the status line.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::UnknownStream(s) => format!("no such stream \"{s}\""),
            Self::UnknownContext(s) => format!("no such context \"{s}\""),
            Self::BadPriority(s) => format!("priority \"{s}\" is not 1-5"),
            Self::BadEnergy(s) => format!("energy \"{s}\" is not low/med/high"),
            Self::BadDuration(s) => format!("could not read the duration \"{s}\""),
            Self::BadDate(s) => format!("could not read the date \"{s}\""),
            Self::UnknownPlace(s) => format!("no such place \"{s}\""),
            Self::BadRule(s) => format!(
                "could not read the rule \"{s}\"; use 9am-12pm, weekdays, mon,wed, \
                 2026-08-01..2026-08-31 or at:<place>"
            ),
            Self::BadBlocker(s) => format!("\"{s}\" is not a task id"),
            Self::BadStale(s) => format!("\"{s}\" is not stale:never or stale:-"),
            Self::NotAToken(s) => {
                format!("\"{s}\" is not an edit token; an edit line is not a title")
            }
        }
    }
}

/// The **live** names an annotate line may use: an archived row must be left
/// out by the caller, as it is for [`crate::capture::parse`].
#[derive(Debug, Clone, Copy, Default)]
pub struct Names<'a> {
    /// What `#name` is looked up in.
    pub streams: &'a [NamedRef<'a>],
    /// What `@name` is looked up in.
    pub contexts: &'a [NamedRef<'a>],
    /// What `at:name` is looked up in.
    pub places: &'a [NamedRef<'a>],
}

/// The facets of a task that a patch replaces whole, as the task holds them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeldSets {
    /// Its contexts.
    pub contexts: Vec<EntityRef>,
    /// The tasks it waits on.
    pub blocked_by: Vec<EntityRef>,
    /// When and where it may be done.
    pub constraints: Vec<ScheduleConstraint>,
}

impl From<&Task> for HeldSets {
    fn from(t: &Task) -> Self {
        Self {
            contexts: t.contexts.iter().copied().collect(),
            blocked_by: t.blocked_by.iter().copied().collect(),
            constraints: t.scheduling_constraints.clone(),
        }
    }
}

/// `add` and `remove` applied to `held`, in its order.
fn merged(held: &[EntityRef], add: &[EntityRef], remove: &[EntityRef]) -> Vec<EntityRef> {
    let mut next: Vec<EntityRef> = held
        .iter()
        .copied()
        .filter(|c| !remove.contains(c))
        .collect();
    for c in add {
        if !next.contains(c) {
            next.push(*c);
        }
    }
    next
}

/// A parsed annotate line: the facets to change, resolved against the vault's
/// live streams, contexts and places.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskEdit {
    stream: Option<EntityRef>,
    add_contexts: Vec<EntityRef>,
    remove_contexts: Vec<EntityRef>,
    clear_contexts: bool,
    priority: Option<Set<u8>>,
    energy: Option<Set<Energy>>,
    duration_s: Option<Set<u64>>,
    scheduled: Option<Set<SunriseTime>>,
    target: Option<Set<SunriseTime>>,
    due: Option<Set<SunriseTime>>,
    rules: Vec<RuleEdit>,
    add_blockers: Vec<EntityRef>,
    remove_blockers: Vec<EntityRef>,
    clear_blockers: bool,
    never_stale: Option<bool>,
    /// Tokens that could not be applied.
    pub errors: Vec<EditError>,
}

impl TaskEdit {
    /// Whether the line asked for anything at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.stream.is_none()
            && self.add_contexts.is_empty()
            && self.remove_contexts.is_empty()
            && !self.clear_contexts
            && self.priority.is_none()
            && self.energy.is_none()
            && self.duration_s.is_none()
            && self.scheduled.is_none()
            && self.target.is_none()
            && self.due.is_none()
            && self.rules.is_empty()
            && self.add_blockers.is_empty()
            && self.remove_blockers.is_empty()
            && !self.clear_blockers
            && self.never_stale.is_none()
    }

    /// The tasks this edit makes a task wait on, for the caller to check that
    /// each exists before anything is written.
    #[must_use]
    pub fn blockers(&self) -> &[EntityRef] {
        &self.add_blockers
    }

    /// The scheduling rules this edit makes of `held`, or `None` when it
    /// changes none: what a routine takes from the same tokens.
    #[must_use]
    pub fn constraints_for(&self, held: &[ScheduleConstraint]) -> Option<Vec<ScheduleConstraint>> {
        (!self.rules.is_empty()).then(|| rules::apply(held, &self.rules))
    }

    /// Whether the line holds scheduling rules and nothing else, which is all
    /// a routine takes.
    #[must_use]
    pub fn is_only_rules(&self) -> bool {
        !self.rules.is_empty()
            && Self {
                rules: Vec::new(),
                ..self.clone()
            }
            .is_empty()
    }

    /// The Stream this edit moves tasks to, if any.
    ///
    /// Separate from the patch because moving between Streams is
    /// `Command::PromoteToStream`, not a `TaskPatch` field the core would
    /// honour: the move has to re-key the task's storage.
    #[must_use]
    pub const fn stream(&self) -> Option<EntityRef> {
        self.stream
    }

    /// The patch this edit means for a task that holds `held`.
    ///
    /// Per-task rather than shared because contexts, blockers and scheduling
    /// rules are *replace* fields:
    /// "add `@home`" is only expressible as the union of `@home` with whatever
    /// that particular task already carries, so a bulk annotate over five
    /// tasks is five different patches. Takes the held sets rather than
    /// the `Task` so a row the view no longer holds can still be patched.
    #[must_use]
    pub fn patch_for(&self, held: &HeldSets) -> TaskPatch {
        let mut patch = TaskPatch::default();
        if let Some(set) = self.priority {
            patch.priority = Some(match set {
                Set::To(p) => Some(p),
                Set::Clear => None,
            });
        }
        if let Some(set) = &self.energy {
            patch.energy = Some(match set {
                Set::To(e) => Some(e.clone()),
                Set::Clear => None,
            });
        }
        if let Some(set) = self.duration_s {
            patch.estimated_duration_s = Some(match set {
                Set::To(s) => Some(s),
                Set::Clear => None,
            });
        }
        if let Some(set) = &self.scheduled {
            patch.planned_at = Some(match set {
                Set::To(t) => Some(t.clone()),
                Set::Clear => None,
            });
        }
        if let Some(set) = &self.target {
            patch.target_at = Some(match set {
                Set::To(t) => Some(t.clone()),
                Set::Clear => None,
            });
        }
        if let Some(set) = &self.due {
            patch.hard_due_at = Some(match set {
                Set::To(t) => Some(t.clone()),
                Set::Clear => None,
            });
        }
        if self.clear_contexts {
            patch.contexts = Some(Vec::new());
        } else if !self.add_contexts.is_empty() || !self.remove_contexts.is_empty() {
            patch.contexts = Some(merged(
                &held.contexts,
                &self.add_contexts,
                &self.remove_contexts,
            ));
        }
        if self.clear_blockers {
            patch.blocked_by = Some(merged(&[], &self.add_blockers, &[]));
        } else if !self.add_blockers.is_empty() || !self.remove_blockers.is_empty() {
            patch.blocked_by = Some(merged(
                &held.blocked_by,
                &self.add_blockers,
                &self.remove_blockers,
            ));
        }
        patch.scheduling_constraints = self.constraints_for(&held.constraints);
        patch.never_stale = self.never_stale;
        patch
    }

    /// One-line description of what the edit will do, for the live preview.
    #[must_use]
    pub fn preview(&self, names: &Names<'_>, tz: &TimeZone) -> String {
        let Names {
            streams,
            contexts,
            places,
        } = *names;
        let name = |id: EntityRef, rows: &[NamedRef<'_>]| {
            rows.iter()
                .find(|c| c.id == id)
                .map_or_else(|| id.to_str(), |c| c.name.to_string())
        };
        let mut parts: Vec<String> = Vec::new();
        if let Some(id) = self.stream {
            let n = streams
                .iter()
                .find(|s| s.id == id)
                .map_or_else(|| id.to_str(), |s| s.name.to_string());
            parts.push(format!("→ #{n}"));
        }
        for c in &self.add_contexts {
            parts.push(format!("+@{}", name(*c, contexts)));
        }
        for c in &self.remove_contexts {
            parts.push(format!("-@{}", name(*c, contexts)));
        }
        if self.clear_contexts {
            parts.push("clear contexts".into());
        }
        push_set(&mut parts, self.priority, "priority", |p| format!("!{p}"));
        push_set(&mut parts, self.energy.clone(), "energy", |e| {
            energy_word(&e).to_string()
        });
        push_set(&mut parts, self.duration_s, "estimate", |s| {
            format!("~{}", crate::phrase::short_duration(s))
        });
        push_set(&mut parts, self.scheduled.clone(), "schedule", |t| {
            format!("^{}", stamp(&t, tz))
        });
        push_set(&mut parts, self.target.clone(), "target", |t| {
            format!("target {}", stamp(&t, tz))
        });
        push_set(&mut parts, self.due.clone(), "due", |t| {
            format!("due {}", stamp(&t, tz))
        });
        parts.extend(
            self.rules
                .iter()
                .map(|r| rule_words(r, &|p| name(p, places))),
        );
        if self.clear_blockers {
            parts.push("clear blockers".into());
        }
        for b in &self.add_blockers {
            parts.push(format!("waits on {}", b.to_str()));
        }
        for b in &self.remove_blockers {
            parts.push(format!("no longer waits on {}", b.to_str()));
        }
        match self.never_stale {
            Some(true) => parts.push("never stale".into()),
            Some(false) => parts.push("may go stale".into()),
            None => {}
        }
        if parts.is_empty() {
            return "nothing to change".into();
        }
        parts.join(" · ")
    }

    /// Status-line note for tokens that could not be applied.
    #[must_use]
    pub fn error_note(&self) -> Option<String> {
        if self.errors.is_empty() {
            return None;
        }
        Some(format!(
            "note: {}",
            self.errors
                .iter()
                .map(EditError::describe)
                .collect::<Vec<_>>()
                .join("; ")
        ))
    }
}

/// One rule token's effect, in words.
fn rule_words(edit: &RuleEdit, place: &dyn Fn(EntityRef) -> String) -> String {
    let word = |severity: &ConstraintSeverity| match severity {
        ConstraintSeverity::Hard => "only",
        ConstraintSeverity::Soft | ConstraintSeverity::Unknown(_) => "prefer",
    };
    let phrase = |c: &ScheduleConstraint| {
        format!(
            "{} {}",
            word(&c.severity),
            crate::phrase::constraint_phrase(c, place)
        )
    };
    match edit {
        RuleEdit::Add(c) => phrase(c),
        RuleEdit::Remove(c) => format!("not {}", phrase(c)),
        RuleEdit::Clear(severity) => format!("clear every \"{}\" rule", word(severity)),
    }
}

/// Render one `Set` into the preview list.
fn push_set<T>(
    parts: &mut Vec<String>,
    set: Option<Set<T>>,
    label: &str,
    show: impl Fn(T) -> String,
) {
    match set {
        Some(Set::To(v)) => parts.push(show(v)),
        Some(Set::Clear) => parts.push(format!("clear {label}")),
        None => {}
    }
}

/// Parse an annotate line against the vault's live [`Names`].
#[must_use]
pub fn parse(input: &str, names: &Names<'_>, now: Timestamp, tz: &TimeZone) -> TaskEdit {
    let Names {
        streams,
        contexts,
        places,
    } = *names;
    let mut edit = TaskEdit::default();
    // `^when` and `due:when` take a date that can span words ("next friday"),
    // so the tail of the line is offered to the date parser longest-first.
    let words: Vec<&str> = input.split_whitespace().collect();
    let mut i = 0usize;
    while i < words.len() {
        // Every arm below consumes at least the word it matched, so the cursor
        // strictly advances each turn. Asserted rather than assumed: a cursor
        // that stops advancing is otherwise noticed only by the wall clock.
        let start = i;
        let w = words[i];
        i += 1;
        if let Some(body) = w.strip_prefix('#') {
            match resolve(body, streams) {
                Some(id) => edit.stream = Some(id),
                None => edit.errors.push(EditError::UnknownStream(body.into())),
            }
        } else if let Some(body) = w.strip_prefix('@') {
            parse_context_token(&mut edit, body, contexts);
        } else if let Some(body) = w.strip_prefix('!') {
            match set_or_clear(body, |b| {
                b.parse::<u8>().ok().filter(|p| (1..=5).contains(p))
            }) {
                Some(v) => edit.priority = Some(v),
                None => edit.errors.push(EditError::BadPriority(body.into())),
            }
        } else if let Some(body) = w.strip_prefix('%') {
            match set_or_clear(body, parse_energy) {
                Some(v) => edit.energy = Some(v),
                None => edit.errors.push(EditError::BadEnergy(body.into())),
            }
        } else if let Some(body) = w.strip_prefix('~') {
            match set_or_clear(body, parse_duration_s) {
                Some(v) => edit.duration_s = Some(v),
                None => edit.errors.push(EditError::BadDuration(body.into())),
            }
        } else if let Some(body) = strip_target(w) {
            let (consumed, parsed) = take_date(&words, i, body, now, tz);
            i += consumed;
            match parsed {
                Some(v) => edit.target = Some(v),
                None => edit.errors.push(EditError::BadDate(body.into())),
            }
        } else if let Some(body) = strip_due(w) {
            let (consumed, parsed) = take_date(&words, i, body, now, tz);
            i += consumed;
            match parsed {
                Some(v) => edit.due = Some(v),
                None => edit.errors.push(EditError::BadDate(body.into())),
            }
        } else if let Some(body) = w.strip_prefix('^') {
            let (consumed, parsed) = take_date(&words, i, body, now, tz);
            i += consumed;
            match parsed {
                Some(v) => edit.scheduled = Some(v),
                None => edit.errors.push(EditError::BadDate(body.into())),
            }
        } else if let Some((severity, body)) = rules::strip(w) {
            match rules::parse(severity, body, places, now, tz) {
                Ok(rule) => edit.rules.push(rule),
                Err(e) => edit.errors.push(e),
            }
        } else if let Some(body) = w.strip_prefix("blocked:").filter(|b| !b.is_empty()) {
            parse_blocker_token(&mut edit, body);
        } else if let Some(body) = w.strip_prefix("stale:").filter(|b| !b.is_empty()) {
            match body {
                "never" => edit.never_stale = Some(true),
                "-" => edit.never_stale = Some(false),
                _ => edit.errors.push(EditError::BadStale(body.into())),
            }
        } else {
            edit.errors.push(EditError::NotAToken(w.into()));
        }
        debug_assert!(i > start, "annotate::parse cursor did not advance");
    }
    edit
}

/// `@ctx`, `@-ctx`, or a bare `@-` meaning "clear them all".
fn parse_context_token(edit: &mut TaskEdit, body: &str, contexts: &[NamedRef<'_>]) {
    match body.strip_prefix('-') {
        Some("") => edit.clear_contexts = true,
        Some(name) => match resolve(name, contexts) {
            Some(id) => edit.remove_contexts.push(id),
            None => edit.errors.push(EditError::UnknownContext(name.into())),
        },
        None => match resolve(body, contexts) {
            Some(id) => edit.add_contexts.push(id),
            None => edit.errors.push(EditError::UnknownContext(body.into())),
        },
    }
}

/// `blocked:id`, `blocked:-id`, or `blocked:-` meaning "clear them all".
fn parse_blocker_token(edit: &mut TaskEdit, body: &str) {
    if body == "-" {
        edit.clear_blockers = true;
        return;
    }
    let (raw, removes) = body.strip_prefix('-').map_or((body, false), |r| (r, true));
    match EntityRef::parse(raw, EntityKind::Task) {
        Ok(id) if removes => edit.remove_blockers.push(id),
        Ok(id) => edit.add_blockers.push(id),
        Err(_) => edit.errors.push(EditError::BadBlocker(raw.into())),
    }
}

/// `-` clears; anything else goes through `f`.
fn set_or_clear<T>(body: &str, f: impl Fn(&str) -> Option<T>) -> Option<Set<T>> {
    if body == "-" {
        return Some(Set::Clear);
    }
    f(body).map(Set::To)
}

/// Greedily read a date starting at `head`, extending into the following words
/// (up to three) so "next friday" beats "next". Returns how many extra words
/// were consumed alongside the result.
fn take_date(
    words: &[&str],
    next: usize,
    head: &str,
    now: Timestamp,
    tz: &TimeZone,
) -> (usize, Option<Set<SunriseTime>>) {
    /// Words a date expression may span, matching the capture parser.
    const MAX_DATE_WORDS: usize = 3;
    if head == "-" {
        return (0, Some(Set::Clear));
    }
    let available = words.len().saturating_sub(next).min(MAX_DATE_WORDS - 1);
    for extra in (0..=available).rev() {
        let mut text = head.to_string();
        for w in &words[next..next + extra] {
            text.push(' ');
            text.push_str(w);
        }
        if let Some(at) = parse_when_time(&text, now, tz) {
            return (extra, Some(Set::To(at)));
        }
    }
    (0, None)
}

/// `due:tomorrow` and the capture-style `*due:tomorrow*` both work: the second
/// is what the capture grammar documents, and typing the first is what people
/// actually do.
fn strip_due(w: &str) -> Option<&str> {
    let body = w
        .strip_prefix("*due:")
        .and_then(|b| b.strip_suffix('*'))
        .or_else(|| w.strip_prefix("due:"))?;
    (!body.is_empty()).then_some(body)
}

/// `target:friday`, the soft deadline, as `due:` is the hard one.
fn strip_target(w: &str) -> Option<&str> {
    let body = w.strip_prefix("target:")?;
    (!body.is_empty()).then_some(body)
}

/// Case-insensitive exact-then-unique-prefix resolution, matching the capture
/// parser's rule so `#trav` means the same thing in both prompts.
fn resolve(typed: &str, candidates: &[NamedRef<'_>]) -> Option<EntityRef> {
    let lower = typed.to_lowercase();
    let rows: Vec<(EntityRef, String)> = candidates
        .iter()
        .map(|c| (c.id, c.name.to_lowercase()))
        .collect();
    if let Some((id, _)) = rows.iter().find(|(_, n)| *n == lower) {
        return Some(*id);
    }
    let mut hits = rows.iter().filter(|(_, n)| n.starts_with(&lower));
    match (hits.next(), hits.next()) {
        (Some((id, _)), None) => Some(*id),
        _ => None,
    }
}

/// `30m` / `2h` / `1h30m` / `90` (bare minutes) → seconds.
fn parse_duration_s(s: &str) -> Option<u64> {
    let t = s.trim().to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    if let Ok(mins) = t.parse::<u64>() {
        return mins.checked_mul(60);
    }
    let mut total = 0u64;
    let mut digits = String::new();
    for c in t.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        let n: u64 = digits.parse().ok()?;
        digits.clear();
        let unit = match c {
            'm' => 60,
            'h' => 3600,
            'd' => 86400,
            _ => return None,
        };
        total = total.checked_add(n.checked_mul(unit)?)?;
    }
    // A trailing number with no unit ("1h30") is a typo, as it is in capture.
    (digits.is_empty() && total > 0).then_some(total)
}

/// `2026-01-02 09:00` in the user's zone, or `2026-01-02` for a whole day.
///
/// A value with no instant to show in `tz` shows its stored text instead
/// (`docs/11-adr/0066-times-survive-travel.md` §3), never another time.
fn stamp(t: &SunriseTime, tz: &TimeZone) -> String {
    if let SunriseTime::AllDay { date } = t {
        return format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day());
    }
    let Ok(at) = t.to_instant(tz) else {
        return t.to_string();
    };
    let dt = at.to_zoned(tz.clone()).datetime();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute()
    )
}

/// Word for an energy level.
const fn energy_word(e: &Energy) -> &'static str {
    match e {
        Energy::Low => "%low",
        // The parser only produces known levels; an unknown one reads as its
        // fallback, like everywhere else logic reads it.
        Energy::Med | Energy::Unknown(_) => "%med",
        Energy::High => "%high",
    }
}

#[cfg(test)]
mod tests;
