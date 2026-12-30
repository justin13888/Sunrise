# 0088 — A device that lacks a Stream key asks for it again, and gets what its certificate would get it

**Status:** accepted

**Amends** [ADR-0069](./0069-the-accounts-keys-travel-as-an-identity-sealed-bundle.md)
§Context, which said that a paired device never lacks a key.
**Depends on** [ADR-0041](./0041-peer-side-revocation-is-a-fold.md) §Decision 4, which
says who may be given a key, and
[ADR-0068](./0068-a-streams-snapshot-travels-as-a-pinned-blob.md).
**Built by** [#1622](https://github.com/justin13888/Sunrise/issues/1622).

## Context

A key made while a device is away reaches it as a `key_envelope` in the vault-meta
stream. The relay drops ops past 30 days or 256 MiB. A device that comes back later finds
each Stream's snapshot record, sealed under a key whose envelope is gone. The copy of the
envelope in the vault-meta record is sealed inside that record, under the key the device
lacks. The key bundle is sealed to the account identity, whose secret a paired device
does not hold.

Every other device believes that the key was sent, so none sends it again. The device
stayed behind until somebody rotated the vault-meta key, or it was paired again.

## Decision

### 1. The device says which keys it lacks

It writes one op to the vault-meta stream, `DeviceKeyRequest` (`DOC_SCHEMA_V` 42):
`(stream_id, epoch)` pairs, at most 64. It lacks a key where

- a snapshot record it could verify is sealed under one it does not hold, or
- an op has waited here for one for ten minutes.

It asks once it has read what the relay still has of the vault-meta stream, since the
envelopes would be there. A vault that can open the key bundle tries that first
(ADR-0069 §4).

A key found this way can open the vault-meta record, and that can name Streams the device
did not know. It asks for the keys of those next. So catching up takes a few rounds, each
with another device online.

### 2. The request is sealed under the vault-meta genesis

The present vault-meta key can be the one it lacks. The highest one it does hold can be
one a removed device planted with it alone, and nobody would read the request. Every
device ever admitted holds the genesis, the removed ones too. What that costs:

- **A removed device cannot ask in another's name.** The payload names no device. The one
  that asks is the one whose signature the envelope carries, and that needs its `D_S`,
  which holding a Stream key does not give.
- **It learns which epochs that device lacks**, and so that it was away. That a Stream has
  such an epoch is in clear on every op envelope, so the relay and whoever it helps know
  that already. No key and no key id is in a request.

### 3. The others answer as they answer a certificate

A member that holds a key at one of the epochs seals it to the device, unless its
certificate would not get it that key (`Engine::backfill_key_envelopes`). The one
difference is that an earlier envelope for the device does not count. So:

- A device that is revoked or read-bounded here gets nothing, nor does one certified by
  an identity since replaced.
- **A member that has not heard of a removal does not give the removed device a key made
  after it.** The key says that it comes after a revocation this member lacks, or goes with
  an identity it does not know, and then it is left to those that do know. That also holds
  where the removed device has revoked whoever said so.
- A key from a key bundle alone is left to the bundle's publisher, and one a member made
  to that member while its log has a hole here. One that was passed (ADR-0086 §9) counts
  where the member runs `core-v0.2.0`.
- The envelope names what the key comes after and goes with, and who made it, as any
  other does.

The answers to a request for a vault-meta key travel under the genesis, and the others
under the present vault-meta key, which comes first.

Every member that is online answers, for the reason ADR-0041 gives for certificates:
naming one would name a device that may be off.

### 4. Both sides count

`key_requests` (migration 0070) has how often a key was asked for, and when. A device
does not ask for one key again before a day has passed, then two, then four, and stops
after eight times. It asks for at most 256 in a day. A member gives one device one key as
often and no more, however often it is asked. It does nothing for a key it does not hold.

- *A relay* that holds back the answers gets eight requests for a key, over four months.
- *A member that asks for what it has* gets each key eight times, and none that its
  certificate would not get it.
- *A member that parks ops under made-up epochs* has the others ask for those. The lowest
  epochs are asked for first, and no device answers.

After the eighth time the next rotation still ends it, and so does pairing the device
again.

## What it does not cover

- **No other device is online, or none holds the key.** The device goes on showing that
  changes are missing.
- **The others all run a build before `DOC_SCHEMA_V` 42**, `core-v0.2.0` among them. Such
  a build keeps the op, applies nothing and goes on syncing. It answers once it is
  updated.
- **A key kept back by ADR-0041 §Decision 4**, for as long as that says.

## Rejected

- **A member sees that a device writes without the present key, and sends it.** Every op
  names its epoch, so this needs no new op. But an away device writes under its old key
  for good reasons, for example a queue it sends on return, and most of those have the
  envelope waiting for them. A device that only reads would never be noticed. And a
  member cannot tell a device that lacks a key from one a relay is replaying.
- **The device publishes its certificate again.** The others skip each key they believe it
  was sent, which is what stops every rename from sending the account's keys. Ignoring
  that would make each certificate cost every key times every member.
- **The envelopes of a rotation go into the pinned record in clear, or beside it.** They
  are sealed to each device, so that is safe, and it needs nobody online. It makes the
  relay keep a second pinned object per account that every device must keep right against
  each other, for a case that a request settles. It can be added if devices are often
  alone.
- **A feature gate** (ADR-0045 §7). A build that parks the op loses nothing, and waiting
  for every device would leave the one that is away waiting for itself.

## Consequences

- `DOC_SCHEMA_V` 42, `STORAGE_V` 70. No floor is raised, no relay change, no UniFFI change.
- A removed device that still reads the vault-meta genesis sees who was away.
