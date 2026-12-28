---
status: accepted
---

# Identity and Device Keys

## What is specified here vs. what is implemented

**[ADR-0024](../11-adr/0024-key-hierarchy.md) is built, and most of this document is now a description rather than a target.** The two rows this ADR was about — identity-signed DeviceCerts and generated Stream keys — have closed and are gone from the table below; the four that remain are recorded so no reader mistakes a specification for a description. Everything outside the table stands as written.

| This spec says | The tree today |
|---|---|
| `device_id = ULID()`, rendered `"dev_" \|\| crockford_base32(…)` | `device_id = BLAKE3.derive_key("sunrise.device_id.v1", D_S_pub)[..16]` — `device_id_from_pub` in `crates/sunrise-core/src/keychain/device.rs`. No ULID, no timestamp prefix, no `dev_` prefix. The relay mints a *separate* id for its own `devices` row (`Store::register_device` → `mint_id`, bare Crockford base-32, no prefix). |
| `vault_root = BLAKE3.derive_key("sunrise.vault_root.v1", unlock_secret \|\| device_salt)`, one per device | The vault root is **32 random bytes per account**, minted once and stored: `apps/apple/Sunrise/Identity/VaultRootStore.swift` writes it to the login Keychain; the CLI writes `<keystore>/<id>.key` at mode 0600 (`crates/sunrise-cli/src/vault.rs`); the web client writes it to OPFS, [beside the database it opens](../11-adr/0055-web-wasm-core.md#amendment-2026-12-the-database-is-encrypted-and-its-key-lies-beside-it), with nothing protecting it unless the user sets [a passphrase that wraps it](../11-adr/0087-web-vault-passphrase.md). There is no `device.toml`, no `device_salt`, and **no vault root is derived with Argon2id** — `sunrise-crypto` uses it for the recovery blob and for the key that wraps a web vault's root. The `Unlock::{Passphrase, DevicePaired, RecoveryCode}` variants in `crates/sunrise-core/src/unlock.rs` all carry an already-materialized `VaultRootKey`; no caller derives one. |
| Path switch (keystore ⇄ passphrase) re-wraps every Stream key | Not implemented. There is no second unlock path to switch to, and no `path_switch_in_progress` marker. |
| Public-key publication and the identity fingerprint | `POST /api/v1/accounts` requires and stores `identity_signing_pub` / `identity_dh_pub` (`crates/sunrise-server/src/api/accounts.rs` — an empty value for either is a `400 VALIDATION_INVALID`), and clients now send real keys. `AccountCreateRequest` has one producer, `sunrise bootstrap`, whose `bootstrap_account` (`crates/sunrise-client-core/src/account.rs`) fills both fields from `Core::identity_signing_pub` / `identity_dh_pub` — the account identity keypair [ADR-0024](../11-adr/0024-key-hierarchy.md) added, which `LocalKeychain` holds and persists in the `identity` table. `crates/sunrise-e2e/tests/recovery_blob_round_trip.rs` drives that request end to end and asserts the account and the device register, so the route accepts it. What remains missing is the other half: there is still no identity-key-bundle lookup and no fingerprint UI, so a key is published but nothing reads one back. |

What has closed, and where to look:

- **DeviceCerts are identity-signed.** `DeviceCert::issue` takes an `&IdentitySigningKeyPair`, `verify_binding` checks in constant time that the cert's `identity_id` is the one derived from the `ID_S_pub` it verified under, and a device becomes known to a replica by publishing that cert as a `device_cert` op — self-authenticating, so `Command::TrustDevice` is gone rather than replaced.
- **Stream keys are generated, not derived.** 32 random bytes per `(stream_id, epoch)`, wrapped under the vault root in `stream_keys`, keyed by `(stream_id, epoch, key_id)` so two devices minting the same epoch concurrently both keep their key. `Keychain::open` reads that table; nothing derives on the read path. A vault written before migration `0017` is adopted once on open, its pre-hierarchy keys recomputed and filed at epoch 1 with `source = 'legacy'`.
- **The identity is an anchor with keys, and they live on one device.** `ID_S_priv` and `ID_D_priv` are minted at account creation and wrapped under the vault root in the `identity` row of the device that created it. **Neither travels to another device.** `ID_D_priv` opens the identity-sealed half of every `key_envelope`, which is what makes [`recovery.md`](./recovery.md) restore readable content, and it stopped travelling in [#76](https://github.com/justin13888/Sunrise/issues/76); `ID_S_priv` signs every `DeviceCert`, and it stopped travelling in [#105](https://github.com/justin13888/Sunrise/issues/105). The identity is **replaceable**: a rotation mints a successor and retires the predecessor, so the anchor that does not move is `genesis_identity_id` rather than the identity in force. See [`key-rotation.md`](./key-rotation.md) §Identity rotation and [ADR-0037](../11-adr/0037-identity-transition.md).

### Who holds `ID_S_priv`, and what follows

One device per account: the one it was created on, or one restored from the recovery code. Every device admitted by pairing holds `ID_S_pub` and nothing more — `Keychain`'s `IdentitySigningKey` is `Held` on the first and `PublicOnly` on the rest, and at rest the difference is an empty `identity.id_s_priv_wrapped`.

This is not a convenience. A `DeviceCert` names only its *subject* — `device_id`, `d_s_pub`, `d_d_pub`, `identity_id` — and carries one signature, the identity's. So a device holding `ID_S_priv` can mint a genuinely valid cert for **any device id it invents**, including one the revocation register has never heard of, and there is no narrower check available: both signatures on such a cert belong to the party producing it, so nothing about it attributes it to the device that signed.

Three operations therefore work on the account's creator and nowhere else, and each returns `KeychainError::IdentitySigningKeyAbsent` on any other device:

| Operation | Why it needs `ID_S_priv` |
|---|---|
| Sponsoring a pairing (`Keychain::issue_pairing_grant`) | The joining device's `DeviceCert` is signed here. |
| Rotating the identity (`Keychain::sign_transition`) | A transition's `prev_sig` is the *outgoing* identity's statement that it hands over. |
| Sealing a recovery blob (`Keychain::seal_recovery_blob`) | The blob restores both private halves or it is not a recovery. |

The cost is stated where a user meets it: `sunrise identity status` prints a `pairing` line, the Apple clients disable "Add a device…" and say why, and `Engine::revoke_device` logs `core.identity.rotation_unavailable` when a revocation cannot rotate. The benefit is the one thing revocation could not previously buy: a device you removed cannot let itself back in, and that stays true for the second device you remove and the third.

A rotation moves the key to nobody. `Keychain::seal_successor_device_share` seals the successor's `ID_S_pub` to each survivor — the share is a roster signal, not a capability — except the one addressed to the emitting device, which minted the successor and already holds the outgoing key. Without that rule the first revocation after any pairing would hand the paired device the key its pairing withheld.

## Identity

A user has **exactly one** Identity. The identity is the cryptographic anchor: long-lived, restored from recovery if all devices are lost.

Two keypairs:

- **Identity signing key** (Ed25519) — `ID_S_pub` (32 B), `ID_S_priv` (32 B seed). Held by one device; see §Who holds `ID_S_priv`.
- **Identity DH key** (X25519) — `ID_D_pub` (32 B), `ID_D_priv` (32 B).

The two private halves are independent (NOT derived from each other or a shared seed), to keep the algorithms separable for any future rotation.

### Identity ID

```
identity_id_bytes = BLAKE3( "sunrise.identity_id.v1" || ID_S_pub, 16 )
identity_id_str   = "idn_" || crockford_base32( identity_id_bytes )
```

`crockford_base32` uses Crockford's alphabet (`0123456789ABCDEFGHJKMNPQRSTVWXYZ`), uppercase. 16 bytes (128 bits) encode to 26 characters with no padding character used; the encoder handles the partial last group.

**The identity ID changes on identity rotation, and the account's stable name is `genesis_identity_id`.** An earlier revision of this line said the opposite — that a rotation maps new keys to the same identity ID — and it cannot be true: the ID is a *derivation* of `ID_S_pub`, so a new `ID_S` is a new ID by construction, and a transition asserting otherwise would be a claim no verifier could check.

What is stable is the **genesis**: `identity.genesis_identity_id`, with `genesis_id_s_pub` beside it so the chain's first link can be verified (migrations 0022 and 0023). Every replica folds the chain from there, it is what a user is shown as "your account", and it is what two devices compare to decide they belong together. It travels in `PairingPayload` fields 10 and 11 so a device paired after a rotation anchors at the same point its peers do. See [`key-rotation.md`](./key-rotation.md) §Identity rotation and [ADR-0037](../11-adr/0037-identity-transition.md).

## Devices

Each device has its own keypairs:

- **Device signing key** (Ed25519) — `D_S_pub`, `D_S_priv`. Used to sign every op the device emits.
- **Device DH key** (X25519) — `D_D_pub`, `D_D_priv`. Recipient key for HPKE key envelopes targeting this device.

### Device ID

```
device_id_bytes = ULID()  // 128-bit, generated client-side at provisioning
device_id_str   = "dev_" || crockford_base32( device_id_bytes )
```

Device IDs are 16 bytes encoded as 26-char Crockford base32 (no padding character used); the ULID timestamp prefix is convenience for sorting, not load-bearing.

### DeviceCert

Binds a device's public keys to the identity. Format:

```cddl
DeviceCertBody = {
    1: uint,                     ; v (= 1)
    2: bstr .size 16,            ; device_id (raw bytes)
    3: bstr .size 32,            ; D_S_pub
    4: bstr .size 32,            ; D_D_pub
    5: bstr .size 16,            ; identity_id_bytes
    6: uint,                     ; created_at (ms since epoch)
    7: tstr .size (1..64),       ; nickname (utf-8)
    8: tstr,                     ; platform — a free-form string, not an enum ("macos15", "ios18", "linux-x86_64", …)
}

DeviceCert = {
    1: bstr,                     ; body_bytes = the encoded DeviceCertBody
    2: bstr .size 64,            ; Ed25519_sign(ID_S_priv,
                                  ;   "sunrise.device_cert.v1" || BLAKE3(body_bytes, 32))
}
```

**The body travels as a byte string, not as a nested map, and the signature
covers those bytes.** A verifier MUST hash the `body_bytes` it received. It MUST
NOT parse the body and re-encode it to reconstruct the signature input: any
asymmetry between a decoder and an encoder — key order, non-minimal integers, an
unknown field dropped on parse — is otherwise a verification gap, because two
different byte strings then satisfy one signature while `roster_digest` and the
`devices.cert_blob` column continue to treat them as different certs. This is
the same construction COSE uses for its protected header.

A reader MUST refuse trailing bytes both after the outer map and inside
`body_bytes`, so that "these bytes" and "this cert" name the same thing.

Canonicity of the body's interior is deliberately **not** enforced, here or
anywhere else in the format. It no longer needs to be: a non-canonical body is
simply a different byte string, signed on its own merits or not at all.

Verification of a device's authority to act as part of an identity requires:

1. The DeviceCert's signature verifies under the identity's current `ID_S_pub`.
2. The DeviceCert appears in the user's vault-meta op log and has not been superseded by a `device_revoke` op.

The DeviceCert is published as a `device_cert` op in the user's vault-meta log (a per-identity log distinct from any Stream).

**The nickname is the client's, and a rename is a re-issue.** A founding or
recovering vault signs its own cert under the name its client passes
(`CoreConfig::device_nickname`; the Apple apps pass the computer's or phone's
name), trimmed and cut to 64 bytes, or `sunrise-device` where none is given. A
paired device carries the name its sponsor signed into the cert it granted.
`Command::RenameDevice` changes the name on a device that holds `ID_S_priv`: it
signs itself a new cert with the same keys and publishes it as another
`device_cert` op, and every replica's device list takes the name from the cert
it applies last. A device without `ID_S_priv` cannot sign one and is refused.
The relay keeps the label the device was registered under.

## Vault root key (per device)

Used to wrap at-rest material on a single device. Computed at unlock and held in process memory only.

```
unlock_secret = (
    OS_KEYSTORE_RELEASE  // 32 B random, kept in keystore, released after biometric/passcode
    OR
    Argon2id(            // passphrase fallback (Linux without TPM, kiosk web, etc.)
        password = utf8_nfc(passphrase),
        salt     = device_salt,
        version  = 0x13,                 // RFC 9106
        m        = 65536,                // KiB (64 MiB)
        t        = 3,
        p        = 1,
        out_len  = 32
    )
)

vault_root = BLAKE3.derive_key(
    context      = "sunrise.vault_root.v1",
    key_material = unlock_secret || device_salt,
    out_len      = 32
)
```

`vault_root` MUST be zeroized on lock, app exit, and after a configurable idle timeout (default 15 minutes; user-configurable from 1 minute to "until quit").

### `device_salt` persistence

`device_salt` is 32 random bytes generated at first run. Storage is per-platform:

| Platform | Path | Mode |
|---|---|---|
| Linux | `$XDG_STATE_HOME/sunrise/device.toml` | 0600 |
| macOS | `~/Library/Application Support/Sunrise/device.toml` | 0600 |
| Windows | `%LOCALAPPDATA%\Sunrise\device.toml` | (ACL: current user only) |
| iOS | Keychain item `service=sunrise.device_salt, accessGroup=<bundle>.sunrise` | (Keychain) |
| Android | `EncryptedSharedPreferences` keyed `device_salt` | (system) |

The file format on desktop is TOML with `device_salt = "<base64url>"` and a sibling field `unlock_path = "keystore" | "passphrase"`.

On launch the client reads the salt; if missing, this device is treated as **uninitialized** and a fresh salt is generated. **Loss of `device_salt` is loss of the device's identity** — the device must be re-paired (the user is prompted).

### Path switch (keystore ⇄ passphrase)

Switching unlock paths requires re-wrapping every wrapped Stream key:

1. User authenticates under the **current** path.
2. Core derives `vault_root_old` from the current path.
3. Core generates `vault_root_new` from the new path (new passphrase or new keystore key).
4. All wrapped Stream keys are decrypted with `vault_root_old`, re-wrapped under `vault_root_new`, and committed in a single SQLite transaction.
5. On commit, `unlock_path` and `device_salt` (regenerated as part of the switch) are updated atomically.
6. On crash mid-switch: a `path_switch_in_progress` marker is detected at next open; the user is prompted to re-authenticate under the **new** path; if they cannot, they fall back to the old path and the new wrapping is rolled back.

The OS-keystore release path is preferred wherever available.

## Stream keys

A Stream's content is encrypted under a 32-byte symmetric key. Each Stream key has an integer **epoch** starting at 1; rotation produces epoch 2, 3, … (see [`key-rotation.md`](./key-rotation.md)).

```
stream_key_<epoch>  // 32 B, generated by os.csprng() at create or rotate
```

Each device that has access stores all current and past epochs locally, AEAD-wrapped under `vault_root`:

```
wrapped_stream_key = XChaCha20-Poly1305_seal(
    key       = vault_root,
    nonce     = random 24 B,
    plaintext = stream_key,
    aad       = "sunrise.wrap.stream_key.v1" || stream_id || epoch
)
```

Past epochs are retained because old ops remain encrypted under the epoch under which they were created (see "Why we keep epochs" in [`key-rotation.md`](./key-rotation.md)).

### Why per-Stream, not per-Task or per-vault

The Stream is the unit of sharing in the domain model. Matching the crypto unit to the sharing unit avoids:

- Per-task keys: key-envelope explosion at sync time.
- Per-vault key: cannot share a subset selectively.

## Storage at rest — summary

| Material | Storage | Wrapped by |
|---|---|---|
| `ID_S_priv`, `ID_D_priv` | OS keystore (preferred) or AEAD-encrypted file under `vault_root` (fallback) | OS keystore / vault root |
| `D_S_priv`, `D_D_priv` | Same | Same |
| `vault_root` | RAM only (the target: [every client stores it today](#what-is-specified-here-vs-what-is-implemented)) | (n/a; zeroized on lock) |
| Stream keys (all epochs) | SQLite `stream_keys` table | `vault_root` (XChaCha20-Poly1305) |
| Wrapped Stream keys for siblings / peers | Stream op log (`key_envelope`, `share_grant` ops) | HPKE to recipient `D_D_pub` / `ID_D_pub` |
| `device_salt` (32 B) | Per-platform path (see "device_salt persistence") | (non-secret; integrity by FS perms / Keychain / EncryptedSharedPreferences) |

## Public-key publication

At account creation, the client uploads `{identity_id, ID_S_pub, ID_D_pub}` to the server, signed by `ID_S_priv`. The server stores them as the canonical record for `idn_…` lookups. The signature lets any device detect server substitution: a sharer's client refuses to use a peer's key bundle whose self-signature does not verify.

Out-of-band fingerprint verification (QR or numeric SAS) is offered for users who want to confirm a peer's keys haven't been MITM'd by a hostile server. The displayed fingerprint is:

```
fingerprint = base32_groups_of_5(
    BLAKE3("sunrise.identity_fingerprint.v1" || ID_S_pub || ID_D_pub, 15)
)   // 24 chars in 5 groups of 4 + final group of 4 with separator dashes; 120 bits
```

120 bits is more than sufficient against any practical MITM search; the format is chosen for human readability over a phone call.
