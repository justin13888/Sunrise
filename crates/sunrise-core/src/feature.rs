//! The feature registry and the read-only gate (ADR-0045 §7–§8, issue #324).
//!
//! A **feature** is a stable id naming something a vault's data can depend
//! on: an op kind, a field, a field-op kind. When a client first writes data
//! that uses a feature it emits a `VaultRequires` control op naming it, and
//! the vault's required set is the union of every one applied. A build that
//! lacks a required feature keeps syncing and keeps reading, and refuses
//! local writes on the feature's scope, so it can never overwrite data it
//! cannot represent.
//!
//! # The scope is in the id
//!
//! `core.<name>` is **structural**: it locks every entity write in the vault.
//! `<entity>.<name>` is **entity-scoped**: it locks writes to the entity
//! whose registry tag is `<entity>` (`task`, `focus_session`, …).
//!
//! The scope is read off the id rather than stored beside it, because the
//! build that needs the scope is exactly the build that does not have the
//! feature's registry entry. A scope carried only in the registry would be
//! unknowable to the one reader it exists for. So a feature that changes how
//! two entities are written is either structural or two features, one per
//! entity.
//!
//! An id whose prefix names no entity this build knows is a feature of an
//! entity a newer build added. This build has no command that writes that
//! entity, so the feature locks nothing here; it is still reported, so the
//! user is told to update.
//!
//! # Where the registry lives
//!
//! [`FEATURES`] is the build's list. Each entity-scoped id is also declared
//! on its entity in [`sunrise_id::for_each_entity!`], and a test holds the
//! two equal. The canonical document schema (`crate::doc_schema`) hashes the
//! list, so adding a feature is a `DOC_SCHEMA_V` bump, as ADR-0045 §1 says a
//! feature id is.
//!
//! A feature adds its entry here and emits `VaultRequires` through
//! [`crate::Engine::require_features`] before its first op. The first is
//! `preferences.entity` (ADR-0050). An `<entity>.entity` feature is used by
//! every `Patch` on that entity, read off the `ref`'s prefix, so an entity
//! written only by `Patch` needs no op kind or field to be gated.

use sunrise_id::registry::Merge;
use sunrise_id::EntityKind;

/// One feature this build supports (ADR-0045 §7).
///
/// Ids are never reused or renamed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Feature {
    /// The stable id, `[a-z][a-z0-9_]*(\.[a-z0-9_]+)+`. Its first segment is
    /// its scope; see the [module docs](self).
    pub id: &'static str,
    /// The `InnerOp` variant names it introduces.
    pub op_kinds: &'static [&'static str],
    /// The field names (CBOR map keys of an op's payload) it introduces.
    pub fields: &'static [&'static str],
    /// The field-op kinds it introduces (ADR-0044 §8). None exist yet.
    pub field_op_kinds: &'static [&'static str],
    /// Fields of existing op variants whose value it writes in a shape an
    /// older build cannot decode, as `(variant, field path)` with `.` between
    /// the levels of a path. An op of `variant` uses the feature when the
    /// field holds a CBOR map: a tagged `SunriseTime` where the older shape
    /// was a bare instant ([`sunrise_domain::time::compat`]).
    pub retyped: &'static [(&'static str, &'static str)],
    /// The `DOC_SCHEMA_V` it arrived in.
    pub since: u16,
}

/// The id of the feature that turns ADR-0065 on (§7): commands write
/// `Patch` and nothing else once a vault requires it.
pub const FIELD_OPS_FEATURE: &str = "core.field_ops";

/// The id of the feature a block op carrying a series uses: `rrule`,
/// `exceptions` or `split_from` (#1147).
pub const BLOCK_RECURRENCE_FEATURE: &str = "block.recurrence";

/// The id of the feature a block op binding a task to one occurrence of a
/// recurring block uses: `occurrence_tasks` (#1162).
pub const BLOCK_OCCURRENCE_TASKS_FEATURE: &str = "block.occurrence_tasks";

/// The id of the feature a stream op uses when its `paused_until` is a
/// civil time (`floating`, `zoned` or `all_day`) rather than an instant
/// (#788).
pub const STREAM_CIVIL_TIMES_FEATURE: &str = "stream.civil_times";

/// The id of the feature every write of a Place uses (ADR-0051, #1128).
pub const PLACE_FEATURE: &str = "place.entity";

/// The id of the feature every write of a Shift uses (ADR-0073 §1, #1244).
pub const SHIFT_FEATURE: &str = "shift.entity";

/// The id of the feature a routine op uses when it carries a `shift_policy`
/// other than `pause` (ADR-0073 §3, #1244).
pub const ROUTINE_SHIFT_POLICY_FEATURE: &str = "routine.shift_policy";

/// The id of the feature a routine op uses when its template gives its
/// occurrences a deadline (#1465).
pub const ROUTINE_DEADLINES_FEATURE: &str = "routine.deadlines";

