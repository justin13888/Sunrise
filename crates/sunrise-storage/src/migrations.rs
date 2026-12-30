//! Schema migrations.
//!
//! Per `docs/04-storage/migrations.md`. Migration scripts are static, embedded
//! at build time, and applied in id order.
//!
//! The list starts at the `0013_baseline.sql` schema reset (ADR-0018) and
//! grows by appending, which is what that ADR reinstated: `0014` is the first
//! migration appended after it, and 0013 was not touched to make room for it.
//!
//! Adding a migration: bump `STORAGE_V` in `sunrise-cbor::version`, append a
//! new entry to [`MIGRATIONS`], add a new file `migrations/00NN_*.sql`. Never
//! edit an existing one.

/// Static migration record.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    /// Numeric id; matches the `STORAGE_V` after applying.
    pub id: u32,
    /// Human-readable name.
    pub name: &'static str,
    /// SQL DDL.
    pub sql: &'static str,
}

/// The lowest `storage_v` this build can open.
///
/// A vault at `0 < storage_v < BASELINE_STORAGE_V` predates the baseline reset
/// and is refused rather than upgraded: the migrations that would have carried
/// it forward no longer exist, and no released build ever produced such a
/// vault. See [`crate::db::DbError::StorageVPreBaseline`].
pub const BASELINE_STORAGE_V: u32 = 13;

