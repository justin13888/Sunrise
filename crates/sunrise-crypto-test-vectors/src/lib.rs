//! Frozen byte-exact test vectors for the v1 crypto suite.
//!
//! Every value here is a **literal**, produced once by running the v1
//! implementation and then pinned. Nothing in this crate calls
//! `sunrise-crypto` — it has no dependencies at all — so a vector can only
//! agree with the implementation if the implementation still produces the
//! same bytes. That is the whole point: if a BLAKE3, CBOR, Ed25519, or
//! XChaCha20-Poly1305 change shifts a single byte, the assertions in
//! `sunrise-crypto/tests/frozen_vectors.rs` fail.
//!
//! The vectors are asserted by the `sunrise-crypto` test suite, which
//! dev-depends on this crate. Keeping them here rather than inline keeps the
//! frozen data reviewable as data, and keeps the dependency arrow pointing
//! away from the implementation.
//!
//! **These values MUST NOT change.** A change is a crypto-suite version bump
//! per `docs/03-crypto/key-rotation.md`, not a test fix. Regenerate only
//! alongside a new suite id.
//!
//! # What lives where
//!
//! This file holds the vectors `sunrise-crypto` asserts against its own
//! primitives: the two id derivations, `BLAKE3.derive_key`, the stream-root
//! chain, the two whole envelopes, the HPKE key envelope, the viewer share
//! grant, and the blob chunk.
//!
//! Three sibling modules hold the rest of the freeze, split by who has to
//! agree with whom rather than by which crate owns the code:
//!
//! - [`identity_transition`] — the cert and rotation family, asserted by
//!   `sunrise-crypto`.
//! - [`at_rest`] — what a vault holds on disk, asserted by `sunrise-crypto`
//!   and `sunrise-core`.
//! - [`protocol`] — values two parties derive without transmitting the rule,
//!   asserted by `sunrise-pairing`, `sunrise-http-sig`, `sunrise-domain` and
//!   `sunrise-server`.
//!
//! Every production domain-separation constant in `crates/` is anchored by
//! one of them or named as residue in `docs/03-crypto/key-rotation.md`
//! §What the format freeze covers.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::doc_markdown)]

pub mod at_rest;
pub mod identity_transition;
pub mod protocol;

/// Decode a lowercase hex literal into a fixed-size byte array at compile
/// time. A length or digit mistake in a frozen vector is a compile error.
const fn hex<const N: usize>(s: &str) -> [u8; N] {
    let b = s.as_bytes();
    assert!(b.len() == N * 2, "hex literal has wrong length for [u8; N]");
    let mut out = [0u8; N];
    let mut i = 0;
    while i < N {
        out[i] = (nibble(b[2 * i]) << 4) | nibble(b[2 * i + 1]);
        i += 1;
    }
    out
}

const fn nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => panic!("hex literal must be lowercase [0-9a-f]"),
    }
}

/// One `identity_id_from_pub` vector.
///
/// `identity_id = BLAKE3.derive_key("sunrise.identity_id.v1", ID_S_pub, 16)`
/// per `docs/03-crypto/identity-and-device-keys.md`.
#[derive(Debug, Clone, Copy)]
pub struct IdentityIdVector {
    /// 32-byte Ed25519 identity public key (`ID_S_pub`).
    pub id_s_pub: [u8; 32],
    /// Expected 16-byte identity id.
    pub identity_id: [u8; 16],
}

/// Identity-id derivation vectors: two edge inputs, one high-entropy-looking
/// input, and one real Ed25519 public key ([`DEVICE_SIGNING_PUBLIC`]).
pub const IDENTITY_ID_VECTORS: [IdentityIdVector; 4] = [
    IdentityIdVector {
        id_s_pub: [0x00; 32],
        identity_id: hex("b8355ed7bc4b713084929f9f19e79ae0"),
    },
    IdentityIdVector {
        id_s_pub: [0x07; 32],
        identity_id: hex("9346b7f6a212ee8c4b0853db80dcc4bd"),
    },
    IdentityIdVector {
        id_s_pub: [0xff; 32],
        identity_id: hex("a4b22132fd9c429e88f1b6d1fd982803"),
    },
    IdentityIdVector {
        id_s_pub: DEVICE_SIGNING_PUBLIC,
        identity_id: hex("88976dc38fa242d7c9e3fc58988f560d"),
    },
];

/// One `device_id_from_pub` vector.
///
/// `device_id = BLAKE3.derive_key("sunrise.device_id.v1", D_S_pub, 16)` per
/// `docs/03-crypto/identity-and-device-keys.md`.
///
/// Frozen for the same reason the identity id is, and with one extra edge: the
/// derivation is spelled out twice in the tree — `sunrise_crypto::device_id_from_pub`
/// and `sunrise_core::keychain::device::device_id_from_pub` — and the two are
/// asserted against this one vector separately, because anchoring either says
/// nothing about the other.
#[derive(Debug, Clone, Copy)]
pub struct DeviceIdVector {
    /// 32-byte Ed25519 device signing public key (`D_S_pub`).
    pub d_s_pub: [u8; 32],
    /// Expected 16-byte device id.
    pub device_id: [u8; 16],
}