/// The id of the feature a routine op uses when its rule repeats after
/// completion (ADR-0082 §2, #1465).
pub const ROUTINE_AFTER_COMPLETION_FEATURE: &str = "routine.after_completion";

/// The id of the feature a routine op uses when the routine's occurrences are
/// whole days (#1480).
pub const ROUTINE_ALL_DAY_FEATURE: &str = "routine.all_day";

/// The id of the feature that carries identity-signed revocations
/// (ADR-0058 §7): the holder of `ID_S_priv` signs a revocation only in a
/// vault that requires it.
pub const REVOKE_AUTHORITY_FEATURE: &str = "core.revoke_authority";

/// The id of the feature that carries revocation withdrawals (ADR-0056 §7):
/// a device withdraws its own revocation only in a vault that requires it.
pub const REVOKE_WITHDRAW_FEATURE: &str = "core.revoke_withdraw";

/// The id of the feature that carries identity-signed withdrawals
/// (ADR-0058 §6): the holder of `ID_S_priv` withdraws its own authority
/// revocation only in a vault that requires it.
pub const REVOKE_WITHDRAW_AUTHORITY_FEATURE: &str = "core.revoke_withdraw_authority";

/// The id of the feature that carries read-bound claims (ADR-0078 §7): a
/// replica says what its own fold bounded only in a vault that requires it.
pub const READ_BOUND_FEATURE: &str = "core.read_bound";

