# 0084 — Any device repairs a pinned snapshot record that lacks what it holds

**Status:** accepted

**Amends** [ADR-0068](./0068-a-streams-snapshot-travels-as-a-pinned-blob.md) §2,
which has only the stream's compactor publish. It still publishes every
ordinary record. This adds the one case where another device does.
**Depends on** [ADR-0043](./0043-commit-tree.md) §5 (a device's digest
states what it holds) and [ADR-0059](./0059-client-op-log-compaction.md) §5 (the
compactor).
**Built by** [#1538](https://github.com/justin13888/Sunrise/issues/1538).

## Context

The relay keeps one snapshot record per stream, and a device behind what the
relay evicted has nothing else to catch up from. The record can come to lack
evicted ops that another device of the account still holds:

- `core-v0.2.0`, which is released, pins its own record without reading the one
  it replaces. When it is the device with the least id and returns from an
  absence, it is the compactor again, and its record can replace a complete one.
- A pin whose writer stays revoked is replaced by a record that lacks the edits
  folded into it ([compaction.md §Transport](../04-storage/compaction.md#transport)).
- An account either has happened to keeps that pin after every device is updated.

Only the compactor published, so the device holding the ops deferred to the one
lacking them for as long as that one was a known device, and never looked at the
pin again. The device behind stayed `Degraded` and without the edits.

## Decision

### 1. A device other than the compactor repairs an overdue pin

A pin is **overdue** for a device when it does not reach an op that device has
held for `CompactionPolicy::repair_after_ms`, seven days by default. The
compactor writes a record a day, so in a healthy account a pin is overdue only
when the compactor has been away for that long.

That device takes the path the compactor takes when it replaces a pin
(`crates/sunrise-core/src/snapshot_sync.rs#replace_pin`): it reads the pinned
record, applies it where it can, writes a record of everything it then holds,
and pins that. So the new pin covers the old one and what this device added. A
record it may still come to read is kept, for the reasons and with the second
look ADR-0068's path already has.

How long an op has been held counts from when this vault received it, not from
its stamp. A device back from two weeks offline holds edits two weeks old, and
the relay has just received them.

Rejected: electing whoever holds the most as the compactor. The election is
computed by each device from what it last heard, so the devices that disagree
about what exists would also disagree about who compacts. Rejected: publishing
as soon as a pin lacks anything. Every record lacks what was written since, so
every device would answer every other's record. Rejected: having the relay order
records. It reads no frontier (ADR-0068 §2).

### 2. It looks at what the compactor has said before it asks the relay

A digest states the frontier its author holds, and `peer_frontiers` keeps it. A
device asks for the pin of a stream only where the compactor has not
acknowledged an op held here for `repair_after_ms`. Digests themselves do not
count, since a device does not acknowledge another's digest until there is an
edit to say more about. An account whose devices are all in touch, or idle, asks
nothing.

It asks at most once per `CompactionPolicy::repair_every_ms`, a day by default,
for each such stream and process, and does not fetch a pinned record it has
already compared. A pin that was kept is looked at again sooner once something
it may wait for has arrived.

Rejected: reading every stream's pin once a day. It costs every healthy device a
request per stream. Rejected: a client migration that records when a stream was
last asked about. The cost of asking again after a restart is one request, on
the streams of an account that already has a device behind.

### 3. Two devices that repair one pin settle

Each names the pin it read (`?replaces=`), and the one that loses reads the
winner's record like any other. Once the pin reaches what each has held for
seven days, neither publishes again. A device that finds the pin complete
uploads nothing.

### 4. The repair has an entry point that asks no question

`crates/sunrise-core/src/snapshot_sync.rs#repair_pin` makes the relay's pin of
one stream cover what this vault holds, and does not ask whether it is due or
who compacts. Whoever has other evidence that the relay lacks something, such as
a relay restored from a backup, calls that.

## Limits

- **It takes a week, and a day.** Until a pin is overdue the device behind stays
  `Degraded`. Ops the holder has already held that long are repaired at its next
  look.
- **A device holding the ops has to come online.** Ops that no device holds and
  no readable record carries are gone.
- **An older build goes on overwriting.** `core-v0.2.0` replaces the repaired pin
  with its own daily record until it has caught up, and it catches up from the
  pin only at the start of a session. Whichever record is pinned then decides, so
  the account converges once a session of it starts after a repair and before its
  next record. Updating it ends this.
- **What a device acknowledged and lost is not noticed.** `peer_frontiers` never
  falls. A compactor put back to an older copy of its vault is believed to hold
  what its digests once said.
- **A missing digest alone is not noticed.** A device that lacks only another's
  digest is `Degraded` with every edit in place, until that device writes again.
- **A pin complete by its own account is believed.** The comparison reads a
  frontier that nothing here has verified. A record that claims more than it
  holds is read by the compactor before it is replaced (ADR-0068 §2), not here.

## Consequences

- No wire, relay, storage or record change. Older builds read a repaired pin as
  any other.
- `CompactionPolicy` gains two fields, so code that builds one names them or
  takes the default.
- `sync.snapshot.published` can come from a device that is not the compactor.

## Revisit if

- Peers serve each other's ops. A device behind could then be sent what it lacks
  without a record.
- The compactor's cadence becomes longer than `repair_after_ms`.
