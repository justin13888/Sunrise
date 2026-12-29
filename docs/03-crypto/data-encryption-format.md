---
status: accepted
---

# Data Encryption Format

The byte-exact wire and storage format for ops, blob chunks, and HPKE single-shot ciphertexts. Encoded as canonical CBOR (RFC 8949 §4.2.1, "deterministic encoding").

## Canonical CBOR enforcement

Implementations MUST use `ciborium` ≥ 0.2 in deterministic mode wrapped by `sunrise_crypto::canonical_cbor`. The wrapper, on **decode**, verifies:

1. All map keys are sorted by encoded byte form (RFC 8949 §4.2.1 length-then-lex on the key bytes).
2. No indefinite-length items.
3. Integers use minimal encoding (no leading-zero `uint`).
4. No floating-point types appear in any envelope (use scaled integers).
5. Strings and byte strings are length-prefixed in single chunks.

Any violation aborts decryption with `CRYPTO_NON_CANONICAL_CBOR` before any AEAD attempt. The wrapper is the only entry point — direct `ciborium::de::from_reader` on envelope bytes is forbidden by clippy lint.

## Op envelope

Every op (in-stream or control) is wrapped in a single envelope type. The envelope is the unit of storage in the `ops` table and the unit of transport on the wire.

Every persisted/transmitted envelope begins with the unified 5-byte magic prefix from [`../10-cross-cutting/protocol-versioning.md`](../10-cross-cutting/protocol-versioning.md) §3: `"SR" + kind=2 + version=ENVELOPE_FORMAT_V (uint16 big-endian, currently 3)`. The prefix carries the **container format** version, not the document schema — see [ADR-0015](../11-adr/0015-envelope-doc-schema-split.md). Readers MUST verify the magic before any CBOR parse; mismatch → `PROTOCOL_BAD_MAGIC` and discard. The prefix is not part of the canonical CBOR; the bytes that follow are.

```cddl
OpEnvelope = {
    1: uint,            ; v             (ENVELOPE_FORMAT_V, = 3; matches the magic-prefix version)
    2: bstr .size 16,   ; stream_id     (raw 128-bit; see below for special values)
    3: bstr .size 16,   ; device_id     (raw 128-bit; signing device)
    4: uint,            ; seq           (per-(stream_id, device_id) monotonic; starts at 1)
    5: [uint, uint],    ; hlc           ([physical_ms, logical]; hybrid logical clock)
    6: uint,            ; aead_alg      (1 = XChaCha20-Poly1305; 0 = none/control)
    7: uint,            ; sig_alg       (1 = Ed25519)
    8: uint,            ; epoch         (Stream-key epoch used for ciphertext; 0 if aead_alg = 0)
    9: bstr .size 24,   ; nonce         (random 192-bit; ignored if aead_alg = 0)
    10: bstr,           ; ciphertext_or_payload
                        ;   if aead_alg = 1: AEAD output (Op encoded as canonical CBOR, then encrypted)
                        ;   if aead_alg = 0: canonical-CBOR-encoded Op (signed-only control envelope)
    11: bstr .size 64,  ; sig           (Ed25519; see signature rules)
    12: uint,           ; doc_schema_v  (DOC_SCHEMA_V of the inner Op; >= the reader's floor)
    ? 13: bstr .size 8, ; schema_fp     (first 8 bytes of doc_schema_v's registered fingerprint)
    ? 14: bstr .size 32,; prev_hash     (op_hash of this device's op at (stream_id, seq - 1))
    ? 15: [+ head],     ; heads         (other devices' tips the writer saw since it last listed them)
    * uint => any       ; later fields, preserved verbatim
}
head = [bstr .size 16, uint, bstr .size 32]   ; [device_id, seq, op_hash]
```

Field `13` ties field 12's number to the schema it names. Every writer at `DOC_SCHEMA_V` 7 or later emits it, and envelopes below 7 have none. The AAD and the signature cover it like every field they do not exclude. Its rules are in [`../10-cross-cutting/protocol-versioning.md`](../10-cross-cutting/protocol-versioning.md) §7.1 and [ADR-0045](../11-adr/0045-schema-identity-and-feature-gating.md) §3.

Fields `14` and `15` chain each device's ops and name what its writer had seen ([ADR-0043](../11-adr/0043-commit-tree.md) §1–§2). `op_hash` is BLAKE3 over the envelope's full canonical encoding, field 11 included and the magic prefix excluded. Both fields are optional: an envelope without them is a *legacy link* that asserts nothing about its predecessor, which is what every op written before them is, and what `seq = 1` is. Field 15 is sorted by device id, names a device at most once, holds at most 256 entries, and is omitted rather than empty. Both are additive under ADR-0045 §5, so the container does not move, and the AAD and the signature cover them by the exclusion rule. How a receiver checks them is [`audit-and-tamper-evidence.md`](./audit-and-tamper-evidence.md).

### Two versions, two rules

Field `1` versions the **container**: the field layout, the canonical ordering, the AAD construction, and the signature input. Field `12` versions the **document schema** of the payload.

A reader treats them differently, because the failure modes differ:

| | Mismatch means | Reader behaviour |
|---|---|---|
| `v` (field 1, and the magic prefix) | "I do not know where the bytes are" | Hard reject — `PROTOCOL_BAD_MAGIC` |
| `doc_schema_v` (field 12) | "I may not know what some payload fields mean" | Accept when `>= DOC_SCHEMA_FLOOR`; reject below it as `DOC_SCHEMA_TOO_OLD` |

This is what makes the documented "adding a field is a minor change" true. Before the split, both roles were played by one number, so bumping `DOC_SCHEMA_V` to add a Task field changed the magic prefix and made every already-signed envelope undecodable.

Field ids are non-negative CBOR integers, so deterministic (RFC 8949 §4.2.1) key ordering is numeric ordering: field `12` encodes as `0x0c` and sorts *after* field `11`. It is still covered by both the AAD and the signature, because both are defined by the fields they **exclude** — see below.

### `hlc` — field 5