/// Device-id derivation vectors: two edge inputs and one real Ed25519 public
/// key ([`DEVICE_SIGNING_PUBLIC`]).
pub const DEVICE_ID_VECTORS: [DeviceIdVector; 3] = [
    DeviceIdVector {
        d_s_pub: [0x00; 32],
        device_id: hex("56794ff25077f543576fde4a3dd93942"),
    },
    DeviceIdVector {
        d_s_pub: [0xff; 32],
        device_id: hex("67c63599f3aac10c8b48b2bc4cd86988"),
    },
    DeviceIdVector {
        d_s_pub: DEVICE_SIGNING_PUBLIC,
        device_id: hex("bd7a2df3f45482e111edeee969e0168e"),
    },
];

/// One `BLAKE3.derive_key` vector, 32 bytes of output.
#[derive(Debug, Clone, Copy)]
pub struct KdfVector {
    /// Domain-separation context string.
    pub context: &'static str,
    /// Key material fed to the XOF.
    pub key_material: &'static [u8],
    /// Expected first 32 output bytes.
    pub out_32: [u8; 32],
}

/// Key material for the [`KDF_VECTORS`] `sunrise.stream_key_id.v1` entry: the
/// bytes of the Stream key whose id is being derived.
pub const KEY_ID_STREAM_KEY: [u8; 32] = [0x77; 32];

/// `BLAKE3.derive_key` vectors covering distinct contexts and an empty input.
pub const KDF_VECTORS: [KdfVector; 4] = [
    KdfVector {
        context: "sunrise.identity_id.v1",
        key_material: b"key material",
        out_32: hex("247b6daa254cc8174c1b48d1697ad291a44ca9f3f912902dc156ce6930a92e15"),
    },
    KdfVector {
        context: "sunrise.test.v1",
        key_material: b"key",
        out_32: hex("be9e3c34435d157172abb4bab0c939377a39914a19393f4f568ac48f3c1197ac"),
    },
    KdfVector {
        context: "sunrise.stream_key.v1",
        key_material: b"",
        out_32: hex("2ad1ddabad95f545528301b9913d266b8262bd8824fb03c70b6f1f9e0b61a2c5"),
    },
    // `stream_key_id` takes the first 8 bytes of this draw. It is frozen at
    // the full 32 so the same assertion that checks the id also checks the
    // XOF's prefix stability, which is what makes truncating to 8 safe.
    KdfVector {
        context: "sunrise.stream_key_id.v1",
        key_material: &KEY_ID_STREAM_KEY,
        out_32: hex("0225f744831f36228bfd0f683dd7623d3d7fddbd8a164299ab28e62b4f4bfc1e"),
    },
];

/// `stream_root_init(&[0x00; 16])`.
pub const STREAM_ROOT_INIT_ZERO: [u8; 32] =
    hex("f40b1d6b076e1213c777608945e6a49bf84fd08f53616e6463b994dc46414c68");

/// Stream id used by the merkle chain below and by the envelope vectors.
pub const STREAM_ID: [u8; 16] = [0x22; 16];

/// `stream_root_init(&STREAM_ID)`.
pub const STREAM_ROOT_0: [u8; 32] =
    hex("eeee782bd75d80542092184249af6b92acdbb29a91b92f8576491679a68bb466");

/// `stream_root_step(&STREAM_ROOT_0, b"a")`.
pub const STREAM_ROOT_1: [u8; 32] =
    hex("5fb332b958a0000f159ee90c1377b54991b404ee0ca2f59163348eaaa0152525");

/// `stream_root_step(&STREAM_ROOT_1, b"b")`.
pub const STREAM_ROOT_2: [u8; 32] =
    hex("53d7f37110ab645251f591091da6320770cfc0b80700e05aa77128fa39ccd145");

/// `chain_root_init(&STREAM_ID, &DEVICE_ID)`: `root(d, 0)` of ADR-0043 §5.
pub const CHAIN_ROOT_0: [u8; 32] =
    hex("2f74c491fd2b47c8edb6faed4567282d361a1903ab1fafdc7ad8cb345458b4e3");

/// The `op_hash` folded into [`CHAIN_ROOT_1`].
pub const CHAIN_OP_HASH_1: [u8; 32] = [0xa1; 32];

/// `chain_root_step(&CHAIN_ROOT_0, &CHAIN_OP_HASH_1)`.
pub const CHAIN_ROOT_1: [u8; 32] =
    hex("286b441062aece8199c33e871ab826ea2ec30901741652f5247b96c5eb82c563");

