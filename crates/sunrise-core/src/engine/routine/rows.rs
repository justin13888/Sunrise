//! The `routines` row: how a routine's parts are stored in it and read back.

use super::super::ids::{decode_unknowns, ms_to_ts, time_from_parts};
use super::super::task::decode_constraints;
use super::super::EngineError;
use rusqlite::{params, OptionalExtension};
use sunrise_domain::{Routine, RoutineCatchupPolicy, ShiftPolicy, SunriseTime, TaskTemplate};
use sunrise_id::{EntityKind, EntityRef};

/// The live routines of `routine`'s series: its root and every routine split
/// off it (§Edit scope).
pub(in crate::engine) fn series_chain(
    conn: &rusqlite::Connection,
    routine: &Routine,
) -> Result<Vec<Routine>, EngineError> {
    let root = routine.series_root();
    let sql = format!(
        "SELECT id, {ROUTINE_COLUMNS} FROM routines
         WHERE deleted = 0 AND (id = ?1 OR split_from = ?1) ORDER BY id ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map(params![&root.bytes()[..]], |r| {
            let id_raw: Vec<u8> = r.get(0)?;
            Ok((id_raw, RoutineRowRaw::read(r, 1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for (raw, v) in rows {
        out.push(routine_from_row(&super::super::ids::blob16(&raw), v)?);
    }
    Ok(out)
}

/// The stored spelling of a catch-up policy; an unknown one's raw string.
pub(in crate::engine) fn catchup_policy_str(p: &RoutineCatchupPolicy) -> &str {
    p.as_str()
}

/// Read a stored catch-up policy. Lossless (ADR-0045 §6): an unknown
/// spelling is kept, and reads as `skip` wherever logic acts on it.
fn parse_catchup_policy(s: &str) -> RoutineCatchupPolicy {
    RoutineCatchupPolicy::from_raw(s)
}

/// Encode a CBOR blob for a non-empty serializable value, or `None` when empty
/// (mirrors `encode_constraints`, keeping empty lists as SQL NULL).
pub(in crate::engine) fn encode_blob_opt<T: serde::Serialize>(
    value: &T,
    is_empty: bool,
) -> rusqlite::Result<Option<Vec<u8>>> {
    if is_empty {
        return Ok(None);
    }
    let bytes = sunrise_cbor::encode_canonical(value)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    Ok(Some(bytes))
}

pub(in crate::engine) fn decode_blob_opt<
    T: serde::de::DeserializeOwned + serde::Serialize + Default,
>(
    blob: Option<Vec<u8>>,
) -> Result<T, EngineError> {
    match blob {
        None => Ok(T::default()),
        Some(bytes) => {
            sunrise_cbor::decode_canonical(&bytes).map_err(|e| EngineError::Cbor(e.to_string()))
        }
    }
}

/// The streak fields of a Routine that migration 0009 projects into the single
/// `routines.streak_state` blob.
///
/// `streak_counter` and `last_completed_at_ms` keep their own columns (0001 /
/// 0004); these five are read and written as a unit and are opaque to SQL, so
/// one canonical-CBOR blob beats five more positional columns. All-default
/// means `NULL`, which is also what every pre-v9 row upgrades into.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct StreakStateProj {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grace_window_s: Option<u64>,
    #[serde(default)]
    forgiveness_disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    streak_started_at_ms: Option<i64>,
    #[serde(default)]
    forgivenesses_in_window: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    streak_keys: Vec<String>,
}

impl StreakStateProj {
    fn from_routine(r: &Routine) -> Self {
        Self {
            grace_window_s: r.grace_window_s,
            forgiveness_disabled: !r.forgiveness_enabled,
            streak_started_at_ms: r.streak_started_at.map(jiff::Timestamp::as_millisecond),
            forgivenesses_in_window: r.forgivenesses_in_window,
            streak_keys: r.streak_keys.clone(),
        }
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Encode the streak projection, storing `NULL` for the all-default state.
pub(in crate::engine) fn encode_streak_state(r: &Routine) -> rusqlite::Result<Option<Vec<u8>>> {
    let proj = StreakStateProj::from_routine(r);
    let empty = proj.is_default();
    encode_blob_opt(&proj, empty)
}

/// A routine's rule as canonical CBOR, for `routines.rrule_cbor` (migration
/// 0032).
///
/// The RFC 5545 text beside it cannot hold a raw `FREQ`/`BYDAY`/`WKST` value
/// that contains `;`, `,` or `=`, and those values are now kept verbatim
/// (ADR-0045 §6); the blob holds any string.
pub(in crate::engine) fn encode_rrule(rule: &sunrise_domain::RRule) -> rusqlite::Result<Vec<u8>> {
    sunrise_cbor::encode_canonical(rule)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

/// Read a stored rule: the CBOR blob when the row has one, else the text, which
/// is all a row written before migration 0032 has — and which only ever held
/// values its writer knew, so it parses back exactly.
fn decode_rrule(
    rrule_blob: Option<&[u8]>,
    rrule_text: &str,
) -> Result<sunrise_domain::RRule, EngineError> {
    match rrule_blob {
        Some(b) => sunrise_cbor::decode_canonical(b).map_err(|e| EngineError::Cbor(e.to_string())),
        None => sunrise_domain::RRule::parse(rrule_text)
            .map_err(|e| EngineError::Invalid(format!("stored rrule: {e}"))),
    }
}

/// The columns a routine is read from, in the order [`RoutineRowRaw::read`]
/// reads them.
const ROUTINE_COLUMNS: &str = "rrule_text, timezone,
     starts_at_ms, starts_at_kind, starts_at_tz, starts_at_civil,
     ends_at_ms, ends_at_kind, ends_at_tz, ends_at_civil,
     streak_counter, paused, archived, deleted, scheduling_constraints,
     template, skip_dates, skipped_keys, catchup_policy,
     last_completed_at_ms, last_completed_at_kind, last_completed_at_tz, last_completed_at_civil,
     paused_until_ms, paused_until_kind, paused_until_tz, paused_until_civil,
     created_at_ms, updated_at_ms, streak_state, extra, rrule_cbor, split_from, shift_policy";

/// One `SunriseTime`'s four columns, starting at `at`.
fn time_at(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Option<SunriseTime>> {
    Ok(time_from_parts(
        r.get(at)?,
        r.get::<_, Option<String>>(at + 1)?.as_deref(),
        r.get::<_, Option<String>>(at + 2)?.as_deref(),
        r.get::<_, Option<String>>(at + 3)?.as_deref(),
    ))
}

/// The columns of [`ROUTINE_COLUMNS`] starting at `from`, as owned values,
/// decoded outside the row closure (which must return `rusqlite::Result`).
struct RoutineRowRaw {
    rrule_text: String,
    timezone: String,
    starts_at: Option<SunriseTime>,
    ends_at: Option<SunriseTime>,
    streak: i64,
    paused: i64,
    archived: i64,
    deleted: i64,
    constraints: Option<Vec<u8>>,
    template: Option<Vec<u8>>,
    skip_dates: Option<Vec<u8>>,
    skipped_keys: Option<Vec<u8>>,
    catchup: String,
    last_completed_at: Option<SunriseTime>,
    paused_until: Option<SunriseTime>,
    created_ms: i64,
    updated_ms: i64,
    streak_state: Option<Vec<u8>>,
    extra: Option<Vec<u8>>,
    rrule_blob: Option<Vec<u8>>,
    split_from: Option<Vec<u8>>,
    shift_policy: String,
}

impl RoutineRowRaw {
    fn read(r: &rusqlite::Row<'_>, from: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            rrule_text: r.get(from)?,
            timezone: r.get(from + 1)?,
            starts_at: time_at(r, from + 2)?,
            ends_at: time_at(r, from + 6)?,
            streak: r.get(from + 10)?,
            paused: r.get(from + 11)?,
            archived: r.get(from + 12)?,
            deleted: r.get(from + 13)?,
            constraints: r.get(from + 14)?,
            template: r.get(from + 15)?,
            skip_dates: r.get(from + 16)?,
            skipped_keys: r.get(from + 17)?,
            catchup: r.get(from + 18)?,
            last_completed_at: time_at(r, from + 19)?,
            paused_until: time_at(r, from + 23)?,
            created_ms: r.get(from + 27)?,
            updated_ms: r.get(from + 28)?,
            streak_state: r.get(from + 29)?,
            extra: r.get(from + 30)?,
            rrule_blob: r.get(from + 31)?,
            split_from: r.get(from + 32)?,
            shift_policy: r.get(from + 33)?,
        })
    }
}

/// Decode a routine row. The routine is read as the engine acts on it, its
/// legacy bare instants read as what they mean
/// ([`Routine::normalize_legacy_times`]).
fn routine_from_row(id: &[u8; 16], v: RoutineRowRaw) -> Result<Routine, EngineError> {
    let rrule = decode_rrule(v.rrule_blob.as_deref(), &v.rrule_text)?;
    let template: TaskTemplate = match v.template {
        Some(b) => {
            sunrise_cbor::decode_canonical(&b).map_err(|e| EngineError::Cbor(e.to_string()))?
        }
        None => return Err(EngineError::Invalid("routine missing template".into())),
    };
    // NULL (every pre-v9 row, and every routine never completed) decodes to the
    // all-default streak state.
    let streak_proj: StreakStateProj = decode_blob_opt(v.streak_state)?;
    let starts_at = v
        .starts_at
        .ok_or_else(|| EngineError::Invalid("routine missing starts_at".into()))?;
    let routine = Routine {
        id: EntityRef::new(EntityKind::Routine, *id),
        created_at: ms_to_ts(v.created_ms.max(0)),
        updated_at: ms_to_ts(v.updated_ms.max(0)),
        template,
        rrule,
        timezone: v.timezone,
        starts_at,
        ends_at: v.ends_at,
        scheduling_constraints: decode_constraints(v.constraints)?,
        skip_dates: decode_blob_opt(v.skip_dates)?,
        skipped_keys: decode_blob_opt(v.skipped_keys)?,
        catchup_policy: parse_catchup_policy(&v.catchup),
        streak_counter: v.streak,
        last_completed_at: v.last_completed_at,
        grace_window_s: streak_proj.grace_window_s,
        forgiveness_enabled: !streak_proj.forgiveness_disabled,
        streak_started_at: streak_proj.streak_started_at_ms.map(|m| ms_to_ts(m.max(0))),
        forgivenesses_in_window: streak_proj.forgivenesses_in_window,
        streak_keys: streak_proj.streak_keys,
        paused: v.paused != 0,
        paused_until: v.paused_until,
        archived: v.archived != 0,
        deleted: v.deleted != 0,
        split_from: v
            .split_from
            .map(|b| EntityRef::new(EntityKind::Routine, super::super::ids::blob16(&b))),
        shift_policy: ShiftPolicy::from_raw(&v.shift_policy),
        unknown: decode_unknowns(v.extra),
    };
    Ok(routine.normalized())
}

pub(in crate::engine) fn read_routine(
    conn: &rusqlite::Connection,
    id: &[u8; 16],
) -> Result<Option<Routine>, EngineError> {
    let id_blob: Vec<u8> = id.to_vec();
    let sql = format!("SELECT {ROUTINE_COLUMNS} FROM routines WHERE id = ?");
    let raw = conn
        .query_row(&sql, params![id_blob], |r| RoutineRowRaw::read(r, 0))
        .optional()?;
    raw.map(|v| routine_from_row(id, v)).transpose()
}

pub(in crate::engine) fn read_routines(
    conn: &rusqlite::Connection,
) -> Result<Vec<Routine>, EngineError> {
    let sql =
        format!("SELECT id, {ROUTINE_COLUMNS} FROM routines WHERE deleted = 0 ORDER BY id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map([], |r| {
            let id_raw: Vec<u8> = r.get(0)?;
            Ok((id_raw, RoutineRowRaw::read(r, 1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for (raw, v) in rows {
        let mut id = [0u8; 16];
        let take = raw.len().min(16);
        id[..take].copy_from_slice(&raw[..take]);
        out.push(routine_from_row(&id, v)?);
    }
    Ok(out)
}