A **hybrid logical clock**, not a wall clock: `[physical_ms, logical]`. It is
the ordering key for last-writer-wins, and the reason it is not a bare
`ts_ms` is that a bare `ts_ms` gave a device with a fast clock a permanent veto
over every peer (issue #21). The merge rules, the receive rule, and the
`MAX_DRIFT_MS` bound live in
[`../05-sync/conflict-resolution.md`](../05-sync/conflict-resolution.md) and
[ADR-0016](../11-adr/0016-hlc-timestamps.md).

`hlc.physical_ms` is also the wall-clock reading used by "Signature key
resolution" below — an HLC's physical component only ever runs at or ahead of
the emitting device's true clock, never behind it.

### Special `stream_id` values

| Value | Meaning |
|---|---|
| `0x00…00` (16 zero bytes) | Vault-meta log (per-identity, holds DeviceCerts, key envelopes, revocations, Contexts, Routines, settings) |
| `0x000000` ‖ ASCII `sunrise.inbox` | The Inbox, rendered `str_0000076XBEE9MQ6S9ED5Q64VVR`. A regular Stream in every respect that matters here: its own key, its own epochs, its own rotation |
| Any other 16-byte value | A regular Stream's op log |

The two were the same sixteen zero bytes until [ADR-0024](../11-adr/0024-key-hierarchy.md). Once each stream carries its own key and epoch, sharing an id means sharing a key schedule, so they were split.

### Per-(stream, device) `seq`

- Starts at `1`; increases by exactly 1 per emitted op.
- A receiver detecting a gap surfaces a sync warning (see [`audit-and-tamper-evidence.md`](./audit-and-tamper-evidence.md)).
- A receiver detecting `seq` reuse with non-identical envelope bytes treats the Stream as compromised and stops sync; user is shown an integrity warning.

### AAD construction

When `aead_alg = 1`, the AEAD AAD is the canonical CBOR encoding of the envelope map **with field `10` (ciphertext) and field `11` (sig) removed**:

```
aad = canonical_cbor({
    1: v, 2: stream_id, 3: device_id, 4: seq, 5: hlc,
    6: aead_alg, 7: sig_alg, 8: epoch, 9: nonce, 12: doc_schema_v
})
```

This binds every metadata field to the ciphertext. The rule is stated by **exclusion**, not as "fields 1..9": any field added in a later container format is inside the AAD by construction, and cannot be rewritten by an attacker who does not hold the Stream key.

### Signature

Always computed (regardless of `aead_alg`):

```
sig_input = "sunrise.op_envelope.v1" || BLAKE3(canonical_cbor_without_field_11, 32)
sig       = Ed25519_sign(D_S_priv, sig_input)
```

Where `canonical_cbor_without_field_11` is the envelope encoded with all fields except `11` (sig) — currently `{1..10, 12}`. As with the AAD, the rule is by exclusion, so a field added later is signed automatically.

The signature covers the ciphertext (or signed-only payload) bit-for-bit and all metadata, so:

- Signature alone authenticates the message even if the AEAD key is later disclosed.
- AEAD alone authenticates the AAD, which already includes every metadata field.
- Both together give belt-and-suspenders assurance against forgery by anyone who later obtains the Stream key.

### Signature key resolution

When verifying an op envelope's signature, select the device cert in force at `envelope.hlc.physical_ms` (written `ts_ms` below):

```
device_certs = vault_meta.device_certs[envelope.device_id]   // 1..N records
candidate    = device_certs
                .filter(c => c.created_at_ms <= envelope.ts_ms)
                .max_by_key(c => c.created_at_ms)
if candidate.is_none(): reject CRYPTO_DEVICE_NOT_TRUSTED
verify with candidate.D_S_pub
```

**Revocation is deliberately absent from this resolution.** It used to filter the
candidate certs on the cut, and that is wrong twice over. It is the enforcement
[`key-rotation.md`](./key-rotation.md) §Revocation records as removed — refusing
a revoked device's ops freezes the refusing replica's sync cursor against relay
retention. And it is the wrong *shape* even for a build that wanted to enforce:
hiding the cert answers "which key verifies this signature" with a fact about
membership, so an op fails as unverifiable rather than as refused, and every op
the device signed honestly before its cut fails too. Whether a signature is
valid and whether its signer is still a member are separate questions, and this
step answers only the first.

Key rotation grace: when a device emits `device_rotate(old, new, effective_at)`, the **previous** cert remains the resolution result for any envelope with `ts_ms < effective_at`. There is no flat "24 h grace" — the rotation op carries the explicit cutoff.

The resolution snapshot is captured at signature-verify entry; concurrent vault-meta updates do not change the result of an in-flight verification.

**A recipient of a shared Stream** reads no vault-meta log of the owner's. It resolves the owner's devices from the `stream_writer_cert` ops in the shared Stream itself, each a `DeviceCert` beside the owner's identity chain, believed when the chain holds the granting identity and the cert verifies under an identity on it ([ADR-0076](../11-adr/0076-a-shared-stream-carries-its-writer-certs-and-re-sealed-grants.md) §1).

### Verification order

A receiver MUST verify in this order:

1. Verify the 5-byte magic prefix; mismatch → `PROTOCOL_BAD_MAGIC`.
2. Decode CBOR; assert canonical form (or `CRYPTO_NON_CANONICAL_CBOR`).
3. Resolve the signing device's `D_S_pub` per "Signature key resolution" above.
4. Verify `sig` over `sig_input`. If invalid: reject; do not decrypt.
5. If `aead_alg = 1`, run AEAD-open with the Stream key for `(stream_id, epoch)`. If the AEAD tag is invalid: reject.
6. Decode the inner Op as canonical CBOR; reject if not canonical.

Failed verification at any step is a hard reject: the op MUST NOT be applied or forwarded.

## Inner Op

```cddl
Op = {
    1: bstr .size 16,         ; op_id (ULID body)
    2: EntityRef,             ; target
    3: OpKind,                ; kind
    4: any,                   ; payload (kind-specific; see below)
    5: [* bstr .size 16],     ; deps (op_ids of immediate causal predecessors known at emit time)
}

EntityRef = [
    uint,            ; kind tag: 1=Stream 2=Task 3=Context 4=Routine 5=Block 6=Note
                     ;           7=Attachment 8=Person 9=Device 10=Identity
    bstr .size 16    ; entity body bytes
]

OpKind = "create" / "update" / "delete" /
         "key_envelope" / "device_cert" / "device_revoke" /
         "share_grant" / "share_revoke" /
         "snapshot" / "checkpoint" /
         "identity_transition"
```

Payload schema by kind is defined in the domain specs (`02-domain/*.md`) for `create`/`update`/`delete`, and below for control kinds.

### Control op payloads

| Kind | `aead_alg` | Payload sketch |
|---|---|---|
| `device_cert` | 1 | The `DeviceCert` map (see [`identity-and-device-keys.md`](./identity-and-device-keys.md)) |
| `device_revoke` | 1 | `{ revoked_device_id, reason_code }` — the cut is the op's own HLC, so there is no `effective_at` field |
| `device_revoke_by_identity` | 1 | `{ revoked_device_id, reason_code, identity_id, identity_sig }` — `device_revoke` signed by the account identity in force ([ADR-0058](../11-adr/0058-the-account-identity-is-the-membership-authority.md)); see the CDDL below |
| `device_revoke_withdraw` | 1 | `{ revoked_device_id }` — the sender withdraws its own revocation of that device ([ADR-0056](../11-adr/0056-a-revocation-is-withdrawn-only-by-its-author.md)); the sender is the envelope's, so the op can withdraw nothing else |
| `device_revoke_withdraw_by_identity` | 1 | `{ revoked_device_id, identity_id, identity_sig }` — the account identity in force withdraws the sender's own authority revocation of that device ([ADR-0058](../11-adr/0058-the-account-identity-is-the-membership-authority.md) §6); it reaches only the sender's authority pair, never an ordinary one; see the CDDL below |
| `device_read_bound` | 1 | `{ device_id, basis }` — the sender's fold bounded `device_id` from the ordinary pair `(basis, device_id)`; a replica believes it while nothing revokes the sender and that pair is live ([ADR-0078](../11-adr/0078-device-read-bounds-replicate-as-a-fact.md)); see the CDDL below |
| `device_key_request` | 1 | `{ keys }` — the sender lacks the Stream keys at these `(stream_id, epoch)` pairs and asks the others to seal them to it again ([ADR-0088](../11-adr/0088-a-device-asks-again-for-a-key-it-lacks.md)); the sender is the envelope's, so nobody asks for another device; sealed under the vault-meta genesis; see the CDDL below |
| `identity_follow` | 1 | `{ from_identity_id, to_identity_id }` — the sender followed this replacement of that identity ([ADR-0089](../11-adr/0089-the-devices-first-words-decide-which-identity-replacement-stands.md)); a device counts by the one at its lowest `seq`; sealed under the vault-meta genesis; see the CDDL below |
| `key_envelope` | 1 | `{ stream_id, epoch, recipient, key_id, hpke_ciphertext, held_by?, after?, identity? }`; `held_by` names the other devices known to hold the key, and says who made it by listing the maker first and the sender too; absent when it would be empty. `after` names the revocations the sender knew of, and `identity` the account identity it was under ([ADR-0041](../11-adr/0041-peer-side-revocation-is-a-fold.md) §Decision 4) |
| `share_grant` | 1 | `{ person, recipient_id_d_pub, grant, reseal? }` — the account's record of one Stream shared with one Person; `grant` is the canonical `ShareGrantPayload` of [`sharing-with-others.md`](./sharing-with-others.md) (`{ stream_id, epoch, recipient_identity_id, role, expires_at?, hpke_ct, identity_sig }`); `reseal` is `true` on a grant a rotation or a backfill re-sealed, absent otherwise; see the CDDL below |
| `share_revoke` | 1 | `{ stream_id, recipient_identity_id, effective_at_ms }` — the owner's account ends one share; the emitter rotates the Stream beside it; see the CDDL below |
| `share_decline` | 1 | `{ stream_id, recipient_identity_id, declined_at_ms }` — the owner's account records that the recipient declined one share, which ends it with no rotation; see the CDDL below |
| `share_reseal_request` | 1 | `{ stream_id, epoch, key_id, recipients }` — a device without `ID_S_priv` minted the epoch and asks a holder to re-seal it to the shares `recipients` names, those its own re-seal would have reached; see the CDDL below |
| `stream_writer_cert` | 1 | `{ cert, chain }` — in a shared Stream's own log, not the vault-meta stream: one device's `DeviceCert` and the account's identity chain record, logged per `(Stream, epoch, device)` so a recipient can verify the device's ops there ([ADR-0076](../11-adr/0076-a-shared-stream-carries-its-writer-certs-and-re-sealed-grants.md) §1); see the CDDL below |
| `stream_share_grant` | 1 | `{ grant, chain }` — in a shared Stream's own log: a copy of a re-seal `share_grant`'s `grant`, sealed under the epoch the share's previous grant sealed, so its recipient reads the next epoch from the Stream (ADR-0076 §2); see the CDDL below |
| `snapshot` | 1 | `{ covers: { device_id => max_seq }, base_root, state_cbor }` (encrypted under Stream key) |
| `checkpoint` | 1 | `{ root, covers: { device_id => max_seq } }` (encrypted under Stream key) |
| `identity_transition` | 1 | `{ from_identity_id, to_identity_id, to_id_s_pub, to_id_d_pub, roster, device_shares, identity_share?, prev_sig, next_sig }` — no `effective_at`, for `device_revoke`'s reasons; see the CDDL below |

`hpke_ciphertext` is the byte string `enc || ct` produced by HPKE single-shot Base mode; see "HPKE single-shot" below.

`identity_sig` inside a `share_grant`'s `grant` is `Ed25519_sign(ID_S_priv, "sunrise.share_grant.v1" || canonical_cbor(payload_without_identity_sig) || recipient_id_d_pub)`, where `recipient_id_d_pub` is the 32-byte `ID_D_pub` the grant is sealed to: the op's own field, and the recipient's own key. It is signed though not in the grant, so a `share_grant` op naming a key beside a grant that was not sealed to it verifies under no identity. Verification requires the granting identity's `ID_S_pub`, looked up from the server-published bundle.

### The six families that are implemented

[ADR-0024](../11-adr/0024-key-hierarchy.md) added `key_envelope`, `device_revoke` and `device_cert` at `DOC_SCHEMA_V = 5`; [ADR-0037](../11-adr/0037-identity-transition.md) added `identity_transition` at `DOC_SCHEMA_V = 6`. `Patch`, an entity family rather than a control one, followed at `DOC_SCHEMA_V = 8` ([ADR-0044](../11-adr/0044-per-field-ops.md)), and the `StreamDigest` control family, a replica's frontier and digest in one stream, at `DOC_SCHEMA_V = 9` ([ADR-0043](../11-adr/0043-commit-tree.md)); it takes the place `checkpoint` was sketched for. [ADR-0045](../11-adr/0045-schema-identity-and-feature-gating.md) §7 added `vault_requires` and `device_features`, which carry the vault's feature state rather than keys, at `DOC_SCHEMA_V = 10`. [ADR-0058](../11-adr/0058-the-account-identity-is-the-membership-authority.md) added `device_revoke_by_identity` at `DOC_SCHEMA_V = 23`, behind the structural feature `core.revoke_authority`, and [ADR-0056](../11-adr/0056-a-revocation-is-withdrawn-only-by-its-author.md) added `device_revoke_withdraw` at `DOC_SCHEMA_V = 28`, behind the structural feature `core.revoke_withdraw`. ADR-0058 §6 added `device_revoke_withdraw_by_identity` at `DOC_SCHEMA_V = 30`, behind the structural feature `core.revoke_withdraw_authority`. [#1318](https://github.com/justin13888/Sunrise/issues/1318) added `share_grant` at `DOC_SCHEMA_V = 32`, behind no feature: it writes no entity, and a build that cannot read it parks it and fails only to re-seal the share. [#1325](https://github.com/justin13888/Sunrise/issues/1325) added `share_revoke`, `share_decline` and `share_reseal_request`, and `share_grant`'s optional `reseal`, at `DOC_SCHEMA_V = 33`, behind no feature for the same reason. [ADR-0076](../11-adr/0076-a-shared-stream-carries-its-writer-certs-and-re-sealed-grants.md) ([#1336](https://github.com/justin13888/Sunrise/issues/1336)) added `stream_writer_cert` and `stream_share_grant`, the two control families logged in a shared Stream's own log, at `DOC_SCHEMA_V = 34`, behind no feature: the account's own replicas store nothing from either. [ADR-0078](../11-adr/0078-device-read-bounds-replicate-as-a-fact.md) ([#1246](https://github.com/justin13888/Sunrise/issues/1246)) added `device_read_bound` at `DOC_SCHEMA_V = 35`, behind the structural feature `core.read_bound`, which a replica requires only once every live device advertises it. [#1550](https://github.com/justin13888/Sunrise/issues/1550) added `key_envelope`'s optional `held_by` at `DOC_SCHEMA_V = 38`, behind no feature: a build that does not know the field ignores it and holds the key as before. [#1600](https://github.com/justin13888/Sunrise/issues/1600) added its optional `after` and `identity` at `DOC_SCHEMA_V = 41`, behind no feature for the same reason. [ADR-0088](../11-adr/0088-a-device-asks-again-for-a-key-it-lacks.md) ([#1622](https://github.com/justin13888/Sunrise/issues/1622)) added `device_key_request` at `DOC_SCHEMA_V = 42`, behind no feature: a build that cannot read it parks it and answers nothing. [ADR-0089](../11-adr/0089-the-devices-first-words-decide-which-identity-replacement-stands.md) added `identity_follow` at `DOC_SCHEMA_V = 43`, behind no feature: a build that cannot read it parks it and goes on ranking the replacements. `snapshot` remains unimplemented; a new op family is a breaking change to the op vocabulary — a build that does not know a family refuses the op rather than applying it wrongly — while `ENVELOPE_FORMAT_V` stays put, because the container is unchanged.

The six are **not** the `OpKind`-tagged shape sketched above. The inner op is a Rust enum encoded externally tagged, so what is on the wire is a one-entry map from the variant name to its payload — the same shape the 21 domain variants already have. This is the encoder's shape, and it is normative:

```cddl
InnerOp /= { "KeyEnvelope" => KeyEnvelopePayload }
         / { "DeviceRevoke" => DeviceRevokePayload }
         / { "DeviceCertPublish" => bstr }        ; canonical-CBOR DeviceCert
         / { "IdentityTransition" => IdentityTransitionPayload }
         / { "VaultRequires" => FeatureList }     ; grow-only union per vault
         / { "DeviceFeatures" => FeatureList }    ; latest per sending device, by HLC
         / { "DeviceRevokeByIdentity" => DeviceRevokeByIdentityPayload }
         / { "DeviceRevokeWithdraw" => DeviceRevokeWithdrawPayload }
         / { "DeviceRevokeWithdrawByIdentity" => DeviceRevokeWithdrawByIdentityPayload }
         / { "ShareGrant" => ShareGrantOpPayload }
         / { "ShareRevoke" => ShareRevokePayload }
         / { "ShareDecline" => ShareDeclinePayload }
         / { "ShareResealRequest" => ShareResealRequestPayload }
         / { "StreamWriterCert" => StreamWriterCertPayload }   ; in a shared Stream's own log
         / { "StreamShareGrant" => StreamShareGrantPayload }   ; in a shared Stream's own log
         / { "DeviceReadBound" => DeviceReadBoundPayload }

FeatureList = {
    "features" => [ + feature-id ],   ; never emitted empty
    * tstr => any,                 ; fields a later build adds, kept verbatim
}
feature-id = tstr .regexp "[a-z][a-z0-9_]*(\\.[a-z0-9_]+)+"

KeyEnvelopePayload = {
    "stream_id" => bstr .size 16,
    "epoch" => uint,
    "recipient" => { "Device" => bstr .size 16 } / { "Identity" => bstr .size 16 },
    "key_id" => bstr .size 8,      ; derive_key("sunrise.stream_key_id.v1", stream_key, 8)
    "hpke_ciphertext" => bstr,     ; enc(32) || ct(32) || tag(16)
    ? "held_by" => [ + { "device_id" => bstr .size 16 } ],  ; at most 64, never the recipient; the sender is on it only where it made the key or the maker told it so, and the maker is then first; a reader takes the first 64 and records those it has a certificate for
    ? "after" => [ + KnownRevocation ],  ; at most 64, those of devices the sender has a certificate for first and then the latest; a reader records the first 64
    ? "identity" => bstr .size 16,  ; the account identity the sender was under, or one it was told the key goes with and does not know; or the replaced one the key was sealed to; sixteen zero bytes for a key made for an identity its maker had not moved to
}

KnownRevocation = {
    "device_id" => bstr .size 16,    ; the device that was revoked
    "revoked_by" => bstr .size 16,   ; who revoked it; sixteen zero bytes where the sender has nobody to name
    "hlc_ms" => uint,                ; the revocation's own HLC, which a withdrawal of it comes after; where the sender has no revocation, when it learned of the cut
    "hlc_logical" => uint,
    ? "by_identity" => true,         ; the account identity signed it; absent when false
}

DeviceRevokePayload = {
    "revoked_device_id" => bstr .size 16,
    "reason_code" => "Lost" / "Stolen" / "Retired" / "Compromised",
}

DeviceRevokeByIdentityPayload = {
    "revoked_device_id" => bstr .size 16,
    "reason_code"       => "Lost" / "Stolen" / "Retired" / "Compromised",
    "identity_id"       => bstr .size 16,   ; identity_id_from_pub(ID_S_pub) of the signer
    "identity_sig"      => bstr .size 64,   ; see below
}

DeviceRevokeWithdrawPayload = {
    "revoked_device_id" => bstr .size 16,   ; the sender's own revocation of it is withdrawn
}

DeviceRevokeWithdrawByIdentityPayload = {
    "revoked_device_id" => bstr .size 16,   ; the sender's own authority revocation of it is withdrawn
    "identity_id"       => bstr .size 16,   ; identity_id_from_pub(ID_S_pub) of the signer
    "identity_sig"      => bstr .size 64,   ; see below
}

DeviceReadBoundPayload = {
    "device_id" => bstr .size 16,   ; the device the sender's fold bounded
    "basis"     => bstr .size 16,   ; the revoker of the ordinary pair (basis, device_id) it bounded from
}

IdentityFollowPayload = {
    "from_identity_id" => bstr .size 16,   ; the identity that was replaced
    "to_identity_id"   => bstr .size 16,   ; the replacement the sender followed first
}

DeviceKeyRequestPayload = {
    "keys" => [ + WantedKey ],      ; a reader takes the first 64
}

WantedKey = {
    "stream_id" => bstr .size 16,
    "epoch"     => uint,
}

ShareGrantOpPayload = {
    "person"             => EntityRef,       ; the per_ Person the Stream is shared with
    "recipient_id_d_pub" => bstr .size 32,   ; the recipient's ID_D_pub, which every re-seal is sealed to
    "grant"              => bstr,            ; canonical ShareGrantPayload, at most 8 KiB
    ? "reseal"           => true,            ; a re-seal, which never revives an ended share; absent when false
    * tstr => any,                           ; fields a later build adds, kept verbatim
}

ShareRevokePayload = {
    "stream_id"             => bstr .size 16,
    "recipient_identity_id" => bstr .size 16,
    "effective_at_ms"       => uint,         ; the emitting device's clock
    * tstr => any,
}

ShareDeclinePayload = {
    "stream_id"             => bstr .size 16,
    "recipient_identity_id" => bstr .size 16,
    "declined_at_ms"        => uint,         ; the recording device's clock
    * tstr => any,
}

ShareResealRequestPayload = {
    "stream_id"  => bstr .size 16,
    "epoch"      => uint,                ; the epoch the sender minted
    "key_id"     => bstr .size 8,        ; as key_envelope's: which key of that epoch
    "recipients" => [ * ResealRecipient ], ; the shares in force on the sender when it minted
    * tstr => any,
}

ResealRecipient = {
    "identity_id" => bstr .size 16,
}

StreamWriterCertPayload = {
    "cert"  => bstr,        ; canonical-CBOR DeviceCert
    "chain" => bstr,        ; the account's identity chain record (§Identity chain record), genesis first
    * tstr => any,
}

StreamShareGrantPayload = {
    "grant" => bstr,        ; a re-seal's canonical ShareGrantPayload, at most 8 KiB
    "chain" => bstr,        ; the account's identity chain record, genesis first
    * tstr => any,
}

IdentityTransitionPayload = {
    "from_identity_id" => bstr .size 16,   ; the identity being retired
    "to_identity_id"   => bstr .size 16,   ; identity_id_from_pub(to_id_s_pub)
    "to_id_s_pub"      => bstr .size 32,
    "to_id_d_pub"      => bstr .size 32,
    "roster"           => [ * RosterEntry ],   ; one per surviving device
    "device_shares"    => [ * KeyShare ],      ; the successor's ID_S_priv, per device
    "identity_share"   => bstr .size 112 / null,  ; carry-forward, to the OUTGOING ID_D_pub
    "prev_sig"         => bstr .size 64,
    "next_sig"         => bstr .size 64,
}

RosterEntry = {
    "cert" => bstr,      ; canonical-CBOR DeviceCert, signed by the NEW ID_S_priv
}

KeyShare = {
    "device_id"       => bstr .size 16,
    "hpke_ciphertext" => bstr .size 80,   ; enc(32) || ct(32) || tag(16)
}
```

`identity_sig` on `DeviceRevokeByIdentity` is taken over a claim built from the payload **and the authenticated envelope**, so it cannot be moved into another device's op or re-dated:

```text
claim        = canonical_cbor({ identity_id, sender_device_id, revoked_device_id,
                                hlc_physical_ms, hlc_logical, reason_code })
identity_sig = Ed25519(ID_S_priv, "sunrise.device_revoke.identity.v1" || BLAKE3(claim))
```

`sender_device_id`, `hlc_physical_ms` and `hlc_logical` are the envelope's `device_id` and `hlc`, and `reason_code` is the reason's text spelling. The receiver stores the op whether or not the signature verifies, and the revocation fold checks it: the row is an authority row only while `identity_id` is the head of the identity chain and the signature verifies under that head's `ID_S_pub`, and is otherwise an ordinary revocation from its sender ([ADR-0058](../11-adr/0058-the-account-identity-is-the-membership-authority.md) §3). `crates/sunrise-crypto/src/identity_revocation.rs#RevocationClaim` is the encoder.

`identity_sig` on `DeviceRevokeWithdrawByIdentity` is taken the same way over the same claim less the reason, under its own domain, so a revocation's signature never verifies as a withdrawal's or the other way round:

```text
claim        = canonical_cbor({ identity_id, sender_device_id, revoked_device_id,
                                hlc_physical_ms, hlc_logical })
identity_sig = Ed25519(ID_S_priv, "sunrise.device_revoke_withdraw.identity.v1" || BLAKE3(claim))
```

The receiver stores it unchecked as a withdrawal row of the sender's authority pair. The fold reads that pair as its greatest revocation and its greatest withdrawal, and the withdrawal makes the pair inert only when it outranks the revocation (a revocation wins a tie) and either verifies under the head, or names the same identity as a revocation that is itself no longer an authority row ([ADR-0058](../11-adr/0058-the-account-identity-is-the-membership-authority.md) §6). `crates/sunrise-crypto/src/identity_revocation.rs#WithdrawalClaim` is the encoder.

The transition's signatures are taken over a **body that is not on the wire**:

```text
BODY      = { from_identity_id, to_identity_id, to_id_s_pub, to_id_d_pub,
              roster_digest, shares_digest }
body_hash = BLAKE3(canonical_cbor(BODY))
prev_sig  = Ed25519(OLD ID_S_priv, "sunrise.identity_transition.v1"      || body_hash)
next_sig  = Ed25519(NEW ID_S_priv, "sunrise.identity_transition.succ.v1" || body_hash || prev_sig)

roster_digest = BLAKE3("sunrise.identity_roster.v1" || u32_be(count) ||
                       concat of device_id(16) || u32_be(len) || cert,
                       device-id ascending)
shares_digest = BLAKE3("sunrise.identity_shares.v1" ||
                       concat of device_id(16) || hpke_ciphertext(80), device-id ascending,
                       then 0x00, or 0x01 || identity_share(112))
```

A receiver recomputes both digests from the payload; there is nothing to compare them against directly, and there does not need to be — a payload whose roster or shares were swapped produces a digest no signature covers.

**Neither digest is over a bare concatenation**, because a digest over concatenated variable-length records is ambiguous (`a||bc` and `ab||c` collide) and this one is inside a signature. The two solve it differently, because their records differ:

* `shares_digest`'s records are fixed-width by construction, so it **rejects** a record of the wrong width rather than hashing it, and the trailing present-flag does the same job for the optional carry share.
* A cert is variable-length and cannot be — `nickname` is 1..=64 bytes and `platform` has no bound — so `roster_digest` **length-prefixes and counts** instead. Both are load-bearing. Without them, `certA || certB || certC` presented as one roster entry decoded as `certA` (`DeviceCert::from_cbor` read one CBOR item and ignored the rest), passed every check, and hashed to the digest the three separate certs hash to. Since entries sort by device id, that let the holder of a signed transition drop any devices from the signed membership while keeping both signatures valid — and `apply_roster` leaves the dropped devices on the retired identity, where nothing seals them a key again. `DeviceCert::from_cbor` now also refuses trailing bytes — after the outer map *and* inside the body byte string — so the two defences are independent.

Both digests carry a domain tag for the same reason every other hash in `sunrise-crypto` does: `body_hash`, the envelope hash and the stream-root chain would otherwise share one unkeyed BLAKE3 space with them.

`RosterEntry` deliberately carries **no `device_id`**. The id is inside the cert, in a body the identity signed; a copy beside it would be a second source of truth, and a reader that trusted the outer copy would be trusting an unsigned field.

Map keys are emitted in the order shown — struct declaration order, not sorted — which is what every inner-op payload in the tree does.

Four things about these that the table above does not say:

- **They are sealed, not cleartext.** `aead_alg` is 1 for all four: a control op rides in an ordinary sealed envelope under the vault-meta stream's own key. The relay routes them and cannot read them. The key envelopes for a rotation are sealed under the **pre**-rotation meta epoch, because a device that has not yet received the new meta key could not read one sealed under it.
- **`recipient` names a class, not just an id.** Every `(stream_id, epoch)` key is sealed twice: once per remaining device (`Device`, to `D_D_pub`) and once to the account identity (`Identity`, to `ID_D_pub`). A replica can tell whose copy an envelope is without trial-decrypting it.
- **`key_id` is a disambiguator, not an authenticator.** Two devices can mint the same epoch concurrently; both keys are retained at `(stream_id, epoch, key_id)` and the AEAD tag decides which one opens an op. Nothing trusts the field — the value is re-derived from the opened key.

- **An `identity_transition` is sealed under the epoch its own rotation minted**, unlike the key envelopes beside it. That is deliberate and not circular: the `key_envelope` carrying the new meta epoch is sealed under the *old* one, so a device that was offline can always open that first, and then the transition. The epoch is also the fold's primary ordering key, which is why it has to be the one the rotation reached rather than the one it started from — see [`key-rotation.md`](./key-rotation.md) §Ordering.

An op whose `(stream_id, epoch)` key has not arrived yet is **deferred**, not refused: it goes to `deferred_ops` and is retried after every absorbed key. There is no per-epoch barrier. (A *parked* op is a different thing: one that opened, but that this build cannot understand, per [ADR-0045](../11-adr/0045-schema-identity-and-feature-gating.md) §4.)

## HPKE single-shot

Used wherever a sender encrypts to a single recipient identified by an X25519 public key (`key_envelope`, `share_grant`, recovery upload, pairing transport).

- Suite: `KEM = DHKEM(X25519, HKDF-SHA-256)`, `KDF = HKDF-SHA-256`, `AEAD = ChaCha20-Poly1305` (RFC 9180; suite IDs `0x0020 / 0x0001 / 0x0003`).
- Mode: Base (no PSK, no sender auth — sender authenticity comes from the surrounding op envelope's signature).
- Info string per role:
  - `key_envelope` → `"sunrise.hpke.key_envelope.v1" || stream_id || u32_be(epoch)`
  - `share_grant`  → `"sunrise.hpke.share_grant.v1"  || stream_id || u32_be(epoch) || identity_id`
  - `recovery_upload` → `"sunrise.hpke.recovery_upload.v1" || identity_id`
  - `pairing_transport` → `"sunrise.hpke.pairing.v1" || handshake_hash`
- Output bytes: `enc (32 B) || ciphertext (variable) || tag (16 B)`. Stored as a single `bstr`.

## Blob chunks

Attachments are split into 256 KiB plaintext chunks; the last chunk MAY be shorter. Each chunk is sealed independently with the parent attachment's per-blob key:

```cddl
BlobChunkEnvelope = {
    1: bstr .size 16,   ; blob_id
    2: uint,            ; chunk_idx (0-based)
    3: uint,            ; chunk_count (total)
    4: bstr,            ; ciphertext (XChaCha20-Poly1305 output)
}
```

```
chunk_aad = canonical_cbor({1: blob_id, 2: chunk_idx, 3: chunk_count})

blob_chunk_nonce = BLAKE3.derive_key(
    context      = "sunrise.blob_chunk_nonce.v2",
    key_material = blob_key || chunk_aad,
    out_len      = 24
)

ciphertext = XChaCha20-Poly1305_seal(
    key       = blob_key,
    nonce     = blob_chunk_nonce,
    plaintext = chunk_plaintext,
    aad       = chunk_aad
)
```

**The nonce derivation takes the AAD bytes, and implementations MUST NOT
substitute an equivalent hand-built concatenation of the same three fields.**
The `v1` derivation was `blob_key ‖ u32_be(chunk_idx)`, with `chunk_count`
bound in the AAD alone. AAD does not enter the keystream: XChaCha20-Poly1305
derives its stream from `(key, nonce)` only. Two different *chunkings* of the
same plaintext under one `blob_key` — the same bytes sealed once as `0 of 1` and
once as `0 of 2` — therefore shared a keystream, and the XOR of the two
ciphertexts was the XOR of the two plaintexts. Deriving from the AAD bytes makes
the two definitionally equal: a field added to `chunk_aad` changes the nonce
without a second edit.

> **A `blob_key` MUST NOT seal two different byte sequences at one chunking.**
> The nonce carries no randomness, so reusing a key across two distinct
> plaintexts at the same `(blob_id, chunk_idx, chunk_count)` reuses an
> XChaCha20-Poly1305 nonce — which forfeits confidentiality of both messages and
> leaks the Poly1305 authentication key. Every sealed byte sequence — every
> attachment, every thumbnail, every re-attach of the same file — gets a fresh
> 32-byte random `blob_key`, so the rule holds by construction rather than by
> the caller remembering it.
>
> Consequently there is no dedup by key sharing, at any scope, and
> content-addressing over ciphertext never collides across attachments. See
> [`../04-storage/blob-store.md`](../04-storage/blob-store.md) §No key-sharing
> dedup.

**Per-chunk integrity at decrypt time** is provided by the AEAD tag — XChaCha20-Poly1305 fails closed if any byte of `ciphertext` or `aad` is altered. Re-verifying with a separate hash on every read would duplicate that work; we don't.

**Content integrity** for the assembled attachment is recorded once on the parent attachment metadata op as a single BLAKE3 hash over the concatenated plaintext chunks:

```
content_hash = BLAKE3(chunk_0_plaintext || chunk_1_plaintext || … || chunk_{N-1}_plaintext, 32)
```

Receivers compute this once after all chunks decrypt and compare to the value in the metadata op. A mismatch is a hard error and the attachment is treated as corrupted (the user is offered a re-fetch).

The per-blob `blob_key` is a 32-byte random value generated when the attachment is created and recorded inside the attachment's `create` op (which is itself encrypted under the Stream key, so the blob key is end-to-end protected).

## Key bundle

The account's key bundle ([ADR-0069](../11-adr/0069-the-accounts-keys-travel-as-an-identity-sealed-bundle.md))
carries every Stream key a device may write under, sealed to the account
identity, so a device restored from the recovery code reads the account once
the relay has trimmed the identity-addressed `key_envelope` ops. Implemented in
`crates/sunrise-crypto/src/key_bundle.rs`; frozen by
`crates/sunrise-crypto/tests/frozen_key_bundle.rs`.

```cddl
KeyBundle = magic("SR", 0x08, u16be 1) || canonical-CBOR {
    1: bstr .size 16,          ; identity_id: the identity the keys are sealed to
    2: bstr,                   ; signer_cert: the publisher's DeviceCert (<= 4 KiB)
    3: uint,                   ; generated_at_ms: informational only
    4: [* [bstr .size 16, uint, uint]],  ; manifest: (stream_id, epoch, n_keys), sorted, unique
    5: bstr,                   ; sealed: HPKE enc(32) || ct || tag(16)
    6: bstr .size 64,          ; sig: Ed25519 by the publisher's D_S
}

plaintext = [* [bstr .size 16, uint, bstr .size 32]]  ; (stream_id, epoch, key), sorted, unique
```

- **HPKE** is the suite of §HPKE single-shot, Base mode, to `ID_D_pub`, with
  `info = "sunrise.key_bundle.hpke.v1" || identity_id` and
  `aad = magic || canonical({1..4})`. A ciphertext moved under another header
  does not open.
- **Signature** = `Ed25519(D_S, "sunrise.key_bundle.sig.v1" || BLAKE3(magic ||
  canonical({1..5})))`, verified under the `D_S_pub` of `signer_cert`, which
  must verify under the reader's `ID_S_pub` and name the reader's identity.
- **Manifest digest** = `derive_key("sunrise.key_bundle.manifest.v1",
  canonical(manifest))`. The relay stores it beside the pin and checks nothing.
- **Reader order**: magic and version; canonical CBOR, every field present
  and none unknown; `identity_id` equals the reader's (constant time); the
  cert; the signature; then, with `ID_D_priv`, the keys, which must match the
  manifest entry for entry.
- **Bounds**: at most 65,536 keys and 8 MiB; an absorbed epoch at most 2^24.

## Identity chain record

The account's identity chain, as the relay keeps it beside the recovery blob
([ADR-0070](../11-adr/0070-a-recovery-code-survives-a-rotation-that-carries-it.md)): what takes a
recovery code made before an identity rotation to the identity in force once the
relay has trimmed the transition ops. Implemented in
`crates/sunrise-crypto/src/identity_chain.rs`.

```cddl
IdentityChain = magic("SR", 0x09, u16be 1) || canonical-CBOR {
    1: bstr .size 32,          ; genesis_id_s_pub
    2: [* Link],               ; genesis first; a link's predecessor is the one before it
}

Link = [
    bstr .size 16,             ; to_identity_id
    bstr .size 32,             ; to_id_s_pub
    bstr .size 32,             ; to_id_d_pub
    bstr .size 32,             ; roster_digest
    bstr .size 32,             ; shares_digest
    bstr .size 64,             ; prev_sig
    bstr .size 64,             ; next_sig
    uint,                      ; meta_epoch       (the op's; unsigned here)
    uint,                      ; hlc_physical_ms  (the op's; unsigned here)
    uint,                      ; hlc_logical      (the op's; unsigned here)
    bstr .size 16,             ; emitter_device_id (the op's; unsigned here)
    bstr .size 112 / null,     ; the carry share, HPKE to the predecessor's ID_D_pub
]
```

- **A link verifies as the transition does**: the body is
  `{from_identity_id, to_identity_id, to_id_s_pub, to_id_d_pub, roster_digest,
  shares_digest}` with `from_identity_id` the predecessor's id, under
  [`key-rotation.md`](./key-rotation.md) §Identity rotation's two signatures.
- **A carry share** is the transition's `identity_share`, unchanged:
  `info = "sunrise.identity_carry.v1" || to_identity_id`, plaintext
  `ID_S_priv || ID_D_priv` of the successor, checked against `to_id_s_pub` and
  `to_id_d_pub` once opened.
- **No roster.** The relay reads this record; a roster names devices.
- **Bounds**: at most 4,096 links and 2 MiB. Every field present, none unknown.

A recovery blob of a successor identity carries, within format version 1, two
more payload fields: `7: bstr .size 32` (the genesis `ID_S_pub`, whose id the
AAD then binds) and `8: [* bstr .size 32]` (the vault-meta genesis keys). See
[`recovery.md`](./recovery.md) §Versioning and previous-blob retention.

## Maximum sizes

- Inner Op (post-CBOR): 1 MiB. Larger user content goes through the blob path.
- DeviceCert: 4 KiB.
- HPKE info string: 256 B.
- Single envelope on the wire (post-CBOR): 1 MiB + 256 B overhead. The wire-protocol layer rejects oversize envelopes.

## Forward compatibility

- Envelope `v` field is checked first. Unknown values are rejected.
- Inner Op is parsed with tag-aware tolerance: unknown `OpKind` values cause the op to be retained verbatim and forwarded but not applied (preserves convergence on future-clients without breaking older ones).
- Unknown fields inside known payloads are preserved verbatim through round-trip.

## Test vectors

A frozen test set in `sunrise-crypto`'s test suite covers:

- Round-trip encode/decode of every `OpKind`.
- Detection of every single-bit flip in a known envelope (must fail at signature step).
- Detection of forged signatures with a swapped device key.
- Constant test vectors for every HPKE role with a frozen recipient keypair.
- Constant test vectors for blob chunk nonce derivation.

## Passphrase-wrapped vault root

The web client's vault root, sealed under a passphrase, as it keeps it in OPFS
beside the database ([ADR-0087](../11-adr/0087-web-vault-passphrase.md)). It is
local to one browser and never sent. Implemented in
`crates/sunrise-crypto/src/passphrase.rs`; frozen by
`crates/sunrise-crypto/tests/frozen_wrapped_root.rs`.

```
header = magic("SR", 0x0A, u16be 1) || salt(16) || nonce(24)     45 bytes
key    = Argon2id(password = NFC(passphrase) in UTF-8, salt,
                  version = 0x13, m = 65536 KiB, t = 3, p = 1, out_len = 32)
file   = header || XChaCha20-Poly1305_seal(
             key, nonce,
             plaintext = vault_root(32),
             aad       = "sunrise.vault_root.passphrase.v1" || header)
                                                                 93 bytes
```

- **The salt and the nonce** are fresh from the CSPRNG each time a root is
  wrapped.
- **The version fixes the Argon2id parameters**, which the file does not state. A
  different set is a new version.
- **Reader order**: magic and kind; version, where a later one is reported as a
  newer build's file and never overwritten; the length, which is exact; then the
  AEAD. A wrong passphrase and an altered file fail alike.
- **An empty passphrase is refused.** The web client also asks for at least 12
  characters, which is its policy and no part of the format.