/// `stream_digest(&STREAM_ID, &[(DEVICE_ID, 1, CHAIN_ROOT_1), ([0x01; 16],
/// 0, chain_root_init(&STREAM_ID, &[0x01; 16]))])`: two devices, given out of
/// device-id order, one of them with an empty prefix.
pub const STREAM_DIGEST_2: [u8; 32] =
    hex("d601145b8cc63fff7280cef816cf20da70b2e94cdce0aedf88ef922cb7016631");

/// Ed25519 signing-key seed used by the envelope vectors. Ed25519 signing is
/// deterministic, so a fixed seed pins the signature bytes exactly.
pub const DEVICE_SIGNING_SECRET: [u8; 32] = [0x11; 32];

/// The Ed25519 public key for [`DEVICE_SIGNING_SECRET`].
pub const DEVICE_SIGNING_PUBLIC: [u8; 32] =
    hex("d04ab232742bb4ab3a1368bd4615e4e6d0224ab71a016baf8520a332c9778737");

/// Device id used by the envelope vectors.
pub const DEVICE_ID: [u8; 16] = [0x33; 16];

/// Inner-op bytes fed to `encode_envelope` in both envelope vectors.
pub const ENVELOPE_INNER: &[u8] = b"inner-op-canonical-cbor";

/// `aead_alg = 0` control envelope: plaintext payload, signature only.
///
/// Frozen at `ENVELOPE_FORMAT_V = 3` / `DOC_SCHEMA_V = 8`: field 1 is `3`,
/// field 5 is the HLC array `[physical_ms, logical]`, field 12 is `8`, field
/// 13 is the first 8 bytes of v8's registered schema fingerprint, and the
/// magic prefix reads `5352 02 0003`.
///
/// Field 12 carries the **document** schema, so the two envelope vectors are
/// re-frozen whenever `DOC_SCHEMA_V` moves. That is a doc-schema change, not a
/// crypto change: the KDF, identity-id, stream-root and AEAD vectors carry no
/// version field and never move for that reason.
///
/// The 4 → 5 re-freeze (ADR-0024) moved exactly 65 of these 185 bytes: the
/// 64-byte Ed25519 signature at `[119..182]`, because field 12 is inside the
/// signature input, and the field-12 byte itself at `[184]`. Everything before
/// the signature is byte-identical.
///
/// The 5 → 6 re-freeze (ADR-0032, the `identity_transition` op family) moved
/// exactly the same 65 bytes, at the same offsets, for the same reason — which
/// is the check worth making on a doc-schema bump: any *other* byte moving
/// would mean the container format had changed too, and that is a different
/// constant.
///
/// The 6 → 7 re-freeze (ADR-0045 §3, issue #323) is the first that also adds
/// a field: v7 is the first fingerprinted document schema, so the writer
/// stamps field 13. It moved the same 65 bytes for the same reason, plus the
/// map header at `[5]` (`ac` → `ad`, twelve entries to thirteen), and
/// appended ten bytes at `[185..194]`: `0d 48` and the 8-byte fingerprint
/// prefix. Field 13 is inside the signature input, which is why the signature
/// moved by more than the field-12 byte alone would explain; it is not a
/// container change, because every build already preserves an unknown
/// field 13.
///
/// The 7 → 8 re-freeze (ADR-0044, the `Patch` op family) moved the 64-byte
/// signature, the field-12 byte and the 8-byte fingerprint prefix in field
/// 13, and nothing else: no field was added this time.
///
/// The 8 → 9 re-freeze (ADR-0043, the `StreamDigest` op family) moved the
/// same three regions and nothing else. `encode_envelope` writes no chain
/// fields, so fields 14 and 15 are absent here, as on any legacy link.
///
/// The 9 → 10 re-freeze (ADR-0045 §7, issue #324, the `VaultRequires` and
/// `DeviceFeatures` op families) moved the signature at `[119..182]`, the
/// field-12 byte at `[184]` and the fingerprint prefix at `[187..194]`, and
/// nothing else: the map header and every byte before the signature are
/// unchanged.
///
/// The 10 → 11 re-freeze (ADR-0050, issue #337, the `prf_` Preferences
/// entity) moved the same three regions and nothing else.
///
/// The 11 → 12 re-freeze (issue #439, the canonical schema describing value
/// types and op payloads) moved the same three regions and nothing else.
///
/// The 12 → 13 re-freeze (ADR-0053, issue #346, the `attachment.thumbnail`
/// fields) moved the same three regions and nothing else.
///
/// The 13 → 14 re-freeze (ADR-0065, conflict classes and the `Patch` causal
/// keys) moved the same three regions and nothing else.
///
/// The 14 → 15 re-freeze (ADR-0066, #506, the routine times as `CompatTime`)
/// moved the same three regions and nothing else.
///
/// The 15 → 16 re-freeze (#340, `Task.sort_order`) moved the same three regions and
/// nothing else.
///
/// The 16 → 17 re-freeze (#341, the `svw_` saved views) moved the same three regions and
/// nothing else.
///
/// The 17 → 18 re-freeze (ADR-0065 §7, `core.field_ops`) moved the same three regions
/// and nothing else.
///
/// The 18 → 19 re-freeze (ADR-0046, optional streams) moved the same three regions
/// and nothing else.
///
/// The 19 → 20 re-freeze (ADR-0047, a task's three times) moved the same three regions
/// and nothing else.
///
/// The 20 → 21 re-freeze (ADR-0047, the triage queue's drop reason and Keep) moved the same three regions
///
/// The 21 → 22 re-freeze (#331, a routine's series) moved the same three regions
/// and nothing else.
///
/// The 22 → 23 re-freeze (#454, identity-signed revocations) moved the same three
/// regions and nothing else.
///
/// The 23 → 24 re-freeze (#1147, a block's kind, series and import fields) moved
/// the same three regions, and the envelope grew by one byte: 24 is the first
/// document-schema version whose CBOR head in field 12 takes two bytes (`18 18`).
///
/// The 24 → 25 re-freeze (#1162, a task bound to one occurrence of a recurring
/// block) moved the same three regions and nothing else.
///
/// The 25 → 26 re-freeze (#1128, the Place entity and `at_place`) moved the
/// same three regions and nothing else.
///
/// The 26 → 27 re-freeze (#788, the feature `stream.civil_times`) moved the
/// same three regions and nothing else.
///
/// The 27 → 28 re-freeze (#383, the revocation withdrawal) moved the same
/// three regions and nothing else.
///
/// The 28 → 29 re-freeze (#1229, the saved view of Upcoming) moved the same
/// three regions and nothing else.
///
/// The 29 → 30 re-freeze (#1239, the identity-signed withdrawal) moved the
/// same three regions and nothing else.
///
/// The 30 → 31 re-freeze (#1244, the Shift entity and routine shift policy)
/// moved the same three regions and nothing else.
///
/// The 31 → 32 re-freeze (#1318, the `ShareGrant` op family) moved the same
/// three regions and nothing else.
///
/// The 32 → 33 re-freeze (#1325, the `ShareRevoke`, `ShareDecline` and
/// `ShareResealRequest` op families) moved the same three regions and
/// nothing else.
///
/// The 33 → 34 re-freeze (#1336, the `StreamWriterCert` and
/// `StreamShareGrant` op families) moved the same three regions and nothing
/// else.
///
/// The 34 → 35 re-freeze (#1246, the `DeviceReadBound` op family) moved the
/// same three regions and nothing else.
///
/// The 35 → 36 re-freeze (#1416, the saved view of Unplanned) moved the same
/// three regions and nothing else.
///
/// The 36 → 37 re-freeze (#1465, routine deadlines and after-completion rules)
/// moved the same three regions and nothing else.
///
/// The 37 → 38 re-freeze (#1550, `held_by` on a key envelope) moved the same
/// three regions and nothing else.
///
/// The 38 → 39 re-freeze (#1473, `Task.never_stale`) moved the same three
/// regions and nothing else.
///
/// The 39 → 40 re-freeze (#1480, an `all_day` routine anchor) moved the same
/// three regions and nothing else.
///
/// The 40 → 41 re-freeze (#1600, `after` and `identity` on a key envelope) moved the same three
/// regions and nothing else.
///
/// The 41 → 42 re-freeze (#1622, `DeviceKeyRequest`) moved the same three regions and
/// nothing else.
///
/// The 42 → 43 re-freeze (#1642, `IdentityFollow`) moved the same three regions and
/// nothing else.
///
/// `encode_envelope(ENVELOPE_INNER, STREAM_ID, DEVICE_ID, seq = 7,
/// hlc = [1_700_000_000_000, 0], AeadAlgId::None, epoch = 0, nonce = [0; 24],
/// stream_key = None, DEVICE_SIGNING_SECRET)`.
pub mod signed_only_envelope {
    /// `seq` field.
    pub const SEQ: u64 = 7;
    /// `hlc` field's physical component (its logical component is 0).
    pub const HLC_MS: u64 = 1_700_000_000_000;
    /// `epoch` field (MUST be 0 when `aead_alg = 0`).
    pub const EPOCH: u32 = 0;
    /// `nonce` field (unused when `aead_alg = 0`).
    pub const NONCE: [u8; 24] = [0x00; 24];
    /// Expected wire bytes: magic prefix + canonical CBOR + Ed25519 sig.
    pub const ENCODED: [u8; 196] = super::hex(concat!(
        "5352020003ad010302502222222222222222222222222222222203503333",
        "3333333333333333333333333333040705821b0000018bcfe56800000600",
        "070108000958180000000000000000000000000000000000000000000000",
        "000a57696e6e65722d6f702d63616e6f6e6963616c2d63626f720b5840dd",
        "3e537fb7cb26afbbc6de21cf097f105882d04d54c2b7dc17c0707cc8a7cf",
        "6ca1bb0d4b59d17a210bb181e0902a94f83b2e9eec64c7618fd927bfb643",
        "c4a1010c182b0d48fbb5a622a6cd0c8b",
    ));
}

