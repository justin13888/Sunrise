//! Streams, contexts and routines: the vault's shape, listed and edited.
//!
//! Each plural is the listing and owns the verbs that change the set
//! (`streams create`, `contexts archive`, `routines skip`), the way
//! `streams move` always has. The singular (`stream <name>`) lists what is
//! *in* one, and a verb there would collide with a stream called `create`.

use sunrise_cli::i18n::strings;
use sunrise_client_core::editor::{routine_form, routine_patch, RoutineFields};
use sunrise_core::{Command, Query, QueryResult};
use sunrise_domain::{
    routine_rows, CivilOffset, ContextDraft, ContextPatch, OccurrenceKey, RRule, Routine,
    RoutineCatchupPolicy, RoutineDraft, RoutineScope, RoutineView, StreamColor, StreamDraft,
    StreamPatch, SunriseTime, TaskTemplate,
};
use sunrise_id::{EntityKind, EntityRef};

use super::{
    count, flag_value, has, positionals, resolve_context, resolve_home, resolve_stream, Archived,
    CmdResult, Ctx, LiveNames,
};

/// `streams [move|create|edit|archive|unarchive|delete …]`.
pub(super) async fn streams(ctx: &Ctx<'_>, rest: &[String]) -> CmdResult {
    match rest.first().map(String::as_str) {
        None => list_streams(ctx).await,
        Some("move") => move_stream(ctx, &rest[1..]).await,
        Some("create") => create_stream(ctx, &rest[1..]).await,
        Some("edit") => edit_stream(ctx, &rest[1..]).await,
        Some(verb @ ("archive" | "unarchive")) => {
            let id = resolve_stream(ctx.core, &rest[1..].join(" "), Archived::Include).await?;
            refuse_inbox(id)?;
            let archived = verb == "archive";
            let patch = StreamPatch {
                archived: Some(archived),
                ..Default::default()
            };
            ctx.submit(
                Command::UpdateStream { id, patch },
                strings::undo::archive_stream(&id.to_str()),
            )
            .await?;
            println!("{}  {verb}d", id.to_str());
            Ok(())
        }
        Some("delete") => delete_stream(ctx, &rest[1..]).await,
        Some(other) => Err(strings::streams::unknown_verb(other).into()),
    }
}

/// `streams delete <id|name>... [--move-to <stream>]`: tombstone the stream
/// and re-home everything it held, in one commit (ADR-0046 §4): to
/// `--move-to`'s stream, or to no stream without it. Its child streams become
/// top-level either way. Nothing it held is deleted.
async fn delete_stream(ctx: &Ctx<'_>, args: &[String]) -> CmdResult {
    const FLAGS: &[&str] = &["--move-to"];
    let target = positionals(args, FLAGS, &["--detach"]).join(" ");
    let id = resolve_stream(ctx.core, &target, Archived::Include).await?;
    refuse_inbox(id)?;
    let disposition = match flag_value(args, "--move-to") {
        Some(to) => match resolve_home(ctx.core, &to, Archived::Exclude).await? {
            Some(to) => sunrise_domain::Disposition::MoveTo(to),
            None => sunrise_domain::Disposition::Detach,
        },
        None => sunrise_domain::Disposition::Detach,
    };
    ctx.submit(
        Command::DeleteStream { id, disposition },
        strings::undo::delete(&id.to_str()),
    )
    .await?;
    match disposition.target() {
        Some(to) => println!(
            "deleted  {}  ({})",
            id.to_str(),
            strings::streams::moved_into(&to.to_str())
        ),
        None => println!("deleted  {}", id.to_str()),
    }
    Ok(())
}

/// The Inbox is a view, not a stream: it has no Stream entity to write to.
fn refuse_inbox(id: EntityRef) -> CmdResult {
    if id == sunrise_domain::inbox_stream_ref() {
        return Err(strings::streams::inbox_fixed().into());
    }
    Ok(())
}

/// A state after a row, ` [archived]`, or nothing when the row is not in it.
fn mark(on: bool, state: fn() -> String) -> String {
    if on {
        format!(" [{}]", state())
    } else {
        String::new()
    }
}

async fn list_streams(ctx: &Ctx<'_>) -> CmdResult {
    if let QueryResult::Streams(rows) = ctx.core.query(Query::StreamList).await? {
        if ctx.json {
            sunrise_cli::json::print(&rows.iter().map(sunrise_cli::json::stream).collect());
            return Ok(());
        }
        for s in rows {
            let mark = mark(s.archived, strings::streams::archived);
            println!(
                "{}  {:<24} {}{mark}",
                s.id.to_str(),
                s.name,
                strings::streams::open(count(s.open_task_count))
            );
        }
    }
    Ok(())
}

