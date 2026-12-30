---
status: accepted
---

# Compaction

A client folds the old part of its op log away once every device that still
needs it has acknowledged it, and a device that missed the folded range
catches up from a signed snapshot of the stream's state instead.
[ADR-0059](../11-adr/0059-client-op-log-compaction.md) is the decision record;
this document is the design of record for what ships.

The code is `crates/sunrise-core/src/engine/compaction.rs` (the floor and the
fold), `crates/sunrise-core/src/engine/snapshot.rs` (the record) and
`crates/sunrise-core/src/engine/merge/snapshot.rs` (`doc_state`). The tables
are migration `0035_op_log_compaction.sql`.

## The floor

Each `(stream, device)` prefix may have a floor (`compaction_floor`): every op
of that device in that stream at or below `seq` is **covered**. Its effect is in
the per-field merge state ([ADR-0044](../11-adr/0044-per-field-ops.md)), or its
row is still held, and the floor's chain root
([ADR-0043](../11-adr/0043-commit-tree.md)) commits to the whole prefix under
it. The floor keeps:

| Column | Meaning |
|---|---|
| `seq` | every op at or below it is covered |
| `op_hash` | the `op_hash` of the op at `seq`, which the next op names in its `prev_hash` |
| `root` | `root(device, seq)` |
| `hlc_ms`, `hlc_logical` | the stamp of the op at `seq`, which bounds every op the floor covers |

A floor never falls. Wherever the op log read the op at a position, it reads
the floor once the row is gone:

- the contiguous prefix, and so `sync_cursors`, starts above the floor;
- the chain root resumes from the floor's root;
- a `prev_hash` or a head naming a covered position is not recorded as a
  missing op;
- a delivery at a covered position is a duplicate and is not applied again. A
  different op at the floor's own seq is fork evidence, kind `seq`;
- a device never writes a `seq` at or below its own floor;
- `Engine::prime_hlc` restores the clock from the floors as well as from
  `ops`.

This is how the no-gap rule of
[`../03-crypto/audit-and-tamper-evidence.md`](../03-crypto/audit-and-tamper-evidence.md)
§Identity and replay invariants holds with a floor: `seq` is contiguous above
it, and the root at the floor stands for everything below. A peer that holds a
different op below a floor disagrees with the floor's root, which the stream
digest compares.

## Eligibility

`Engine::compact_op_log` raises each floor to the highest seq that is, for its
device in its stream, all of:

1. acknowledged by every known device of the stream (below);
2. older than the retention window: the op's stamp is at least
   `retention_ms` old;
3. strictly below this replica's own tip of that prefix, which is kept because
   the next op links to it and `prime_hlc` reads it.

It then deletes the ops at or below the floor whose whole effect is in the
merge state: every op, full-state or `Patch`, of an entity the registry merges
field by field into a row (`Merge::Lww` with a table), and old `StreamDigest`
ops. It never deletes:

- an op parked for a kind this build does not know (ADR-0045 §4);
- a control op: key envelopes, device certs, revocations, identity
  transitions;
- a focus or review record, whose effect is an append-only row;
- an op still waiting in the outbox;
- an op that a missing op's expectation was named by (`chain_expected`).

Before it deletes, it folds any entity row the merge had not folded yet,
because that fold reads the op's stream and kind back from the log (by the
`ops_by_target` index migration 0035 adds). This build folds every local op
as it writes it, so such a row comes only from a vault older than migration
0033 or from a build before ADR-0065's third pull request, which wrote a
command's row directly.

A defer is compacted like any other task edit. It is logged as the
`task.update` it is, and a `task.defer` row an older build logged for its own
defers is a compactable kind too.

A run that deleted any row ends with an incremental vacuum, which returns the
pages the deleted rows held to the filesystem, so the file shrinks
([`local-database.md`](./local-database.md) §Vacuum / maintenance).

### Acknowledgement and known devices

A device acknowledges a prefix by publishing a stream digest whose frontier
reaches it. A digest that checks out is kept in `peer_frontiers` as the peer's
acknowledgement of every prefix it names; a later digest only raises it. This
replica's own acknowledgement is its sync cursor.

A device is **known** in a stream when it is not revoked, was heard from within
`known_device_window_ms` (its newest tip, floor or digest), and is either a
member of the account or has written in the stream. This replica is always
known. A device silent for longer than the window, or never heard from, stops
holding compaction back, and catches up from a snapshot when it returns. A
revoked device never holds it back.