/// `aead_alg = 1` envelope: payload sealed with XChaCha20-Poly1305 under a
/// fixed stream key and a fixed nonce, so the ciphertext is reproducible.
///
/// The 4 → 5 re-freeze moved 81 of these 202 bytes: the 16-byte AEAD tag at
/// `[117..132]`, the 64-byte signature at `[136..199]`, and the field-12 byte
/// at `[201]`. The tag moves because the envelope's AAD is built by
/// *exclusion* — every field but the payload and the signature, field 12
/// included — so a document-schema bump re-authenticates the same ciphertext
/// under a new AAD. The 23 ciphertext bytes at `[94..117]` are unchanged,
/// which is the check that matters: the keystream, and therefore the key
/// schedule and the nonce, did not move.
///
/// The 5 → 6 re-freeze (ADR-0032) moved 80 bytes, in the same three regions —
/// the count differs from 81 only because two bytes of the new signature
/// happen to equal the old ones. The ciphertext at `[94..117]` is again
/// untouched.
///
/// The 6 → 7 re-freeze (ADR-0045 §3) moved the same three regions plus the
/// map header at `[5]`, and appended field 13 at `[202..211]`, exactly as the
/// signed-only vector did. The ciphertext at `[94..117]` is again untouched.
///
/// The 7 → 8 re-freeze (ADR-0044) moved the AEAD tag, the signature, the
/// field-12 byte and the fingerprint prefix in field 13. The ciphertext at
/// `[94..117]` is again untouched.
///
/// The 8 → 9 re-freeze (ADR-0043) moved the same four regions. The
/// ciphertext at `[94..117]` is again untouched.
///
/// The 9 → 10 re-freeze (ADR-0045 §7) moved the same four regions. The
/// ciphertext at `[94..117]` is again untouched.
///
/// The 10 → 11 re-freeze (ADR-0050, issue #337) moved the same four regions.
/// The ciphertext at `[94..117]` is again untouched.
///
/// The 11 → 12 re-freeze (issue #439) moved the same four regions. The
/// ciphertext at `[94..117]` is again untouched.
///
/// The 12 → 13 re-freeze (ADR-0053, issue #346) moved the same four regions.
/// The ciphertext at `[94..117]` is again untouched.
///
/// The 13 → 14 re-freeze (ADR-0065) moved the same four regions. The
/// ciphertext at `[94..117]` is again untouched.
///
/// The 14 → 15 re-freeze (ADR-0066, #506) moved the same four regions; the
/// ciphertext at `[94..117]` is again untouched.
///
/// The 15 → 16 re-freeze (#340, `Task.sort_order`) moved the same four regions; the
/// ciphertext at `[94..117]` is again untouched.
///
/// The 16 → 17 re-freeze (#341, the `svw_` saved views) moved the same four regions; the
/// ciphertext at `[94..117]` is again untouched.
///
/// The 17 → 18 re-freeze (ADR-0065 §7, `core.field_ops`) moved the same four regions;
/// the ciphertext at `[94..117]` is again untouched.
///
/// The 18 → 19 re-freeze (ADR-0046, optional streams) moved the same four regions;
/// the ciphertext at `[94..117]` is again untouched.
///
/// The 19 → 20 re-freeze (ADR-0047, a task's three times) moved the same four regions;
/// the ciphertext at `[94..117]` is again untouched.
///
/// The 20 → 21 re-freeze (ADR-0047, the triage queue's drop reason and Keep) moved the same four regions;
///
/// The 21 → 22 re-freeze (#331, a routine's series) moved the same four regions;
/// the ciphertext at `[94..117]` is again untouched.
///
/// The 22 → 23 re-freeze (#454, identity-signed revocations) moved the same four
/// regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 23 → 24 re-freeze (#1147, a block's kind, series and import fields) moved
/// the same four regions, and the envelope grew by one byte, field 12's value
/// taking two (`18 18`); the ciphertext at `[94..117]` is again untouched.
///
/// The 24 → 25 re-freeze (#1162, a task bound to one occurrence of a recurring
/// block) moved the same four regions; the ciphertext at `[94..117]` is again
/// untouched.
///
/// The 25 → 26 re-freeze (#1128, the Place entity and `at_place`) moved the
/// same four regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 26 → 27 re-freeze (#788, the feature `stream.civil_times`) moved the
/// same four regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 27 → 28 re-freeze (#383, the revocation withdrawal) moved the same
/// four regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 28 → 29 re-freeze (#1229, the saved view of Upcoming) moved the same
/// four regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 29 → 30 re-freeze (#1239, the identity-signed withdrawal) moved the
/// same four regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 30 → 31 re-freeze (#1244, the Shift entity and routine shift policy)
/// moved the same four regions; the ciphertext at `[94..117]` is again
/// untouched.
///
/// The 31 → 32 re-freeze (#1318, the `ShareGrant` op family) moved the same
/// four regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 32 → 33 re-freeze (#1325, the `ShareRevoke`, `ShareDecline` and
/// `ShareResealRequest` op families) moved the same four regions; the
/// ciphertext at `[94..117]` is again untouched.
///
/// The 33 → 34 re-freeze (#1336, the `StreamWriterCert` and
/// `StreamShareGrant` op families) moved the same four regions; the
/// ciphertext at `[94..117]` is again untouched.
///
/// The 34 → 35 re-freeze (#1246, the `DeviceReadBound` op family) moved the
/// same four regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 35 → 36 re-freeze (#1416, the saved view of Unplanned) moved the same
/// four regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 36 → 37 re-freeze (#1465, routine deadlines and after-completion rules)
/// moved the same four regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 37 → 38 re-freeze (#1550, `held_by` on a key envelope) moved the same
/// four regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 38 → 39 re-freeze (#1473, `Task.never_stale`) moved the same four
/// regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 39 → 40 re-freeze (#1480, an `all_day` routine anchor) moved the same
/// four regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 40 → 41 re-freeze (#1600, `after` and `identity` on a key envelope) moved the same four
/// regions; the ciphertext at `[94..117]` is again untouched.
///
/// The 41 → 42 re-freeze (#1622, `DeviceKeyRequest`) moved the same four regions; the
/// ciphertext at `[94..117]` is again untouched.
///
/// The 42 → 43 re-freeze (#1642, `IdentityFollow`) moved the same four regions; the
/// ciphertext at `[94..117]` is again untouched.
///
/// `encode_envelope(ENVELOPE_INNER, STREAM_ID, DEVICE_ID, seq = 9,
/// hlc = [1_700_000_000_001, 0], AeadAlgId::XChaCha20Poly1305, epoch = 3,
/// nonce = [0x55; 24], stream_key = STREAM_KEY, DEVICE_SIGNING_SECRET)`.
pub mod sealed_envelope {
    /// `seq` field.
    pub const SEQ: u64 = 9;
    /// `hlc` field's physical component (its logical component is 0).
    pub const HLC_MS: u64 = 1_700_000_000_001;
    /// `epoch` field.
    pub const EPOCH: u32 = 3;
    /// `nonce` field.
    pub const NONCE: [u8; 24] = [0x55; 24];
    /// Stream key the payload is sealed under.
    pub const STREAM_KEY: [u8; 32] = [0x44; 32];
    /// Expected wire bytes: magic prefix + canonical CBOR + Ed25519 sig.
    pub const ENCODED: [u8; 213] = super::hex(concat!(
        "5352020003ad010302502222222222222222222222222222222203503333",
        "3333333333333333333333333333040905821b0000018bcfe56801000601",
        "070108030958185555555555555555555555555555555555555555555555",
        "550a58276416c4bb3e46b71d10c45af51e2462649e7331f6d5bbb8bc76b5",
        "f03e3aa719ce85d58b7c8b65f10b5840a93067fba1a04c8c1f0ff2ac15d1",
        "c2830fbbc8bac627e2b7e3b62f404978db103aab164f9249d694277c44cd",
        "e27cd4d2d6785f6abc7b4109b6287ab4645f38080c182b0d48fbb5a622a6",
        "cd0c8b",
    ));
}