/// Every feature this build supports.
pub static FEATURES: &[Feature] = &[
    // The vault's Preferences entity (ADR-0050, issue #337). It has no op
    // kind or field of its own: every op on it is a `Patch` whose `ref` is a
    // `prf_` id, which `features_used` reads as this feature.
    Feature {
        id: "preferences.entity",
        op_kinds: &[],
        fields: &[],
        field_op_kinds: &[],
        retyped: &[],
        since: 11,
    },
    // An attachment's source-made thumbnail and the original's dimensions
    // (ADR-0053 §2, issue #346). Eight optional fields on `AttachmentCreate`
    // and `AttachmentDelete`; an op that carries none of them uses nothing.
    Feature {
        id: "attachment.thumbnail",
        op_kinds: &[],
        fields: &[
            "width",
            "height",
            "thumbnail_blob_id",
            "thumbnail_blob_key",
            "thumbnail_mime",
            "thumbnail_size_bytes",
            "thumbnail_content_hash",
            "thumbnail_ciphertext_hash",
        ],
        field_op_kinds: &[],
        retyped: &[],
        since: 13,
    },
    // A routine's anchor, end, `UNTIL` and pause as `SunriseTime`s (issue
    // #506, ADR-0066 §1). A build before `DOC_SCHEMA_V` 15 wrote each as a
    // bare instant, which every build still reads; an op carrying one of any
    // other kind uses this.
    Feature {
        id: "routine.civil_times",
        op_kinds: &[],
        fields: &[],
        field_op_kinds: &[],
        retyped: &[
            ("RoutineCreate", "starts_at"),
            ("RoutineCreate", "ends_at"),
            ("RoutineCreate", "paused_until"),
            ("RoutineCreate", "rrule.until"),
            ("RoutineUpdate", "starts_at"),
            ("RoutineUpdate", "ends_at"),
            ("RoutineUpdate", "paused_until"),
            ("RoutineUpdate", "rrule.until"),
            ("RoutineDelete", "starts_at"),
            ("RoutineDelete", "ends_at"),
            ("RoutineDelete", "paused_until"),
            ("RoutineDelete", "rrule.until"),
        ],
        since: 15,
    },
    // A routine that continues a split series (issue #331), as a build before
    // `DOC_SCHEMA_V` 37 wrote one; none is split any more (#1465). Its
    // occurrences' task ids are keyed on the series root it names in
    // `split_from`; a build that does not read the field would key them on
    // the routine's own id and generate every occurrence of the continuation
    // a second time. Only an op carrying `split_from` uses it.
    Feature {
        id: "routine.series",
        op_kinds: &[],
        fields: &["split_from"],
        field_op_kinds: &[],
        retyped: &[],
        since: 22,
    },
    // A recurring block (issue #1147, `docs/02-domain/time-blocks.md`
    // §Recurring blocks): its rule, its per-occurrence exceptions and the
    // series root a split block continues. A build that does not read them
    // keeps them as unknown fields and draws the block as its anchor alone,
    // so no op carrying one is written until every device has advertised
    // it. The block's other new fields are additive and need no feature.
    Feature {
        id: BLOCK_RECURRENCE_FEATURE,
        op_kinds: &[],
        fields: &["rrule", "exceptions", "split_from"],
        field_op_kinds: &[],
        retyped: &[],
        since: 24,
    },
    // A task bound to one occurrence of a recurring block (issue #1162,
    // `docs/02-domain/time-blocks.md` §Recurring blocks). A build that does
    // not read `occurrence_tasks` keeps it as an unknown field, so it would
    // show the occurrence with no task and the task with no block; no op
    // carrying one is written until every device has advertised it.
    Feature {
        id: BLOCK_OCCURRENCE_TASKS_FEATURE,
        op_kinds: &[],
        fields: &["occurrence_tasks"],
        field_op_kinds: &[],
        retyped: &[],
        since: 25,
    },
    // Places, a synced entity (issue #1128, ADR-0051). Like
    // `saved_view.entity` it has no op kind or field of its own: every op on
    // it is a `Patch` whose `ref` is a `plc_` id. A task's `at_place` needs
    // none: a build without it keeps the list unknown, where it restricts
    // nothing, as an unknown place evaluates.
    Feature {
        id: PLACE_FEATURE,
        op_kinds: &[],
        fields: &[],
        field_op_kinds: &[],
        retyped: &[],
        since: 26,
    },
    // A stream's pause expiry as a civil time (issue #788), the stream side
    // of `routine.civil_times`. An instant is still written as the bare
    // timestamp a build before `DOC_SCHEMA_V` 15 reads; only an op whose
    // `paused_until` is `floating`, `zoned` or `all_day` uses this.
    Feature {
        id: STREAM_CIVIL_TIMES_FEATURE,
        op_kinds: &[],
        fields: &[],
        field_op_kinds: &[],
        retyped: &[
            ("StreamCreate", "paused_until"),
            ("StreamUpdate", "paused_until"),
            ("StreamDelete", "paused_until"),
        ],
        since: 27,
    },
    // The whole model of ADR-0065: every entity write is a `Patch` naming its
    // writer's heads in `parents`, a multi-entity commit carries `group`, and
    // the fold applies the conflict classes and precedence of §3 (§7). It is
    // structural: a build without it can write no entity of a vault that
    // requires it. It has no op kind or field of its own, since an older
    // build decodes every key it adds; a `Patch` of an entity that has
    // full-state ops uses it (`features_used`), which is what keeps a
    // full-state writer from ever writing over a versioned entity.
    Feature {
        id: FIELD_OPS_FEATURE,
        op_kinds: &[],
        fields: &[],
        field_op_kinds: &[],
        retyped: &[],
        since: 18,
    },
    // Saved views, a synced entity (issue #341). Like `preferences.entity`
    // it has no op kind or field of its own: every op on it is a `Patch`
    // whose `ref` is a `svw_` id.
    Feature {
        id: "saved_view.entity",
        op_kinds: &[],
        fields: &[],
        field_op_kinds: &[],
        retyped: &[],
        since: 17,
    },
    // A revocation signed by the account identity in force (ADR-0058, issue
    // #454). A build that dropped one would fold a different register for
    // good, so the op is emitted only into a vault that requires this, and
    // the holder requires it only once every device that is not revoked
    // advertises it (§7). Structural, as ADR-0058 §7 names it.
    Feature {
        id: REVOKE_AUTHORITY_FEATURE,
        op_kinds: &["DeviceRevokeByIdentity"],
        fields: &[],
        field_op_kinds: &[],
        retyped: &[],
        since: 23,
    },
    // A device withdrawing its own revocation (ADR-0056, issue #383). A build
    // that dropped one would keep the device revoked while every other build
    // reinstated it, so the op is emitted only into a vault that requires
    // this, and the command refuses until every device that could drop it
    // advertises it, with no override (§7). Structural, as §7 names it.
    Feature {
        id: REVOKE_WITHDRAW_FEATURE,
        op_kinds: &["DeviceRevokeWithdraw"],
        fields: &[],
        field_op_kinds: &[],
        retyped: &[],
        since: 28,
    },
    // The account identity withdrawing its own authority revocation
    // (ADR-0058 §6, issue #1239). A build that dropped one would keep the
    // authority pair live, and so the device revoked, while every other build
    // reinstated it, so it is gated exactly as `core.revoke_withdraw` is: the
    // command refuses until every device that could drop it advertises it.
    // Structural, for the same reason.
    Feature {
        id: REVOKE_WITHDRAW_AUTHORITY_FEATURE,
        op_kinds: &["DeviceRevokeWithdrawByIdentity"],
        fields: &[],
        field_op_kinds: &[],
        retyped: &[],
        since: 30,
    },
    // Context shifts, a synced entity (issue #1244, ADR-0073 §1). Like
    // `place.entity` it has no op kind or field of its own: every op on it is
    // a `Patch` whose `ref` is a `shf_` id.
    Feature {
        id: SHIFT_FEATURE,
        op_kinds: &[],
        fields: &[],
        field_op_kinds: &[],
        retyped: &[],
        since: 31,
    },
    // A routine's shift policy (issue #1244, ADR-0073 §3). `pause` is never
    // written, so only an op carrying another policy uses this; a build
    // without it keeps the field unknown and writes it back verbatim.
    Feature {
        id: ROUTINE_SHIFT_POLICY_FEATURE,
        op_kinds: &[],
        fields: &["shift_policy"],
        field_op_kinds: &[],
        retyped: &[],
        since: 31,
    },
    // The deadlines of a routine's occurrences (issue #1465,
    // `docs/02-domain/routines-and-recurrence.md` §Deadlines). A build
    // without it keeps the offsets unknown, and would generate occurrences
    // with no deadline, which its catch-up policy then hides once they are
    // late.
    Feature {
        id: ROUTINE_DEADLINES_FEATURE,
        op_kinds: &[],
        fields: &["template.target_offset", "template.hard_due_offset"],
        field_op_kinds: &[],
        retyped: &[],
        since: 37,
    },
    // A routine that repeats after it was last done (issue #1465, ADR-0082).
    // A build without it keeps the rule, reads its schedule as one it does
    // not recognise and generates nothing. Only a rule with a `unit` uses it.
    Feature {
        id: ROUTINE_AFTER_COMPLETION_FEATURE,
        op_kinds: &[],
        fields: &["rrule.unit"],
        field_op_kinds: &[],
        retyped: &[],
        since: 37,
    },
    // A routine anchored on a day, with no time (issue #1480). A build without
    // it would plan each occurrence at midnight and call it due by then. Only
    // an `all_day` anchor holds a `date`.
    Feature {
        id: ROUTINE_ALL_DAY_FEATURE,
        op_kinds: &[],
        fields: &["starts_at.date"],
        field_op_kinds: &[],
        retyped: &[],
        since: 40,
    },
    // A replica's claim that its own fold bounded a device (ADR-0078, issue
    // #1246). A build that parks it keeps the bound it had, so nothing is
    // refused or confirmed for it; but the feature is structural, so a build
    // that lacks it may write no entity, and the fold requires it only once
    // every other current device advertises it (§7).
    Feature {
        id: READ_BOUND_FEATURE,
        op_kinds: &["DeviceReadBound"],
        fields: &[],
        field_op_kinds: &[],
        retyped: &[],
        since: 35,
    },
];