/// A colour name, refusing one this build does not know rather than writing
/// it through as an unknown variant.
fn color(raw: &str) -> CmdResult<StreamColor> {
    let c = StreamColor::from_raw(&raw.trim().to_ascii_lowercase());
    if c.is_unknown() {
        return Err(strings::streams::unknown_color(raw).into());
    }
    Ok(c)
}

/// A note-shaped description from one argument: one paragraph per
/// blank-line-separated run, as a task's note is written.
fn description(text: &str) -> sunrise_domain::NoteBody {
    sunrise_domain::encode_note_body(&sunrise_domain::note_body_from_plain_text(text))
}

/// `streams create <name>... [--color c] [--parent <stream>] [--icon i]`.
async fn create_stream(ctx: &Ctx<'_>, args: &[String]) -> CmdResult {
    const FLAGS: &[&str] = &["--color", "--parent", "--icon", "--description"];
    let name = positionals(args, FLAGS, &[]).join(" ");
    if name.trim().is_empty() {
        return Err(strings::streams::create_usage().into());
    }
    let parent_id = match flag_value(args, "--parent") {
        Some(p) => Some(resolve_stream(ctx.core, &p, Archived::Exclude).await?),
        None => None,
    };
    let draft = StreamDraft {
        name: name.trim().to_owned(),
        color: flag_value(args, "--color")
            .as_deref()
            .map(color)
            .transpose()?,
        parent_id,
        icon: flag_value(args, "--icon"),
        description: flag_value(args, "--description").map(|d| description(&d)),
        ..Default::default()
    };
    let res = ctx
        .submit(Command::CreateStream(draft), strings::undo::create(&name))
        .await?;
    println!("{}  {}", res.entity.to_str(), name.trim());
    Ok(())
}

/// `streams edit <id|name>... [--name N] [--color c] [--icon i|-]
/// [--description d|-]`.
async fn edit_stream(ctx: &Ctx<'_>, args: &[String]) -> CmdResult {
    const FLAGS: &[&str] = &["--name", "--color", "--icon", "--description"];
    let target = positionals(args, FLAGS, &[]).join(" ");
    let id = resolve_stream(ctx.core, &target, Archived::Include).await?;
    refuse_inbox(id)?;
    let clearable = |v: Option<String>| v.map(|v| (v != "-").then_some(v));
    let patch = StreamPatch {
        name: flag_value(args, "--name"),
        color: flag_value(args, "--color")
            .as_deref()
            .map(color)
            .transpose()?,
        icon: clearable(flag_value(args, "--icon")),
        description: clearable(flag_value(args, "--description"))
            .map(|d| d.map(|d| description(&d))),
        ..Default::default()
    };
    if patch.name.is_none()
        && patch.color.is_none()
        && patch.icon.is_none()
        && patch.description.is_none()
    {
        return Err(strings::streams::edit_usage().into());
    }
    ctx.submit(
        Command::UpdateStream { id, patch },
        strings::undo::edit(&target),
    )
    .await?;
    println!("{}  {}", id.to_str(), strings::general::updated());
    Ok(())
}

/// `sunrise streams move <id|name> before <id|name>` /
/// `sunrise streams move <id|name> last`.
///
/// The reorder the sidebar does by dragging, as one shot. Both halves are
/// joined rather than taken positionally, so an unquoted multi-word name works
/// exactly as it does for `sunrise stream home renovation`; `before` and
/// `last` are what separate the two names, which is why a stream may not be
/// called either. That is a cheaper rule than a flag, and it reads aloud.
///
/// The Inbox is refused on both sides: it is synthetic, it has no Stream
/// entity to write a key to, and it is pinned to the top of every listing.
async fn move_stream(ctx: &Ctx<'_>, args: &[String]) -> CmdResult {
    let core = ctx.core;
    let sep = args
        .iter()
        .position(|a| a == "before" || a == "last")
        .ok_or_else(strings::streams::move_usage)?;
    let moved = args[..sep].join(" ");
    let target = args[sep + 1..].join(" ");
    let to_last = args[sep] == "last";
    if moved.trim().is_empty() || to_last != target.trim().is_empty() {
        return Err(strings::streams::move_usage().into());
    }

    let moved = resolve_stream(core, &moved, Archived::Include).await?;
    let target = if to_last {
        None
    } else {
        Some(resolve_stream(core, &target, Archived::Include).await?)
    };
    if moved == sunrise_domain::inbox_stream_ref() || target == Some(moved) {
        return Err(strings::streams::inbox_fixed().into());
    }

    let QueryResult::Streams(rows) = core.query(Query::StreamList).await? else {
        return Err(strings::general::unexpected_result().into());
    };
    // Everything but the moved row and the synthetic Inbox, in list order.
    // Dropping the moved row first is what makes "move it one place down"
    // work: its own key must not be one of the bounds it lands between.
    let others: Vec<_> = rows
        .iter()
        .filter(|s| s.id != moved && s.id != sunrise_domain::inbox_stream_ref())
        .collect();
    let at = match target {
        None => others.len(),
        Some(t) => others
            .iter()
            .position(|s| s.id == t)
            .ok_or_else(strings::streams::not_in_list)?,
    };
    let after = at.checked_sub(1).map(|i| others[i].sort_order.as_str());
    let before = others.get(at).map(|s| s.sort_order.as_str());

    let key = sunrise_domain::sort_order::between(after, before)
        .map_err(|e| strings::streams::cannot_place(&e.to_string()))?;
    let patch = StreamPatch {
        sort_order: Some(key),
        ..Default::default()
    };
    ctx.submit(
        Command::UpdateStream { id: moved, patch },
        strings::undo::reorder(),
    )
    .await?;

    // Print the new order, because the whole point of the command is the
    // order and a silent success would have to be checked with a second one.
    if let QueryResult::Streams(rows) = core.query(Query::StreamList).await? {
        for s in rows {
            println!("{}  {}", s.id.to_str(), s.name);
        }
    }
    Ok(())
}

