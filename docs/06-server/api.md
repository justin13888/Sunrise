---
status: accepted
---

# Server API

Two surfaces: the **sync protocol** (an SSE stream downstream and typed `POST`s upstream, per [ADR-0023](../11-adr/0023-sse-sync-transport.md); payloads spec'd in [`../05-sync/wire-protocol.md`](../05-sync/wire-protocol.md)) and a small **REST API** for account lifecycle and blobs.

> **This document is no longer authoritative about shapes.**
> [`schemas/generated/openapi.v1.json`](../../schemas/generated/openapi.v1.json) is, per
> [ADR-0021](../11-adr/0021-kynos-openapi-server.md). It is generated from the
> handlers, committed, and checked against them by
> `the_committed_description_is_current` — so where this page and the
> description disagree, the description is right and this page is stale.
>
> What is kept here is what a schema cannot carry: why an operation exists,
> which failures are retryable, what order the two-phase commit runs in, and
> the byte layouts the wire depends on.
>
> **Implementation status.** Every operation below is served, by
> `crates/sunrise-server/src/api/`. `routes/`, the hand-written `axum` routing
> earlier revisions described, is gone; so is the `/sync` WebSocket, replaced by
> the SSE surface [ADR-0023](../11-adr/0023-sse-sync-transport.md) specifies.
> Routes this document specifies that **no handler serves** are still marked
> **NOT IMPLEMENTED** in place.

## REST endpoints

All endpoints are HTTPS. Authenticated requests carry a standard OIDC access token in `Authorization: Bearer <jwt>` plus an `X-Sunrise-Device: <dev_id>` header (see [`auth.md`](./auth.md)). Sign-up, login, password reset, MFA, and email change are all handled by the configured OIDC issuer — they have no Sunrise REST endpoints.

### Device binding (per-request)

The `X-Sunrise-Device` header carries the `device_id` (Crockford base32 of 16 bytes) on every authenticated request. Every authenticated request is also accompanied by an `X-Sunrise-Device-Sig` header containing an Ed25519 detached signature over the method, the target, the `Date` header, and a hash of the request body's **canonical form**. The server validates that:

1. `device_id` exists in the account's device set and is not revoked.
2. `X-Sunrise-Device-Sig` verifies under the device's signing key.
3. The OIDC token's `https://sunrise.app/device_id` claim (URI-namespaced per RFC 7519 §4.2; issued by the IdP from the client's `claims` parameter) matches `X-Sunrise-Device` (defense in depth).

The mode is `header_sig_v2` ([ADR-0022](../11-adr/0022-device-signature-canonical-json.md)),
and its byte layout is specified in [`auth.md`](./auth.md) §Device binding
rather than left to an implementation. Two live qualifications:

- The binding is **required by default on a relay with an OIDC issuer**:
  `[auth] require_device_sig`, left unset, is on wherever an issuer is
  configured, and a request with no complete binding is refused with
  `401 AUTH_DEVICE_SIG_INVALID` before any device lookup. It is off on the
  single-tenant self-host verifier, which has no devices to tell apart and
  refuses the flag outright; there, and on a multi-tenant relay whose
  operator sets `require_device_sig = false` (which logs
  `srv.start.device_sig_optional`), a request with no `X-Sunrise-Device` is
  accepted with no device resolved. `GET /meta` publishes the policy in force
  as `device_binding_required`. A binding that *is* present is always verified in full,
  whatever the flag says — a signature that fails verification is never an
  ignored header. `POST /accounts` and `POST /devices` take a bootstrap
  exemption: a device cannot sign before it exists.
- Verification happens **after** the body is parsed, because what is signed is
  the request's canonical form rather than the octets that carried it. A
  malformed body therefore fails as a `400` before it can fail as a `401`, and
  that ordering is observable.

Clients probe via `GET /api/v1/meta`, which returns `device_binding_mode`
(`"header_sig_v2"`) and `device_binding_required` (the flag's value). v1
signatures are not accepted: nothing was deployed under the old construction,
so there is no window to support both, and supporting both would mean retaining
the raw-body access ADR-0022 exists to remove.

Implemented in `sunrise-http-sig` — shared, so the relay and the generated
client cannot disagree about it — and reached through `api/signed.rs`, whose
`Signed<T>` extractor parses and verifies in one step.

### Account

| Method | Path | Body | Returns | Status |
|---|---|---|---|---|
| POST | `/api/v1/accounts` | `AccountCreateRequest` = `{ email, identity_signing_pub, identity_dh_pub, recovery_blob, terms_at_ms }` | `201` + `AccountInfo` | implemented |
| GET | `/api/v1/accounts/me` | — | `AccountInfo` | implemented |
| PUT | `/api/v1/accounts/me/recovery_blob` | `{ recovery_blob }` | `200 { retired }` | implemented, device-bound ([ADR-0070](../11-adr/0070-a-recovery-code-survives-a-rotation-that-carries-it.md)) |
| GET | `/api/v1/accounts/me/recovery_blob` | — | `{ recovery_blob, identity_chain?, retired? }` (opaque ciphertext; useless without the offline recovery code) | implemented, behind an OIDC step-up |
| POST | `/api/v1/accounts/me/delete/initiate` | — | `202 { confirm_phrase, expires_at_ms }`: a single-use confirmation phrase (32 bytes Crockford base32, 52 chars, TTL 15 minutes) | implemented, behind an OIDC step-up |
| DELETE | `/api/v1/accounts/me` | `{ confirm_phrase }` | `202 { requested_at_ms, erase_after_ms }`; erased by the first maintenance pass after `[storage] account_delete_grace_days` (default 30) | implemented, behind an OIDC step-up |

The request shape the client fills lives in `sunrise-relay-client`
(`src/account.rs`), with the base64url encodings of its keys and blob; the
server declares its own types in `api/accounts.rs`, and the description
generated from them is what the client is generated from:

```rust
AccountCreateRequest { email, identity_signing_pub, identity_dh_pub, recovery_blob, terms_at_ms }
AccountInfo          { identity_id, email, tier, device_count, created_at_ms }
```

`AccountInfo.tier` is always the string `"free"`: `resolve_account` sets it at
provisioning (`crates/sunrise-server/src/store/accounts.rs:115-116#resolve_account`) and nothing
updates it or reads it for a decision. It is retained for wire compatibility,
not because it means anything — there are no plan tiers
([ADR-0027](../11-adr/0027-v1-self-host-first.md)).

`AccountInfo` carries a **device count**, not a `[DeviceMeta]` array, and names
the account `identity_id`; `GET /api/v1/devices` is where device metadata comes
from. `GET /api/v1/accounts/me` is implemented and, like that route, uncalled:
`bootstrap` issues the `POST` and never reads the account back, so the first
surface that shows an account is its first caller. `POST /accounts` neither chooses nor returns a new account id: the account
is already provisioned by the bearer's `(iss, sub)` (see [`auth.md`](./auth.md)
§per-request-auth), and the call attaches identity material to it. It is
idempotent by construction — `Store::set_identity` writes each field under
`COALESCE`, so a retry cannot swap the identity key. The one exception is
`recovery_blob`, which is write-once and *reports* the conflict rather than
coalescing it; see below.

**Both are built.** `Store::recovery_blob` reads the column and
`getRecoveryBlob` serves it, so a fresh device can fetch the ciphertext it must
decrypt — which is what [ADR-0024](../11-adr/0024-key-hierarchy.md)'s recovery
path depends on, since it opens identity-sealed `key_envelope` ops with the
`ID_D_priv` this blob carries. Beside the blob it serves, when the account has
them, the account's **identity chain record** (`identity_chain`, base64url) and
the **retired checks** of the blobs a replacement retired (`retired`, newest
first, each `{ check, retired_at_ms }`): what a code made before an identity
rotation needs to reach the identity in force, and what tells a retired code
from a mistyped one ([ADR-0070](../11-adr/0070-a-recovery-code-survives-a-rotation-that-carries-it.md)).
This route is where they are served because it is the one a recovering device
can call: it holds a stepped-up bearer and no device binding yet.

`replaceRecoveryBlob` (`PUT`) replaces the blob for a **registered device of the
account**: a request with no device binding is `401 AUTH_DEVICE_SIG_INVALID`
whatever `require_device_sig` says. The new blob must start with the recovery
blob's magic (kind `0x03`) and be longer than 49 bytes, or it is
`400 VALIDATION_INVALID`. The blob in place is not kept; its first 49 bytes are,
as a retired check, the newest eight per account (`store/recovery.rs`, relay
migration 0008). Re-sending the blob in place answers `{ "retired": false }` and
retires nothing. It answers `403 ACCOUNT_PENDING_DELETION` for an account whose
deletion is confirmed, and is in the `account` rate-limit group.

Two things gate it.

* **An OIDC step-up.** The bearer must carry an `auth_time` within
  `[auth] recovery_max_auth_age_secs` (default 300), and the `acr`/`amr` values
  an operator listed in `recovery_acr_values` / `recovery_amr_values`, if any.
  An ordinary bearer is refused with `403 AUTH_STEP_UP_REQUIRED` — see
  [`auth.md`](./auth.md) §Recovery for why this replaces the email OTP earlier
  revisions specified, and why it is a `403` rather than a `401`. The
  single-tenant self-host verifier is exempt: it has no IdP to ask.
* **Write-once.** `POST /accounts` refuses a `recovery_blob` that differs from
  one already stored, with `409 RECOVERY_BLOB_EXISTS`. It used to accept it,
  answer `201` and discard it under the `COALESCE` below — after which a client
  had shown its user a recovery code for a blob the relay does not hold.
  Re-sending identical bytes still succeeds, so the dropped-response retry is
  unchanged. A replacement goes through the `PUT`, never through this.

The `recovery_blob` is stored opaquely. The server validates nothing of it but the magic prefix's kind, and only on the `PUT`. On the `POST /accounts` path the blob rides the bootstrap exemption, so it is bounded only by `[server] max_body_bytes` and needs no device signature; the `PUT` needs a device binding and is bounded by the same body cap. Recovery blobs follow the uniform 5-byte magic prefix from [`../10-cross-cutting/protocol-versioning.md`](../10-cross-cutting/protocol-versioning.md) §3 — the server stores opaque bytes and does not introspect.

#### Account deletion