/// What a feature locks when a build lacks it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum FeatureScope {
    /// `core.*`: every entity write in the vault.
    Structural,
    /// `<entity>.*`, for an entity this build knows.
    Entity(EntityKind),
    /// `<entity>.*`, for an entity this build does not know. Carries the
    /// prefix. Locks nothing here, because nothing here writes it.
    UnknownEntity(String),
}

impl FeatureScope {
    /// The scope a feature id names.
    ///
    /// Total: a malformed id reads as [`Self::UnknownEntity`] of whatever
    /// precedes its first dot. Nothing malformed is ever stored, because
    /// `VaultRequires` is applied through [`is_feature_id`] first.
    #[must_use]
    pub fn of(id: &str) -> Self {
        let prefix = id.split('.').next().unwrap_or(id);
        if prefix == "core" {
            return Self::Structural;
        }
        EntityKind::all()
            .into_iter()
            .find(|k| k.tag() == prefix)
            .map_or_else(|| Self::UnknownEntity(prefix.to_owned()), Self::Entity)
    }

    /// Whether this scope refuses a local write to `kind`.
    ///
    /// Only kinds whose ops carry user data are ever refused. Control kinds
    /// (`device`, `identity`) are what revocation, rotation and pairing write,
    /// and ADR-0045 §8 keeps those allowed whatever the vault requires:
    /// refusing them would harm the vault more than any feature mismatch.
    #[must_use]
    pub fn locks(&self, kind: EntityKind) -> bool {
        if !matches!(kind.spec().merge, Merge::Lww | Merge::AppendOnly) {
            return false;
        }
        match self {
            Self::Structural => true,
            Self::Entity(k) => *k == kind,
            Self::UnknownEntity(_) => false,
        }
    }
}

/// A feature the vault requires and this build does not support.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MissingFeature {
    /// The feature id, as the vault names it.
    pub id: String,
    /// What it locks on this build.
    pub scope: FeatureScope,
}

/// Whether `s` is a well-formed feature id:
/// `[a-z][a-z0-9_]*(\.[a-z0-9_]+)+`, the CDDL of ADR-0045 §7.
#[must_use]
pub fn is_feature_id(s: &str) -> bool {
    let mut segments = s.split('.');
    let Some(first) = segments.next() else {
        return false;
    };
    let mut first_chars = first.chars();
    if !first_chars.next().is_some_and(|c| c.is_ascii_lowercase()) {
        return false;
    }
    let tail_ok = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
    if !first_chars.all(tail_ok) {
        return false;
    }
    let mut rest = 0usize;
    for segment in segments {
        if segment.is_empty() || !segment.chars().all(tail_ok) {
            return false;
        }
        rest += 1;
    }
    rest > 0
}