/// `stream <id|name>` — the tasks in one stream.
///
/// Singular lists the tasks *in* one; plural lists the rows. The argument is
/// joined rather than taken as `rest[0]` so an unquoted multi-word name
/// (`sunrise stream home renovation`) works, exactly as `capture` and
/// `search` already join theirs.
pub(super) async fn stream_tasks(ctx: &Ctx<'_>, rest: &[String]) -> CmdResult {
    let id = resolve_stream(ctx.core, &rest.join(" "), Archived::Include).await?;
    super::tasks::list(ctx, ctx.core.query(Query::StreamTasks(id)).await?).await
}

/// `context <id|name>` — the tasks carrying one context.
pub(super) async fn context_tasks(ctx: &Ctx<'_>, rest: &[String]) -> CmdResult {
    let id = resolve_context(ctx.core, &rest.join(" "), Archived::Include).await?;
    super::tasks::list(ctx, ctx.core.query(Query::ContextTasks(id)).await?).await
}

/// `contexts [create|edit|archive|unarchive|delete …]`.
pub(super) async fn contexts(ctx: &Ctx<'_>, rest: &[String]) -> CmdResult {
    let args = rest.get(1..).unwrap_or_default();
    match rest.first().map(String::as_str) {
        None => {
            if let QueryResult::Contexts(rows) = ctx.core.query(Query::Contexts).await? {
                if ctx.json {
                    sunrise_cli::json::print(
                        &rows.iter().map(sunrise_cli::json::context).collect(),
                    );
                    return Ok(());
                }
                for c in rows {
                    let mark = mark(c.archived, strings::contexts::archived);
                    println!(
                        "{}  @{:<20} {}{mark}",
                        c.id.to_str(),
                        c.name,
                        strings::contexts::tasks(count(c.task_count))
                    );
                }
            }
            Ok(())
        }
        Some("create") => {
            let name = positionals(args, &["--description"], &[]).join(" ");
            let name = name.trim().trim_start_matches('@').to_owned();
            if name.is_empty() {
                return Err(strings::contexts::create_usage().into());
            }
            let draft = ContextDraft {
                name: name.clone(),
                description: flag_value(args, "--description"),
            };
            let res = ctx
                .submit(Command::CreateContext(draft), strings::undo::create(&name))
                .await?;
            println!("{}  @{name}", res.entity.to_str());
            Ok(())
        }
        Some("edit") => {
            let target = positionals(args, &["--name", "--description"], &[]).join(" ");
            let id = resolve_context(ctx.core, &target, Archived::Include).await?;
            let patch = ContextPatch {
                name: flag_value(args, "--name").map(|n| n.trim_start_matches('@').to_owned()),
                description: flag_value(args, "--description").map(|d| (d != "-").then_some(d)),
                archived: None,
            };
            if patch.name.is_none() && patch.description.is_none() {
                return Err(strings::contexts::edit_usage().into());
            }
            ctx.submit(
                Command::UpdateContext { id, patch },
                strings::undo::edit(&target),
            )
            .await?;
            println!("{}  {}", id.to_str(), strings::general::updated());
            Ok(())
        }
        Some(verb @ ("archive" | "unarchive")) => {
            let id = resolve_context(ctx.core, &args.join(" "), Archived::Include).await?;
            let patch = ContextPatch {
                archived: Some(verb == "archive"),
                ..Default::default()
            };
            ctx.submit(
                Command::UpdateContext { id, patch },
                strings::undo::archive_context(&id.to_str()),
            )
            .await?;
            println!("{}  {verb}d", id.to_str());
            Ok(())
        }
        Some("delete") => {
            let id = resolve_context(ctx.core, &args.join(" "), Archived::Include).await?;
            ctx.submit(
                Command::DeleteContext(id),
                strings::undo::delete(&id.to_str()),
            )
            .await?;
            println!("deleted  {}", id.to_str());
            Ok(())
        }
        Some(other) => Err(strings::contexts::unknown_verb(other).into()),
    }
}

