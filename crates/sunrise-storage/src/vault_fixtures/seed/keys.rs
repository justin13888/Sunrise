//! The third run of [`SEED`](super::SEED): devices, identity and stream keys,
//! their revocations, and the blob-transfer and parked-op rows foreign-key
//! order leaves among them.

use rusqlite::types::ValueRef::{Blob as B, Integer as I, Text as T};

use super::super::contents::{
    ALPHA_KEY_ID, DEVICE_CERT_BLOB, DEVICE_LAPTOP, DEVICE_RETIRED, DH_SECRET_WRAPPED, IDENTITY_ID,
    ID_D_PRIV_WRAPPED, ID_D_PUB, ID_S_PRIV_WRAPPED, ID_S_PUB, META_KEY_ID, RETIRED_AT_MS,
    SIGNING_SECRET_WRAPPED, STREAM_ALPHA, STREAM_BETA, VAULT_META_STREAM, WRAPPED_STREAM_KEY,
};
use super::{SeedRow, ATTACHMENT, BLOB_ID, HLC_MS};

const DEFERRED_OP: [u8; 16] = [0x0d; 16];
const PARKED_OP: [u8; 16] = [0x0e; 16];
const NEXT_IDENTITY: [u8; 16] = [0x2a; 16];
const SHARE_RELAY_GRANT: [u8; 16] = [0x3f; 16];
const SHARED_GRANTER_KEY: [u8; 32] = [0x4b; 32];
const SHARED_WRITER: [u8; 16] = [0x4c; 16];