/// The ids in `registry` that the inner-op blob `inner` uses: its variant is
/// one of a feature's op kinds, or its payload carries one of a feature's
/// fields with a value other than null.
///
/// An entity-scoped feature's fields are read only on an op of its own
/// entity, so a field name two entities share uses each one's feature on its
/// own ops alone. An op of no entity this build knows is read against every
/// feature, as before any field name was shared.
///
/// A `Patch` is read as the full-state op of its entity would be: the fields
/// it writes are the fields it carries, each at the value its `set` writes,
/// and its retyped fields are those of its entity's op variants. It also
/// uses its entity's `<tag>.entity` feature, and `core.field_ops` when its
/// entity has full-state ops.
///
/// Read from the encoded op rather than the typed one, so it sees exactly
/// what goes on the wire, and so the seal path, which holds only the bytes,
/// can ask. A blob that is not an externally tagged op uses nothing.
pub(crate) fn features_used(registry: &[Feature], inner: &[u8]) -> Vec<&'static str> {
    use ciborium::value::Value;
    if registry.is_empty() {
        return Vec::new();
    }
    let Ok(Value::Map(mut entries)) = ciborium::de::from_reader::<Value, _>(inner) else {
        return Vec::new();
    };
    if entries.len() != 1 {
        return Vec::new();
    }
    let Some((Value::Text(variant), payload)) = entries.pop() else {
        return Vec::new();
    };
    // A `Patch` names its entity by the prefix of its `ref`; the entity's
    // `<tag>.entity` feature is used by every one of them.
    let patched: Option<EntityKind> = match (&*variant, &payload) {
        ("Patch", Value::Map(fields)) => fields
            .iter()
            .find(|(k, _)| k.as_text() == Some("ref"))
            .and_then(|(_, v)| v.as_text())
            .and_then(|r| r.get(..4))
            .and_then(EntityKind::from_prefix),
        _ => None,
    };
    let patched_entity = patched.map(|k| format!("{}.entity", k.tag()));
    // A `Patch` of an entity that also has full-state ops is a version of
    // ADR-0065, which only a vault that requires `core.field_ops` takes
    // (§7). An entity written only by `Patch` (preferences, saved views) has
    // no full-state op to protect, and its own `<tag>.entity` gates it.
    let versioned = patched.is_some_and(|k| !k.spec().ops.is_empty());
    // What the op writes, field by field, as a full-state op of its entity
    // would carry it: a `Patch`'s registers by the value each `set` writes,
    // and its other field ops by their op. A field a newer build added to a
    // record is used by the `Patch` that writes it, as by the full-state op
    // that carries it, and a value of a retyped field is read where the
    // full-state op would hold it.
    let written: Value = match (patched, &payload) {
        (Some(_), Value::Map(fields)) => Value::Map(
            fields
                .iter()
                .find(|(k, _)| k.as_text() == Some("fields"))
                .and_then(|(_, v)| v.as_map())
                .into_iter()
                .flatten()
                .map(|(k, op)| {
                    let set = op.as_map().and_then(|m| {
                        m.iter()
                            .find(|(k, _)| k.as_text() == Some("set"))
                            .map(|(_, v)| v.clone())
                    });
                    (k.clone(), set.unwrap_or_else(|| op.clone()))
                })
                .collect(),
        ),
        _ => payload,
    };
    // The op variants whose retyped fields the op writes: its own, and for a
    // `Patch` every full-state variant of its entity.
    let variants: Vec<&str> = match patched {
        Some(k) => k.spec().ops.iter().map(|o| o.variant).collect(),
        None => vec![variant.as_str()],
    };
    let retyped_as_map = |path: &str| -> bool {
        let mut at = &written;
        for segment in path.split('.') {
            let Value::Map(fields) = at else {
                return false;
            };
            let Some((_, v)) = fields.iter().find(|(k, _)| k.as_text() == Some(segment)) else {
                return false;
            };
            at = v;
        }
        matches!(at, Value::Map(_))
    };
    let uses: Vec<&'static str> = registry
        .iter()
        .filter(|f| {
            f.retyped
                .iter()
                .any(|(v, path)| variants.contains(v) && retyped_as_map(path))
        })
        .map(|f| f.id)
        .collect();
    // Whether the op writes field `name` other than as null: a key it carries
    // or, past the last key that names one, a field inside its value. A
    // `Patch` names a template's field in its key and a rule's in its value.
    let carries = |name: &str| -> bool {
        fn at<'v>(value: &'v Value, path: &str) -> Option<&'v Value> {
            let fields = value.as_map()?;
            let of = |key: &str| {
                fields
                    .iter()
                    .find(|(k, _)| k.as_text() == Some(key))
                    .map(|(_, v)| v)
            };
            of(path).or_else(|| {
                let (head, rest) = path.split_once('.')?;
                at(of(head)?, rest)
            })
        }
        at(&written, name).is_some_and(|v| !v.is_null())
    };
    let op_entity = patched.or_else(|| entity_of_variant(&variant));
    registry
        .iter()
        .filter(|f| {
            f.op_kinds.contains(&variant.as_str())
                || (fields_apply(f, op_entity) && f.fields.iter().any(|name| carries(name)))
                || patched_entity.as_deref() == Some(f.id)
                || (versioned && f.id == FIELD_OPS_FEATURE)
                || uses.contains(&f.id)
        })
        .map(|f| f.id)
        .collect()
}