/// Every routine in the vault.
async fn all_routines(ctx: &Ctx<'_>) -> CmdResult<Vec<RoutineView>> {
    match ctx.core.query(Query::Routines).await? {
        QueryResult::Routines(rs) => Ok(rs),
        _ => Err(strings::general::unexpected_result().into()),
    }
}

/// A routine by `rtn_` id, or by an exact or uniquely-prefixing title.
async fn resolve_routine(ctx: &Ctx<'_>, raw: &str) -> CmdResult<RoutineView> {
    let typed = raw.trim();
    if typed.is_empty() {
        return Err(strings::routines::needs_target().into());
    }
    let all = all_routines(ctx).await?;
    if let Ok(id) = EntityRef::parse(typed, EntityKind::Routine) {
        return all
            .into_iter()
            .find(|r| r.id == id)
            .ok_or_else(|| strings::routines::no_match(typed).into());
    }
    let lower = typed.to_lowercase();
    if let Some(r) = all
        .iter()
        .find(|r| r.template.title.to_lowercase() == lower)
    {
        return Ok(r.clone());
    }
    let hits: Vec<&RoutineView> = all
        .iter()
        .filter(|r| r.template.title.to_lowercase().starts_with(&lower))
        .collect();
    match hits.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(strings::routines::no_match(typed).into()),
        _ => Err(strings::routines::ambiguous(typed).into()),
    }
}

/// A rule body, `FREQ=…;…`, with an optional `RRULE:` prefix, or a phrase
/// such as `every monday`.
///
/// This goes through [`sunrise_domain::parse_recurrence`], the parser the
/// bindings use, not bare [`RRule::parse`]: that one keeps a value this build
/// does not know (it also reads stored rules back), so a typed `BYDAY=1MO`
/// would be saved as a routine that never fires.
fn rule(raw: &str) -> CmdResult<RRule> {
    sunrise_domain::parse_recurrence(raw).map_err(|e| strings::routines::bad_rule(&e).into())
}

fn catchup(raw: &str) -> CmdResult<RoutineCatchupPolicy> {
    let p = RoutineCatchupPolicy::from_raw(&raw.trim().to_ascii_lowercase());
    if p.is_unknown() {
        return Err(strings::routines::bad_catchup(raw).into());
    }
    Ok(p)
}

/// A priority, or `-` for none.
fn priority(raw: &str) -> CmdResult<Option<u8>> {
    if raw == "-" {
        return Ok(None);
    }
    match raw.parse::<u8>() {
        Ok(p @ 1..=5) => Ok(Some(p)),
        _ => Err(strings::capture::priority_out_of_range(raw).into()),
    }
}

/// A deadline after an occurrence's plan, `<days>[@HH:MM]`, or `-` for none.
fn offset(raw: &str) -> CmdResult<Option<CivilOffset>> {
    if raw == "-" {
        return Ok(None);
    }
    CivilOffset::parse(raw)
        .map(Some)
        .ok_or_else(|| strings::routines::bad_offset(raw).into())
}

