---
status: proposed
---

# Shared Documents (Cross-User)

> **Status: proposed. Not yet built; ranked on the roadmap ([`../roadmap.md`](../roadmap.md)).**
> [ADR-0027](../11-adr/0027-v1-self-host-first.md) clause 5 leaves out cross-user
> shared documents, consistent with
> [ADR-0020](../11-adr/0020-v1-must-demotions.md) §(a). This document is the
> design of record for that work, not a description of anything that ships.
>
> **What exists in the tree:** the viewer half of the key distribution. The
> `share_grant` op kind is built ([#1318](https://github.com/justin13888/Sunrise/issues/1318)):
> the owner's account records each share as a sealed grant on its vault-meta
> stream, folds its shares from the op log rather than a `shares` table, and
> re-seals every Stream-key rotation to them
> ([`../03-crypto/sharing-with-others.md`](../03-crypto/sharing-with-others.md)).
> The relay viewer grant is built too
> ([ADR-0074](../11-adr/0074-a-viewer-reads-a-shared-stream-through-a-relay-grant.md)).
> The `share_revoke` and `share_decline` op kinds end a share, and every
> later re-seal leaves its recipient out; a device without `ID_S_priv`
> asks a holder to re-seal its epoch by `share_reseal_request`
> ([#1325](https://github.com/justin13888/Sunrise/issues/1325)). There is no
> `api/shares.rs`, no `editor` role, and no client that offers, accepts or
> reads a share.
>
> **Why it is not built:** beyond ADR-0020's security-review argument, two things
> in this file are structurally at odds with the relay as built. The relay
> evaluates no role and cannot
> ([`../01-architecture/trust-and-server-role.md`](../01-architecture/trust-and-server-role.md)`:44-47`),
> so every "the server also checks" sentence has been corrected rather than
> annotated. And the cross-account blob path cannot work: both blob stores are
> rooted per account (`crates/sunrise-server/src/api/blobs/mod.rs:29-36`), so a
> grantee naming an owner's `blb_…` gets `404 BLOB_NOT_FOUND`
> ([`../06-server/api.md`](../06-server/api.md)`:289`). That root is deliberate;
> removing it would make content addressing a cross-tenant read primitive.
>
> **What holds regardless:** the client-side enforcement model below — role
> checked by the emitter and re-checked by every receiver against a grant in its
> own vault — is the only enforcement model available to an E2EE relay, and it
> is the one any future design starts from.

When user A shares a Stream with user B, that Stream becomes a *shared document*. Both users' devices (and any future devices they pair) participate in its sync.

## Identity → identity routing

Each Stream has an "owner identity" plus zero or more "share grants" to other identities. The relay routes ops:

- To all of the **owner**'s devices (paired under the owner identity).
- To all of each **grantee**'s devices (paired under that identity).

## Op authorship

Each op carries the *originating device's* identity and device ID. Receivers can attribute "Alice did this" vs "Bob did this." The merge layer doesn't care; the UI does (for activity views, weekly review).

## Per-grantee authorization

A grant carries a role (`viewer` / `editor`):

- Viewer: their device's outbox refuses to emit ops on this Stream.
- Editor: ops are produced freely.

This is enforced **client-side** and only client-side: the emitting core checks role before emitting, and every honest peer re-checks on receipt against the grant record in its own vault. The relay performs no such check and cannot — it reaches only `EnvelopeHeader` and holds no grant ([`../01-architecture/trust-and-server-role.md`](../01-architecture/trust-and-server-role.md)`:44-47`).

## Grant state machine

```
            ┌───────┐  recipient receives    ┌─────────┐
   create → │pending│ ───────────────────► │ accepted │
            └───────┘    valid grant         └─────────┘
                │                                │
                │ recipient rejects /             │ owner revokes
                │ expires before accept           │  OR expires
                ▼                                ▼
            ┌───────┐                      ┌─────────┐
            │declined│                     │ revoked │
            └───────┘                      └─────────┘
```

- `pending`: created by owner, not yet seen by recipient. Owner can cancel (transitions to `revoked`).
- `accepted`: recipient has decrypted and applied at least one op under the grant.
- `declined`: recipient explicitly declines (offers a UI). Owner sees the decline.
- `revoked`: owner revoked OR expired. Terminal.

State is on the grant record (`grant.state`). Concurrent transitions resolve by the standard LWW rule.

## StreamKey rotation on revoke

- Owner emits `stream_key_rotate` immediately on revoke; new ops use the new epoch.
- Existing recipients receive the new epoch's key in a `share_key_distribute` op (one per remaining recipient, encrypted to their identity).
- The revoked recipient does not receive the new key, because no `key_envelope` is sealed to it. Nothing is withheld by the relay; the key is simply never encrypted for that recipient.
- Latency target: rotation completes within 5 s on a healthy connection. Until distribute completes, the owner's device queues new ops locally and emits them once all remaining recipients have a fresh key.

## Read-only attestation

A malicious grantee viewer running a modified client can emit ops, and the relay will forward them — it cannot tell an editor from a viewer. Other devices reject them on signature check (no valid editor cert). That client-side check is the whole attestation; there is no server-side one behind it.

## Egress scrubbing

When an owner's device prepares an op for sync delivery to a grantee, cross-stream entity references in note content are scrubbed. Attachment metadata is included; chunks are fetched on demand. Scrubbing happens at the **encryption-for-grantee** boundary. The owner's own copy retains the unscrubbed data.

### Scrubbing implementation

Scrubbing happens **per envelope, per cohort**, at op-emit time:

1. Author's device builds the canonical (unscrubbed) op.
2. For each recipient cohort that this op fans out to, compute the cohort's accessible-Stream set.
3. Walk the op's references; replace any reference to an entity in a non-accessible Stream with `{kind: "redacted", reason: "private_ref", placeholder_text: "—"}`.
4. CBOR-encode the per-cohort variant; encrypt under the cohort's Stream key.
5. Emit each per-cohort envelope as a separate sub-op in the same OpBatch.

Editors **cannot** create cross-stream references — the UI prevents it because editors hold no ids for entities outside the shared Stream. Owner scrubs at emit time; there is no editor→owner re-scrubbing path.

### Entity reference format

References are `{kind: "ref", ref: entity-ref}` inline nodes and redactions are
`{kind: "redacted", reason, placeholder_text}`, both defined once in
[`../02-domain/notes.md`](../02-domain/notes.md) §In-app references. There is no
URI form: an `sr://` scheme appeared in this file and nowhere else in `docs/` or
`crates/`, and the only registered scheme in the product is `sunrise://` for
deep links ([`../02-domain/identifiers.md`](../02-domain/identifiers.md)`:68`).

## Joining and leaving

- **Join.** Grantee accepts; their devices fetch the encrypted Stream history (or a snapshot) and apply.
- **Leave (revoke).** Owner revokes; rotates StreamKey; future ops are inaccessible to former grantee. Existing data on grantee's devices remains decryptable (we cannot remote-wipe).

## Multi-grantee

A Stream can be shared with many grantees. The grant ops list is a set built by replaying the grant ops; concurrent grants/revokes converge.

## Concurrent edits across users

The merge layer handles it identically to multi-device. A merge across users works because each device signs its own ops; signatures verify; ops merge.

## Visibility / privacy edge cases

- Person `@carlos` mentioned in a shared task: included with display name only, not contact methods.
- `assignee` field set to an unshared Person: scrubbed to a placeholder.
- Comment-on-task is a non-feature, so no comment-author exposure question.

## Failure modes

| Failure | Behavior |
|---|---|
| Owner deletes Stream | Tombstone propagated; grantees lose access; their local copies show "deleted by owner." |
| Grantee leaves voluntarily | Owner sees "left." Owner's copy remains intact. |
| Grantee's account is deleted | Server stops delivering ops to their devices; share grant is left dangling; owner UI shows "(deleted account)." |
