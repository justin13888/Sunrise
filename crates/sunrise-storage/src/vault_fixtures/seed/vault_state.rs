//! The last run of [`SEED`](super::SEED): what the vault keeps about itself:
//! features, preferences, the blob cache, entity versions, projection and
//! full-text-index state.

use rusqlite::types::ValueRef::{Blob as B, Integer as I, Text as T};

use super::super::contents::{
    ALPHA_TASK_TITLE, DEVICE_LAPTOP, DEVICE_RETIRED, OP_ID, STREAM_ALPHA, STREAM_BETA,
    TASK_IN_ALPHA,
};
use super::{SeedRow, BLOB_ID, HLC_MS};

const GROUP_ID: [u8; 16] = [0x2b; 16];

const PLAN_COMMIT_ID: [u8; 16] = [0x3c; 16];

/// CBOR `[[h'01' * 16, h'02' * 16, 7]]`: a version's one parent op-ref.
const VERSION_PARENTS: [u8; 37] = {
    let mut b = [0u8; 37];
    b[0] = 0x81;
    b[1] = 0x83;
    b[2] = 0x50;
    b[19] = 0x50;
    b[36] = 0x07;
    let mut i = 0;
    while i < 16 {
        b[3 + i] = 0x01;
        b[20 + i] = 0x02;
        i += 1;
    }
    b
};