Two calls, both bearer + device signature and both behind the same OIDC step-up
as the recovery blob (`auth.md` §Recovery): deletion is the one act more final
than reading the blob, and a stolen session is exactly an ordinary bearer.

1. `POST /accounts/me/delete/initiate` mints a phrase, holds its BLAKE3 hash with
   a 15-minute expiry, and **returns the phrase to the caller**. Initiating
   again replaces it. Earlier revisions had the OIDC issuer relay the phrase to
   the user's verified email. No issuer offers that, and
   [`non-goals.md`](../00-product/non-goals.md) forbids this relay sending email
   itself. The email leg was never what proved who was asking. The step-up
   proves that, and it is the same resolution #56 made for the recovery blob's
   OTP. The phrase only makes the deletion a deliberate second call, so one
   retried request or client bug cannot delete an account.
2. `DELETE /accounts/me { confirm_phrase }` consumes the phrase
   (case-insensitive, single use) and marks the account. A phrase that is
   wrong, expired or already used gets `403 ACCOUNT_DELETE_PHRASE_INVALID`, and
   a wrong one leaves the live phrase usable. A repeated confirmation reports
   the first one's time and does not move the erasure.

From the mark on, the account may open no sync session, publish no op, and
init, upload or finalize no blob: each answers
`403 ACCOUNT_PENDING_DELETION`. That holds for a session opened before the mark
too. Reads and the account routes stay open. Nothing undoes the mark.

The maintenance pass erases a marked account once
`[storage] account_delete_grace_days` (default 30) have passed. In one
transaction it deletes the account row, which cascades to its devices, push
tokens, declared cursors, deletion phrase and blob tombstones. It also deletes
the account's relay frames, batches and eviction watermarks, which are keyed by
`account_h` rather than by a foreign key. After that commit it removes both blob
trees, `pending/` and `committed/`, and drops the account's channels from the
in-memory ring. An operator can erase at once with
`sunrise-server admin account delete <id> --immediately`
([`self-hosting.md`](./self-hosting.md) §Admin CLI).

#### Terms acceptance

`terms_at_ms` records when the account's holder accepted the operator's terms.
Sunrise presents no terms of its own. Sign-up belongs to the OIDC issuer
([`auth.md`](./auth.md) §Account model;
[`../00-product/non-goals.md`](../00-product/non-goals.md)), so an operator
that imposes terms presents them there, before the holder has any bearer. A
bearer is therefore the evidence of acceptance. A client with no terms surface
of its own sends the moment it publishes under that bearer. A client that shows
terms sends the moment its user accepted them. The relay keeps the first value
it receives (`COALESCE`), so a retry or a second device cannot move it.

The client supplies the value. `SunriseCore::bootstrap_account` takes it as a
parameter and never reads its own clock for it, so each client decides what
acceptance means where its product surface is. A device joining an account
that already exists should send no `POST /accounts`: it calls
`POST /api/v1/devices` alone and asserts nothing on the holder's behalf. The
Apple app's paired devices do (`register_relay_device` across the UniFFI seam),
and so does `sunrise recover` (`sunrise_relay_client::register_device`).
`sunrise bootstrap` run on a paired device still sends the `POST`, and
`COALESCE` keeps the founding device's value.

#### Account errors

| HTTP | Code | When | Retry |
|---|---|---|---|
| 400 | `VALIDATION_*` | Malformed body, missing field. | No (fix request). |
| 401 | `AUTH_TOKEN_INVALID` | OIDC token signature/issuer/audience invalid. | No. |
| 401 | `AUTH_TOKEN_EXPIRED` | Token `exp` past. | After OIDC refresh. |
| 403 | `AUTH_SIGNUP_DISABLED` | First-login attempt for unknown account when `auth.allow_signup = false`. | No. |
| 403 | `AUTH_STEP_UP_REQUIRED` | `GET /accounts/me/recovery_blob` with a bearer whose authentication is not recent or strong enough. | After a fresh OIDC authorization request (`max_age=0` / `prompt=login`), **not** after a token refresh — a refresh does not move `auth_time`. |
| 404 | `RECOVERY_BLOB_NOT_FOUND` | The account has no recovery blob. Only reachable *after* the step-up, so it is not an oracle for which accounts have one. | No. |
| 409 | `RECOVERY_BLOB_EXISTS` | `POST /accounts` offered a recovery blob differing from the stored one. | No — the stored blob stands; a replacement goes through `PUT /accounts/me/recovery_blob`. |
| 409 | `IDENTITY_CHAIN_SUPERSEDED` | `PUT /accounts/me/identity_chain` named a record that is not the one in place. | After reading the record again. |
| 404 | `IDENTITY_CHAIN_NOT_FOUND` | The account has no identity chain record pinned: it never rotated, or no device has published the rotation yet. | No. |
| 403 | `ACCOUNT_DELETE_PHRASE_INVALID` | `confirm_phrase` token consumed, expired, or never issued. | After re-running `/initiate`. |
| 403 | `ACCOUNT_PENDING_DELETION` | The account's deletion is confirmed: `POST /sync/session`, `POST /sync/ops` and every blob upload step are refused. | No. |
| 413 | `VALIDATION_PAYLOAD_TOO_LARGE` | `recovery_blob` body > 10 MiB. Body: `{ "code":"VALIDATION_PAYLOAD_TOO_LARGE", "max_bytes": 10485760 }`. | No (shrink). |

`VALIDATION_PAYLOAD_TOO_LARGE` is **not implemented**: no constant exists in
`error.rs`'s `codes` module, and the route that would emit it does not exist. An
oversized body is rejected by kynos's own `middleware::limits::BodySize`, mounted
at `[server] max_body_bytes` (default 2 MiB), which answers `413` — and, unlike
the `tower-http` layer it replaces, contributes that response to every operation
it covers in the OpenAPI description, so the API no longer rejects payloads it
claims to accept. The limit is still well below the 10 MiB cap this section
assumes.

### Identity discovery (for sharing) — NOT IMPLEMENTED

Neither route below is mounted; there is no `api/identities.rs`. Sharing
depends on discovery, and [`../11-adr/0024-key-hierarchy.md`](../11-adr/0024-key-hierarchy.md)
makes the point in the other direction: under the derived-key model there is no
unit smaller than "everything" to grant, so discovery would have had nothing to
serve even if it existed.

| Method | Path | Body | Returns | Status |
|---|---|---|---|---|
| GET | `/api/v1/identities?handle=<h>` | — | `{ identity_id, identity_pub_s, identity_pub_d, fingerprint_qr }` | **NOT IMPLEMENTED** |
| GET | `/api/v1/identities/<idn_…>` | — | as above | **NOT IMPLEMENTED** |

The user's `identity_pub_*` is signed-by-self; a hostile server substituting keys is detectable via OOB fingerprint check. (ADR-0024 replaces self-signature with identity-signed device certs, which changes what this route would have to return.)

### Devices