/// All known migrations, in apply order.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        id: BASELINE_STORAGE_V,
        name: "baseline",
        sql: include_str!("../migrations/0013_baseline.sql"),
    },
    Migration {
        id: 14,
        name: "stream_sort_order",
        sql: include_str!("../migrations/0014_stream_sort_order.sql"),
    },
    Migration {
        id: 15,
        name: "entity_extra_columns",
        sql: include_str!("../migrations/0015_entity_extra_columns.sql"),
    },
    Migration {
        id: 16,
        name: "stream_description_and_default_context",
        sql: include_str!("../migrations/0016_stream_description_and_default_context.sql"),
    },
    Migration {
        id: 17,
        name: "key_hierarchy",
        sql: include_str!("../migrations/0017_key_hierarchy.sql"),
    },
    Migration {
        id: 18,
        name: "key_envelope_recipients",
        sql: include_str!("../migrations/0018_key_envelope_recipients.sql"),
    },
    Migration {
        id: 19,
        name: "identity_minted_by",
        sql: include_str!("../migrations/0019_identity_minted_by.sql"),
    },
    Migration {
        id: 20,
        name: "relay_revocation_intents",
        sql: include_str!("../migrations/0020_relay_revocation_intents.sql"),
    },
    Migration {
        id: 21,
        name: "ops_by_ts",
        sql: include_str!("../migrations/0021_ops_by_ts.sql"),
    },
    Migration {
        id: 22,
        name: "identity_transition",
        sql: include_str!("../migrations/0022_identity_transition.sql"),
    },
    Migration {
        id: 23,
        name: "identity_chain_verification",
        sql: include_str!("../migrations/0023_identity_chain_verification.sql"),
    },
    Migration {
        id: 24,
        name: "attachment_upload",
        sql: include_str!("../migrations/0024_attachment_upload.sql"),
    },
    Migration {
        id: 25,
        name: "blob_fetch_requests",
        sql: include_str!("../migrations/0025_blob_fetch_requests.sql"),
    },
    Migration {
        id: 26,
        name: "device_admitted_after_revocation",
        sql: include_str!("../migrations/0026_device_admitted_after_revocation.sql"),
    },
    Migration {
        id: 27,
        name: "device_revoke_ops",
        sql: include_str!("../migrations/0027_device_revoke_ops.sql"),
    },
    Migration {
        id: 28,
        name: "device_read_bounds",
        sql: include_str!("../migrations/0028_device_read_bounds.sql"),
    },
    Migration {
        id: 29,
        name: "stream_key_senders",
        sql: include_str!("../migrations/0029_stream_key_senders.sql"),
    },
    Migration {
        id: 30,
        name: "read_bounds_from_sponsor",
        sql: include_str!("../migrations/0030_read_bounds_from_sponsor.sql"),
    },
    Migration {
        id: 31,
        name: "parked_ops",
        sql: include_str!("../migrations/0031_parked_ops.sql"),
    },
    Migration {
        id: 32,
        name: "routine_rrule_blob",
        sql: include_str!("../migrations/0032_routine_rrule_blob.sql"),
    },
    Migration {
        id: 33,
        name: "field_merge_state",
        sql: include_str!("../migrations/0033_field_merge_state.sql"),
    },
    Migration {
        id: 34,
        name: "op_chain",
        sql: include_str!("../migrations/0034_op_chain.sql"),
    },
    Migration {
        id: 35,
        name: "op_log_compaction",
        sql: include_str!("../migrations/0035_op_log_compaction.sql"),
    },
    Migration {
        id: 36,
        name: "vault_features",
        sql: include_str!("../migrations/0036_vault_features.sql"),
    },
    Migration {
        id: 37,
        name: "preferences",
        sql: include_str!("../migrations/0037_preferences.sql"),
    },
    Migration {
        id: 38,
        name: "attachment_thumbnails",
        sql: include_str!("../migrations/0038_attachment_thumbnails.sql"),
    },
    Migration {
        id: 39,
        name: "entity_versions",
        sql: include_str!("../migrations/0039_entity_versions.sql"),
    },
    Migration {
        id: 40,
        name: "search_indexes",
        sql: include_str!("../migrations/0040_search_indexes.sql"),
    },
    Migration {
        id: 41,
        name: "civil_times",
        sql: include_str!("../migrations/0041_civil_times.sql"),
    },
    Migration {
        id: 42,
        name: "task_sort_order",
        sql: include_str!("../migrations/0042_task_sort_order.sql"),
    },
    Migration {
        id: 43,
        name: "saved_views",
        sql: include_str!("../migrations/0043_saved_views.sql"),
    },
    Migration {
        id: 44,
        name: "optional_stream",
        sql: include_str!("../migrations/0044_optional_stream.sql"),
    },
    Migration {
        id: 45,
        name: "task_deadlines",
        sql: include_str!("../migrations/0045_task_deadlines.sql"),
    },
    Migration {
        id: 46,
        name: "task_triage",
        sql: include_str!("../migrations/0046_task_triage.sql"),
    },
    Migration {
        id: 47,
        name: "routine_series",
        sql: include_str!("../migrations/0047_routine_series.sql"),
    },
    Migration {
        id: 48,
        name: "device_revoke_authority",
        sql: include_str!("../migrations/0048_device_revoke_authority.sql"),
    },
    Migration {
        id: 49,
        name: "block_series_fields",
        sql: include_str!("../migrations/0049_block_series_fields.sql"),
    },
    Migration {
        id: 50,
        name: "planner_commit_inverse",
        sql: include_str!("../migrations/0050_planner_commit_inverse.sql"),
    },
    Migration {
        id: 51,
        name: "block_occurrence_tasks",
        sql: include_str!("../migrations/0051_block_occurrence_tasks.sql"),
    },
    Migration {
        id: 52,
        name: "places",
        sql: include_str!("../migrations/0052_places.sql"),
    },
    Migration {
        id: 53,
        name: "device_revoke_ops_kind",
        sql: include_str!("../migrations/0053_device_revoke_ops_kind.sql"),
    },
    Migration {
        id: 54,
        name: "shift",
        sql: include_str!("../migrations/0054_shift.sql"),
    },
    Migration {
        id: 55,
        name: "relay_reinstatement_intents",
        sql: include_str!("../migrations/0055_relay_reinstatement_intents.sql"),
    },
    Migration {
        id: 56,
        name: "share_keys_and_relay_grants",
        sql: include_str!("../migrations/0056_share_keys_and_relay_grants.sql"),
    },
    Migration {
        id: 57,
        name: "shared_stream_readers",
        sql: include_str!("../migrations/0057_shared_stream_readers.sql"),
    },
    Migration {
        id: 58,
        name: "ops_by_stream_inner_kind",
        sql: include_str!("../migrations/0058_ops_by_stream_inner_kind.sql"),
    },
    Migration {
        id: 59,
        name: "shared_stream_pending_by_envelope",
        sql: include_str!("../migrations/0059_shared_stream_pending_by_envelope.sql"),
    },
    Migration {
        id: 60,
        name: "device_read_bound_claims",
        sql: include_str!("../migrations/0060_device_read_bound_claims.sql"),
    },
    Migration {
        id: 61,
        name: "schema_history",
        sql: include_str!("../migrations/0061_schema_history.sql"),
    },
    Migration {
        id: 62,
        name: "own_seq_floor",
        sql: include_str!("../migrations/0062_own_seq_floor.sql"),
    },
    Migration {
        id: 63,
        name: "search_terms",
        sql: include_str!("../migrations/0063_search_terms.sql"),
    },
    Migration {
        id: 64,
        name: "routine_derived_columns",
        sql: include_str!("../migrations/0064_routine_derived_columns.sql"),
    },
    Migration {
        id: 65,
        name: "pin_repairs",
        sql: include_str!("../migrations/0065_pin_repairs.sql"),
    },
    Migration {
        id: 66,
        name: "blob_lifecycle",
        sql: include_str!("../migrations/0066_blob_lifecycle.sql"),
    },
    Migration {
        id: 67,
        name: "task_never_stale",
        sql: include_str!("../migrations/0067_task_never_stale.sql"),
    },
    Migration {
        id: 68,
        name: "stream_key_holders",
        sql: include_str!("../migrations/0068_stream_key_holders.sql"),
    },
    Migration {
        id: 69,
        name: "stream_key_revocations",
        sql: include_str!("../migrations/0069_stream_key_revocations.sql"),
    },
    Migration {
        id: 70,
        name: "key_requests",
        sql: include_str!("../migrations/0070_key_requests.sql"),
    },
    Migration {
        id: 71,
        name: "identity_choices",
        sql: include_str!("../migrations/0071_identity_choices.sql"),
    },
    Migration {
        id: 72,
        name: "identity_removals_shown",
        sql: include_str!("../migrations/0072_identity_removals_shown.sql"),
    },
];