### Policy

| Field | Default | |
|---|---|---|
| `retention_ms` | 30 days | the relay's own retention window |
| `known_device_window_ms` | 30 days | |
| `snapshot_every_ms` | 1 day | how often the compactor rewrites a stream's snapshot |
| `repair_after_ms` | 7 days | how long another device holds an op the pinned snapshot lacks before it replaces it (§Repairing a pin) |
| `repair_every_ms` | 1 day | how often it looks, at most, and the longest wait after a failure |
| `pass_gap_after_ms` | 37 days | how long the op above a gap is held before the prefix goes on past the gap (§Retained envelopes) |

`Core::set_compaction_policy` replaces it. The sync driver's anti-entropy tick
runs compaction at most once a day; `Core::compact_op_log` runs it now.

## Pruning version rows

A fold deletes ops, not the version DAG they left
([ADR-0065](../11-adr/0065-copy-on-write-entity-versions.md) §1–§2): one
`entity_versions` row per version and one `entity_frontier` row per device it
reaches. Once every stream is folded, `Engine::compact_op_log` prunes the rows
no version can still read (clarification D25,
`crates/sunrise-core/src/engine/merge/prune.rs`). A version is **passed**, and
its rows go, when all of:

1. **compacted:** its op is at or below its prefix's floor and gone from the
   log, so it is never delivered again or refolded by a rebuild;