/// `routines [create|edit|archive|unarchive|pause|resume|delete|skip|unskip|lapsed …]`.
pub(super) async fn routines(ctx: &Ctx<'_>, rest: &[String]) -> CmdResult {
    let args = rest.get(1..).unwrap_or_default();
    match rest.first().map(String::as_str) {
        None => {
            let rs = all_routines(ctx).await?;
            if ctx.json {
                let reader = ctx.reader();
                let row = |r| sunrise_cli::json::routine(r, &reader);
                sunrise_cli::json::print(&rs.iter().map(row).collect());
                return Ok(());
            }
            for (r, row) in rs.iter().zip(routine_rows(&rs)) {
                let next = match row.next {
                    Some(at) if r.is_all_day() => at.to_zoned(ctx.reader()).date().to_string(),
                    Some(at) => at.to_string(),
                    None => "-".to_string(),
                };
                let paused = mark(row.paused, strings::routines::paused);
                println!(
                    "{}  {:<28} {:<24} {}{paused}",
                    row.id.to_str(),
                    row.title,
                    row.rrule,
                    strings::routines::next_and_streak(&next, count(row.streak))
                );
                for o in &r.skipped {
                    if o.by_shift {
                        println!(
                            "    {}",
                            strings::routines::skipped_by_shift(o.key.as_str())
                        );
                    } else {
                        println!("    {}", strings::routines::skipped(o.key.as_str()));
                    }
                }
            }
            Ok(())
        }
        Some("create") => create_routine(ctx, args).await,
        Some("edit") => edit_routine(ctx, args).await,
        Some(verb @ ("archive" | "unarchive" | "pause" | "resume")) => {
            let r = resolve_routine(ctx, &args.join(" ")).await?;
            let mut patch = sunrise_domain::RoutinePatch::default();
            match verb {
                "archive" => patch.archived = Some(true),
                "unarchive" => patch.archived = Some(false),
                "pause" => patch.paused = Some(true),
                _ => patch.paused = Some(false),
            }
            ctx.submit(
                Command::UpdateRoutine {
                    id: r.id,
                    scope: RoutineScope::All,
                    patch,
                },
                strings::undo::edit(&r.template.title),
            )
            .await?;
            println!("{}  {verb}d", r.id.to_str());
            Ok(())
        }
        Some("delete") => {
            let r = resolve_routine(ctx, &args.join(" ")).await?;
            ctx.submit(
                Command::DeleteRoutine(r.id),
                strings::undo::delete(&r.template.title),
            )
            .await?;
            println!("deleted  {}", r.id.to_str());
            Ok(())
        }
        Some("skip") => skip_routine(ctx, args).await,
        Some("unskip") => unskip_routine(ctx, args).await,
        Some("lapsed") => {
            let now_ms = ctx.core.now_ms();
            super::tasks::list(
                ctx,
                ctx.core.query(Query::LapsedOccurrences { now_ms }).await?,
            )
            .await
        }
        Some(other) => Err(strings::routines::unknown_verb(other).into()),
    }
}

/// `routines create <title>... --rule <RRULE> [--stream S] [--zone Z]
/// [--starts <when>] [--all-day] [--ends <when>] [--catchup skip|merge|queue]
/// [--priority N] [--target D[@HH:MM]] [--due D[@HH:MM]] [--rules <rules>]`.
///
/// `--rule "3 days after completion"` makes one that repeats after it was
/// last done rather than on the calendar (ADR-0082). `--target` and `--due`
/// give each occurrence a target and a hard deadline that many days after its
/// plan.
///
/// With no `--zone` the routine follows the traveller (ADR-0066 §1): "every
/// day at 07:00" means 07:00 wherever its owner is, a `floating` anchor at
/// the `--starts` wall clock in the reader's zone. `--zone` pins it there: a
/// `zoned` anchor that keeps firing at 07:00 in that zone wherever the reader
/// goes. With `--all-day` each occurrence is a day, wherever the reader is.
async fn create_routine(ctx: &Ctx<'_>, args: &[String]) -> CmdResult {
    const FLAGS: &[&str] = &[
        "--rule",
        "--stream",
        "--zone",
        "--starts",
        "--ends",
        "--catchup",
        "--priority",
        "--target",
        "--due",
        "--rules",
    ];
    let title = positionals(args, FLAGS, &["--all-day"]).join(" ");
    let (Some(rule_text), false) = (flag_value(args, "--rule"), title.trim().is_empty()) else {
        return Err(strings::routines::create_usage().into());
    };
    let reader = ctx.reader();
    let pinned = flag_value(args, "--zone");
    let all_day = whole_days(ctx, args)?;
    let timezone = match &pinned {
        Some(z) => {
            sunrise_client_core::civil::reader_zone(z)?;
            z.clone()
        }
        None => reader
            .iana_name()
            .map(str::to_owned)
            .ok_or_else(strings::routines::needs_zone)?,
    };
    let stream_id = match flag_value(args, "--stream") {
        Some(s) => resolve_home(ctx.core, &s, Archived::Exclude).await?,
        None => None,
    };
    let starts_at = match flag_value(args, "--starts") {
        Some(w) => sunrise_domain::capture::parse_when(&w, ctx.now(), &reader)
            .ok_or_else(|| strings::capture::unreadable_date(&w))?,
        None => ctx.now(),
    };
    // The wall clock `--starts` names, in the zone the anchor is read in.
    let civil = starts_at
        .to_zoned(sunrise_client_core::civil::reader_zone(&timezone)?)
        .datetime();
    let starts_at = if all_day {
        SunriseTime::all_day(civil.date())
    } else if pinned.is_some() {
        sunrise_domain::SunriseTime::zoned(civil, timezone.clone())
    } else {
        sunrise_domain::SunriseTime::floating(civil)
    };
    let ends_at = match flag_value(args, "--ends") {
        Some(e) => end(ctx, &e)?.map(|e| sunrise_domain::end_of_series(&starts_at, e, &timezone)),
        None => None,
    };
    let draft = RoutineDraft {
        template: TaskTemplate {
            title: title.trim().to_owned(),
            stream_id,
            contexts: Vec::new(),
            energy: None,
            priority: flag_value(args, "--priority")
                .as_deref()
                .map(priority)
                .transpose()?
                .flatten(),
            estimated_duration_s: None,
            body: None,
            target_offset: offset_flag(args, "--target", None)?,
            hard_due_offset: offset_flag(args, "--due", None)?,
            unknown: sunrise_domain::Unknowns::new(),
        },
        rrule: rule(&rule_text)?,
        timezone,
        starts_at,
        ends_at,
        scheduling_constraints: match flag_value(args, "--rules") {
            Some(line) => rules(ctx, &line, &[]).await?,
            None => Vec::new(),
        },
        catchup_policy: flag_value(args, "--catchup")
            .as_deref()
            .map(catchup)
            .transpose()?
            .unwrap_or(RoutineCatchupPolicy::Skip),
        shift_policy: sunrise_domain::ShiftPolicy::Pause,
    };
    let res = ctx
        .submit(
            Command::CreateRoutine(draft),
            strings::undo::create(title.trim()),
        )
        .await?;
    println!("{}  {}", res.entity.to_str(), title.trim());
    Ok(())
}