/// The entity whose op family holds `variant`, or `None` for a variant no
/// entity this build knows declares (a control op, or a newer build's).
fn entity_of_variant(variant: &str) -> Option<EntityKind> {
    EntityKind::all()
        .into_iter()
        .find(|k| k.spec().ops.iter().any(|o| o.variant == variant))
}

/// Whether `f`'s fields are read on an op of `op_entity`. Two entities can
/// carry a field of the same name (`split_from` on a routine and on a
/// block), so an entity-scoped feature's fields are read only on its own
/// entity's ops; a structural one's, and any feature's on an op of no known
/// entity, on every op.
fn fields_apply(f: &Feature, op_entity: Option<EntityKind>) -> bool {
    match FeatureScope::of(f.id) {
        FeatureScope::Entity(k) => op_entity.is_none_or(|e| e == k),
        FeatureScope::Structural | FeatureScope::UnknownEntity(_) => true,
    }
}

/// The features in `required` that `supported` lacks, each with its scope,
/// sorted by id.
pub(crate) fn missing<'a>(
    required: impl IntoIterator<Item = &'a str>,
    supported: &[Feature],
) -> Vec<MissingFeature> {
    let mut out: Vec<MissingFeature> = required
        .into_iter()
        .filter(|id| !supported.iter().any(|f| f.id == *id))
        .map(|id| MissingFeature {
            id: id.to_owned(),
            scope: FeatureScope::of(id),
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The first missing feature that refuses a local write to an op whose
/// op-log `target_kind` is `target_kind`, if any.
///
/// A target kind that is no entity's tag (`stream_key`, `vault`) is a control
/// op's, and is never refused.
pub(crate) fn refusal<'a>(missing: &'a [MissingFeature], target_kind: &str) -> Option<&'a str> {
    let kind = EntityKind::all()
        .into_iter()
        .find(|k| k.tag() == target_kind)?;
    missing
        .iter()
        .find(|m| m.scope.locks(kind))
        .map(|m| m.id.as_str())
}

/// Refusal raised from inside a write transaction when an op would land on a
/// scope a missing feature locks, or would use a feature the vault has not
/// been told about.
///
/// Carried out of the transaction boxed in a `rusqlite` error,
/// because the seal path returns `rusqlite::Result`, and lifted back into a
/// typed [`crate::EngineError`] by [`crate::Engine::apply`]. The transaction
/// it aborts rolls back, so a refused command leaves nothing behind.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum SealRefusal {
    /// The vault requires `0`, this build lacks it, and its scope covers the
    /// op's entity.
    #[error("the vault requires feature `{0}`, which this build does not have")]
    Missing(String),
    /// The op uses feature `0` and no `VaultRequires` naming it has been
    /// applied. A bug in the feature's command path, never a user error.
    #[error("an op uses feature `{0}` before the vault requires it")]
    NotRequired(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_ids_follow_the_cddl() {
        for ok in [
            "core.field_ops",
            "task.optional_stream",
            "focus_session.breaks",
            "a.b",
            "x1_.y.z9",
        ] {
            assert!(is_feature_id(ok), "{ok}");
        }
        for bad in [
            "",
            "core",
            ".x",
            "core.",
            "core..x",
            "Core.x",
            "1core.x",
            "_core.x",
            "core.X",
            "core.field-ops",
            "core. x",
        ] {
            assert!(!is_feature_id(bad), "{bad}");
        }
    }

    #[test]
    fn the_scope_is_the_first_segment() {
        assert_eq!(FeatureScope::of("core.field_ops"), FeatureScope::Structural);
        assert_eq!(
            FeatureScope::of("task.deadlines_v2"),
            FeatureScope::Entity(EntityKind::Task)
        );
        assert_eq!(
            FeatureScope::of("focus_session.breaks"),
            FeatureScope::Entity(EntityKind::FocusSession)
        );
        assert_eq!(
            FeatureScope::of(PLACE_FEATURE),
            FeatureScope::Entity(EntityKind::Place)
        );
        assert_eq!(
            FeatureScope::of("external_event.entity"),
            FeatureScope::UnknownEntity("external_event".into())
        );
    }

    #[test]
    fn a_scope_locks_user_data_and_never_control_kinds() {
        let structural = FeatureScope::Structural;
        assert!(structural.locks(EntityKind::Task));
        assert!(structural.locks(EntityKind::FocusSession));
        assert!(
            !structural.locks(EntityKind::Device),
            "revocation stays allowed"
        );
        assert!(
            !structural.locks(EntityKind::Identity),
            "rotation stays allowed"
        );

        let task = FeatureScope::Entity(EntityKind::Task);
        assert!(task.locks(EntityKind::Task));
        assert!(!task.locks(EntityKind::Stream));

        assert!(!FeatureScope::UnknownEntity("external_event".into()).locks(EntityKind::Task));
    }

    #[test]
    fn missing_is_what_the_vault_requires_and_the_build_lacks() {
        static HAVE: &[Feature] = &[Feature {
            id: "task.have",
            op_kinds: &[],
            fields: &[],
            field_op_kinds: &[],
            retyped: &[],
            since: 8,
        }];
        let got = missing(
            [
                "task.have",
                "core.lack",
                "core.lack",
                "external_event.entity",
            ],
            HAVE,
        );
        assert_eq!(
            got,
            vec![
                MissingFeature {
                    id: "core.lack".into(),
                    scope: FeatureScope::Structural
                },
                MissingFeature {
                    id: "external_event.entity".into(),
                    scope: FeatureScope::UnknownEntity("external_event".into())
                },
            ]
        );
        assert_eq!(refusal(&got, "task"), Some("core.lack"));
        assert_eq!(refusal(&got, "device"), None);
        assert_eq!(refusal(&got, "stream_key"), None, "not an entity at all");
    }

    #[test]
    fn features_used_reads_the_variant_and_the_non_null_fields() {
        use ciborium::value::Value;
        static REG: &[Feature] = &[
            Feature {
                id: "task.by_kind",
                op_kinds: &["TaskSplit"],
                fields: &[],
                field_op_kinds: &[],
                retyped: &[],
                since: 8,
            },
            Feature {
                id: "task.by_field",
                op_kinds: &[],
                fields: &["deadline_v2"],
                field_op_kinds: &[],
                retyped: &[],
                since: 8,
            },
        ];
        let op = |variant: &str, fields: Vec<(&str, Value)>| {
            let payload = Value::Map(
                fields
                    .into_iter()
                    .map(|(k, v)| (Value::Text(k.into()), v))
                    .collect(),
            );
            let mut buf = Vec::new();
            ciborium::ser::into_writer(
                &Value::Map(vec![(Value::Text(variant.into()), payload)]),
                &mut buf,
            )
            .unwrap();
            buf
        };
        assert_eq!(
            features_used(REG, &op("TaskSplit", vec![])),
            ["task.by_kind"]
        );
        assert_eq!(
            features_used(
                REG,
                &op(
                    "TaskUpdate",
                    vec![("deadline_v2", Value::Integer(1.into()))]
                )
            ),
            ["task.by_field"]
        );
        assert!(
            features_used(REG, &op("TaskUpdate", vec![("deadline_v2", Value::Null)])).is_empty(),
            "a null field is an absent one"
        );
        assert!(features_used(REG, &op("TaskUpdate", vec![("title", Value::Null)])).is_empty());
        assert!(features_used(&[], &op("TaskSplit", vec![])).is_empty());
        assert!(features_used(REG, &[0xff]).is_empty());
    }

    /// A `Patch` is read as its entity's full-state op would be: the fields
    /// it writes are the fields it carries, at the value each `set` writes,
    /// and its entity's retyped fields are checked there; a `Patch` of an
    /// entity with full-state ops uses `core.field_ops`, one of an entity
    /// written only by `Patch` does not.
    #[test]
    fn features_used_reads_a_patch_as_its_full_state_op() {
        use ciborium::value::Value;
        let text = |s: &str| Value::Text(s.into());
        let patch = |target: &str, fields: Vec<(&str, Value)>| {
            let fields = Value::Map(
                fields
                    .into_iter()
                    .map(|(k, v)| (text(k), Value::Map(vec![(text("set"), v)])))
                    .collect(),
            );
            let payload = Value::Map(vec![(text("ref"), text(target)), (text("fields"), fields)]);
            let mut buf = Vec::new();
            ciborium::ser::into_writer(&Value::Map(vec![(text("Patch"), payload)]), &mut buf)
                .unwrap();
            buf
        };
        let task = sunrise_id::EntityRef::new(EntityKind::Task, [1; 16]).to_str();
        let att = sunrise_id::EntityRef::new(EntityKind::Attachment, [1; 16]).to_str();
        let rtn = sunrise_id::EntityRef::new(EntityKind::Routine, [1; 16]).to_str();
        let prf = sunrise_id::EntityRef::new(EntityKind::Preferences, [1; 16]).to_str();
        assert_eq!(
            features_used(FEATURES, &patch(&task, vec![("title", text("t"))])),
            [FIELD_OPS_FEATURE]
        );
        assert_eq!(
            features_used(
                FEATURES,
                &patch(&att, vec![("width", Value::Integer(9.into()))])
            ),
            ["attachment.thumbnail", FIELD_OPS_FEATURE]
        );
        assert_eq!(
            features_used(FEATURES, &patch(&att, vec![("width", Value::Null)])),
            [FIELD_OPS_FEATURE],
            "a field cleared to null is not carried"
        );
        let floating = Value::Map(vec![
            (text("kind"), text("floating")),
            (text("civil"), text("2026-10-26T09:00:00")),
        ]);
        assert_eq!(
            features_used(FEATURES, &patch(&rtn, vec![("starts_at", floating)])),
            ["routine.civil_times", FIELD_OPS_FEATURE]
        );
        let all_day = Value::Map(vec![
            (text("kind"), text("all_day")),
            (text("date"), text("2026-10-26")),
        ]);
        let mut used = features_used(FEATURES, &patch(&rtn, vec![("starts_at", all_day.clone())]));
        used.sort_unstable();
        assert_eq!(
            used,
            [
                FIELD_OPS_FEATURE,
                ROUTINE_ALL_DAY_FEATURE,
                "routine.civil_times"
            ]
        );
        assert_eq!(
            features_used(FEATURES, &patch(&rtn, vec![("ends_at", all_day)])),
            ["routine.civil_times", FIELD_OPS_FEATURE],
            "an all-day end needs no more than the others"
        );
        assert_eq!(
            features_used(
                FEATURES,
                &patch(&rtn, vec![("starts_at", Value::Integer(0.into()))])
            ),
            [FIELD_OPS_FEATURE],
            "a bare instant is the old shape"
        );
        assert_eq!(
            features_used(
                FEATURES,
                &patch(&prf, vec![("values", Value::Map(Vec::new()))])
            ),
            ["preferences.entity"]
        );
    }

    /// A field name two entities share uses each one's feature on its own
    /// ops alone: a routine always carries `rrule` and uses no block
    /// feature, and a block's `split_from` is `block.recurrence`, not
    /// `routine.series`.
    #[test]
    fn a_shared_field_name_uses_its_own_entitys_feature() {
        use ciborium::value::Value;
        let text = |s: &str| Value::Text(s.into());
        let op = |variant: &str, fields: Vec<(&str, Value)>| {
            let payload = Value::Map(fields.into_iter().map(|(k, v)| (text(k), v)).collect());
            let mut buf = Vec::new();
            ciborium::ser::into_writer(&Value::Map(vec![(text(variant), payload)]), &mut buf)
                .unwrap();
            buf
        };
        let rule = Value::Map(vec![(text("freq"), text("DAILY"))]);
        let root = text("blk_0000000000000000000000000A");
        assert!(features_used(
            FEATURES,
            &op("RoutineUpdate", vec![("rrule", rule.clone())])
        )
        .is_empty());
        assert_eq!(
            features_used(FEATURES, &op("BlockUpdate", vec![("rrule", rule)])),
            [BLOCK_RECURRENCE_FEATURE]
        );
        assert_eq!(
            features_used(
                FEATURES,
                &op("BlockCreate", vec![("split_from", root.clone())])
            ),
            [BLOCK_RECURRENCE_FEATURE]
        );
        assert_eq!(
            features_used(FEATURES, &op("RoutineCreate", vec![("split_from", root)])),
            ["routine.series"]
        );
        assert!(features_used(
            FEATURES,
            &op("BlockCreate", vec![("location", text("Room 4"))])
        )
        .is_empty());
    }

    /// The registry's own invariants: every id is well formed and unique, and
    /// each entity-scoped id is declared on its entity in the entity registry,
    /// and nothing else is.
    #[test]
    fn the_registry_agrees_with_the_entity_registry() {
        let mut seen = std::collections::BTreeSet::new();
        for f in FEATURES {
            assert!(is_feature_id(f.id), "{} is not a feature id", f.id);
            assert!(seen.insert(f.id), "{} is registered twice", f.id);
            assert!(
                !matches!(FeatureScope::of(f.id), FeatureScope::UnknownEntity(_)),
                "{} names no entity this build has",
                f.id
            );
        }
        for spec in &sunrise_id::registry::ENTITIES {
            let declared: std::collections::BTreeSet<&str> =
                spec.features.iter().copied().collect();
            let registered: std::collections::BTreeSet<&str> = FEATURES
                .iter()
                .filter(|f| FeatureScope::of(f.id) == FeatureScope::Entity(spec.kind))
                .map(|f| f.id)
                .collect();
            assert_eq!(declared, registered, "features of `{}`", spec.tag);
        }
    }
}