2. **not read:** it is not a head, not its device's newest version of the
   entity (the next version's previous one, D2), not a register's winner or
   loser, and not the newest version a user wrote (what tells an occurrence
   the engine may still take back from one it may not);
3. **its readers went with it:** every version that names it as a parent,
   and its device's next version, is in its stream and compacted, so no
   rebuild and no replica joining the stream's snapshot folds one again;
4. **the entity is closed:** every parent a version of the entity names is a
   version here or is at or below its floor, so no ancestor is still to come;
5. **every device that can still write has passed it:** each device in
   `devices` other than this one that is not revoked, or was revoked less
   than `retention_ms` ago, has acknowledged a version that descends from it.
   It wrote that version, or published a frontier in its stream that reaches
   it, and this replica holds that device's own prefix in the stream as far
   as that acknowledgement states. A device with an op held here unapplied
   (waiting for its key, parked, or held in a group) passes nothing.

So a version applied afterwards names no pruned version: its writer had
applied a descendant of every pruned one (5), or wrote it before that and it
is applied here already. It has no pruned previous version: (2) keeps each
device's newest, and an older version whose previous one was pruned would sit
below that one's next version, compacted in its stream (3), and so applied
already. It descends from no pruned ancestor, by (4) and because a covered op
is never delivered again. Every frontier it reads is still stored, and is the
one a replica that pruned nothing reads. The rows, registers, losers, heads
and conflicts are the same, and so is a rebuild: the versions whose stored
frontiers were computed from a pruned one are never folded again (3), since a
rebuild's base carries their frontiers and a joiner's floor rises past them.

Unlike the op-log floor, a device silent for any time holds pruning back,
because its unsent versions may name anything it held. Revoking it releases
it once the relay no longer holds what it uploaded. The rule cannot see a
device paired elsewhere whose cert has not arrived, an op sealed in another
stream before the acknowledgement it read and never received here, or a
writer naming a parent that was not its head. A version of those that names
a pruned parent folds it as a parent never applied: the parent adds nothing
to its frontier, so its writes stay in the unresolved set beside the ones it
had seen there, where a replica that kept the parent lets them replace those,
until the next write naming the heads settles both alike. No write is lost.

After a fold an entity keeps its heads, each device's newest version, its
registers' winners and losers, and the versions not yet folded:
`crates/sunrise-core/src/engine/tests/prune.rs` holds an entity to that bound
however many edits it took. `CompactionReport::versions_pruned` counts the
rows, and `core.compaction.done` logs it as `n_versions`.

## Who writes the snapshot (compactor election)

The known device with the least `device_id`, in byte order, is the stream's
compactor. Election is recomputed on every run, so a compactor that goes silent
is replaced once the window has passed. The compactor writes the stream's
snapshot, at most once per `snapshot_every_ms`, and keeps the latest in
`stream_snapshots`. Another device writes one in a single case: to repair a
pinned snapshot that has long lacked what it holds
([ADR-0084](../11-adr/0084-any-device-repairs-an-incomplete-snapshot-pin.md);
§Repairing a pin). A snapshot is not needed for a replica to fold its own log:
its merge state already holds every op it deletes.

## Snapshot record

A snapshot covers one stream at a stated causal frontier.

```text
record = "SR" 0x04 0x0001 || canonical CBOR map
```

| Key | Field | Type |
|---|---|---|
| 1 | `stream_id` | `bstr .size 16` |
| 2 | `epoch` | `uint`, the stream-key epoch the body is sealed under |
| 3 | `generated_by` | `bstr .size 16`, the writer's device id |
| 4 | `generated_at_ms` | `uint`, the writer's wall clock |
| 5 | `frontier` | `[* [device: bstr .size 16, seq: uint, root: bstr .size 32, op_hash: bstr .size 32, hlc_ms: uint, hlc_logical: uint]]`, sorted by device |
| 6 | `digest` | `bstr .size 32`, ADR-0043's `stream_digest` over `(device, seq, root)` |
| 7 | `cert` | `bstr`, the writer's identity-signed `DeviceCert` |
| 8 | `nonce` | `bstr .size 24` |
| 9 | `body` | `bstr`, XChaCha20-Poly1305 of the canonical CBOR body |
| 10 | `sig` | `bstr .size 64`, Ed25519 under the writer's device key |

- The body key is `BLAKE3-KDF("sunrise.snapshot.key.v1", stream_key)` for the
  stream key at `epoch`.
- The AAD is `"sunrise.snapshot.aad.v1" || magic || canonical CBOR of fields
  1 to 8`.
- The signature covers `"sunrise.snapshot.sig.v1" || magic || canonical CBOR of
  fields 1 to 9`.

The body is `{1: doc_state, 2: [* retained envelope]}`.

### `doc_state`

The canonical per-field merge state the stream's ops wrote. For each entity: its
merge bookkeeping, and every register, map entry, OR-set add, OR-set remove and
counter delta whose stamp (an add's and a remove's tag) names the stream. Each
entity lists its distinct stamps once and its rows name them by index.

```cddl
doc-state = { "v": 2, "entities": [* entity],        ; sorted by id
              ? "members": [* member] }              ; in stamp order
member = [group: bstr .size 16, size: uint, stamp]
entity = {
  "id": bstr .size 16, "kind": tstr,                  ; registry tag
  "stamps": [* stamp],                                ; distinct, ascending
  "created": bool, "create": s / null, "legacy": s / null,
  "patch_ms": uint / null, "head": s,
  "registers": [* [field, bstr / null, origin, s]],   ; each register's winner
  "losers":    [* [field, bstr / null, origin, s]],   ; the rest of its antichain
  "maps":      [* [field, key, bstr, origin, s]],
  "adds":      [* [field, bstr, s]],
  "removes":   [* [field, bstr, bstr .size 16, bstr .size 16, uint]],
  "deltas":    [* [field, int, s]],
  "versions":  [* version],                           ; in stamp order
  "frontier":  [* [v, s]],                            ; F(versions[v]) reaches s
}
version = [s, kind: "legacy" / "patch", origin, create: bool,
           parents: bstr / null, group: [bstr .size 16, uint] / null,
           fields: bstr, head: bool]
s = uint                                              ; index into "stamps"
v = uint                                              ; index into "versions"
stamp = [hlc_ms, hlc_logical, device: bstr .size 16, seq, stream: bstr .size 16]
```

Values are the canonical CBOR bytes the merge tables hold. Version 2 adds the
register losers, the versions (ADR-0065 §1) and their causal frontiers (§2),
so a version above the snapshot whose parents it compacted away still orders
against them, and a conflict outlives the ops that caused it (§8). A version-1
document is still joined: its registers join as writes that reach only
themselves.

`versions` carries the versions the writer still holds; one it pruned is read
by no version a joiner can still fold. A pruned version can still have been a
group member (ADR-0065 §6), and a joiner holding the rest of its group needs
it present, so `members` names every group member of the stream whose version
the writer pruned (D14, D25). The key is absent when there is none, and a
build that does not read it ignores it.

### Retained envelopes

Every op of the stream at or below the frontier whose effect is not in
`doc_state`, verbatim and in stamp order: control ops, focus and review
records, parked ops, and the members of a group still waiting for the rest of
it (ADR-0065 §6), which compaction never deletes either. A writer refuses to write a snapshot while it holds an
op above its device's contiguous prefix, since no frontier could state it. Before each
compaction the prefix goes on past a gap whose upper end has been held for
`pass_gap_after_ms` (37 days), so that no gap stops the snapshots for good
(`crates/sunrise-core/src/engine/passed.rs`,
[ADR-0086](../11-adr/0086-a-device-gives-a-relay-back-what-it-lost.md) §9). An op that comes
from inside the gap later is applied and added to the snapshot. `core-v0.2.0` reads a snapshot that
goes past a gap, and then drops such an op; it has the edit within two days once it is updated and
somebody writes in the Stream. An op of the gap that it holds itself it adds to no snapshot. So
update every device before one that was offline for more than a month is relied on to bring its
edits.

## Applying a snapshot

`Engine::apply_snapshot_into` checks, in order:

1. the magic prefix and the format version, and that an op fits above each place;
2. the signature, under the writer's cert as this vault holds it, or under the
   carried cert once it verifies under an identity on this account's chain;
3. that the writer is not revoked;
4. that the frontier is sorted and the digest is the digest of it;
5. that the body opens under a key this replica holds at `epoch`;
6. that every frontier entry this replica's own prefix reaches agrees with its
   own chain root there.

A record that fails 1 to 4 or 6 is refused. One of the vault-meta stream whose
writer fails 2 or 3 has the ops it carries read first, and its writer is judged
again (§Transport, "The vault-meta stream's own pin"). With no key at `epoch`
the outcome is `NoKey`, and with every entry already reached it is `Covered`; neither
writes anything. Otherwise the retained envelopes go through the ordinary
receive path, each verified on its own. If one is still waiting for a key, the
outcome is `Pending` and no floor rises. If one's writer has no cert here yet,
the apply fails with `UnknownDevice` and no floor rises either: certs travel in
the vault-meta stream, so a device that holds none applies that stream's
snapshot first. Then `doc_state` is **joined** into
the local merge state, every entity it names is re-projected, and each frontier
device's floor rises to its entry. An entry above the relay's head of its device
moves nothing: its place is noted as missing, and the state is joined all the same
([ADR-0086](../11-adr/0086-a-device-gives-a-relay-back-what-it-lost.md) §8, which also
says what is believed where a relay has no heads to give). The driver
asks for the heads after it fetched the record.

The join folds each row in through the write an op carrying it would have
used. Versions join first, keyed by op-ref; each frontier entry keeps the
greater of the held and the joined stamp, and the entity's frontiers and heads
are recomputed with the joined ones as their floor. Registers and losers then
join through the register fold, which reads the order through them. A version
of a group, and an entry of `members`, records its member as present, so a
member this replica holds back completes once the snapshot brings the rest. Every such write is idempotent and order-independent, so a replica that
joins a snapshot and then applies the ops above its frontier holds what a
replica that replayed every op holds, whatever it held before. Applying a
record twice, or one older than the replica, changes nothing.

A snapshot's state is attested by its writer's signature and nothing finer: the
ops it folded are gone. That is the trust compaction trades for bounded
storage, and the reason a revoked writer's snapshot is refused.

## Catch-up

A device that joins an account, or returns after the relay has trimmed what it
missed, applies the stream's latest snapshot and then the ops above its
frontier, which the relay replays from the cursor the snapshot set. A device's
own old ops can be folded too: its floor covers them, it never reuses their
seqs, and no receiver treats the hole as a gap.

### Transport

[ADR-0068](../11-adr/0068-a-streams-snapshot-travels-as-a-pinned-blob.md) is
the decision record; the code is `crates/sunrise-core/src/snapshot_sync.rs`
(both legs), `crates/sunrise-server/src/api/snapshots.rs` (the pin) and
`crates/sunrise-server/src/store/snapshots.rs` (relay migration 0006).

**Publish.** A record is a blob, not a frame: past about five thousand tasks it
outgrows the 4 MiB frame cap. The stream's compactor uploads its latest record
through the blob routes, in chunks of at most 1 MiB, then pins it with
`PUT /api/v1/snapshots/{stream_id}` ([`../06-server/api.md`](../06-server/api.md)
§Stream snapshots). A replica publishes only a record it wrote, and only while
it is the stream's compactor, so a device the election has moved past never
pins its older record over its successor's. The one exception is a repair
(§Repairing a pin). The driver publishes before a
session reports `Live`, after running compaction if it is due, and on every
resync tick, after the compaction the tick already ran. On almost every session
there is nothing to upload; on the one with a record to upload, `Live` waits
for it, so a sync that ends at `Live` leaves the record on the relay. What it
published is remembered in memory per process, so a record is uploaded once,
and the first publish after a restart asks the relay what it pins before
uploading.

A record is not published while it covers an op of its writer's that the relay
has not acknowledged, such as the stream digest the same tick wrote. No other
device can hold that op, so if its writer never returned, no other record could
cover that one again. The next tick publishes it.

**Replacing a pin.** A pin deletes the blob it replaces, and a returning device
with the least id is the compactor again and writes a record on its first tick,
before it has read what it missed. So a device never discards a record it could
still learn from, and never lets one it cannot use stop the stream
(`crates/sunrise-core/src/snapshot_sync/pins.rs#replace_pin`). Before it replaces a
pin, it fetches the pinned record and compares the two frontiers, which travel
in clear. One its own record covers is replaced, once what it holds is joined. The frontier is only a claim
until the signature is checked, so one that reaches further is applied, with
every check of §Applying a snapshot, and what that comes to decides:

| The pinned record | What the device does |
|---|---|
| applied, or already held here in full | writes its own record again, which now covers both, and publishes that one |
| of another history than this device's (`other_history`), by a member | joins what it states, and publishes a record that has both sides (§Repairing a pin, a forked device) |
| refused, for another reason that can never become untrue; not a record of this stream; a pin whose blob is gone or is another | replaces it with its own at once, and logs `sync.snapshot.replaced_refused` where the record was refused |
| refused, for a reason an op of the vault-meta stream can make untrue | keeps it, until this session has the whole vault-meta stream and a second look finds it still refused; then it is replaced as above |
| not readable until a key, a cert, a newer build or the time has come | keeps it, and logs `sync.snapshot.withheld` |

A replaced record can be the relay's only copy of ops it no longer holds, so
what decides between the two rows of refusals is whether the refusal can ever become
untrue. Every reason, as `SnapshotRefusal::revised_by`
(`crates/sunrise-core/src/engine/snapshot.rs#SnapshotRefusal`) states it:

| Refused as | Can it become untrue? | |
|---|---|---|
| `malformed` | never | the bytes alone decide it; a newer format is not refused as this |
| `forged` | never | a device's id is the hash of its signing key, so no later cert gives the writer another key, and the digest is of the bytes alone |
| `other_history` | never | the first op held at a position stays the one held, and a floor keeps its root; what it states is joined all the same |
| `revoked_writer` | yes, by the vault-meta stream | a revocation is withdrawn by its author ([ADR-0056](../11-adr/0056-a-revocation-is-withdrawn-only-by-its-author.md)), and unwound once its author is found revoked ([ADR-0041](../11-adr/0041-peer-side-revocation-is-a-fold.md)) |
| `unverified` | yes, by the vault-meta stream | the writer's cert verifies under no identity here, or the receive path refused an op the record carries; that stream brings the certs and identities both are checked against |
| `wrong_key` | yes, by a key | two devices can have minted one epoch, and the key that opens the body, or an op the record carries, may still arrive |
| `clock_ahead` | yes, by time | a stamp is too far ahead of this device's clock |

`NoKey`, `Pending`, `UnknownDevice` and a newer build's record are not refusals:
each names what it waits for, and is kept like the last two rows. A reason has
to be placed before a new one compiles. A failure of the device's own, such as
storage, decides nothing, and the pin is asked about again after a wait.

This session has the whole vault-meta stream once the relay has replayed it to
its end, reports no gap on it, and no op of it waits here for a key or for a
newer build, or was refused in that replay for something that may still come: a
key that opens it, its author's cert, the identity that cert is under, or the
time it is stamped at. An op this device failed to take for a reason of its own,
such as storage, counts too; only a damaged one does not. Such an op is neither logged nor deferred, and the relay
sends it again with every replay. Until then an op that
withdraws a revocation may still be to come, so the pin stays however often it
is looked at.

**A device can leave an op that never opens.** One sealed under a key nobody
holds, written to the vault-meta stream before its author was revoked, keeps a
refused pin in place for good: while the relay holds the op it is unread, and
after that it is a gap no record closes. A device that also pinned a record with
a frontier no other reaches stops that stream's snapshots. This is an accepted
limit. The op cannot be left out of the count because its author is the refused
record's writer: until it opens it may be that device's own cert, or its
revocation of the device that revoked it
([ADR-0041](../11-adr/0041-peer-side-revocation-is-a-fold.md) §1), and either can
make the record readable. Replacing the record then would delete the relay's
only copy of what it holds. What it costs is bounded: ops go on syncing, and
only a device behind the relay's retention is kept waiting. It is logged at
warn, as `sync.snapshot.blocked`.

A gap on that stream that no record closes therefore keeps every
such pin of the other streams in place. The session is `Degraded` for as long,
and the record of any device that has the missing ops ends both.

**The vault-meta stream's own pin** can carry what its writer is judged by: the
withdrawal of that writer's revocation, or the identity that admitted it, in an
op the relay evicted since. Waiting for that op to come another way would be
waiting for ever, and replacing the record would delete it unread. So where a
record of this stream is refused as `revoked_writer` or `unverified`,
`Engine::apply_snapshot_into` first puts the ops it carries through the ordinary
receive path, and then judges the writer again. Each of those ops is verified by
its own author's signature, as one from the relay is, so this trusts the refused
writer with nothing; the state and the frontier only its signature attests are
not used. If the writer is then a member's, the record applies. If not, every op
the record retains is in this vault, nothing is left in it that could overturn
the refusal, and a second look replaces it with the gap still open, since the
gap is what that record would have had to close. A record of this stream that
does not open here has not been read, so it stays until there is no gap.

The retained ops are not all the record carried. Edits of a Stream, context,
routine, place, shift or saved view are ops of this stream too, and compaction
folds them into `doc_state`, whose only attestation is the refused writer's
signature. They are not recovered from it, whoever made them. So replacing the
record can drop the relay's only copy of such edits that this device lacks.
Another device that has them puts them back (§Repairing a pin). Where none does,
they are lost.

A kept pin is fetched again only once something it may wait for has changed:
the keys, certs, identities, revocations or waiting ops this vault holds, or
the hour (the backstop for a clock, and for whatever is not counted). What was
withheld is published then. A record that taught the device something also moved
its cursors, so the session re-subscribes, and is `Live` once that replay ends.

The device names the pin it read when it pins (`?replaces=`), and the relay
refuses if another record is there by then, so one pinned during the upload is
read like any other. The upload that lost stays on the relay unreferenced, as a
key bundle's does. A relay from before that condition ignores it. The device
reads the pin once more after its upload, which leaves the time between that
read and the pin: a record pinned in it, by a device racing this one over such
a relay, is still replaced unread.

A record by a writer that stays revoked is refused whenever it says it was
written, so ops only it covered are gone from the relay with it, until a device
that has them repairs the pin.

**Repairing a pin.** The pinned record can lack ops the relay evicted and
another device still holds. `core-v0.2.0` leaves it so when it is the compactor
back from an absence, since it pins its own record without reading the one
there. A device behind those ops then stays `Degraded`. So a device that is not
the compactor puts right a pin that has lacked an op it holds for
`repair_after_ms`
([ADR-0084](../11-adr/0084-any-device-repairs-an-incomplete-snapshot-pin.md);
`crates/sunrise-core/src/snapshot_sync/pins.rs#repair_overdue`), where a day's record
from the compactor should have covered it. It runs wherever a record is
published:

1. It compares what it has held for that long with what the compactor has
   acknowledged (`peer_frontiers`, and the compactor's own record where that was
   applied here). An op counts from when it arrived, or from when the relay had
   it if this device wrote it. Where the compactor has acknowledged all of it,
   and this device knows of no fork, nothing is asked of the relay. A digest
   that alone is not acknowledged is what an idle account is left with, and also
   what a compactor above a gap looks like, which can write no record. For that
   the other members look in turn, a day apart, and each after twice the time it
   waited before, up to two weeks (`crates/sunrise-core/src/engine/compaction.rs#is_due`).
   Nothing is asked either where this device could publish no record: it holds an
   op of the stream above a gap it has not passed, or one of its own that the relay has not
   acknowledged. Both are seen before a record is written.
2. Otherwise it reads the pin, at most once per `repair_every_ms` for each stream,
   and compares the record's frontier. A record it wrote or applied, or that this
   process has read before, is not fetched. One that reaches everything ends it
   here, but only where its signature checks out and its writer is not revoked: a
   record this device refuses is applied by no other either, however far it says
   it reaches.
3. Otherwise it replaces the pin as above: it applies the record it can read, and
   pins one that covers both. A record it may come to read stays, and is looked
   at again when what it waits for has come. One refused as `revoked_writer` or
   `unverified` is replaced on the second look, as above.

A request or an upload that fails is tried again after five minutes, then after
twice as long each time, up to `repair_every_ms`. Uploads that other devices
kept overtaking count as a failure. The compactor's own record waits the same
way. When the next look and the next attempt are due is kept in `pin_repairs`, so
a restart brings neither forward. A clock put back does not put them off for
longer than `repair_every_ms`. A chunk refused for the relay's rate limit is not
such a failure: attachments spend the same byte budget, so the upload waits as
long as the relay asks and goes on. The session does nothing else meanwhile, so
all the streams of one pass, and the key bundle after them, share one minute of
such waits. Once it is spent, a chunk that is refused is a failure like any
other.

**A forked device.** Two chains of one device that differ from some place on are
a fork. A build from before
[ADR-0079](../11-adr/0079-a-restore-never-reuses-a-sequence-number.md) made one
when it restored an older copy of its vault. A device holds one side, and a
record of the other is of another history (`other_history`). Such a record is
not thrown away. If its writer is a member, a device that has to replace it or
catch up from it joins its state, which holds every edit under its own stamp,
and takes its frontier for every device but the forked one
(`crates/sunrise-core/src/engine/snapshot/pin.rs#join_fork`). The record it then
pins has the edits of both sides. Its frontier states only one, so a device
joins a member's record before it replaces it, also where its own covers all it
states. A device that is not the compactor adds its side for each forked device,
and again where a later pin lacks an entity it has held for `repair_after_ms`,
eight times at most. Then it leaves the pin alone, so the two do not take turns
for good. The stream is listed in `SyncStatus::forked`, which `sunrise sync
status` prints.

Two devices that repair one pin settle: the later one reads the other's record
first, and once the pin reaches what both have held, neither publishes again.
The compactor, or any other device behind, applies the repaired pin on its next
re-subscribe. `core-v0.2.0` reads it when its next session starts.

What it does not repair, and why, is in ADR-0084 §Limits. In short: it takes up
to a week and a day; some device with the ops, and with no gap below one it
holds, has to come online; and a `core-v0.2.0` compactor that writes its next
daily record before it has caught up puts its incomplete one back, for the next
repair to replace.

**What the relay keeps.** One record per stream, the last one pinned: a new pin
deletes the blob the old one named. Pins are not op retention's, so a record
outlives every op it covers, and they go only with the account. The relay
reads one thing from the record, its cleartext magic prefix, and refuses to
pin a blob of any other kind.

**Recover.** The relay's gap event names its stream, in the SSE `Error`
payload's optional `stream_id`. The driver asks for the stream's pin, fetches
the blob, checks it hashes to the pinned id, and applies it (§Applying a
snapshot), which raises the stream's floors and cursors to the record's
frontier. It then re-subscribes every stream from its cursors, and the relay
replays only what lies above them. This runs before another frame is read, so
the replay the gap preceded lands on the raised floors.

- **Applied.** The stream is caught up, and the session is `Live` again once
  the replay past the record's frontier has ended. Another gap on it while the
  relay pins the same record means that frontier is still below what the relay
  evicted, and the session latches `Degraded`.
- **Deferred.** The record cannot be applied yet (`NoKey`, `Pending`, a writer
  whose cert has not arrived, or a refusal that can become untrue), or the relay
  could not be reached. The session latches `Degraded`, and the stream is tried again after any other record
  applies and on the next gap the relay reports (the resync tick
  re-subscribes). Once every gapped stream of the session has been caught up,
  the state goes back to catching up.
- **Failed.** No record is pinned, the one pinned adds nothing (`Covered`), or
  it is refused for a reason that never becomes untrue. The session latches
  `Degraded`, as every gap did before.

A gap stays open until one of two things closes it, in this session or a later
one. Each re-subscribe has the relay report every gap that stands, and each
report reads the stream's pin: a record the session has not tried is fetched
and applied, whatever the last one came to, and one it has tried is not
fetched again. And a replay the relay ends without reporting a gap closes the
gap, however the ops arrived. What the state then does is in
[`../05-sync/overview.md`](../05-sync/overview.md) §`Degraded`.

A new device needs nothing extra: its empty cursors draw a gap on every stream
whose early ops were trimmed, and the vault-meta stream's record brings the
certs and key envelopes the other streams' records need.

**What it does not cover.** A record is as fresh as the compactor's cadence,
one day. Under the relay's age bound that is always enough; under its size
bound a stream busy enough to evict 256 MiB in a day can outrun its record. A
returning device that is itself the compactor finds only its own last record,
unless it was away long enough for another to be elected and publish.
Both leave the device `Degraded`, as before.

## What stays forever

Nothing that is not an entity write: device certs, key envelopes,
revocations, identity transitions, focus and review records, and parked ops.
The version rows a device that can still write has not passed (§Pruning
version rows).
Each device's tip. The latest snapshot per stream, on its compactor, on any
replica that applied it, and pinned on the relay.

## Server side

The relay does not compact and cannot: it never reads an op. It pins each
stream's latest snapshot record (§Transport). Its op retention is
unchanged, 30 days or 256 MiB per channel
(`crates/sunrise-server/src/relay_log/append.rs#DEFAULT_MAX_AGE_MS`,
`crates/sunrise-server/src/relay_log/append.rs#DEFAULT_MAX_BYTES`). Compaction makes
that bound survivable: a device beyond it catches up from a snapshot rather
than from ops nobody holds.

## User-visible effect

None in the normal case. An entity's activity feed and the review trends read
the op log, so they reach back as far as the retention window and no further.

## Test surface

- `crates/sunrise-core/src/engine/tests/compaction.rs`: a missing
  acknowledgement holds a fold back and a digest releases it; the retention
  window; a silent or revoked device is not waited for; a replica writes on
  above its floor; a re-delivery below a floor is a duplicate and a forged op
  at it is fork evidence; what compaction never deletes; the compactor
  election; a device bootstrapped from a snapshot and its tail equals one that
  replayed every op, in projection, cursors and digest; a snapshot written
  after a fold; parked ops carried by a snapshot; a covered snapshot; a
  forged, foreign or divergent one is refused; the clock primed from the
  floors.
- `crates/sunrise-core/src/engine/tests/prune.rs`: each condition of the
  pruning rule on hand-built versions; a property that devices editing,
  syncing, acknowledging and compacting in any order hold what a replica that
  never pruned holds; the bound on an entity's rows; a silent device holding
  pruning back; the documented fold of a late version naming a pruned parent;
  a rebuild after pruning; a joiner of a pruned replica's snapshot; and the
  group members a snapshot names present.
- `crates/sunrise-core/src/sync_driver/tests/snapshot_recovery/repair.rs`: a
  compactor left behind by its own pin catches up in its session once another
  device has repaired it; what a healthy or idle account asks the relay for; an
  absence is not taken for an overdue pin; an unreadable pin is kept; two
  repairing devices settle; a revoked or forged pin is never taken for complete
  (`repair/refused.rs`); a repair across a fork adds and then stops
  (`repair/forks.rs`); what a repair that cannot end seals and uploads, across
  restarts (`repair/backoff.rs`); a property that devices writing, reading each
  other with gaps and pinning over each other unread, in any order, end with
  every task that a device without a gap held or the pin had, and with every
  task everywhere once one device has no gap left; and one that nothing a member holds is lost, repairs
  settle and uploads stay bounded where a device is revoked, one is copied, pins
  are forged, the relay fails, and devices restart and join
  (`repair/storm.rs`).
- `crates/sunrise-core/src/sync_driver/tests/snapshot_recovery/repair/leaps.rs`:
  records go on past a gap, and no edit from inside one is lost, by devices that
  pass it on different days, were away, or have a wrong clock.
- `crates/sunrise-e2e/src/cross_version/repair.rs`: the same between a
  `core-v0.2.0` compactor and this build, over the real relay.
- `crates/sunrise-bench/benches/compaction.rs`: the op log at 10k and 100k
  tasks before and after a fold, the snapshot record that replaces it, and
  what both cost; and a report of the version rows an entity keeps against
  the versions it took and the devices that acknowledge them, held by a
  silent device and pruned once every device has passed them, with what the
  fold and a rebuild cost either way.