/// Whether `--all-day` is there. A whole day has no time of day and is not in
/// one zone, so it is refused beside `--zone` or a `--starts` that names a time.
fn whole_days(ctx: &Ctx<'_>, args: &[String]) -> CmdResult<bool> {
    if !has(args, "--all-day") {
        return Ok(false);
    }
    let timed = flag_value(args, "--starts")
        .and_then(|w| sunrise_domain::capture::parse_when_time(&w, ctx.now(), &ctx.reader()))
        .is_some_and(|at| matches!(at, SunriseTime::Floating { .. } | SunriseTime::Zoned { .. }));
    if timed || flag_value(args, "--zone").is_some() {
        return Err(strings::routines::all_day_alone().into());
    }
    Ok(true)
}

/// The offset the flag `name` gives, `was` when it is not there.
fn offset_flag(
    args: &[String],
    name: &str,
    was: Option<CivilOffset>,
) -> CmdResult<Option<CivilOffset>> {
    flag_value(args, name).map_or(Ok(was), |raw| offset(&raw))
}

/// `routines edit <id|title>... [--title T] [--rule R] [--zone Z] [--floating]
/// [--all-day] [--starts <when>] [--ends <when>|-] [--stream S] [--priority N|-]
/// [--catchup p] [--target D[@HH:MM]|-] [--due D[@HH:MM]|-]
/// [--rules <rules>] [--scope this|all --at K]`.
///
/// `--zone` moves the routine to another zone keeping its wall-clock time
/// (ADR-0066 §1); `--floating` unpins it, so it follows the traveller at the
/// same wall-clock time; `--all-day` gives up the time of day, and a time in
/// `--starts` gives one back. `--starts` moves its start, keeping the time of
/// day, or the lack of one, when only a day is named, and `--ends` sets the
/// last day or time it may fall on, `-` for none.
///
/// `--scope` says how far the edit reaches
/// (`docs/02-domain/routines-and-recurrence.md` §Edit scope): `all` (the
/// default) edits the routine, and `this` edits the task of the one
/// occurrence `--at` names.
///
/// Through the client layer's routine editor
/// ([`sunrise_client_core::editor::routine_patch`]): the form starts as the
/// stored routine, the flags change what they name, and the patch carries only
/// what changed, so a template field a newer build wrote goes back untouched.
async fn edit_routine(ctx: &Ctx<'_>, args: &[String]) -> CmdResult {
    const FLAGS: &[&str] = &[
        "--title",
        "--rule",
        "--zone",
        "--starts",
        "--ends",
        "--stream",
        "--priority",
        "--catchup",
        "--target",
        "--due",
        "--scope",
        "--at",
        "--rules",
    ];
    let target = positionals(args, FLAGS, &["--floating", "--all-day"]).join(" ");
    let scope = edit_scope(
        flag_value(args, "--scope").as_deref(),
        flag_value(args, "--at").as_deref(),
    )?;
    let r = resolve_routine(ctx, &target).await?;
    let stored = RoutineFields::from(&r.routine);
    let mut form = routine_form(&stored);
    if let Some(t) = flag_value(args, "--title") {
        form.title = t;
    }
    if let Some(rr) = flag_value(args, "--rule") {
        form.rrule = rule(&rr)?;
    }
    if let Some(z) = flag_value(args, "--zone") {
        sunrise_client_core::civil::reader_zone(&z)?;
        form.timezone = z;
    }
    if let Some(s) = flag_value(args, "--stream") {
        form.stream_id = resolve_home(ctx.core, &s, Archived::Exclude).await?;
    }
    if let Some(p) = flag_value(args, "--priority") {
        form.priority = priority(&p)?;
    }
    if let Some(c) = flag_value(args, "--catchup") {
        form.catchup_policy = catchup(&c)?;
    }
    if let Some(e) = flag_value(args, "--ends") {
        form.ends_at = end(ctx, &e)?;
    }
    form.target_offset = offset_flag(args, "--target", form.target_offset.take())?;
    form.hard_due_offset = offset_flag(args, "--due", form.hard_due_offset.take())?;
    let moved = moved_anchor(ctx, &r.routine, &form.timezone, args)?;
    if let Some(anchor) = &moved {
        form.starts_at = anchor.clone();
    }
    let mut patch = routine_patch(&stored, &form)?;
    if moved.is_some() {
        patch.starts_at = moved;
    }
    if let Some(line) = flag_value(args, "--rules") {
        patch.scheduling_constraints = Some(rules(ctx, &line, &r.scheduling_constraints).await?);
    }
    // What the routine editor writes, the anchor `--starts`, `--floating` and
    // `--all-day` change, and the rules; nothing else is set here.
    if patch.template.is_none()
        && patch.rrule.is_none()
        && patch.timezone.is_none()
        && patch.catchup_policy.is_none()
        && patch.ends_at.is_none()
        && patch.starts_at.is_none()
        && patch.scheduling_constraints.is_none()
    {
        return Err(strings::routines::edit_usage().into());
    }
    let res = ctx
        .submit(
            Command::UpdateRoutine {
                id: r.id,
                scope,
                patch,
            },
            strings::undo::edit(&r.template.title),
        )
        .await?;
    println!("{}  {}", res.entity.to_str(), strings::general::updated());
    Ok(())
}