pub(super) const ROWS: &[SeedRow] = &[
    SeedRow {
        table: "local_identity",
        values: &[
            ("id", I(1)),
            ("device_id", B(&DEVICE_LAPTOP)),
            ("signing_secret_wrapped", B(SIGNING_SECRET_WRAPPED)),
            ("cert_blob", B(DEVICE_CERT_BLOB)),
            ("created_at_ms", I(131)),
            ("dh_secret_wrapped", B(DH_SECRET_WRAPPED)),
        ],
    },
    SeedRow {
        table: "devices",
        values: &[
            ("device_id", B(&DEVICE_LAPTOP)),
            ("cert_blob", B(DEVICE_CERT_BLOB)),
            ("nickname", T(b"laptop")),
            ("platform", T(b"macos")),
            ("created_at_ms", I(141)),
            ("identity_id", B(&IDENTITY_ID)),
            ("d_d_pub", B(&ID_D_PUB)),
            ("admitted_after_revocation", I(1)),
        ],
    },
    SeedRow {
        table: "devices",
        values: &[
            ("device_id", B(&DEVICE_RETIRED)),
            ("cert_blob", B(DEVICE_CERT_BLOB)),
            ("nickname", T(b"old-phone")),
            ("platform", T(b"ios")),
            ("created_at_ms", I(142)),
            ("identity_id", B(&IDENTITY_ID)),
            ("d_d_pub", B(&ID_D_PUB)),
            ("admitted_after_revocation", I(0)),
        ],
    },
    // The vault-meta stream's first epoch, minted here: this vault created the
    // account, so 0019 keeps `identity.id_d_priv_wrapped`. Before 0017 the
    // table has no `key_id` or `source`, and 0017 drops the row on purpose.
    SeedRow {
        table: "stream_keys",
        values: &[
            ("stream_id", B(&VAULT_META_STREAM)),
            ("epoch", I(1)),
            ("key_id", B(META_KEY_ID)),
            ("wrapped", B(WRAPPED_STREAM_KEY)),
            ("source", T(b"local")),
            ("created_at_ms", I(151)),
        ],
    },
    SeedRow {
        table: "identity",
        values: &[
            ("id", I(1)),
            ("identity_id", B(&IDENTITY_ID)),
            ("id_s_pub", B(&ID_S_PUB)),
            ("id_d_pub", B(&ID_D_PUB)),
            ("id_s_priv_wrapped", B(ID_S_PRIV_WRAPPED)),
            ("id_d_priv_wrapped", B(ID_D_PRIV_WRAPPED)),
            ("created_at_ms", I(161)),
            ("minted_by_device_id", B(&DEVICE_LAPTOP)),
            ("genesis_identity_id", B(&IDENTITY_ID)),
            ("genesis_id_s_pub", B(&ID_S_PUB)),
        ],
    },
    SeedRow {
        table: "deferred_ops",
        values: &[
            ("op_id", B(&DEFERRED_OP)),
            ("stream_id", B(&STREAM_BETA)),
            ("epoch", I(2)),
            ("envelope", B(b"\xa4\x02deferred-envelope")),
            ("received_at_ms", I(171)),
        ],
    },
    SeedRow {
        table: "device_revocations",
        values: &[
            ("device_id", B(&DEVICE_RETIRED)),
            ("cut_ms", I(RETIRED_AT_MS)),
            ("cut_logical", I(2)),
            ("revoked_by", B(&DEVICE_LAPTOP)),
            ("reason", T(b"Lost")),
            ("recorded_at_ms", I(RETIRED_AT_MS + 1)),
        ],
    },
    SeedRow {
        table: "key_envelope_recipients",
        values: &[
            ("stream_id", B(&STREAM_ALPHA)),
            ("epoch", I(1)),
            ("recipient", B(&DEVICE_LAPTOP)),
            ("recorded_at_ms", I(181)),
        ],
    },
    SeedRow {
        table: "relay_revocation_intents",
        values: &[
            ("device_id", B(&DEVICE_RETIRED)),
            ("created_at_ms", I(191)),
            ("attempts", I(2)),
            ("last_attempt_ms", I(192)),
        ],
    },
    SeedRow {
        // 0055: a reinstatement the relay refused, kept as its trace.
        table: "relay_reinstatement_intents",
        values: &[
            ("device_id", B(&DEVICE_RETIRED)),
            ("created_at_ms", I(193)),
            ("attempts", I(1)),
            ("last_attempt_ms", I(194)),
            ("refused_at_ms", I(195)),
        ],
    },
    SeedRow {
        // 0056: a key an accepted share sealed, held under its granter.
        table: "held_share_keys",
        values: &[
            ("granter_identity_id", B(&NEXT_IDENTITY)),
            ("stream_id", B(&STREAM_BETA)),
            ("epoch", I(3)),
            ("wrapped", B(WRAPPED_STREAM_KEY)),
            ("relay_grant_id", B(&SHARE_RELAY_GRANT)),
            ("name", T(b"Shared garden")),
            ("color", T(b"teal")),
            ("expires_at_ms", I(196)),
            ("accepted_at_ms", I(197)),
        ],
    },
    SeedRow {
        // 0056: the relay grant this device registered for an outgoing share.
        table: "share_relay_grants",
        values: &[
            ("stream_id", B(&STREAM_ALPHA)),
            ("recipient_identity_id", B(&NEXT_IDENTITY)),
            ("relay_grant_id", B(&SHARE_RELAY_GRANT)),
            ("created_at_ms", I(198)),
        ],
    },
    SeedRow {
        // 0057: the reader of the held share above, with its granter's key.
        table: "shared_stream_readers",
        values: &[
            ("granter_identity_id", B(&NEXT_IDENTITY)),
            ("stream_id", B(&STREAM_BETA)),
            ("granter_id_s_pub", B(&SHARED_GRANTER_KEY)),
            ("grant_revoked_at_ms", I(199)),
        ],
    },
    SeedRow {
        // 0057: an identity of the owner's the reader believes.
        table: "shared_stream_identities",
        values: &[
            ("granter_identity_id", B(&NEXT_IDENTITY)),
            ("stream_id", B(&STREAM_BETA)),
            ("identity_id", B(&NEXT_IDENTITY)),
            ("id_s_pub", B(&SHARED_GRANTER_KEY)),
        ],
    },
    SeedRow {
        // 0057: a writer cert of the owner's the reader believes.
        table: "shared_stream_writers",
        values: &[
            ("granter_identity_id", B(&NEXT_IDENTITY)),
            ("stream_id", B(&STREAM_BETA)),
            ("device_id", B(&SHARED_WRITER)),
            ("d_s_pub", B(&SHARED_GRANTER_KEY)),
        ],
    },
    SeedRow {
        // 0057: an envelope of the shared Stream waiting on its writer; 0059
        // keys it by its bytes too, and copies it as it is.
        table: "shared_stream_pending",
        values: &[
            ("granter_identity_id", B(&NEXT_IDENTITY)),
            ("stream_id", B(&STREAM_BETA)),
            ("device_id", B(&SHARED_WRITER)),
            ("seq", I(4)),
            ("envelope", B(b"pending envelope")),
            ("received_at_ms", I(200)),
        ],
    },
    SeedRow {
        // 0058: the Stream the outgoing share above names.
        table: "share_named_streams",
        values: &[("stream_id", B(&STREAM_ALPHA))],
    },
    SeedRow {
        table: "identity_transitions",
        values: &[
            ("to_identity_id", B(&NEXT_IDENTITY)),
            ("from_identity_id", B(&IDENTITY_ID)),
            ("to_id_s_pub", B(&[0x2b; 32])),
            ("to_id_d_pub", B(&[0x2c; 32])),
            ("meta_epoch", I(2)),
            ("hlc_physical_ms", I(HLC_MS + 9)),
            ("hlc_logical", I(203)),
            ("emitter_device_id", B(&DEVICE_LAPTOP)),
            ("payload", B(b"\xa1\x01\x47payload")),
            ("prev_sig", B(&[0x2d; 64])),
            ("next_sig", B(&[0x2e; 64])),
            ("roster_digest", B(&[0x2f; 32])),
            ("shares_digest", B(&[0x30; 32])),
        ],
    },
    SeedRow {
        table: "blob_uploads",
        values: &[
            ("blob_id", B(&BLOB_ID)),
            ("stream_id", B(&STREAM_ALPHA)),
            ("chunk_count", I(2)),
            ("size_bytes", I(40_976)),
            ("ciphertext_hash", B(b"\x35ciphertext-hash")),
            ("upload_id", T(b"upload-1")),
            ("attempts", I(3)),
            ("created_at_ms", I(211)),
            ("last_attempt_ms", I(212)),
        ],
    },
    SeedRow {
        table: "blob_fetches",
        values: &[
            ("attachment_id", B(&ATTACHMENT)),
            ("blob_id", B(&BLOB_ID)),
            ("state", T(b"pending")),
            ("requested_at_ms", I(221)),
            ("attempts", I(1)),
            ("last_attempt_ms", I(222)),
        ],
    },
    // What 0027 would seed from the `device_revocations` row above, so a
    // fixture written after 0027 holds the same ledger a vault that migrated
    // through it does.
    SeedRow {
        table: "device_revoke_ops",
        values: &[
            ("op_hlc_ms", I(RETIRED_AT_MS)),
            ("op_hlc_logical", I(2)),
            ("sender", B(&DEVICE_LAPTOP)),
            ("revoked_device_id", B(&DEVICE_RETIRED)),
            ("reason", T(b"Lost")),
            ("recorded_at_ms", I(RETIRED_AT_MS + 1)),
        ],
    },
    SeedRow {
        table: "device_read_bounds",
        values: &[
            ("device_id", B(&DEVICE_RETIRED)),
            ("first_bound_at_ms", I(RETIRED_AT_MS + 1)),
            ("from_sponsor", I(1)),
        ],
    },
    SeedRow {
        // 0060 (ADR-0078): the laptop's claim that its own fold bounded the
        // retired device, on the strength of its own revocation above.
        table: "device_read_bound_claims",
        values: &[
            ("sender", B(&DEVICE_LAPTOP)),
            ("device_id", B(&DEVICE_RETIRED)),
            ("basis", B(&DEVICE_LAPTOP)),
            ("op_hlc_ms", I(RETIRED_AT_MS)),
            ("op_hlc_logical", I(3)),
            ("recorded_at_ms", I(RETIRED_AT_MS + 2)),
        ],
    },
    SeedRow {
        table: "stream_key_senders",
        values: &[
            ("stream_id", B(&STREAM_ALPHA)),
            ("epoch", I(1)),
            ("key_id", B(ALPHA_KEY_ID)),
            ("sender_device_id", B(&DEVICE_LAPTOP)),
        ],
    },
    SeedRow {
        // 0068: the retired device is named as holding the key above.
        table: "stream_key_holders",
        values: &[
            ("stream_id", B(&STREAM_ALPHA)),
            ("epoch", I(1)),
            ("key_id", B(ALPHA_KEY_ID)),
            ("holder_device_id", B(&DEVICE_RETIRED)),
            ("named_by", B(&DEVICE_LAPTOP)),
        ],
    },
    SeedRow {
        // 0068: and that it made the key.
        table: "stream_key_origins",
        values: &[
            ("stream_id", B(&STREAM_ALPHA)),
            ("epoch", I(1)),
            ("key_id", B(ALPHA_KEY_ID)),
            ("made_by", B(&DEVICE_LAPTOP)),
            ("named_by", B(&DEVICE_LAPTOP)),
            ("known_from_seq", I(0)),
        ],
    },
    SeedRow {
        // 0069: and that it knew of the retired device's revocation then.
        table: "stream_key_revocations",
        values: &[
            ("stream_id", B(&STREAM_ALPHA)),
            ("epoch", I(1)),
            ("key_id", B(ALPHA_KEY_ID)),
            ("named_by", B(&DEVICE_LAPTOP)),
            ("device_id", B(&DEVICE_RETIRED)),
            ("revoked_by", B(&DEVICE_LAPTOP)),
            ("by_identity", I(1)),
            ("op_hlc_ms", I(RETIRED_AT_MS)),
            ("op_hlc_logical", I(3)),
        ],
    },
    SeedRow {
        // 0069: and which account identity it was under.
        table: "stream_key_identities",
        values: &[
            ("stream_id", B(&STREAM_ALPHA)),
            ("epoch", I(1)),
            ("key_id", B(ALPHA_KEY_ID)),
            ("named_by", B(&DEVICE_LAPTOP)),
            ("identity_id", B(&[0x1d; 16])),
        ],
    },
    SeedRow {
        // 0069: which was replaced to shut a device out.
        table: "shut_out_identities",
        values: &[("identity_id", B(&[0x1d; 16]))],
    },
    SeedRow {
        // 0069: the log was read for both.
        table: "stream_key_statements_read",
        values: &[("id", I(1))],
    },
    SeedRow {
        // 0070: and is replaced, which this table says of every such identity.
        table: "replaced_identities",
        values: &[("identity_id", B(&[0x1d; 16]))],
    },
    SeedRow {
        // 0070: the laptop asked for a key once.
        table: "key_requests",
        values: &[
            ("device_id", B(&DEVICE_LAPTOP)),
            ("stream_id", B(&STREAM_ALPHA)),
            ("epoch", I(2)),
            ("n", I(1)),
            ("last_ms", I(RETIRED_AT_MS)),
        ],
    },
    SeedRow {
        // 0071: this device follows a replacement of the identity.
        table: "identity_choices",
        values: &[
            ("from_identity_id", B(&IDENTITY_ID)),
            ("to_identity_id", B(&NEXT_IDENTITY)),
        ],
    },
    SeedRow {
        // 0071: this vault paired the laptop.
        table: "paired_here",
        values: &[("device_id", B(&DEVICE_LAPTOP))],
    },
    SeedRow {
        // 0072: the person was shown that the laptop removed a device.
        table: "identity_removals_shown",
        values: &[
            ("to_identity_id", B(&NEXT_IDENTITY)),
            ("removed_by", B(&DEVICE_LAPTOP)),
            ("device_id", B(&[0x72; 16])),
        ],
    },
    SeedRow {
        table: "parked_ops",
        values: &[
            ("op_id", B(&PARKED_OP)),
            ("reason", T(b"unknown_kind")),
            ("kind", T(b"x_future_kind")),
            ("hlc_logical", I(233)),
            ("parked_under_doc_schema_v", I(5)),
            ("parked_at_ms", I(234)),
        ],
    },
];
