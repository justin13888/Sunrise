//! The `--json` shapes: what a script reads instead of the table.
//!
//! Built field by field rather than by serialising the domain types, because
//! the domain's serde names are the domain's to change and these are a
//! contract: a field here is added, never renamed or removed, and every name
//! is documented in `docs/07-clients/overview.md` §JSON output. Times carry
//! their kind, exactly as the table does, so a script can tell a floating
//! 09:00 from a pinned one (`docs/11-adr/0066-times-survive-travel.md` §4).

use std::collections::BTreeMap;

use jiff::tz::TimeZone;
use serde_json::{json, Value};
use sunrise_client_core::history::ReplayedStep;
use sunrise_core::queries::{ContextRow, DeviceRow, IdentitySide, SearchResults, StreamRow};
use sunrise_domain::search::Highlighted;
use sunrise_domain::{Block, RoutineView, SavedView, SunriseTime, Task};
use sunrise_id::EntityRef;

/// An id as text.
fn id(r: EntityRef) -> Value {
    Value::String(r.to_str())
}

fn ids<'a>(refs: impl IntoIterator<Item = &'a EntityRef>) -> Value {
    Value::Array(refs.into_iter().copied().map(id).collect())
}

/// A stored time: `{kind, value, zone, at_ms}`.
///
/// `kind` is `instant`, `zoned`, `floating`, `all_day`, or a newer build's
/// kind verbatim; `value` is the round-trippable rendering; `zone` is a zoned
/// value's own zone; `at_ms` is where it falls for this reader, `null` when
/// it cannot be placed.
#[must_use]
pub fn time(v: &SunriseTime, reader: &TimeZone) -> Value {
    let (kind, zone) = match v {
        SunriseTime::Instant { .. } => ("instant".to_owned(), None),
        SunriseTime::Zoned { tz, .. } => ("zoned".to_owned(), Some(tz.clone())),
        SunriseTime::Floating { .. } => ("floating".to_owned(), None),
        SunriseTime::AllDay { .. } => ("all_day".to_owned(), None),
        SunriseTime::Unknown { kind, .. } => (kind.clone(), None),
    };
    json!({
        "kind": kind,
        "value": v.to_string(),
        "zone": zone,
        "at_ms": v.resolve_in(reader).map(jiff::Timestamp::as_millisecond),
    })
}

fn opt_time(v: Option<&SunriseTime>, reader: &TimeZone) -> Value {
    v.map_or(Value::Null, |v| time(v, reader))
}

/// How many files each task has, as `Query::AttachmentCounts` answers;
/// `None` for tasks of a shared stream, whose files this vault does not count.
pub type Files<'a> = Option<&'a BTreeMap<EntityRef, u32>>;

/// A task: every field a triage pass reads. `note` is the note as plain
/// text (Markdown), `null` when there is none.
#[must_use]
pub fn task(t: &Task, reader: &TimeZone, files: Files<'_>) -> Value {
    let note = t.body.as_ref().filter(|b| !b.is_empty()).map(|b| {
        sunrise_domain::note_body_to_markdown(&sunrise_domain::decode_note_body(b).blocks)
    });
    json!({
        "id": t.id.to_str(),
        "title": t.title,
        "state": t.state.as_str(),
        "stream": t.stream_id.map(|s| s.to_str()),
        "contexts": ids(&t.contexts),
        "priority": t.priority,
        "energy": t.energy.as_ref().map(sunrise_domain::Energy::as_str),
        "estimate_s": t.estimated_duration_s,
        "scheduled_at": opt_time(t.planned_at.as_ref(), reader),
        "due_at": opt_time(t.hard_due_at.as_ref(), reader),
        "target_at": opt_time(t.target_at.as_ref(), reader),
        "completed_at": opt_time(t.completed_at.as_ref(), reader),
        "deferred_count": t.deferred_count,
        "blocked_by": ids(&t.blocked_by),
        "note": note,
        "updated_at_ms": t.updated_at.as_millisecond(),
        "sort_order": t.sort_order,
        "cancel_reason": t.drop_reason(),
        "late_acknowledged_at_ms": t.late_acknowledged_at.map(jiff::Timestamp::as_millisecond),
        "never_stale": t.never_stale,
        "routine": t.routine_id.map(|r| r.to_str()),
        "hard_constraint_violated": t.hard_constraint_violated,
        "constraints": constraints(&t.scheduling_constraints),
        "attachments": files.map(|f| f.get(&t.id).copied().unwrap_or(0)),
    })
}