/// `held` with the scheduling rules `--rules` names changed: the `only:` and
/// `prefer:` tokens `sunrise edit` takes, and nothing else.
async fn rules(
    ctx: &Ctx<'_>,
    line: &str,
    held: &[sunrise_domain::ScheduleConstraint],
) -> CmdResult<Vec<sunrise_domain::ScheduleConstraint>> {
    let live = LiveNames::read(ctx).await?;
    let (streams, contexts, places) = live.named();
    let names = sunrise_domain::Names {
        streams: &streams,
        contexts: &contexts,
        places: &places,
    };
    let edit = sunrise_domain::parse_annotate(line, &names, ctx.now(), &ctx.reader());
    if let Some(e) = edit.errors.first() {
        return Err(e.describe().into());
    }
    match edit.constraints_for(held) {
        Some(next) if edit.is_only_rules() => Ok(next),
        _ => Err(strings::routines::rules_only().into()),
    }
}

/// The end `--ends` names, `-` for none: a day, which the routine may still
/// fall on, or a wall-clock time. A span (`+2w`) names a day.
fn end(ctx: &Ctx<'_>, raw: &str) -> CmdResult<Option<SunriseTime>> {
    if raw == "-" {
        return Ok(None);
    }
    let reader = ctx.reader();
    match sunrise_domain::capture::parse_when_time(raw, ctx.now(), &reader) {
        Some(SunriseTime::Instant { at }) => {
            Ok(Some(SunriseTime::all_day(at.to_zoned(reader).date())))
        }
        Some(end) => Ok(Some(end)),
        None => Err(strings::capture::unreadable_date(raw).into()),
    }
}

/// The anchor `--starts`, `--floating` and `--all-day` give `routine`, whose
/// zone is now `timezone`; `None` when they leave it as it is.
fn moved_anchor(
    ctx: &Ctx<'_>,
    routine: &Routine,
    timezone: &str,
    args: &[String],
) -> CmdResult<Option<SunriseTime>> {
    let to_days = whole_days(ctx, args)?;
    let floating = routine.follows_reader() || has(args, "--floating");
    let starts = flag_value(args, "--starts");
    let Some(was) = routine.anchor_civil() else {
        return Ok(None);
    };
    let (day, time) = match &starts {
        Some(w) => {
            let zone = if floating {
                ctx.reader()
            } else {
                sunrise_client_core::civil::reader_zone(timezone)?
            };
            moved_start(ctx, zone, w)?
        }
        None => (was.date(), None),
    };
    if to_days || (time.is_none() && routine.is_all_day()) {
        let anchor = SunriseTime::all_day(day);
        return Ok((starts.is_some() || anchor != routine.starts_at).then_some(anchor));
    }
    if starts.is_none() && floating == routine.follows_reader() {
        return Ok(None);
    }
    let civil = day.to_datetime(time.unwrap_or_else(|| was.time()));
    Ok(Some(if floating {
        SunriseTime::floating(civil)
    } else {
        SunriseTime::zoned(civil, timezone.to_owned())
    }))
}

