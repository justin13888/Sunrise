//! Sunrise's frozen v1 crypto suite.
//!
//! Implements:
//!
//! - `docs/03-crypto/primitives.md` — algorithm choices and parameters.
//! - `docs/03-crypto/identity-and-device-keys.md` — key hierarchy, identity-id.
//! - `docs/03-crypto/data-encryption-format.md` — `OpEnvelope` byte-exact codec.
//! - `docs/03-crypto/key-rotation.md` — Stream-key wrap/unwrap.
//! - `docs/03-crypto/recovery.md` — Argon2id-derived recovery blob.
//! - `docs/03-crypto/data-encryption-format.md` §Passphrase-wrapped vault root.
//! - `docs/03-crypto/sharing-with-others.md` — the viewer `share_grant`
//!   payload, sealed to another identity.
//!
//! All algorithm choices are FROZEN for v1 (ADR-0004): Ed25519, X25519,
//! XChaCha20-Poly1305, ChaCha20-Poly1305 (HPKE-internal), HPKE Base, Noise XX,
//! BLAKE3 (with KDF mode), Argon2id, TLS 1.3.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
// Stylistic clippy lints we relax inside this crate while it stabilizes.
// The workspace-wide policy still applies to other crates; this is a
// targeted local relaxation on a defensive boundary that uses a lot of
// CBOR `Value` matching, integer casts in CBOR conversion, and
// auto-generated CDDL field names that don't survive doc_markdown's
// backtick heuristic.
#![allow(
    clippy::manual_let_else,
    clippy::doc_markdown,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    clippy::similar_names,
    clippy::too_many_lines,
    clippy::missing_errors_doc
)]

pub mod aead;
pub mod bip39;
pub mod blake3_kdf;
pub mod blob_chunk;
pub mod device_cert;
pub mod hpke_seal;
pub mod identity;
pub mod identity_chain;
pub mod identity_revocation;
pub mod identity_transition;
pub mod key_bundle;
pub mod keys;
pub mod merkle;
pub mod op_envelope;
pub mod passphrase;
pub mod recovery;
pub mod share_grant;
pub mod stream_key;
pub mod suite;

pub use aead::{
    aead_open_xchacha, aead_seal_xchacha, AeadError, AEAD_KEY_LEN, AEAD_NONCE_LEN, AEAD_TAG_LEN,
};
pub use bip39::{
    decode_recovery_code, encode_recovery_code, Bip39Error, RecoveryCode, RECOVERY_ENTROPY_LEN,
    RECOVERY_WORD_COUNT,
};
pub use blake3_kdf::{derive_key, BLAKE3_OUT_LEN};
pub use blob_chunk::{
    chunk_aad, chunk_count_for, chunk_nonce, ciphertext_hash, content_hash, open_chunk, seal_chunk,
    split_sealed, verify_content, BlobChunkError, CiphertextHasher, ContentHasher,
    CHUNK_PLAINTEXT_LEN, SEALED_CHUNK_LEN,
};
pub use device_cert::{DeviceCert, DeviceCertError, DeviceCertInner, MAX_NICKNAME_BYTES};
pub use hpke_seal::{
    hpke_open, hpke_open_identity, hpke_seal, identity_carry_info, identity_share_info,
    key_envelope_info, share_grant_info, HpkeError, HPKE_ENC_LEN, HPKE_TAG_LEN,
};
pub use identity::{device_id_from_pub, identity_id_from_pub, DeviceId, IdentityId};
pub use identity_chain::{
    CarryWalk, ChainLink, IdentityChain, IdentityChainError, IDENTITY_CHAIN_FORMAT_V,
};
pub use identity_revocation::{RevocationClaim, RevocationClaimError, WithdrawalClaim};
// `body_hash` is deliberately not re-exported at the crate root: `device_cert`
// hashes a body too, and `sunrise_crypto::body_hash` would name neither. It is
// reachable as `identity_transition::body_hash`.
pub use identity_transition::{
    roster_digest, shares_digest, sign_identity_transition, verify_identity_transition,
    verify_successor_signature, IdentityTransitionBody, IdentityTransitionError,
    IdentityTransitionSigs, DEVICE_SHARE_LEN, IDENTITY_SHARE_LEN,
};
pub use key_bundle::{
    decode_key_bundle, manifest_covers, manifest_digest, manifest_of, seal_key_bundle, BundledKey,
    KeyBundle, KeyBundleError, KeyBundleHeader, ManifestEntry, VerifiedKeyBundle,
    KEY_BUNDLE_FORMAT_V,
};
pub use keys::{
    DeviceDhKeyPair, DeviceSigningKeyPair, IdentityDhKeyPair, IdentitySigningKeyPair, RecoveryKey,
    StreamKey, VaultRootKey,
};
pub use merkle::{
    chain_root_init, chain_root_step, stream_digest, stream_root_init, stream_root_step,
    FrontierEntry,
};
pub use op_envelope::{
    decode_envelope, encode_chained_envelope, encode_envelope, op_hash, open_envelope_unverified,
    seal_envelope, sign_envelope, verify_envelope, ChainHead, ChainLinks, OpEnvelope,
    OpEnvelopeError, MAX_CHAIN_HEADS,
};
pub use passphrase::{
    check_wrapped_root, unwrap_vault_root, wrap_vault_root, WrappedRootError,
    WRAPPED_ROOT_FORMAT_V, WRAPPED_ROOT_LEN,
};
pub use recovery::{
    retired_check_matches, seal_recovery_blob, unseal_recovery_blob, RecoveryError,
    RECOVERY_NONCE_LEN, RECOVERY_SALT_LEN, RETIRED_CHECK_LEN,
};
pub use share_grant::{
    decode_share_grant, reseal_share_grants, seal_share_grant, OpenedShareGrant, ShareGrant,
    ShareGrantError, ShareGrantTerms, ShareRecipient, ShareRole, SharedEpoch, StreamMetadata,
    MAX_SHARE_GRANT_BYTES, MAX_SHARE_METADATA_TEXT_BYTES,
};
pub use stream_key::{
    stream_key_id, unwrap_stream_key, wrap_stream_key, StreamKeyWrapError, STREAM_KEY_ID_LEN,
};
pub use suite::{aead_alg_id, sig_alg_id, AeadAlgId, SigAlgId, SUITE_ID};