/// Scheduling rules, each `{severity, time_of_day, days, dates, places}`: a
/// dimension it does not restrict is `null`, or an empty array.
#[must_use]
pub fn constraints(list: &[sunrise_domain::ScheduleConstraint]) -> Value {
    list.iter()
        .map(|c| {
            let clock = |t: jiff::civil::Time| t.strftime("%H:%M").to_string();
            json!({
                "severity": c.severity.as_str(),
                "time_of_day": c.time_of_day.as_ref().map(|w| {
                    json!({ "start": clock(w.start), "end": clock(w.end) })
                }),
                "days": c.days_of_week.iter().map(|d| d.as_str().to_owned()).collect::<Vec<_>>(),
                "dates": c.date_range.as_ref().map(|d| {
                    json!({
                        "start": d.start.to_string(),
                        "end": d.end.map(|e| e.to_string()),
                    })
                }),
                "places": ids(&c.at_place),
            })
        })
        .collect()
}

/// One blocker of `sunrise show`: `{id, title, open}`, `title` `null` when it
/// was deleted or is not on this device.
#[must_use]
pub fn blocker(b: &sunrise_core::BlockerRow) -> Value {
    json!({ "id": b.task.to_str(), "title": b.title, "open": b.open })
}

/// A task's lateness for the reader: `{state, since_ms}`, `state` one of
/// `late_hard`, `late_soft`, `stale`, `on_track` (ADR-0047 §2).
#[must_use]
pub fn lateness(l: &sunrise_domain::LatenessState) -> Value {
    json!({
        "state": l.state.as_str(),
        "since_ms": l.since.map(jiff::Timestamp::as_millisecond),
    })
}

/// A row of Today as ADR-0047 composes it: the task, with `today_group`
/// (`planned`, `carried_over`, `due_today`, `late`), `deadline` (`hard` or
/// `target` for a `due_today` row, else `null`) and `lateness`.
#[must_use]
pub fn today_row(r: &sunrise_core::TodayRow, reader: &TimeZone, files: Files<'_>) -> Value {
    let mut v = task(&r.task, reader, files);
    if let Value::Object(map) = &mut v {
        map.insert("today_group".into(), r.group.as_str().into());
        map.insert(
            "deadline".into(),
            r.deadline.map_or(Value::Null, |d| match d {
                sunrise_domain::TodayRowDeadline::Hard => "hard".into(),
                sunrise_domain::TodayRowDeadline::Target => "target".into(),
            }),
        );
        map.insert("lateness".into(), lateness(&r.lateness));
    }
    v
}

/// A list of tasks.
#[must_use]
pub fn tasks(ts: &[Task], reader: &TimeZone, files: Files<'_>) -> Value {
    Value::Array(ts.iter().map(|t| task(t, reader, files)).collect())
}

/// A saved view: `{id, name, view, spec, query, contexts, context_ids,
/// streams, sort, sort_order}`. `spec` is the one-line summary, `query` the
/// filter's free text, and `contexts` the contexts' current names (the shape
/// the per-device file had, kept), beside their ids. Unresolved names an
/// import kept are in `contexts` too, with no id.
#[must_use]
pub fn saved_view(
    v: &SavedView,
    context_name: &dyn Fn(EntityRef) -> Option<String>,
    spec: &str,
) -> Value {
    let mut names: Vec<String> = v
        .filter
        .contexts
        .iter()
        .filter_map(|c| context_name(*c))
        .collect();
    names.extend(v.filter.context_names.iter().cloned());
    json!({
        "id": v.id.to_str(),
        "name": v.name,
        "view": v.view.as_str(),
        "spec": spec,
        "query": v.filter.text,
        "contexts": names,
        "context_ids": ids(&v.filter.contexts),
        "streams": ids(&v.filter.streams),
        "sort": v.sort.as_str(),
        "sort_order": v.sort_order,
    })
}

/// Highlighted text: `{text, ranges}`, each range `[start, end]` in Unicode
/// scalars, half-open.
fn highlighted(h: &Highlighted) -> Value {
    json!({
        "text": h.text,
        "ranges": h.ranges.iter().map(|(s, e)| json!([s, e])).collect::<Vec<_>>(),
    })
}