/// The day `--starts` moves a routine to, and the time when it names one. A
/// named time is the routine's own, in whatever zone it is pinned to, as
/// `--ends` and `routines --json` have it. A day alone, or a span of days, has
/// no time; a shorter span is counted from now, and read in `zone`.
fn moved_start(
    ctx: &Ctx<'_>,
    zone: jiff::tz::TimeZone,
    raw: &str,
) -> CmdResult<(jiff::civil::Date, Option<jiff::civil::Time>)> {
    let reader = ctx.reader();
    let days = raw.trim().ends_with(['d', 'w', 'D', 'W']);
    let at = match sunrise_domain::capture::parse_when_time(raw, ctx.now(), &reader) {
        Some(SunriseTime::AllDay { date }) => return Ok((date, None)),
        Some(SunriseTime::Instant { at }) if days => return Ok((at.to_zoned(reader).date(), None)),
        Some(SunriseTime::Instant { at }) => at.to_zoned(zone).datetime(),
        Some(SunriseTime::Floating { civil }) => civil,
        _ => return Err(strings::capture::unreadable_date(raw).into()),
    };
    Ok((at.date(), Some(at.time())))
}

/// The scope `--scope` names, with the occurrence `--at` names for `this`. No
/// `--scope` is `all`.
fn edit_scope(raw: Option<&str>, at: Option<&str>) -> CmdResult<RoutineScope> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("all") => Ok(RoutineScope::All),
        Some("this") => Ok(RoutineScope::This {
            key: at.ok_or_else(strings::routines::scope_needs_at)?.into(),
        }),
        Some(_) => Err(strings::routines::bad_scope(raw.unwrap_or_default()).into()),
    }
}

/// `routines skip <id|title>... [--at <key>]`: skip one occurrence, the next
/// one or the one `--at` names. The core refuses a key that is not one of the
/// routine's.
async fn skip_routine(ctx: &Ctx<'_>, args: &[String]) -> CmdResult {
    let target = positionals(args, &["--at"], &[]).join(" ");
    let r = resolve_routine(ctx, &target).await?;
    let key: OccurrenceKey = match flag_value(args, "--at") {
        Some(k) => k.into(),
        None => r
            .next
            .as_ref()
            .map(|n| n.key.clone())
            .ok_or_else(strings::routines::no_next)?,
    };
    ctx.submit(
        Command::SkipRoutineOccurrence {
            id: r.id,
            occurrence_key: key.clone(),
        },
        strings::undo::skip(key.as_str(), &r.template.title),
    )
    .await?;
    println!(
        "{}  {}",
        r.id.to_str(),
        strings::routines::skipped(key.as_str())
    );
    Ok(())
}

/// `routines unskip <id|title>... [--at <key>]`: give back an occurrence that
/// was skipped, the soonest one ahead or the one `--at` names.
async fn unskip_routine(ctx: &Ctx<'_>, args: &[String]) -> CmdResult {
    let target = positionals(args, &["--at"], &[]).join(" ");
    let r = resolve_routine(ctx, &target).await?;
    let key: OccurrenceKey = match flag_value(args, "--at") {
        Some(k) => k.into(),
        None => r
            .skipped
            .iter()
            .find(|o| !o.by_shift)
            .map(|o| o.key.clone())
            .ok_or_else(strings::routines::none_skipped)?,
    };
    ctx.submit(
        Command::UnskipRoutineOccurrence {
            id: r.id,
            occurrence_key: key.clone(),
        },
        strings::undo::unskip(key.as_str(), &r.template.title),
    )
    .await?;
    println!(
        "{}  {}",
        r.id.to_str(),
        strings::routines::unskipped(key.as_str())
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_domain::{decode_note_body, Inline, NoteBlock};

    fn para(text: &str) -> NoteBlock {
        NoteBlock::Paragraph {
            inline: vec![Inline::text(text)],
        }
    }

    #[test]
    fn a_description_is_one_paragraph_per_blank_line_run() {
        let body = description(" Errands\r\nand chores \r\n\r\nWeekly ");
        assert_eq!(
            decode_note_body(&body).blocks,
            vec![para("Errands\nand chores"), para("Weekly")]
        );
    }

    #[test]
    fn a_description_with_no_words_is_an_empty_note() {
        assert!(decode_note_body(&description("  \n\n ")).blocks.is_empty());
    }
}