// ---------------------------------------------------------------------------
// HPKE key envelopes
// ---------------------------------------------------------------------------

/// A frozen `key_envelope` seal (ADR-0024, RFC 9180 Base /
/// DHKEM(X25519,HKDF-SHA256) / HKDF-SHA256 / ChaCha20-Poly1305).
///
/// HPKE is **randomised** — the ephemeral KEM key is drawn per seal — so unlike
/// every other vector here this one is only reproducible against a stated
/// CSPRNG state. [`key_envelope::SEALED`] is what `hpke_seal` produces from a
/// `ChaCha20Rng::seed_from_u64(RNG_SEED)`, and the assertion that pins it says
/// so. The unconditional half of the same test — that [`key_envelope::SEALED`]
/// opens under [`key_envelope::RECIPIENT_SECRET`] to [`key_envelope::STREAM_KEY`],
/// and that its first 32 bytes are the
/// encapsulated key — needs no seed and holds against any implementation.
///
/// The point of freezing it at all is the same as for the blob-chunk nonce: the
/// `info` string is not transmitted, so two implementations that build it
/// differently each round-trip their own blobs perfectly and cannot read each
/// other's.
pub mod key_envelope {
    /// X25519 secret of the recipient device (`D_D_priv`).
    pub const RECIPIENT_SECRET: [u8; 32] = [0x66; 32];
    /// The matching `D_D_pub`.
    pub const RECIPIENT_PUBLIC: [u8; 32] =
        super::hex("219e4d800da968d2a5fcb009c784f4746c7138edb9ee4844b739e830b05cf424");
    /// The Stream key being distributed — the HPKE plaintext.
    pub const STREAM_KEY: [u8; 32] = [0x77; 32];
    /// Stream the key belongs to (shared with the envelope vectors).
    pub const STREAM_ID: [u8; 16] = super::STREAM_ID;
    /// Epoch the key belongs to.
    pub const EPOCH: u32 = 3;
    /// `"sunrise.hpke.key_envelope.v1" || stream_id || u32_be(epoch)`.
    pub const INFO: [u8; 48] = super::hex(concat!(
        "73756e726973652e68706b652e6b65795f656e76656c6f70652e76312222",
        "222222222222222222222222222200000003",
    ));
    /// Seed for the `ChaCha20Rng` that reproduces [`SEALED`].
    pub const RNG_SEED: u64 = 0x00C0_FFEE;
    /// `enc(32) || ciphertext(32) || tag(16)`.
    pub const SEALED: [u8; 80] = super::hex(concat!(
        "9d31afc2db7b161fa2c7438771899f949e15caa6e3870378df111cc9fed017",
        "644f3ccfa3801468d990e29f19482e660b166d5911fd6059b4630febc9430c",
        "e2e0ef840f05b8491fad958192715ecf1629",
    ));
}