| Method | Path | Body | Returns |
|---|---|---|---|
| POST | `/api/v1/devices` | `{ device_pub_s, device_pub_d?, device_cert?, vault_device_id?, nickname, platform, app_version? }` | `201` + `{ device_id }` |
| DELETE | `/api/v1/devices/<dev_id>` | — | 204 (revocation; only callable by another paired device) |
| DELETE | `/api/v1/devices/by-vault-id/<vault_dev_id>` | — | 204 (the same revocation, addressed by the id the vault knows the device by; a device-signed request records the signer as the revoker) |
| POST | `/api/v1/devices/by-vault-id/<vault_dev_id>/reinstate` | — | 204 (undoes that revocation; only the recorded revoker, device-signed — see [Reinstatement](#reinstatement-only-on-the-revokers-word)) |
| POST | `/api/v1/devices/standing` | `{ vault_device_ids: […] }`, 256 at most | `{ devices: [{ vault_device_id, standing }] }`, `standing` one of `active`, `revoked`, `unknown` — see [A revocation told again](#a-revocation-told-again) |
| POST | `/api/v1/devices/by-vault-id/<vault_dev_id>/revocation` | `{ device_pub_s?, revoked_by, revoked_at_ms, stream_id, device_id, seen_seq }` | `{ revoked }` (tells of a revocation another device made — see [A revocation told again](#a-revocation-told-again)) |
| GET | `/api/v1/devices` | — | `[DeviceMeta]` |
| PUT | `/api/v1/devices/me/nickname` | `DeviceRenameRequest` = `{ nickname }` | 204 (renames the signing device; device-signed only — see [Renaming a device](#renaming-a-device)) |
| POST | `/api/v1/devices/push-tokens` | `PushRegistration` = `{ device_id, platform, token }` | `200` + `{ "registered": true }` |

The push-token route takes the device id **in the body**, not in the path: it is
`POST /api/v1/devices/push-tokens`, and `PushRegistration.device_id` (26
Crockford base-32 characters; the alias `device_id_hex` is still parsed) is
validated against the caller's own account by `Store::active_device` before the
token is stored. A device id the caller does not own — or one it owns but has
revoked — is a `403 AUTH_DEVICE_NOT_OWNER`, so ownership and revocation are
settled in one lookup. `platform` is the `PushPlatform` enum (`apns` / `fcm` /
`webpush`), not a free-form `provider` string.

**One of these routes has no caller in this workspace.** `GET /api/v1/devices`
is expressible by the generated relay client, and `sunrise-relay-client`'s
`bootstrap` does not issue it; nothing else reaches for it either. It is not
dead weight. The device list is what a device-management surface reads —
[#144](https://github.com/justin13888/Sunrise/issues/144) and
[#160](https://github.com/justin13888/Sunrise/issues/160) both want one, and
[#170](https://github.com/justin13888/Sunrise/issues/170) wants somewhere on the
Apple clients to keep the relay device id such a list is keyed by. Whoever adds
a caller signs it: every route here takes a signed extractor.
`POST /api/v1/devices/push-tokens` is called by
`sunrise_relay_client::register_push_token`, which the iOS app reaches through
`SunriseCore::register_push_token`
([#367](https://github.com/justin13888/Sunrise/issues/367)); it signs the
canonical body with `sunrise_http_sig::sign_with`, the pattern for a signed
route reached through the generated client, as
`SseTransport::with_device_signer` is for one reached through the sync
transport.

`POST /api/v1/devices` validates `device_pub_s` as a parseable Ed25519 key,
`nickname` as 1..=64 bytes, `platform` against the six-value list in
`DeviceMeta`, and `vault_device_id` — when present — as 26 Crockford base-32
characters; each failure is a `400 VALIDATION_INVALID`. It rides the bootstrap
exemption, because the device it registers cannot have signed the request.

Because a bearer alone reaches it, it refuses a `device_pub_s` or a
`vault_device_id` that a **revoked** row of the same account carries, with
`403 DEVICE_REVOKED_REGISTER`, and writes nothing
([#1300](https://github.com/justin13888/Sunrise/issues/1300)). Without that a
revoked device still holding a bearer would register its own key again and
sign under the fresh row, and the revocation would no longer hold at the relay.
Either field is enough: a fresh key under a revoked vault id is the same device
trying again. The way back is the revoker's reinstatement (below), which leaves
no revoked row behind, or pairing again, which mints a new key and vault id. A
row revoked by the relay-id route or by an unsigned request has no recorded
revoker, so for that device pairing again is the only way back. Another
account's rows are not consulted. The refusal binds the revoked key and vault
id, not the bearer: the relay never verifies `device_cert`, so a revoked device
still holding a bearer can register a freshly generated key under a fresh vault
id and sign under that active row, for as long as it can present a bearer the
relay accepts.

#### Two names for one device, and why the second exists

`device_id` is a ULID the relay mints at registration and returns to the device
that registered. Nothing carries it any further: a vault knows its **own**
relay id and no peer's, because a peer's arrives at the relay and never travels
back through the op stream.

What a vault holds for a peer is the peer's 16-byte **vault** device id — the id
a `device_revoke` op names, the id in every op envelope's cleartext routing
header. So a revocation, expressed by the only name the revoking device has,
had no route to send it to until `DELETE /api/v1/devices/by-vault-id/<id>`
existed ([#80](https://github.com/justin13888/Sunrise/issues/80)); the
device-id route was unreachable in principle rather than merely uncalled.

`vault_device_id` is optional on registration and nullable on `DeviceMeta`,
because it is additive to a shipped route. A device that registered without it
**cannot be revoked at the relay at all** — there is nothing on its row to
match, and the `by-vault-id` route answers `404` while that device goes on
authenticating. Clients treat that `404` as the warning it is rather than as
success.

What this tells the relay that it did not already know is a **binding**, not a
new identifier. The vault device id is already cleartext in every op envelope
and already stored in `relay_frame_heads`; the relay could already observe, at
upload time, that a signed request from device row *Y* carried envelopes headed
*X*. This makes that join durable and explicit rather than derivable, which is
the honest cost of making a revocation expressible, and it is confined to
material the relay handles already. See
[`../01-architecture/trust-and-server-role.md`](../01-architecture/trust-and-server-role.md).

#### Revocation is a soft delete

Revocation does **not** delete a row. `Store::revoke_device` (and its Postgres
twin) runs one transaction that sets `revoked = 1, revoked_at_ms = <now>` on
the matching row and deletes that device's `push_tokens` entries. The device row
survives on purpose: `DeviceMeta.revoked` and `revoked_at_ms` are part of the
`GET /api/v1/devices` contract, so a listing has to be able to report a device
as revoked rather than as absent.

Three consequences are observable and tested:

- **A device cannot revoke itself, by either of its names.** `api/devices.rs`
  refuses a `DELETE` whose target is the caller's own bound device with
  `403 AUTH_DEVICE_NOT_OWNER`, and reads the same rule off `vault_device_id` on
  the `by-vault-id` route — a second name for one row is otherwise a way round
  the first rule.
  A device that can revoke itself is a device a thief can use to erase the
  evidence; signing out locally is a key wipe, not a server call.
- **The `by-vault-id` route revokes *every* active row carrying that vault id**,
  not one. A device re-registering is a second row rather than an error (it is
  what lets a client run the bootstrap on every start) until it is revoked,
  when registration refuses it, and every one of those
  rows is the device the caller means; revoking one and leaving the rest would
  leave the device authenticating under a row its owner cannot name.
- **Revoking twice is a `404 DEVICE_NOT_FOUND`**, because the `UPDATE` is
  guarded by `revoked = 0` and a zero-row update maps to `StoreError::NotFound`.
  Revoking another account's device lands in the same place — the account id is
  in the `WHERE` clause, not in a comparison afterwards.
- **The effect is immediate for REST.** One connection behind a mutex means the
  update is visible to the very next request; `active_device` filters revoked
  rows, so the device stops authenticating at once. There is no 5 s
  connection-affinity window and no cache to expire — an earlier draft of this
  document asked clients to tolerate one, and nothing in the code produces it.
  For the `/sync` session, see [`auth.md`](./auth.md) §device-binding.

#### Reinstatement only on the revoker's word

A revocation withdrawn in the vault ([ADR-0056](../11-adr/0056-a-revocation-is-withdrawn-only-by-its-author.md)
§5) has a relay half, and this is it.

- **The revoke records its signer.** A device-signed `DELETE
  /api/v1/devices/by-vault-id/<id>` writes the signing device's Ed25519 key
  (`device_pub_s`) into `devices.revoked_by_key` on every row it revokes. The
  key and not the relay's row id, because a client re-registers on every start
  and gets a new row id each time while its key stays, and because only the
  holder of the private key can sign as it. An unsigned revoke, and every row
  revoked before migration 0009 added the column, records nobody.
- **`POST /api/v1/devices/by-vault-id/<id>/reinstate` accepts only that
  device, and only signed.** It sets `revoked = 0` on the rows whose
  `revoked_by_key` is the key that signed the request, and clears
  `revoked_at_ms` and `revoked_by_key`, so a later revoke records its own
  author. Any other caller — another device on
  the account, or an unsigned request — gets `403 DEVICE_NOT_REVOKER`. Letting
  any account device reinstate any other would be the third-party un-revoke
  ADR-0056 §3 rejects.
- **It must be signed after the revoke.** The revoke records the `Date` it
  was signed under in `devices.revoked_signed_at_ms`, and a reinstatement is
  accepted only where its own signed `Date` is strictly later, both on the
  revoker's clock. `header_sig_v2` has no nonce, so without this a captured
  reinstatement could be replayed inside the ±300 s window to undo a revoke
  made after it. A reinstatement that is not later changes nothing and gets
  `409 DEVICE_REINSTATE_PREDATES_REVOKE`. A genuine one signed in the
  revoke's own second succeeds when signed again.
- **It is idempotent.** Where no row was revoked by the caller and one carrying
  the id is already active, the answer is `204`, so a client that lost the
  first reply retries until it hears one. `sunrise_devices_reinstate_total`
  counts only the call that changed a row.
- **Push tokens are not restored.** The revocation deleted them; the device
  registers them again on its next session.

#### A revocation told again

A relay put back from a backup has forgotten the revocations made since. The devices
have not, and the first one that connects tells it
([ADR-0086](../11-adr/0086-a-device-gives-a-relay-back-what-it-lost.md) §6,
`crates/sunrise-server/src/api/standing.rs`).

- **`POST /api/v1/devices/standing` changes nothing.** `active` means that a row
  carrying the id is served, `revoked` that every such row is revoked, `unknown` that
  there is none.
- **The revocation is told for the device that made it.** `revoked_by` is that
  device's signing key and `revoked_at_ms` its time, and both are recorded as a
  `DELETE` signed by it would have recorded them. Any device of the account may
  call it, and must sign it where it must sign a `DELETE`, but not about itself (`403 AUTH_DEVICE_NOT_OWNER`).
- **It gives way to a withdrawal.** `device_id` and `stream_id` name the revoking
  device as the op log does, and `seen_seq` is how far the caller has applied its ops
  there with none missing. Where the relay's log has a later one, nothing changes and
  the answer is `{ "revoked": false }`: the caller reads on and asks again. Only an op
  signed by `revoked_by` counts, or the number of one that retention deleted, and
  nothing is held against a caller that is that device itself. `device_id` has to be
  the id derived from `revoked_by` (`400` otherwise). The relay logs each such answer
  as `srv.device.revocation_behind`.
- **It is idempotent.** Rows that are revoked already keep the revoker recorded on
  them.
- **A device with no row gets a revoked one**, if `device_pub_s` is given, so that it
  cannot register ([ADR-0056](../11-adr/0056-a-revocation-is-withdrawn-only-by-its-author.md)
  §5). Without it the answer is `404 DEVICE_NOT_FOUND`.

#### Renaming a device

A device registers under the name its own `DeviceCert` carries, and
`Command::RenameDevice` re-issues that cert under a new one. The account's
device lists follow the cert by sync; `PUT /api/v1/devices/me/nickname` is how
the relay's label follows it too
([#1401](https://github.com/justin13888/Sunrise/issues/1401)).

- **Only the signing device is renamed.** The route takes a signed body and
  no device id: the device renamed is the one whose `header_sig_v2` verified,
  so no request can aim it at another device. An unsigned request has no
  device to rename and is a `403 AUTH_DEVICE_NOT_OWNER`; a revoked device
  cannot sign at all and gets the `401` every revoked signer gets.
- **Every active row carrying the signing key is renamed.** A device that
  registered again is a second row, and each is this device. Revoked rows
  keep the name they were revoked under.
- `nickname` is held to registration's rule, 1..=64 bytes and not blank; a
  failure is a `400 VALIDATION_INVALID` and writes nothing.
- Idempotent: the name the relay already holds is a `204` like any other, so
  a client sends it whenever it is unsure the relay heard.
  `sunrise_devices_rename_total` counts accepted requests.

The caller is `sunrise_relay_client::rename_device`. The Apple clients reach it
through `SunriseCore`: `rename_device` sends the new name in the background
once `start_sync` has named a relay, every `start_sync` sends it again so a
rename made offline lands on the next session, and `rename_relay_device` sends
it and waits for the answer.

#### `DeviceMeta` schema

```cddl
DeviceMeta = {
  device_id:       tstr,        ; Crockford base32 of 16 bytes; the relay's own ULID
  vault_device_id: tstr / null, ; Crockford base32 of 16 bytes; the id the vault knows it by
  nickname:        tstr,        ; user-set; ≤ 64 bytes; default = platform default ("MacBook Air", etc.)
  platform:       "ios" / "android" / "macos" / "windows" / "linux" / "web",
  app_version:    tstr / null,  ; e.g. "1.4.2"; client-reported, absent by default
  created_at_ms:   uint,
  last_seen_at_ms: uint,
  revoked:         bool,
  revoked_at_ms:   uint / null,
}
```

#### Device errors

| HTTP | Code | When | Retry |
|---|---|---|---|
| 400 | `VALIDATION_*` | Bad CBOR, wrong field type, invalid `device_pub_*`. | No. |
| 401 | `AUTH_TOKEN_INVALID` / `AUTH_TOKEN_EXPIRED` | See Account errors. | See Account errors. |
| 403 | `AUTH_DEVICE_NOT_OWNER` | Caller is not a paired device of the account; the `DELETE` target is the caller itself; a rename is unsigned; an op in a published batch names another device than the one that signed the request; or a push registration names a device the account does not actively own. | No. |
| 401 | `AUTH_DEVICE_SIG_INVALID` | The caller **is** an active device of this account and its `header_sig_v2` binding still did not check out: an unverifiable `X-Sunrise-Device-Sig`, no `Date` header alongside it, or a `Date` outside ±300 s. Also returned, before any device lookup, when `require_device_sig` is set and the caller did not present a **complete** binding — `X-Sunrise-Device` and `X-Sunrise-Device-Sig` are read together, so either one missing takes this path, not only both — which `GET /meta`'s `device_binding_required` already advertises. | No — re-sign with a correct clock. Never refresh the bearer; it was not the problem. |
| 401 | `AUTH_TOKEN_INVALID` | `X-Sunrise-Device` names a device that is **not** an active row on this account, or the token's own `device_id` claim disagrees with it. Deliberately the same answer a bad bearer gets: a finer code here would tell an unauthenticated caller which devices an account has. | No. |
| 404 | `DEVICE_NOT_FOUND` | `<dev_id>` does not match any **active** device on this account — including a device already revoked. For `by-vault-id`, also a device that registered before it sent a `vault_device_id`, which is **still accepted by this relay**: the `404` is not a statement that the device is refused. For `reinstate`, no row on this account carries the vault id, revoked or not. For `revocation`, the same, and the device's key was not given. For a rename, the signing device was revoked between its signature verifying and the write. | No. |
| 403 | `DEVICE_NOT_REVOKER` | A `reinstate` from a caller that is not the device recorded as the revoker: another device revoked it, the revoke was unsigned or predates the record, or the reinstatement itself is unsigned. | No — the device is readmitted only by pairing it again. |
| 403 | `DEVICE_REVOKED_REGISTER` | A `POST /api/v1/devices` whose `device_pub_s` or `vault_device_id` a revoked device of the same account carries. Nothing was written. | No — the device comes back only when its revoker reinstates it, or by pairing again. |
| 409 | `DEVICE_REINSTATE_PREDATES_REVOKE` | A `reinstate` from the recorded revoker whose signed `Date` is not later than the `Date` its revoke was signed under: a replayed reinstatement captured before the device was revoked again, or a genuine one signed in the revoke's own second. Nothing changed. | Yes — sign it again; a genuine request succeeds once its `Date` passes the revoke's. |

### Blobs

Two-phase commit. The blob id is not minted at `init` — it cannot be, because
it is the **content address** of bytes the server has not seen yet.

| Method | Path | Body | Returns |
|---|---|---|---|
| POST | `/api/v1/blobs/init` | `{ stream_id, chunk_count, size_bytes }` | `{ upload_id, chunk_urls: […] }` |
| PUT | `/api/v1/blobs/<upload_id>/<i>` | raw ciphertext chunk | 204 |
| POST | `/api/v1/blobs/finalize` | `{ upload_id, content_hash, chunk_hashes }` | `{ blob_id, size_bytes, chunk_count }` |
| GET | `/api/v1/blobs/uploads/<upload_id>` | — | `{ held_chunks: […] }`, the indexes of the chunks an open upload holds |
| GET | `/api/v1/blobs/<blob_id>/chunks/<i>` | — | one chunk's ciphertext, `application/octet-stream` |
| GET | `/api/v1/blobs/<blob_id>` | — | the concatenated ciphertext, `application/octet-stream`; for `core-v0.2.0` clients only |
| DELETE | `/api/v1/blobs/<blob_id>` | `{ stream_id, device_id, seq, removed_for_ms, period_over }` | `202 { period_ends_in_ms, held, collected }`; a tombstone, collected later (below) |
| POST | `/api/v1/blobs/<blob_id>/restore` | — | `{ held, erased }`; the removal is called off |
| POST | `/api/v1/blobs/missing` | `{ blob_ids: […] }`, 128 at most | `{ missing: […] }`, those the relay does not hold for this account ([ADR-0086](../11-adr/0086-a-device-gives-a-relay-back-what-it-lost.md) §7); it calls no removal off |
| POST | `/api/v1/blobs/told` | `{ as_of_ms }`, or `null` in it | `{ now_ms }`; this device has told of every restore it made up to `as_of_ms` |

Every route is authenticated and device-bound like the rest of the REST API —
`api/blobs/` takes a signed extractor on all of them — `Signed` for a JSON body, `SignedBinary` for the raw chunk `PUT`, `SignedParts` where there is no body — so the bearer, the binding and the body are verified before a handler sees the value. `init`
answers `200`, a chunk `PUT` answers `204`, and `finalize` answers `200`.
Alongside the hash checks, `init` and `finalize` enforce
`1 <= chunk_count <= 4096`, `1 <= chunk_bytes <= 1 MiB`, and a
100 MB per-attachment ceiling from
[`../02-domain/attachments.md`](../02-domain/attachments.md) §Size policy.

`chunk_hashes` is an array of `BLAKE3(ciphertext_chunk)` as 64 lowercase hex
characters, one per chunk, in order; its length — not `init`'s advisory
`chunk_count` — is what `finalize` treats as the chunk count. `content_hash`
is `BLAKE3` of the concatenation, same encoding. Finalize re-hashes what is
actually on disk and compares: the client's hashes are a claim, and this is the
check. No `plaintext_hash` exists server-side; that's a client-only construct.

`blob_id` is `blb_` followed by the first 16 bytes of `content_hash` in
lowercase hex. Identical ciphertext therefore converges on one stored copy.

Blob payloads are stored as opaque bytes — the magic prefix from
[`../10-cross-cutting/protocol-versioning.md`](../10-cross-cutting/protocol-versioning.md) §3
is enforced by clients, not the server.

Storage is rooted **per account**. Content addressing across accounts would be
a cross-tenant read primitive — one account naming another's blob by its hash
— so a `GET` for a blob this account has not committed is a 404 whether or not
some other account holds those bytes.

Self-host writes chunks to the local filesystem and returns relative
`chunk_urls` of the form `/api/v1/blobs/<upload_id>/<i>`, which the `PUT`
handler serves — this is the built path, and `upload_id` is `up_` followed by 16
random bytes in lowercase hex. A managed deployment would substitute presigned
URLs (upload URLs expiring 1 hour after issuance, download URLs 24 hours);
**no presigned-URL path is implemented**, and there is no object store to sign
against.

The commit order is load-bearing and is not the outbox pattern
[`relay-and-blob-storage.md`](./relay-and-blob-storage.md) describes: `finalize`
re-reads every pending chunk, checks each against the client's per-chunk BLAKE3
and the concatenation against `content_hash`, writes the chunks under the
content address, and writes the **manifest last**. A reader that finds no
manifest sees no blob, so a crash mid-commit leaves an invisible partial rather
than a short read. It holds one chunk in memory at a time: the chunks are read
once to check them and once more, checked again, to copy them.

**Both directions resume.** An upload that was cut off asks
`GET /blobs/uploads/<upload_id>` which chunks arrived and sends the rest. An
upload that is no longer open is the chunk `PUT`'s `404 SYNC_OP_INVALID`: it was
swept, or it was finalized and the answer was lost, which
`POST /blobs/<blob_id>/restore` tells apart. A download asks for the chunks it
does not hold. An index past the last chunk is `404 BLOB_CHUNK_MISSING` and a
blob that is gone is `404 BLOB_NOT_FOUND`, so a reader never told the chunk
count knows the end from a loss.

**The whole-blob `GET` stays for one released client.** `core-v0.2.0`, the
oldest build the relay supports, reads attachments, snapshots and key bundles
through it and knows no other route, so removing it would leave that release
unable to open a file or join a stream. It is no way around the chunk route: it
streams one chunk at a time, checks the account and the grant alike, and charges
the whole size to the same budget before the first byte. It cannot resume. No
later client calls it, and it goes when that release is no longer supported.

**The client is `sunrise_sync::Transport`'s blob methods**, implemented by
`SseTransport` and driven by `sunrise_core::sync_driver` out of the
`blob_uploads` queue; `crates/sunrise-core/src/blob_upload.rs` records where the
upload is driven from and what a retry re-uses, and `blob_sync.rs` every bound
on a pass.

All of them go through the generated relay client
([#774](https://github.com/justin13888/Sunrise/issues/774)):
`SseTransport` calls `sunrise_relay_client::api::Client` with the bearer, the
base URL and the device binding the sync session already holds
(`crates/sunrise-sync/src/sse/blobs.rs`). The generated client has carried the
chunk `PUT` and the blob `GET` since spargen 0.5 accepted the empty Schema
Object kynos describes a raw binary body with. The transport's bounds still
apply: a fetched chunk is read under its own cap and idle deadline and a
refusal under a document's, through `sunrise_relay_client::bounded`
([ADR-0023](../11-adr/0023-sse-sync-transport.md) §Amendment 2026-11).

**Deletion is a tombstone, not an unlink.**
`DELETE /api/v1/blobs/<blob_id>` names the op that removed the blob by its
cleartext routing head: the stream it was published in, the publishing device,
and its `seq`. These are the fields the relay already reads off every op.
`removed_for_ms` is how long ago the device knows that to have been, and
`period_over` whether 30 days have passed by its own clock.

The first request marks the blob and starts the period, less `removed_for_ms`. A
later one naming the same op keeps the earlier start, and one naming another op
starts the period again: the blob was restored in between. The ciphertext stays
readable. The answer is in durations, so that no clock is compared with another:
how long the period still runs, whether the relay holds the blob, and whether it
has collected it. A blob the relay does not hold is marked and answered the same
way, because its uploader may be on the way.

A request made once the period is over **confirms** the removal, if `period_over`
is true and no other device in use is outstanding. A device is in use while it is
unrevoked and has declared a cursor in the last 60 days. It is outstanding until
it has said, as of a moment after the period ended, that it told of every restore
it made, and has declared that it applied the op. Cursors come with `POST
/sync/subscribe`, the other with `POST /blobs/told`. A request no device signed has
nobody to excuse and nobody to wait for by name, so it confirms 30 days later
than a signed one.

The maintenance pass collects a blob an hour after its removal was confirmed. It
takes the blob first, in one statement, then deletes the bytes, and keeps the
tombstone, which is how the relay can say later that it had the blob and let it
go. A deletion that follows is marked and confirmed like the first before it is
answered `collected`: a device may still have a copy, restored and deleted again,
and keeps it until then.
[`../02-domain/attachments.md`](../02-domain/attachments.md) §Deletion says why
each step is there.

`POST /api/v1/blobs/<blob_id>/restore` calls a removal off until the moment the
pass takes the blob. It answers `200` for every blob: `held` when the relay has
it, `erased` when it has let it go, and neither when it never arrived. A device
that still holds the chunks uploads them again unless `held`. Finalizing the same
ciphertext also calls the removal off, and answers a retryable `503` for the
moment in which a pass is deleting the old copy. The relay keeps the time of the
last restore for as long as the period, and starts no later removal of that blob
before it: a device that has not heard of the restore can ask again for the
deletion it undid, and must not have it confirmed at once.

`POST /api/v1/blobs/told` is how a device is heard from. A declared cursor would
not do: a session can end after the relay has read it and before the device has
sent the restore it made while it was away. The device sends the request twice.
With `as_of_ms: null` it only asks for `now_ms`. It then checks that no op waits
to be sent and that every blob it restored was answered for, and if so names that
time in the second request. The relay records the smaller of that and its own
time, and never moves it back. It accepts the request from a caller no device
signed for, and records nothing.

**An older relay** knows neither the two new fields nor this answer and refuses
the request with a `400`, and `POST /blobs/told` with a `404`. The client then
keeps the file and asks again later, and says in its sync status that the relay
is too old, so a relay is updated before the apps. **An older client** never
sends `POST /blobs/told`, so the relay keeps every removed file while one is in
use.

#### Blob errors

| HTTP | Code | When | Retry |
|---|---|---|---|
| 400 | `VALIDATION_INVALID` | Malformed body, out-of-range `chunk_count`, a chunk outside 1..=1 MiB, or a path segment that is not a well-formed `up_`/`blb_` id. | No (fix request). |
| 400 | `BLOB_HASH_MISMATCH` | A chunk's ciphertext BLAKE3, or the concatenation's, disagrees with the supplied hash. | No (re-upload). |
| 401 | `AUTH_TOKEN_INVALID` | Missing or unverifiable bearer. | After OIDC refresh. |
| 409 | `BLOB_CHUNK_MISSING` | `finalize` names a chunk that was never uploaded. | After uploading it. |
| 404 | `BLOB_CHUNK_MISSING` | A chunk read past the blob's last chunk. | No. |
| 404 | `BLOB_NOT_FOUND` | No committed blob under that id **for this account**, on a fetch. | No. |
| 404 | `SYNC_OP_INVALID` | A chunk `PUT` or an upload status under a well-formed upload id that is not open **for this account**: `init` never handed it out, or it was finalized or swept. Nothing is stored. | No: the client drops the id and reserves a new one with `init`. |
| 403 | `ACCOUNT_PENDING_DELETION` | `init`, a chunk `PUT` or `finalize` for an account whose deletion is confirmed. | No. |
| 413 | `VALIDATION_PAYLOAD_TOO_LARGE` | Body over `max_body_bytes`. | No (shrink). |

### Stream snapshots

Each stream's latest snapshot record, pinned
([ADR-0068](../11-adr/0068-a-streams-snapshot-travels-as-a-pinned-blob.md)).
A record (ADR-0059 §4) is what a device past the relay's op retention, or a new
device joining an old account, catches up from. It outgrows a 4 MiB frame past
a few thousand tasks, so it travels as a blob: the compactor uploads it through
the three blob steps above and then pins it here.

| Method | Path | Body | Returns |
|---|---|---|---|
| PUT | `/api/v1/snapshots/<stream_id>?replaces=` | `{ blob_id }` | `200 { stream_id, blob_id, size_bytes, published_at_ms }` |
| GET | `/api/v1/snapshots/<stream_id>` | — | `200 { stream_id, blob_id, size_bytes, published_at_ms }`, or `404` |

`stream_id` is 32 lowercase hex characters. Both routes are signed like the
blob routes (`Signed` for the `PUT`, `SignedParts` for the `GET`) and are in
the `blob` rate-limit group. Implemented in `api/snapshots.rs`, over
`store/snapshots.rs` (relay migration 0006).

- **One per stream, the last one pinned.** The relay cannot order two records
  it cannot open, so the publisher does: `replaces` is the `blob_id` of the pin
  it last read, or `none` when it read none. Any other pin in place is
  `409 SNAPSHOT_SUPERSEDED` and nothing is written; the publisher reads again.
  Without `replaces`, which a client from before it does not send, the pin
  replaces whatever is there. It is a query, signed with the path, because a
  relay from before it refuses a body field it does not know and ignores a
  query. After a replacement the relay deletes the
  blob the old pin named, unless another of the account's pins names it. Pins
  are not touched by op retention, and go only with the account. The
  maintenance pass never collects a pinned blob, even one with a tombstone.
- **The blob must be a committed snapshot record of this account.** A blob
  this account has not committed is the fetch route's `404 BLOB_NOT_FOUND`.
  The relay reads the blob's cleartext magic prefix and refuses any kind but
  the snapshot record's (`0x04`) with `400 VALIDATION_INVALID`, so a replaced
  pin can never delete an attachment. It reads nothing else of the record.
- **A stream with no pin** is `404 BLOB_NOT_FOUND`, the same answer an account
  that is not the caller's gets.
- `PUT` answers `403 ACCOUNT_PENDING_DELETION` for an account whose deletion is
  confirmed, like the upload steps.

The client is `sunrise_sync::Transport::snapshot_latest` and
`Transport::snapshot_pin`, implemented by `SseTransport` and driven by
`crates/sunrise-core/src/snapshot_sync.rs`.

### Key bundle

The account's key bundle, pinned
([ADR-0069](../11-adr/0069-the-accounts-keys-travel-as-an-identity-sealed-bundle.md)).
A bundle is every Stream key a device may write under, sealed to the account
identity's `ID_D_pub` and signed by the device that published it. A device
restored from the recovery code holds the identity and no Stream key, and the
identity-addressed `key_envelope` ops that used to be its only source of keys
are trimmed with the rest of the op log. The bundle travels as a snapshot
record does: through the three blob steps, then pinned here.

| Method | Path | Body | Returns |
|---|---|---|---|
| PUT | `/api/v1/accounts/me/key_bundle` | `{ blob_id, manifest_digest, replaces? }` | `200 { blob_id, size_bytes, manifest_digest, published_at_ms }` |
| GET | `/api/v1/accounts/me/key_bundle` | — | `200 { blob_id, size_bytes, manifest_digest, published_at_ms }`, or `404` |

Both routes are signed like the blob routes (`Signed` for the `PUT`,
`SignedParts` for the `GET`), need no step-up (the bundle opens under
`ID_D_priv`, not under anything a guess can reach), and are in the `blob`
rate-limit group. Implemented in `api/key_bundle.rs`, over
`store/key_bundles.rs` (relay migration 0007).

- **One per account, replaced only by a publisher that read it.** `replaces`
  is the `blob_id` of the pin the publisher last read, absent or `null` when
  it read none. Any other pin in place is `409 KEY_BUNDLE_SUPERSEDED` and
  nothing is written; the publisher reads again. After a replacement the relay
  deletes the blob the old pin named. Pins are not touched by op retention and
  go only with the account; maintenance never collects a pinned blob.
- **The blob must be a committed key bundle of this account.** As for a
  snapshot pin, the relay reads only the cleartext magic prefix and refuses any
  kind but the key bundle's (`0x08`) with `400 VALIDATION_INVALID`.
- **`manifest_digest`** is 64 lowercase hex characters, the publisher's digest
  of the bundle's cleartext manifest. The relay cannot check it and only hands
  it back, so a device can tell an unchanged bundle without fetching it.
- **No pin** is `404 BLOB_NOT_FOUND`.
- `PUT` answers `403 ACCOUNT_PENDING_DELETION` for an account whose deletion is
  confirmed.

The client is `sunrise_sync::Transport::key_bundle_latest` and
`Transport::key_bundle_pin`, implemented by `SseTransport` and driven by
`crates/sunrise-core/src/key_bundle_sync.rs`.

### Identity chain

The account's identity chain record, pinned
([ADR-0070](../11-adr/0070-a-recovery-code-survives-a-rotation-that-carries-it.md)).
A recovery code opens the identity it was sealed under; after an identity
rotation, what leads from it to the identity in force is the transitions, which
travel as vault-meta ops and are trimmed. The record is those links: each
transition's signed body and both signatures, the fold's ranking inputs, and
the carry share sealed to the identity before it, or `null`. It carries no
roster. Magic kind `0x09`; the format is
[`../03-crypto/data-encryption-format.md`](../03-crypto/data-encryption-format.md)
§Identity chain record.

| Method | Path | Body | Returns |
|---|---|---|---|
| PUT | `/api/v1/accounts/me/identity_chain` | `{ chain, replaces? }` | `200 { chain, digest, published_at_ms }` |
| GET | `/api/v1/accounts/me/identity_chain` | — | `200 { chain, digest, published_at_ms }`, or `404 IDENTITY_CHAIN_NOT_FOUND` |

Signed like the key bundle routes, no step-up, `blob` rate-limit group.
Implemented in `api/identity_chain.rs`, over `store/recovery.rs` (relay
migration 0008).

- **One per account, replaced only by a publisher that read it.** `replaces`
  is the BLAKE3 digest (64 lowercase hex) of the record the publisher last read,
  absent or `null` when it read none; `digest` is the relay's BLAKE3 of the
  record it holds. Anything else in place is `409 IDENTITY_CHAIN_SUPERSEDED`.
- **The record must be one.** The relay reads its magic prefix and refuses any
  kind but `0x09`, or a record over 2 MiB, with `400 VALIDATION_INVALID`.
- `PUT` answers `403 ACCOUNT_PENDING_DELETION` for an account whose deletion is
  confirmed. The record goes with the account.

The client is `sunrise_sync::Transport::identity_chain_latest` and
`Transport::identity_chain_pin`, implemented by `SseTransport` and driven by
`crates/sunrise-core/src/identity_chain_sync.rs`; a recovery reads the record
from `getRecoveryBlob` instead.

### Viewer grants (sharing, the relay half)

How a second account reads one of an owner's Streams
([ADR-0074](../11-adr/0074-a-viewer-reads-a-shared-stream-through-a-relay-grant.md)).
The grant is the relay's routing record and nothing more: the Stream key
reaches the recipient HPKE-sealed to its identity, beside the claim token, and
the relay holds neither.

| Method | Path | Body | Returns |
|---|---|---|---|
| POST | `/api/v1/sync/grants` | `{ stream_id, claim, expires_at_ms? }` | `201 { grant_id, stream_id, expires_at_ms?, created_ms }` |
| POST | `/api/v1/sync/grants/claim` | `{ claim }` | `200 { grant_id, stream_id, expires_at_ms?, created_ms, claimed_ms }`, or `404 RELAY_GRANT_REVOKED` |
| GET | `/api/v1/sync/grants` | — | `200 { owned: [grant…], held: [grant…] }` |
| DELETE | `/api/v1/sync/grants/{grant_id}` | — | `204`, or `404 RELAY_GRANT_REVOKED` |

- `claim` is 32 random bytes the owner's device draws, as 64 lowercase hex
  characters. The relay stores only its BLAKE3 under
  `sunrise.relay.viewer_grant.claim.v1`. The first account other than the
  owner to present it is bound as the recipient and answered again on a later
  claim; the owner, any other account, an unknown token and an expired grant
  all get the same `404`.
- Registering the same token again for the same Stream and expiry answers the
  grant it made (`201`); a token another grant holds is `409`, and so is an
  owner already holding 256 grants that have not expired. Registering first
  deletes the owner's expired grants.
- `DELETE` is the owner withdrawing or the recipient declining. A third account
  gets `404`.
- A session reads the Stream by naming the grant in its subscription:
  `POST /api/v1/sync/subscribe` with `{ stream_id, grant, cursors }`. The grant
  must be claimed by the caller's account, name that Stream, and not have
  expired, or the subscribe is `403 RELAY_GRANT_REVOKED`; `GET /sync/events`
  checks again on open and on every `device_recheck_ms` tick, and closes the
  stream with `RELAY_GRANT_REVOKED` once the grant is gone. Publishing is
  unchanged and always lands in the caller's own channel, so a viewer cannot
  write.
- The owner's pinned snapshot and blobs are read with the same grant as a
  query: `GET /api/v1/snapshots/{stream_id}?grant=…` answers the owner's pin
  for that Stream, and `GET /api/v1/blobs/{blob_id}?grant=…` the owner's blob.
  A grant not in force for the caller is `403 RELAY_GRANT_REVOKED` on either,
  checked before anything of the owner's is read; the snapshot read also
  requires the grant to name the path's Stream. The query is part of the
  signed target.
- A fresh batch the owner publishes to the Stream also queues a push wake for
  every account holding a grant in force on it, so a viewer's devices with no
  stream open are woken as the owner's are.

Account-level rate-limit group. Implemented in `api/sync/grants.rs`, over
`store/viewer_grants.rs` (relay migration 0010, Postgres 0004). No client
drives it yet ([#1320](https://github.com/justin13888/Sunrise/issues/1320)).

The `/api/v1/shares/*` routes earlier revisions of this page specified were
never built; ADR-0074 replaces them.

### Pairing rendezvous

Where two devices meet to run the pairing handshake
([`../03-crypto/pairing-and-onboarding.md`](../03-crypto/pairing-and-onboarding.md)
§Relay framing for Noise), so nobody copies the six messages between screens.
Served by `crates/sunrise-server/src/api/pairing.rs`. Bearer only: the device
being added holds no device key yet, so these take the bootstrap exemption, and
a binding that is supplied is still verified.

| Method | Path | Body | Returns |
|---|---|---|---|
| POST | `/api/v1/pairing/send` | `{ pair_id, role, index, message }` | `200 { sent, expires_at_ms, code? }` |
| POST | `/api/v1/pairing/receive` | `{ pair_id, role, after }` | `200 { messages, expires_at_ms }`: the other role's messages from index `after` on |
| POST | `/api/v1/pairing/abort` | `{ pair_id, role }` | `204`, whether or not a session was dropped |
| POST | `/api/v1/pairing/resolve` | `{ code }` | `200 { pair_id, expires_at_ms }`: the session a typed six-digit code names |

`pair_id` is the QR's, 16 bytes base64url; `role` is `new_device` or
`existing_device`; `message` is one Noise message, base64url, 1 to 64 KiB
decoded. The relay never reads it.

- **Only the new device opens a session**, with its first message, and the
  session is bound to that bearer's account. That message is one pair attempt
  against the limits in §Rate limits.
- **Three messages per role**, which is what the protocol sends. A fourth drops
  the session.
- **`index` is the count of this role's earlier messages**, so a retry after a
  lost answer is acknowledged rather than buffered twice. An index that names a
  slot holding a different message, or skips past the next free slot, drops the
  session.
- **At most 4096 live sessions per relay.** Past that, opening one is `429`
  until the oldest expires.
- **300 s from the opening message**, then the session is dropped whatever its
  state. On a single-binary relay sessions live in memory and do not survive
  a restart. On a relay running as several nodes over Postgres they are shared
  rows, so the two devices may reach different nodes, and a database that does
  not answer is `503 RELAY_STORAGE_UNAVAILABLE`, which the client retries
  ([`self-hosting.md`](self-hosting.md) §Several nodes over Postgres).
- A session that is not live **for the caller's account** — never opened,
  expired, aborted, overflowed, or another account's — is `404
  RELAY_PAIR_SESSION_GONE`. The answer is the same in every case, so the route
  is not an oracle for live pair ids. Start again from a new code.
- **Each session gets a six-digit `code`** when it opens, for an existing
  device that cannot scan the QR. `send` returns it to the new device until the
  existing device has sent its first message; after that it no longer
  resolves. It is unique among the live sessions of one account, and `resolve`
  answers only within the caller's account: a code that is unknown there —
  never given, expired, spent, or another account's — is the same `404
  RELAY_PAIR_SESSION_GONE`. Every lookup, hit or miss, is charged to ledgers
  of its own under the same limits as opening a session (§Rate limits).

Clients poll `receive`; there is no stream.

### Health / meta

| Method | Path | Body | Returns | Status |
|---|---|---|---|---|
| GET | `/api/v1/meta` | — | `MetaResponse` (below) | implemented |
| GET | `/api/v1/health` | — | `200 {"status":"ok"}` | implemented |
| GET | `/ready` | — | `200` if every readiness check passes; `503` naming the failed ones | implemented, on the operator listener only |

`MetaResponse` (`api/meta.rs`) is:

```
{ server_app_v, wire_proto_supported: [uint], crypto_suite_supported: [uint],
  doc_schema_floor, capabilities, oidc_issuer, oidc_client_id,
  device_binding_mode, device_binding_required }
```

Version fields are **arrays** of supported versions sourced from
`sunrise_cbor::version`, not the single `protocol_version` an earlier draft
named, and there is no `server_version`, `max_op_size` or `max_blob_size` field.
`/meta` is deliberately unauthenticated: a client must be able to read the
issuer before it has a token.

`GET /api/v1/health` always answers `200 {"status":"ok"}` — the handler consults
nothing, so it is a liveness probe. It stays `200` while the server drains: a
draining process is alive.

Readiness is `GET /ready` on the `[server] operator_listen` listener, and is
not on the public one. It writes to the blob store and queries the database on
every call, so on the public listener it was an unauthenticated way to make the
relay do work, which every proxy in front had to remember to refuse. The query
it used to be, `?deep=1` on the health route, is ignored there. The operator
listener is not rate limited, is not in the published description, and serves
only this and `/metrics`; [`self-hosting.md`](./self-hosting.md) §Operator
surfaces says how to keep it private.

`/ready` answers `200` only if all of these pass, and `503` otherwise:

| Check | Passes when |
|---|---|
| `accepting` | the server is not draining; it fails from the moment `SIGTERM` arrives |
| `store` | `SELECT 1` against the relay database returns within 2 s |
| `blob_root` | a probe file is written and removed under the blob root within 5 s |
| `disk` | the filesystem holding the blob root has more than 5% of its blocks available to the relay (`statvfs`'s `f_bavail / f_blocks`), read within 5 s |

Both answers carry the outcomes, and a `503` names the failures in `failed`:

```json
{"status":"ok","checks":{"accepting":true,"store":true,"blob_root":true,"disk":true}}
{"status":"unavailable","checks":{"accepting":false,"store":true,"blob_root":true,"disk":true},"failed":["accepting"]}
```

One check an earlier draft listed is not here. An object store `HEAD` on
`_health/probe` has nothing to probe: self-host blobs are files, and
`blob_root` is that store's check. `disk` is read through `rustix`'s safe
`statvfs`, so the crate's `forbid(unsafe_code)` holds; at exactly 5% it fails.
A filesystem that reports no blocks at all has no ratio and passes, and one
that cannot be read fails. On a platform without `statvfs` there is no reading
and `disk` passes.

`oidc_issuer` and `oidc_client_id` let an unauthenticated client bootstrap the OIDC flow without static configuration. Both are `null` in single-tenant self-host mode, where no issuer is configured.

## Errors

JSON body:

The envelope `ApiError` actually renders carries two members and no
`retry_after_seconds`:

```json
{
    "error": {
        "code": "VALIDATION_INVALID",
        "message": "…"         // safe-for-logs
    }
}
```

A `429` is always `RATE_LIMITED` with a `Retry-After` header; see §Rate limits.

Codes are **stable** (clients map them to translated strings). New codes can be added; clients see unknown codes as a generic error. Messages never quote a token, a key, or a subject: an issuer that could not be reached to verify the bearer renders as a retryable `503 IDP_UNAVAILABLE` naming neither the issuer nor the transport failure, which the failed-auth budget does not charge (see [`auth.md`](./auth.md) §Per-request auth), and a storage failure — the metadata store or the blob backend not answering — renders as a retryable `503 RELAY_STORAGE_UNAVAILABLE` naming only which store, never the backend's own message (ADR-0062 §1).

### Quota responses — REMOVED

There are none, and there is no longer a code to build them from. ADR-0027
takes per-account quotas out of scope; `AUTH_QUOTA_EXCEEDED` and
`STORAGE_QUOTA_EXCEEDED` are gone from `sunrise-error`'s `codes.toml` and their
ids (203, 300) are burned. Nothing counts storage, ops, or devices against a
plan, and the `429`/`202` pair this section used to specify — a hard cap over
110% and a soft warning inside the grace window — is described in
[`billing.md`](./billing.md) as the shape a future quota surface would take,
not as anything a client can receive.

## Rate limits

Every route is limited. `crates/sunrise-server/src/api/ratelimit/` enforces
this table; every number is a `[limits]` key in `sunrise.toml`
([`self-hosting.md`](./self-hosting.md) §Config), and the defaults below are
what a relay with no `[limits]` table runs.

### Every route

What each route asks for, how much body it takes and what it is counted
against. `the_route_table_in_the_docs_is_the_routes`
(`crates/sunrise-server/src/api/ratelimit/policy.rs`) compares this table with
the generated description, so a route added, moved or removed is a red build
until its row says so.

- **Authentication.** `bearer+sig` is an access token and a device signature,
  which `require_device_sig` makes mandatory (the default with an issuer).
  `bearer` alone is a caller that has no device row yet; a signature it does
  send is checked. `+session` also needs the caller's own sync session,
  `+step-up` a recent and strong enough sign-in.
- **Body.** Nothing larger than `[server] max_body_bytes` (2 MiB) reaches a
  handler on any route, one that takes no body included. It is refused from its
  declared length, and what the client still sends, up to 16 MiB, is read and
  discarded so that the refusal reaches it. A smaller number is the handler's
  own.
- **Budgets.** The first is the route's per-address group; the rest are charged
  after authentication, per device or account. Each is the `reason` a refusal
  is counted under.
- **Errors.** Every `4xx` and `5xx` on every route is a problem document (see
  "Errors"), a `429` with `Retry-After` included.

| Route | Authentication | Body | Budgets |
|---|---|---|---|
| `GET /api/v1/health` | none | — | `probe` |
| `GET /api/v1/meta` | none | — | `meta` |
| `POST /api/v1/accounts` | bearer | 2 MiB | `bootstrap` |
| `GET /api/v1/accounts/me` | bearer+sig | — | `account` |
| `DELETE /api/v1/accounts/me` | bearer+sig +step-up | 2 MiB | `account` |
| `GET /api/v1/accounts/me/recovery_blob` | bearer+sig +step-up | — | `account` |
| `PUT /api/v1/accounts/me/recovery_blob` | bearer+sig | 2 MiB | `account` |
| `POST /api/v1/accounts/me/delete/initiate` | bearer+sig +step-up | — | `account` |
| `GET /api/v1/devices` | bearer+sig | — | `account` |
| `POST /api/v1/devices` | bearer | 2 MiB | `bootstrap` |
| `DELETE /api/v1/devices/{device_id}` | bearer+sig | — | `account` |
| `DELETE /api/v1/devices/by-vault-id/{vault_device_id}` | bearer+sig | — | `account` |
| `POST /api/v1/devices/by-vault-id/{vault_device_id}/reinstate` | bearer+sig | — | `account` |
| `POST /api/v1/devices/standing` | bearer+sig | 2 MiB | `account` |
| `POST /api/v1/devices/by-vault-id/{vault_device_id}/revocation` | bearer+sig | 2 MiB | `account` |
| `PUT /api/v1/devices/me/nickname` | bearer+sig | 64-byte name | `account` |
| `POST /api/v1/devices/push-tokens` | bearer+sig | 2 MiB | `account` |
| `POST /api/v1/blobs/init` | bearer+sig | 2 MiB | `blob`, `open_uploads` |
| `POST /api/v1/blobs/finalize` | bearer+sig | 2 MiB | `blob` |
| `PUT /api/v1/blobs/{upload_id}/{chunk_idx}` | bearer+sig | 1 MiB chunk | `blob`, `blob_up` |
| `GET /api/v1/blobs/uploads/{upload_id}` | bearer+sig | — | `blob` |
| `GET /api/v1/blobs/{blob_id}/chunks/{chunk_idx}` | bearer+sig | — | `blob`, `blob_down` |
| `GET /api/v1/blobs/{blob_id}` | bearer+sig | — | `blob`, `blob_down` |
| `DELETE /api/v1/blobs/{blob_id}` | bearer+sig | 2 MiB | `blob` |
| `POST /api/v1/blobs/{blob_id}/restore` | bearer+sig | — | `blob` |
| `POST /api/v1/blobs/missing` | bearer+sig | 2 MiB | `blob` |
| `POST /api/v1/blobs/told` | bearer+sig | 2 MiB | `blob` |
| `GET /api/v1/snapshots/{stream_id}` | bearer+sig | — | `blob` |
| `PUT /api/v1/snapshots/{stream_id}` | bearer+sig | 2 MiB | `blob` |
| `GET /api/v1/accounts/me/key_bundle` | bearer+sig | — | `blob` |
| `PUT /api/v1/accounts/me/key_bundle` | bearer+sig | 2 MiB | `blob` |
| `GET /api/v1/accounts/me/identity_chain` | bearer+sig | — | `blob` |
| `PUT /api/v1/accounts/me/identity_chain` | bearer+sig | 2 MiB | `blob` |
| `POST /api/v1/sync/session` | bearer+sig | 2 MiB | `sync`, `sync_requests`, `sessions` |
| `POST /api/v1/sync/subscribe` | bearer+sig +session | 2 MiB | `sync`, `sync_requests` |
| `POST /api/v1/sync/heads` | bearer+sig +session | 2 MiB | `sync`, `sync_requests` |
| `POST /api/v1/sync/ops` | bearer+sig +session | 2 MiB | `sync`, `sync_requests`, `ops` |
| `POST /api/v1/sync/session/refresh` | bearer+sig +session | 2 MiB | `sync`, `sync_requests` |
| `GET /api/v1/sync/events` | bearer+sig +session | — | `sync`, `sync_requests`, `streams` |
| `GET /api/v1/sync/grants` | bearer+sig | — | `account` |
| `POST /api/v1/sync/grants` | bearer+sig | 2 MiB | `account` |
| `POST /api/v1/sync/grants/claim` | bearer+sig | 2 MiB | `account` |
| `DELETE /api/v1/sync/grants/{grant_id}` | bearer+sig | — | `account` |
| `POST /api/v1/pairing/send` | bearer | 64 KiB message | `pairing`, `pair_attempts` |
| `POST /api/v1/pairing/receive` | bearer | 2 MiB | `pairing` |
| `POST /api/v1/pairing/abort` | bearer | 2 MiB | `pairing` |
| `POST /api/v1/pairing/resolve` | bearer | 2 MiB | `pairing`, `pair_lookups` |
| `GET /metrics` | none | — | `probe` |

`GET /ready`, and `GET /metrics` where the main listener is not loopback, are
on the operator listener: no authentication and no limit, so the network is
what guards them.

### The refusal

A limited request gets **`429 Too Many Requests`**, a problem document with
`type` `https://sunrise.app/problems/rate-limited` and code **`RATE_LIMITED`**
(registry id 800, transient, retryable), and a **`Retry-After`** header in whole
seconds, never less than 1. Waiting exactly that long is admitted; retrying
sooner is refused again. The `429` and its header are in the description of
every operation, because the limiter covers every operation.

Every refusal increments `sunrise_ratelimit_rejected_total{endpoint,scope,reason}`
([`metrics.md`](./metrics.md)); the first refusal of a run on one key logs
`srv.ratelimit.rejected`, at most one line per key per minute
([`log-events.md`](../10-cross-cutting/log-events.md)).

### Per client address, before anything else

Charged by the admission interceptor, the outermost layer of the router, so a
flood is refused before a body is read or a bearer verified. One bucket per
route group per client address; a bucket holds one minute's allowance and
refills continuously.

| Group | Routes | Auth | Default per address |
|---|---|---|---|
| `probe` | `GET /api/v1/health`, `GET /metrics` (loopback bind only) | none | 120 / min (`probe_per_min`) |
| `meta` | `GET /api/v1/meta` | none | 60 / min (`meta_per_min`) |
| `bootstrap` | `POST /api/v1/accounts`, `POST /api/v1/devices` | bearer | 10 / min (`bootstrap_per_min`) |
| `account` | `GET /api/v1/accounts/me`, `GET /api/v1/accounts/me/recovery_blob`, `PUT /api/v1/accounts/me/recovery_blob`, `POST /api/v1/accounts/me/delete/initiate`, `DELETE /api/v1/accounts/me`, `GET /api/v1/devices`, `DELETE /api/v1/devices/{device_id}`, `DELETE /api/v1/devices/by-vault-id/{vault_device_id}`, `POST /api/v1/devices/by-vault-id/{vault_device_id}/reinstate`, `POST /api/v1/devices/standing`, `POST /api/v1/devices/by-vault-id/{vault_device_id}/revocation`, `PUT /api/v1/devices/me/nickname`, `POST /api/v1/devices/push-tokens`, `POST /api/v1/sync/grants`, `POST /api/v1/sync/grants/claim`, `GET /api/v1/sync/grants`, `DELETE /api/v1/sync/grants/{grant_id}` | bearer+sig | 60 / min (`account_per_min`) |
| `blob` | `POST /api/v1/blobs/init`, `PUT /api/v1/blobs/{upload_id}/{chunk_idx}`, `POST /api/v1/blobs/finalize`, `GET /api/v1/blobs/uploads/{upload_id}`, `GET /api/v1/blobs/{blob_id}/chunks/{chunk_idx}`, `GET /api/v1/blobs/{blob_id}`, `DELETE /api/v1/blobs/{blob_id}`, `POST /api/v1/blobs/{blob_id}/restore`, `POST /api/v1/blobs/missing`, `POST /api/v1/blobs/told`, `GET /api/v1/snapshots/{stream_id}`, `PUT /api/v1/snapshots/{stream_id}`, `GET /api/v1/accounts/me/key_bundle`, `PUT /api/v1/accounts/me/key_bundle`, `GET /api/v1/accounts/me/identity_chain`, `PUT /api/v1/accounts/me/identity_chain` | bearer+sig | 2,816 / min (`blob_per_min`): two devices spending both byte budgets below in 256 KiB chunks |
| `sync` | `POST /api/v1/sync/session`, `POST /api/v1/sync/session/refresh`, `POST /api/v1/sync/subscribe`, `POST /api/v1/sync/heads`, `POST /api/v1/sync/ops`, `GET /api/v1/sync/events` | bearer+sig (+session) | 12,000 / min (`sync_per_min`), a backstop: one device is held to `sync_requests_per_min` below |
| `pairing` | `POST /api/v1/pairing/send`, `POST /api/v1/pairing/receive`, `POST /api/v1/pairing/abort`, `POST /api/v1/pairing/resolve` | bearer | 600 / min (`pairing_per_min`) |

**Failed authentication.** Every `401` an address earns on a `bootstrap`,
`account`, `blob`, `sync` or `pairing` route is counted, 20 per five minutes
(`failed_auth_per_5min`). Past that, the address's requests to those routes are
refused with `429` *before* the bearer verifier runs, a valid bearer included,
until the budget refills. `probe` and `meta` verify nothing and are exempt.
A `503 IDP_UNAVAILABLE` — the issuer could not be reached to check the bearer —
is not a `401` and is not counted, so an IdP outage does not lock retrying
clients out once the issuer is back.

The test `every_operation_in_the_description_has_a_group` reads the generated
OpenAPI description and fails for any operation that `route_group`
(`crates/sunrise-server/src/api/ratelimit/policy.rs`) does not classify, so a
route added later is a red build until it is given a group there. The test
reads the code's table, not this one; keep the two in step by hand. At run time an
unlisted route is held to `bootstrap`, the tightest authenticated group.

**Which address.** The socket peer, unless `[server] trusted_proxy_hops` says
the relay is behind `n` proxies; then the `n`-th address from the right in
`X-Forwarded-For`, which is the one the outermost proxy wrote. Hops are counted
rather than recognised by address, so a client whose own address looks like a
proxy's — a pod, a VPN peer — still cannot choose its bucket by writing entries
of its own. They are counted over the raw bytes of every `X-Forwarded-For` line
in order, and an empty or unreadable entry keeps its place, so nothing a client
puts in the header hides or moves the proxy's entry. Where a trusted entry names
no address (`unknown`, say), the next one toward the relay is used, and at the
end the socket peer: a bucket shared with others, never one the client chose.
RFC 7239 `Forwarded` is never read: a proxy writes one field and passes the
other through from the client. At `0` — the default — forwarding headers are
ignored, because a client can write them. IPv6 clients are counted by `/64`,
since one subscriber routinely holds a whole `/64`; an IPv4-mapped address
counts as its IPv4 address.

### Per device and per account, after authentication

Charged by the handlers, because the device is known only once its signature
has verified and the cost is a property of the request. A caller that signs with
no device — the single-tenant self-host verifier — is charged by its account,
and its refusals are labelled `scope="account"`.

| Budget | Route | Cost | Default |
|---|---|---|---|
| Sync requests | the six `sync` routes | one | 1,200 / min per device (`sync_requests_per_min`) |
| Op uploads | `POST /api/v1/sync/ops` | ops in the batch | 50 / s per device, bursting to 500 (`ops_per_sec`; the 10 s window [`backpressure-and-quotas.md`](../05-sync/backpressure-and-quotas.md) proposed) |
| Blob upload | `PUT /api/v1/blobs/{upload_id}/{chunk_idx}` | chunk bytes | 64 MiB / min per device (`blob_upload_bytes_per_min`) |
| Blob download | `GET /api/v1/blobs/{blob_id}/chunks/{chunk_idx}`, `GET /api/v1/blobs/{blob_id}` | the chunk's size; for a whole blob, all of it, charged before the first byte | 256 MiB / min per device (`blob_download_bytes_per_min`) |
| Open uploads | `POST /api/v1/blobs/init` | one per upload, until `finalize` or an hour untouched | 16 at once per account (`open_uploads`) |
| Session creation | `POST /api/v1/sync/session` | one | 10 per 5 min per device (`sessions_per_5min`) |
| Event streams | `GET /api/v1/sync/events` | one, held until the stream ends | 4 at once per device (`streams`) |
| Pair attempts | `POST /api/v1/pairing/send`, the message that opens a session | one | 10 per rolling hour and 30 per rolling day per account, and 60 per rolling hour per client address (`pair_attempts_per_hour`, `pair_attempts_per_day`, `pair_attempts_per_address_per_hour`) |
| Code lookups | `POST /api/v1/pairing/resolve` | one, hit or miss | the pair-attempt limits again, counted apart |

A request whose cost exceeds a whole bucket — a 1,000-op batch, a 100 MB blob
— is admitted from a full bucket and leaves the key in debt, so the next
request waits for the debt to refill. Refusing it would refuse it forever,
since a client cannot shrink a batch it already built.

An upload that is never finalized stops counting an hour after its last chunk,
so a client that crashed mid-upload cannot lock its account out of
attachments. An event stream releases its slot the moment its client
disconnects.

### What this does not cover

- **State is per process on SQLite and shared on Postgres.** On SQLite every
  counter lives in the relay's memory; on Postgres the replicas share one store
  ([ADR-0062](../11-adr/0062-relay-scale-out-storage-seam.md) §5). Open event
  streams and open uploads are counted per process on both. A limiter store that
  fails admits the request, since refusing would turn a database outage into a
  lockout; `sunrise_ratelimit_unenforced_total` counts each one.
- **An address is shared.** Everyone behind one NAT draws on the same per-address
  buckets. Sync is budgeted per device, and its address bucket holds ten devices
  each spending their whole budget, or hundreds at an ordinary rate. The `blob`,
  `account` and `pairing` groups have only the address bucket for their request
  count, and the failed-auth budget is the address's too. A deployment whose
  users share one address raises those keys.
- **No quota.** These are rates, not allowances: nothing counts storage, total
  ops or devices against a plan. That is
  [`backpressure-and-quotas.md`](../05-sync/backpressure-and-quotas.md), still
  `proposed` and not built ([ADR-0027](../11-adr/0027-v1-self-host-first.md)).
- **A flood from more than 65,536 addresses at once** fills the in-memory table;
  idle buckets are evicted first, and an address the table still cannot hold is
  admitted untracked rather than refused, so a distributed flood cannot lock
  out clients the relay has not seen yet. The reverse proxy is the place to cap
  connection counts below that.
- **CORS preflights are not limited.** With `allowed_origins` set, kynos
  answers `OPTIONS` on each covered path with an operation it synthesizes, and
  it gives that operation no interceptors, so the admission interceptor never
  runs on a preflight. A preflight reads no body, verifies nothing and touches
  no state, but an address can send as many as it likes; the reverse proxy is
  the place to cap them. No `HEAD` operation is generated either, so a `HEAD`
  is answered `405` by the router's method fallback, also outside the limiter.
- **The rate-limit response headers** (`RateLimit`, `RateLimit-Policy`) are not
  sent; `Retry-After` is the contract.

## Why so few endpoints?

Most "API" calls in a typical app — CRUD on tasks — are *not* server API calls in Sunrise. They're local commands that produce ops, which sync as opaque envelopes over `POST /sync/ops` and back down the event stream. The REST surface is intentionally minimal.

## Endpoint availability by deployment

Only the single-binary column exists today; the other two describe deployments
that have not been built.

| Endpoint | Managed | Self-host (default) | Self-host (single-binary) |
|---|---|---|---|
| `/api/v1/accounts` (POST), `/api/v1/accounts/me` (GET) | yes | yes | **yes — built** |
| `/api/v1/accounts/me/recovery_blob` (GET) | yes | yes | **yes — built, behind an OIDC step-up** |
| `/api/v1/accounts/me/delete/initiate` (POST), `/api/v1/accounts/me` (DELETE) | yes | yes | **yes — built, behind an OIDC step-up** |
| `/api/v1/accounts/me/recovery_blob` (PUT) | yes | yes | **yes — built, device-bound ([ADR-0070](../11-adr/0070-a-recovery-code-survives-a-rotation-that-carries-it.md))** |
| `/api/v1/identities` (discovery) | yes | yes | **no route** |
| `/api/v1/devices`, `/api/v1/devices/<id>` | yes | yes | **yes — built** |
| `/api/v1/devices/push-tokens` | yes | optional (operator's APNs/FCM creds) | **yes — built; delivery is APNs only, with `[push.apns]` configured** |
| `/api/v1/blobs/*` | yes (S3-backed) | yes (S3-backed) | **yes — local-disk-backed** |
| `/api/v1/snapshots/*` | yes | yes | **yes — built; the record is a local-disk blob** |
| `/api/v1/accounts/me/key_bundle` | yes | yes | **yes — built; the bundle is a local-disk blob** |
| `/api/v1/sync/grants/*` (viewer grants) | yes | yes | **yes — built ([ADR-0074](../11-adr/0074-a-viewer-reads-a-shared-stream-through-a-relay-grant.md))** |
| `/api/v1/pairing/*` | yes | yes | **yes — built, in memory** |
| `/api/v1/meta`, `/api/v1/health` | yes | yes | **yes — built** |
| `/metrics` (router root, not under `/api/v1`) | yes | yes | **yes — built, unauthenticated** |

Clients query `/api/v1/meta`'s `capabilities` field on connect and adapt UI affordances accordingly (e.g. hide "enable push notifications" if push is unavailable). Today that field is the constant `REQUIRED_SERVER_BITS`, so it reports the required set rather than what this deployment can actually do.