/// Current storage version (= last migration id).
#[must_use]
pub fn current_storage_v() -> u32 {
    MIGRATIONS.iter().map(|m| m.id).max().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_ids_are_unique_and_ascending() {
        let mut prev = 0;
        for m in MIGRATIONS {
            assert!(m.id > prev, "migration ids must strictly ascend");
            prev = m.id;
        }
    }

    #[test]
    fn current_storage_v_matches_the_version_constant() {
        assert_eq!(
            current_storage_v(),
            u32::from(sunrise_cbor::version::STORAGE_V),
            "STORAGE_V must equal the last migration id"
        );
    }

    #[test]
    fn the_list_still_starts_at_the_baseline() {
        // Guards the reset itself. Migrations append after 0013; the floor
        // stays where ADR-0018 put it, so a pre-baseline vault is still
        // refused rather than half-upgraded by whatever was appended since.
        assert_eq!(MIGRATIONS[0].id, BASELINE_STORAGE_V);
        assert!(MIGRATIONS[1..].iter().all(|m| m.id > BASELINE_STORAGE_V));
    }

    #[test]
    fn every_migration_file_is_distinct() {
        // A copy-pasted `include_str!` would apply one file twice and skip
        // another, which the ascending-id check above cannot see.
        for (i, a) in MIGRATIONS.iter().enumerate() {
            for b in &MIGRATIONS[i + 1..] {
                assert_ne!(a.sql, b.sql, "{} and {} share their SQL", a.name, b.name);
                assert_ne!(a.name, b.name);
            }
        }
    }
}