/// A frozen viewer `share_grant` (`docs/03-crypto/sharing-with-others.md`):
/// the frozen identity of [`crate::identity_transition`] grants one Stream
/// key to its successor identity, which here stands for another account.
///
/// Like [`key_envelope`], the HPKE half is reproducible only against
/// [`share_grant::RNG_SEED`]; the unconditional half — that [`share_grant::ENCODED`]
/// decodes, verifies under the granter and opens under the recipient's
/// `ID_D_priv` to [`share_grant::STREAM_KEY`] — needs no seed. Freezing it
/// pins the HPKE `info`, the AAD that binds the granter, the signature domain
/// `sunrise.share_grant.v1` and the payload's CBOR field numbering, none of
/// which a round trip would notice moving.
pub mod share_grant {
    use crate::identity_transition as it;

    /// The granting identity's `ID_S_priv`.
    pub const GRANTER_SIGNING_SECRET: [u8; 32] = it::IDENTITY_SIGNING_SECRET;
    /// The granting identity's `ID_S_pub`.
    pub const GRANTER_SIGNING_PUBLIC: [u8; 32] = it::IDENTITY_SIGNING_PUBLIC;
    /// The recipient identity.
    pub const RECIPIENT_IDENTITY_ID: [u8; 16] = it::SUCCESSOR_IDENTITY_ID;
    /// The recipient's `ID_D_priv`.
    pub const RECIPIENT_DH_SECRET: [u8; 32] = it::SUCCESSOR_DH_SECRET;
    /// The recipient's `ID_D_pub`, which the grant is sealed to.
    pub const RECIPIENT_DH_PUBLIC: [u8; 32] = it::SUCCESSOR_DH_PUBLIC;
    /// The Stream shared.
    pub const STREAM_ID: [u8; 16] = super::STREAM_ID;
    /// The epoch of the key sealed.
    pub const EPOCH: u32 = 3;
    /// The Stream key sealed.
    pub const STREAM_KEY: [u8; 32] = [0x77; 32];
    /// The Stream's name, sealed with the key.
    pub const NAME: &str = "Garden";
    /// The Stream's color, sealed with the key.
    pub const COLOR: &str = "green";
    /// The grant's expiry, ms since the epoch.
    pub const EXPIRES_AT_MS: u64 = 1_900_000_000_000;
    /// `"sunrise.hpke.share_grant.v1" || stream_id || u32_be(epoch) ||
    /// recipient_identity_id`.
    pub const INFO: [u8; 63] = super::hex(concat!(
        "73756e726973652e68706b652e73686172655f6772616e742e76312222222222",
        "222222222222222222222200000003284c6ded64230b663e86fc76156b088c",
    ));
    /// Seed for the `ChaCha20Rng` that reproduces [`ENCODED`].
    pub const RNG_SEED: u64 = 0x0133_5EED;
    /// The whole canonical payload, fields 1 to 7.
    ///
    /// Re-frozen with #1318, before any op carried a grant: the signature
    /// now covers the `ID_D_pub` the grant is sealed to (here
    /// [`RECIPIENT_DH_PUBLIC`]), so field 7 moved and fields 1 to 6 did not.
    pub const ENCODED: [u8; 228] = super::hex(concat!(
        "a701502222222222222222222222222222222202030350284c6ded64230b663e",
        "86fc76156b088c0466766965776572051b000001ba60d33800065865cfb3dcc8",
        "d7cad92b6282ee8fab0931a9f50e47c2bec6c96138b1b93c2e6f6f08141d0f34",
        "6faf728795ccdbdf908273b9375437d45bf449384f852c1717509746c070a32a",
        "acfbce94f2a1a07c06c96f796e962b10fbda2d4597cf7c79758153c9fd08a34a",
        "c8075840187442f59caae2ee598e26f0a8fcd6d755dea0293dd3cc26c7cd6f64",
        "ed70fe9be00588731092bf1822dbadd69579ff8e759486cd25f8a01a824c592c",
        "7320120e",
    ));
}