pub(super) const ROWS: &[SeedRow] = &[
    SeedRow {
        table: "vault_required_features",
        values: &[
            ("feature", T(b"focus_session.breaks")),
            ("recorded_at_ms", I(268)),
        ],
    },
    // Two ids, newline-joined and sorted, as the fold writes them, so a
    // migration that split or trimmed the list would change the row.
    SeedRow {
        table: "device_features",
        values: &[
            ("device_id", B(&DEVICE_LAPTOP)),
            ("features", T(b"core.field_ops\nfocus_session.breaks")),
            ("hlc_ms", I(HLC_MS + 51)),
            ("hlc_logical", I(269)),
            ("recorded_at_ms", I(270)),
        ],
    },
    // The one Preferences row, under the zero id, with a CBOR map holding a
    // key this build knows and one it does not.
    SeedRow {
        table: "preferences",
        values: &[
            ("id", B(&[0u8; 16])),
            (
                "values_cbor",
                B(b"\xa2\x6afuture.key\x01\x6aweek_start\x62MO"),
            ),
            ("created_at_ms", I(271)),
            ("updated_at_ms", I(272)),
            ("lww_hlc_ms", I(HLC_MS + 52)),
            ("lww_hlc_logical", I(273)),
            ("lww_seq", I(274)),
            ("lww_device", B(&DEVICE_LAPTOP)),
            ("extra", B(b"\xa1\x63new\x01")),
        ],
    },
    SeedRow {
        table: "device_preferences",
        values: &[("key", T(b"keyboard.vim_mode")), ("value", B(b"\xf5"))],
    },
    // One indexed blob: the seed attachment's original, opened once.
    SeedRow {
        table: "blob_cache",
        values: &[
            ("blob_id", B(&BLOB_ID)),
            ("sealed_bytes", I(40_992)),
            ("last_access_ms", I(275)),
            ("is_thumbnail", I(0)),
            ("evicted_at_ms", I(276)),
        ],
    },
    // The launch pass that indexes blobs from before the index has run.
    SeedRow {
        table: "blob_cache_backfill",
        values: &[("id", I(1)), ("done_at_ms", I(277))],
    },
    // One version of the seed task: a generated create in a group, naming
    // one parent, and the entity's head.
    SeedRow {
        table: "entity_versions",
        values: &[
            ("entity_id", B(&TASK_IN_ALPHA)),
            ("stream", B(&STREAM_ALPHA)),
            ("device", B(&DEVICE_LAPTOP)),
            ("seq", I(278)),
            ("hlc_ms", I(HLC_MS + 50)),
            ("hlc_logical", I(279)),
            ("kind", T(b"patch")),
            ("origin", T(b"generated")),
            ("is_create", I(1)),
            ("parents", B(&VERSION_PARENTS)),
            ("group_id", B(&GROUP_ID)),
            ("group_size", I(2)),
            // CBOR `["title"]`.
            ("fields", B(b"\x81\x65title")),
            ("is_head", I(1)),
        ],
    },
    // One entry of that version's causal frontier.
    SeedRow {
        table: "entity_frontier",
        values: &[
            ("entity_id", B(&TASK_IN_ALPHA)),
            ("v_stream", B(&STREAM_ALPHA)),
            ("v_device", B(&DEVICE_LAPTOP)),
            ("v_seq", I(278)),
            ("device", B(&DEVICE_RETIRED)),
            ("hlc_ms", I(HLC_MS + 51)),
            ("hlc_logical", I(280)),
            ("seq", I(281)),
            ("stream", B(&STREAM_BETA)),
        ],
    },
    // A concurrent title the register keeps beside its winner.
    SeedRow {
        table: "register_losers",
        values: &[
            ("entity_id", B(&TASK_IN_ALPHA)),
            ("field", T(b"title")),
            ("stream", B(&STREAM_ALPHA)),
            ("device", B(&DEVICE_RETIRED)),
            ("seq", I(282)),
            ("hlc_ms", I(HLC_MS + 52)),
            ("hlc_logical", I(283)),
            // CBOR text "lost".
            ("value", B(b"\x64lost")),
            ("origin", T(b"user")),
            ("legacy", I(1)),
        ],
    },
    // A group member, applied.
    SeedRow {
        table: "pending_groups",
        values: &[
            ("group_id", B(&GROUP_ID)),
            ("group_size", I(3)),
            ("op_id", B(&OP_ID)),
            ("hlc_ms", I(HLC_MS + 53)),
            ("hlc_logical", I(284)),
            ("device", B(&DEVICE_LAPTOP)),
            ("seq", I(285)),
            ("stream", B(&STREAM_ALPHA)),
            ("applied", I(1)),
            ("received_at_ms", I(286)),
        ],
    },
    // The last projection rebuild.
    SeedRow {
        table: "projection_rebuild",
        values: &[("id", I(1)), ("fold_v", I(287)), ("done_at_ms", I(288))],
    },
    // The seed task in both full-text indexes (0040), under one doc: the
    // first row of each index, so rowid 1.
    SeedRow {
        table: "search_docs",
        values: &[
            ("doc", I(1)),
            ("kind", T(b"task")),
            ("id", B(&TASK_IN_ALPHA)),
        ],
    },
    SeedRow {
        table: "search_words",
        values: &[
            ("title", T(ALPHA_TASK_TITLE.as_bytes())),
            ("aux", T(b"Errands")),
            ("body", T(b"block grammar")),
        ],
    },
    SeedRow {
        table: "search_tri",
        values: &[
            ("title", T(b"ship the migration fixture")),
            ("body", T(b"block grammar")),
        ],
    },
    // A word of the seed task (0063).
    SeedRow {
        table: "search_terms",
        values: &[
            ("term", T(b"migration")),
            ("written", T(b"migration")),
            ("docs", I(1)),
        ],
    },
    // A file an attach was writing when the process ended, and one whose
    // attachment was removed (0066).
    SeedRow {
        table: "blob_staging",
        values: &[
            ("blob_id", B(b"\x37staged-blob-id-")),
            ("created_at_ms", I(290)),
        ],
    },
    SeedRow {
        table: "blob_removals",
        values: &[
            ("blob_id", B(b"\x38remove-blob-id-")),
            ("attachment_id", B(&BLOB_ID)),
            ("relay_id", B(&BLOB_ID)),
            ("stream_id", B(&STREAM_ALPHA)),
            ("device_id", B(&DEVICE_LAPTOP)),
            ("seq", I(291)),
            ("removed_at_ms", I(292)),
            ("kept_ms", I(293)),
            ("looked_at_ms", I(294)),
            ("asked_at_ms", I(295)),
            ("ask_after_ms", I(296)),
            ("collected", I(1)),
            ("erased_at_ms", I(297)),
            ("lost_at_ms", I(298)),
        ],
    },
    SeedRow {
        table: "blob_returns",
        values: &[
            ("blob_id", B(b"\x39return-blob-id-")),
            ("stream_id", B(&STREAM_ALPHA)),
            ("device_id", B(&DEVICE_LAPTOP)),
            ("seq", I(299)),
            ("settled", I(1)),
            ("asked_at_ms", I(300)),
        ],
    },
    SeedRow {
        table: "blob_checks",
        values: &[("blob_id", B(b"\x3anoted-blob-id--"))],
    },
    // How they were built, mid-way through a re-index.
    SeedRow {
        table: "search_meta",
        values: &[
            ("id", I(1)),
            ("index_v", I(290)),
            ("stemmed", I(1)),
            ("language", T(b"en-CA")),
            ("reindex_stemmed", I(0)),
            ("reindex_cursor", I(291)),
        ],
    },
    // One planner commit (0050), a deferral of the seed task off a floating
    // plan, with the stamp its write left.
    SeedRow {
        table: "planner_commits",
        values: &[
            ("n", I(1)),
            ("commit_id", B(&PLAN_COMMIT_ID)),
            ("committed_ms", I(HLC_MS + 60)),
        ],
    },
    SeedRow {
        table: "planner_commit_fields",
        values: &[
            ("commit_id", B(&PLAN_COMMIT_ID)),
            ("entity_id", B(&TASK_IN_ALPHA)),
            ("field", T(b"scheduled_at")),
            ("prior_ms", I(HLC_MS + 61)),
            ("prior_kind", T(b"floating")),
            ("prior_tz", T(b"America/Toronto")),
            ("prior_civil", T(b"2023-11-14T22:13:20")),
            ("hlc_ms", I(HLC_MS + 62)),
            ("hlc_logical", I(292)),
            ("device", B(&DEVICE_LAPTOP)),
            ("seq", I(293)),
            ("stream", B(&STREAM_ALPHA)),
            ("undefer", I(1)),
        ],
    },
    // One migration a build recorded running (0061). Every later migration
    // appends to the history; none may rewrite this row.
    SeedRow {
        table: "schema_history",
        values: &[
            ("storage_v", I(61)),
            ("applied_at_ms", I(HLC_MS + 63)),
            (
                "build_commit",
                T(b"0123456789abcdef0123456789abcdef01234567-dirty"),
            ),
        ],
    },
    // A floor a restore left (0062), above every seq the seed's ops use.
    SeedRow {
        table: "own_seq_floor",
        values: &[("stream_id", B(&STREAM_ALPHA)), ("seq", I(4096))],
    },
    // A pin that failed twice, of a stream with one fork (0065).
    SeedRow {
        table: "pin_repairs",
        values: &[
            ("stream_id", B(&STREAM_ALPHA)),
            ("next_look_ms", I(HLC_MS + 65)),
            ("failures", I(2)),
            ("retry_at_ms", I(HLC_MS + 66)),
            ("forked", B(&DEVICE_LAPTOP)),
            ("added", B(&DEVICE_LAPTOP)),
            ("adds", I(1)),
        ],
    },
];