/// What `sunrise search` found: `{canonical, notices, groups}`. Each group is
/// `{kind, total, hits}` in the core's fixed order, and each hit
/// `{id, opens, title, snippet, task}`: `title` and `snippet` highlighted,
/// `snippet` `null` when the body did not match, and `task` the whole task
/// for a task hit, else `null`. Each notice is `{code, start, end, detail}`.
#[must_use]
pub fn search(
    r: &SearchResults,
    tasks: &BTreeMap<EntityRef, Task>,
    reader: &TimeZone,
    files: Files<'_>,
) -> Value {
    json!({
        "canonical": r.canonical,
        "notices": r.notices.iter().map(|n| json!({
            "code": n.kind.code(),
            "start": n.start,
            "end": n.end,
            "detail": n.detail,
        })).collect::<Vec<_>>(),
        "groups": r.groups.iter().map(|g| json!({
            "kind": g.kind.as_str(),
            "total": g.total,
            "hits": g.hits.iter().map(|h| json!({
                "id": h.entity.to_str(),
                "opens": h.opens.to_str(),
                "title": highlighted(&h.title),
                "snippet": h.snippet.as_ref().map_or(Value::Null, highlighted),
                "task": tasks.get(&h.entity).map_or(Value::Null, |t| task(t, reader, files)),
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

/// A row of `sunrise streams`.
#[must_use]
pub fn stream(s: &StreamRow) -> Value {
    json!({
        "id": s.id.to_str(),
        "name": s.name,
        "color": s.color.as_str(),
        "open_tasks": s.open_task_count,
        "archived": s.archived,
        "paused": s.paused,
        "sort_order": s.sort_order,
    })
}

/// A row of `sunrise contexts`.
#[must_use]
pub fn context(c: &ContextRow) -> Value {
    json!({
        "id": c.id.to_str(),
        "name": c.name,
        "description": c.description,
        "tasks": c.task_count,
        "archived": c.archived,
    })
}

/// A row of `sunrise routines`.
#[must_use]
pub fn routine(r: &RoutineView, reader: &TimeZone) -> Value {
    json!({
        "id": r.id.to_str(),
        "title": r.template.title,
        "rule": sunrise_domain::rrule_summary(&r.rrule),
        "starts_at": time(&r.starts_at, reader),
        "ends_at": r.ends_at.as_ref().map(|e| time(e, reader)),
        "next_ms": r.next.as_ref().map(|n| n.at.as_millisecond()),
        "next_key": r.next.as_ref().map(|n| n.key.as_str()),
        "skipped": r.skipped.iter().map(|o| json!({
            "key": o.key.as_str(),
            "at_ms": o.at.as_millisecond(),
            "by_shift": o.by_shift,
        })).collect::<Vec<_>>(),
        "target": r.template.target_offset.as_ref().map(ToString::to_string),
        "due": r.template.hard_due_offset.as_ref().map(ToString::to_string),
        "paused": r.paused,
        "streak": r.streak.streak_counter,
    })
}

/// A row of `sunrise devices`.
#[must_use]
pub fn device(d: &DeviceRow, this_device: &[u8; 16]) -> Value {
    json!({
        "id": sunrise_client_core::ids::hex_id(&d.device_id),
        "nickname": d.nickname,
        "platform": d.platform,
        "this_device": &d.device_id == this_device,
        "revoked": d.revoked,
        "read_bounded": d.read_bounded,
        "current": d.current,
        "admitted_after_revocation": d.admitted_after_revocation,
        "revoked_by_authority": d.revoked_by_authority,
        "withdrawable": d.withdrawable,
        "removal_retires_code": d.removal_retires_code,
        "removal_leaves_identity": d.removal_leaves_identity,
        "removal_unfinished": d.removal_unfinished,
    })
}

/// A row of `sunrise identity sides`, and of `sides` in `sunrise identity`.
#[must_use]
pub fn identity_side(s: &IdentitySide) -> Value {
    json!({
        "id": sunrise_client_core::ids::hex_id(&s.identity_id),
        "replaced": sunrise_client_core::ids::hex_id(&s.replaced_identity_id),
        "maker": sunrise_client_core::ids::hex_id(&s.maker),
        "maker_name": s.maker_name,
        "maker_short_id": s.maker_short_id,
        "maker_removed": s.maker_removed,
        "maker_removed_by": s.maker_removed_by,
        "maker_removed_here": s.maker_removed_here,
        "remover_removed": s.remover_removed,
        "maker_first_heard_ms": s.maker_first_heard_ms,
        "maker_new_after_removal": s.maker_new_after_removal,
        "needs_care": s.needs_care(),
        "made_at_ms": s.made_at_ms,
        "devices": s.devices,
        "unknown_devices": s.unknown_devices,
        "removals": s.removals.iter().map(|r| json!({
            "by": r.by,
            "by_maker": r.by_maker,
            "devices": r.devices,
        })).collect::<Vec<_>>(),
        "removals_not_shown": s.removals_not_shown,
        "names_this_device": s.names_this_device,
        "followed": s.followed,
        "answered": s.answered,
    })
}

/// A block on the grid. `title` is the one shown, after the shadow-copy and
/// title-tracking rules.
#[must_use]
pub fn block(b: &Block, title: Option<&str>, reader: &TimeZone) -> Value {
    json!({
        "id": b.id.to_str(),
        "title": title,
        "stream": b.stream_id.map(|s| s.to_str()),
        "starts_at": time(&b.starts_at, reader),
        "ends_at": time(&b.ends_at, reader),
        "tasks": ids(&b.tasks),
    })
}

/// The Upcoming view: `{today, span_days, days, no_date}`.
///
/// Each day is `{date, start_ms, end_ms, blocks, planned, due, targets}`, its bounds
/// in the reader's zone (23 or 25 hours apart on a DST day); each no-date
/// group is `{stream, no_stream, tasks, total}`.
#[must_use]
pub fn upcoming(u: &sunrise_core::queries::Upcoming, reader: &TimeZone, files: Files<'_>) -> Value {
    let days: Vec<Value> = u
        .days
        .iter()
        .map(|d| {
            json!({
                "date": d.date.to_string(),
                "start_ms": d.start.as_millisecond(),
                "end_ms": d.end.as_millisecond(),
                "blocks": d
                    .blocks
                    .iter()
                    .map(|r| block(&r.block, r.title.as_deref(), reader))
                    .collect::<Vec<_>>(),
                "planned": tasks(&d.planned, reader, files),
                "due": tasks(&d.due, reader, files),
                "targets": tasks(&d.targets, reader, files),
            })
        })
        .collect();
    let no_date: Vec<Value> = u
        .no_date
        .iter()
        .map(|g| {
            json!({
                "stream": g.stream.to_str(),
                "no_stream": g.no_stream,
                "tasks": tasks(&g.tasks, reader, files),
                "total": g.total,
            })
        })
        .collect();
    json!({
        "today": u.today.to_string(),
        "span_days": u.span_days,
        "days": days,
        "no_date": no_date,
    })
}

/// A civil time as `HH:MM`.
fn hm(t: jiff::civil::Time) -> Value {
    Value::String(t.strftime("%H:%M").to_string())
}

fn window(w: sunrise_domain::DayWindow) -> Value {
    json!({ "wake": hm(w.wake), "sleep": hm(w.sleep) })
}

/// `day-schedule`: the planner day and every entry of the schedule.
///
/// `{date, start_ms, end_ms, window, plannable, wind_down_ms, schedule}`:
/// `window` the `{wake, sleep}` the date resolved to (`null` when unset),
/// `plannable` its `{start_ms, end_ms}` (`null` when unset), `wind_down_ms`
/// when that night's wind-down fires with `lead_s` (`null` without a sleep
/// time), and `schedule` `{weekday: {MO: window, …}, month_day: {"1": window,
/// "-1": window, …}, date: {"2026-12-25": window | "none", …}}`.
#[must_use]
pub fn day_schedule(day: &sunrise_core::PlannerDay, reader: &TimeZone, lead_s: u32) -> Value {
    let s = &day.schedule;
    let weekday: serde_json::Map<String, Value> = sunrise_domain::day_schedule::WEEKDAYS
        .iter()
        .zip(s.weekday.iter())
        .filter_map(|(d, w)| w.map(|w| (d.as_str().to_owned(), window(w))))
        .collect();
    let month_day: serde_json::Map<String, Value> = s
        .month_day
        .iter()
        .map(|(n, w)| (n.to_string(), window(*w)))
        .collect();
    let date: serde_json::Map<String, Value> = s
        .date
        .iter()
        .map(|(d, o)| {
            let v = match o {
                sunrise_domain::DayOverride::Window(w) => window(*w),
                sunrise_domain::DayOverride::None => Value::String("none".into()),
            };
            (d.to_string(), v)
        })
        .collect();
    let wind_down = sunrise_domain::wind_down_at(s, day.date, reader, lead_s)
        .ok()
        .flatten()
        .map(|w| w.fire_at.as_millisecond());
    json!({
        "date": day.date.to_string(),
        "start_ms": day.start.as_millisecond(),
        "end_ms": day.end.as_millisecond(),
        "window": day.window.map(window),
        "plannable": day.plannable.map(|(a, b)| json!({
            "start_ms": a.as_millisecond(),
            "end_ms": b.as_millisecond(),
        })),
        "wind_down_ms": wind_down,
        "schedule": {
            "weekday": weekday,
            "month_day": month_day,
            "date": date,
        },
    })
}

/// `shift status`: the shift in force and what it has gathered so far.
///
/// `{shift, away}`: `shift` is `{id, name, starts_ms, ends_ms, zone, place,
/// primary_streams, primary_contexts}` (`ends_ms`, `zone` and `place` `null`
/// when unset), `null` when no shift is in force; `away` is `{window:
/// {start_ms, end_ms}, missed: [{routine, key, at_ms}], deadlines_passed,
/// captured}`, the last two arrays of task ids, `null` with no shift.
#[must_use]
pub fn shift_status(
    shift: Option<&sunrise_domain::Shift>,
    away: Option<&sunrise_domain::AwaySummary>,
) -> Value {
    let shift = shift.map(|s| {
        json!({
            "id": s.id.to_str(),
            "name": s.name,
            "starts_ms": s.starts_at.as_millisecond(),
            "ends_ms": s.ends_at.map(jiff::Timestamp::as_millisecond),
            "zone": s.zone,
            "place": s.place.map(|p| p.to_str()),
            "primary_streams": ids(&s.primary_streams),
            "primary_contexts": ids(&s.primary_contexts),
        })
    });
    let away = away.map(|a| {
        json!({
            "window": a.window.map(|(start, end)| json!({
                "start_ms": start.as_millisecond(),
                "end_ms": end.as_millisecond(),
            })),
            "missed": a.missed.iter().map(|m| json!({
                "routine": m.routine.to_str(),
                "key": m.key,
                "at_ms": m.at.as_millisecond(),
            })).collect::<Vec<_>>(),
            "deadlines_passed": ids(&a.deadlines_passed),
            "captured": ids(&a.captured),
        })
    });
    json!({ "shift": shift, "away": away })
}

/// What an undo or a redo did: `{action, wrote, left_out, stream_alone}`.
#[must_use]
pub fn replayed(step: &ReplayedStep) -> Value {
    json!({
        "action": step.label,
        "wrote": step.wrote,
        "left_out": step.left_out,
        "stream_alone": step.stream_alone,
    })
}

/// Print `v` as one line on stdout: the whole of a `--json` command's output.
#[allow(clippy::print_stdout)]
pub fn print(v: &Value) {
    println!("{v}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ny() -> TimeZone {
        TimeZone::get("America/New_York").unwrap()
    }

    #[test]
    fn a_time_carries_its_kind_and_where_it_falls_for_this_reader() {
        let civil = jiff::civil::date(2026, 10, 24).at(9, 0, 0, 0);
        let floating = time(&SunriseTime::floating(civil), &ny());
        assert_eq!(floating["kind"], "floating");
        assert_eq!(floating["value"], "2026-10-24T09:00:00");
        assert_eq!(floating["zone"], Value::Null);
        // 09:00 in New York (EDT) is 13:00Z.
        let at: jiff::Timestamp = "2026-10-24T13:00:00Z".parse().unwrap();
        assert_eq!(floating["at_ms"], at.as_millisecond());

        let zoned = time(&SunriseTime::zoned(civil, "Europe/Berlin"), &ny());
        assert_eq!(zoned["kind"], "zoned");
        assert_eq!(zoned["zone"], "Europe/Berlin");
    }

    #[test]
    fn a_task_has_the_documented_fields() {
        let t = Task {
            title: "Renew passport".into(),
            priority: Some(1),
            ..sunrise_test_task()
        };
        let v = task(&t, &ny(), Some(&BTreeMap::new()));
        let keys: std::collections::BTreeSet<&str> = v
            .as_object()
            .expect("a task is an object")
            .keys()
            .map(String::as_str)
            .collect();
        let documented = std::collections::BTreeSet::from([
            "id",
            "title",
            "state",
            "stream",
            "contexts",
            "priority",
            "energy",
            "estimate_s",
            "scheduled_at",
            "due_at",
            "target_at",
            "completed_at",
            "deferred_count",
            "blocked_by",
            "note",
            "updated_at_ms",
            "sort_order",
            "cancel_reason",
            "late_acknowledged_at_ms",
            "never_stale",
            "constraints",
            "routine",
            "hard_constraint_violated",
            "attachments",
        ]);
        assert_eq!(keys, documented);
        assert_eq!(v["title"], "Renew passport");
        assert_eq!(v["priority"], 1);
        assert_eq!(v["scheduled_at"], Value::Null);
        assert_eq!(v["target_at"], Value::Null);
        assert_eq!(v["cancel_reason"], Value::Null);
        assert_eq!(v["late_acknowledged_at_ms"], Value::Null);
        assert_eq!(v["routine"], Value::Null);
        assert_eq!(v["hard_constraint_violated"], false);
        assert_eq!(v["attachments"], 0);
        assert_eq!(
            task(&t, &ny(), Some(&BTreeMap::from([(t.id, 2)])))["attachments"],
            2
        );
        assert_eq!(task(&t, &ny(), None)["attachments"], Value::Null);
    }

    #[test]
    fn a_shift_status_has_the_documented_fields() {
        let at = |ms| jiff::Timestamp::from_millisecond(ms).unwrap();
        let routine = EntityRef::new(sunrise_id::EntityKind::Routine, [2; 16]);
        let shift = sunrise_domain::Shift {
            id: EntityRef::new(sunrise_id::EntityKind::Shift, [3; 16]),
            created_at: at(0),
            updated_at: at(0),
            name: "Travel: Tokyo".into(),
            starts_at: at(1_000),
            ends_at: None,
            zone: Some("Asia/Tokyo".into()),
            place: None,
            primary_streams: std::collections::BTreeSet::new(),
            primary_contexts: std::collections::BTreeSet::new(),
            deleted: false,
            unknown: sunrise_domain::Unknowns::new(),
        };
        let away = sunrise_domain::AwaySummary {
            window: Some((at(1_000), at(5_000))),
            missed: vec![sunrise_domain::MissedOccurrence {
                routine,
                key: "2026-11-20T09:00".into(),
                at: at(2_000),
            }],
            deadlines_passed: Vec::new(),
            captured: Vec::new(),
        };
        let v = shift_status(Some(&shift), Some(&away));
        assert_eq!(v["shift"]["starts_ms"], 1_000);
        assert_eq!(v["shift"]["ends_ms"], Value::Null);
        assert_eq!(v["shift"]["place"], Value::Null);
        assert_eq!(
            v["away"]["window"],
            json!({"start_ms": 1_000, "end_ms": 5_000})
        );
        assert_eq!(
            v["away"]["missed"],
            json!([{"routine": routine.to_str(), "key": "2026-11-20T09:00", "at_ms": 2_000}])
        );
        assert_eq!(
            shift_status(None, None),
            json!({"shift": null, "away": null})
        );
    }

    /// A task with every field at its empty value.
    fn sunrise_test_task() -> Task {
        let at = jiff::Timestamp::UNIX_EPOCH;
        Task {
            id: EntityRef::new(sunrise_id::EntityKind::Task, [1; 16]),
            created_at: at,
            updated_at: at,
            title: String::new(),
            body: None,
            stream_id: None,
            contexts: std::collections::BTreeSet::new(),
            state: sunrise_domain::TaskState::Todo,
            priority: None,
            energy: None,
            estimated_duration_s: None,
            planned_at: None,
            target_at: None,
            hard_due_at: None,
            scheduling_constraints: Vec::new(),
            completed_at: None,
            deferred_count: 0,
            blocks: std::collections::BTreeSet::new(),
            blocked_by: std::collections::BTreeSet::new(),
            assignee: None,
            routine_id: None,
            routine_occurrence: None,
            hard_constraint_violated: false,
            reminder_lead_s: None,
            sort_order: None,
            triaged_at: None,
            cancel_reason: None,
            late_acknowledged_at: None,
            never_stale: false,
            archived: false,
            deleted: false,
            unknown: sunrise_domain::Unknowns::new(),
        }
    }
}