// ---------------------------------------------------------------------------
// Blob chunks
// ---------------------------------------------------------------------------

/// One blob-chunk nonce derivation, frozen.
///
/// `docs/03-crypto/data-encryption-format.md` §Test vectors requires constant
/// vectors for this derivation specifically: the nonce is *not* stored with
/// the chunk, so an implementation that derives it differently produces
/// ciphertext no other implementation can open — and nothing in a round-trip
/// test would notice, because it would be self-consistent.
#[derive(Debug, Clone, Copy)]
pub struct BlobChunkNonceVector {
    /// Per-blob key.
    pub blob_key: [u8; 32],
    /// Blob id.
    pub blob_id: [u8; 16],
    /// Chunk index.
    pub chunk_idx: u32,
    /// Total chunks in the blob.
    pub chunk_count: u32,
    /// Expected 24-byte nonce.
    pub nonce: [u8; 24],
}

/// Nonce vectors at the first, second and a far index.
///
/// Re-frozen at `CRYPTO_SUITE_V = 3`: the derivation took `blob_key ||
/// u32_be(chunk_idx)` and now takes `blob_key || chunk_aad(blob_id, chunk_idx,
/// chunk_count)`, so `blob_id` and `chunk_count` are inputs where they were
/// not. The third vector deliberately varies all four coordinates at once, and
/// the first two share a `blob_id` so a reader can see the index and the count
/// moving the nonce on their own.
pub const BLOB_CHUNK_NONCE_VECTORS: [BlobChunkNonceVector; 3] = [
    BlobChunkNonceVector {
        blob_key: [0x11; 32],
        blob_id: [0x22; 16],
        chunk_idx: 0,
        chunk_count: 1,
        nonce: hex("4ba88bff1b7cdeadd77845d21be4b88797a68ffeb1b30934"),
    },
    BlobChunkNonceVector {
        blob_key: [0x11; 32],
        blob_id: [0x22; 16],
        chunk_idx: 1,
        chunk_count: 3,
        nonce: hex("dde4af4a2fad9e9d30664bf93a05bcd3838201cb5a70dc18"),
    },
    BlobChunkNonceVector {
        blob_key: [0x11; 32],
        blob_id: [0x22; 16],
        chunk_idx: 65_535,
        chunk_count: 65_536,
        nonce: hex("4afd4dac74a1ee520a8f35feb4f7b054f1707dd6dacc25d6"),
    },
];

/// A frozen sealed chunk, so the AAD and the AEAD binding are pinned too.
pub mod blob_chunk {
    /// Per-blob key.
    pub const BLOB_KEY: [u8; 32] = [0x11; 32];
    /// Blob id.
    pub const BLOB_ID: [u8; 16] = [0x22; 16];
    /// Chunk index.
    pub const CHUNK_IDX: u32 = 1;
    /// Total chunks in the blob.
    pub const CHUNK_COUNT: u32 = 3;
    /// Plaintext of the chunk.
    pub const PLAINTEXT: &[u8] = b"sunrise blob chunk vector";
    /// Canonical CBOR AAD: `{1: blob_id, 2: chunk_idx, 3: chunk_count}`.
    pub const AAD: [u8; 23] = super::hex("a301502222222222222222222222222222222202010303");
    /// Expected `ciphertext || tag`.
    ///
    /// Re-frozen at `CRYPTO_SUITE_V = 3` with the nonce derivation; the AAD
    /// above is unchanged.
    pub const SEALED: [u8; 41] = super::hex(concat!(
        "5008b2429eab512d2fc997b1672c17fe8e8244314f0b5e9d37",
        "8907b27f02e328b0be65555debe8887e",
    ));
}
