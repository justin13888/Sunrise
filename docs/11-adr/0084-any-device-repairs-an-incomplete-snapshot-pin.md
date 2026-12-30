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
(`crates/sunrise-core/src/snapshot_sync/pins.rs#replace_pin`): it reads the pinned
record, applies it where it can, writes a record of everything it then holds,
and pins that. So the new pin covers the old one and what this device added. A
record it may still come to read is kept, for the reasons and with the second
look ADR-0068's path already has.

**A frontier counts only where the record would be applied.** A pin reaches
nothing if its signature is not its writer's, or this device holds its writer as
revoked. No member applies such a record, so a revoked device's record that
reaches everything leaves a new device as far behind as none would, and one that
claims to reach further than any op would otherwise end repairs for good. It
takes the path above, whose second look replaces it. The writer is judged at
each look, since a revocation can come after the pin.

Rejected: leaving a refused pin to the compactor. A device paired after the
relay evicted ops can have the least id, and is then the compactor and unable to
write any record.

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
acknowledged an op held here for `repair_after_ms`, or where this device knows
of a fork (§3), since no frontier says then what the record holds. An account
whose devices are all in touch asks nothing.

**A digest counts less.** A device does not acknowledge another's digest until
there is an edit to say more about, so an idle account is left with digests that
the compactor has not acknowledged. It cannot be left at that. A compactor that
lacks a digest and holds a later op of its author is above a gap, and writes no
record. It has acknowledged every edit all the same, so nobody else wrote one
either, and once the relay had dropped the edits a device that joined never got
them ([#1607](https://github.com/justin13888/Sunrise/issues/1607)).

So a device also asks where only a digest is not acknowledged, but the wait
between two such looks doubles: a week after the digest came, two weeks after,
and then every two weeks. An edit is in a pin within three weeks that way, and
the relay keeps it for thirty days. An idle account asks for each stream's pin
twice in three weeks. The other members take turns at this, in the order of
their ids and a day apart, so the first that can write the record does, and the
next finds it there. One that is away, that holds a gap of its own, that has no
key it may write under, or that is of `core-v0.2.0` is passed over by the next.
The compactor catches up from that record as from any other, and writes its own
again.

Rejected: letting a record leave a digest out. The chain root of a place above
the gap cannot be computed without the op, so the record would need a new form,
which older builds refuse, or a root taken from a peer on trust.

For anything but a digest it asks at most once per `CompactionPolicy::repair_every_ms`, a day by default,
for each such stream, and a process does not fetch a pinned record it has already
compared. A pin that was kept is looked at again sooner once something it may
wait for has arrived.

Rejected: reading every stream's pin once a day. It costs every healthy device a
request per stream.

**It checks before it writes, and waits after a failure.** A record is the whole
stream, sealed and uploaded. Whether this device could publish one at all is
asked of its own vault first: not while it holds an op of the stream above a gap,
and not while the relay lacks an op of its own that the record would cover. What
is pinned is read next, and the record is written last. After a failure the
stream is left alone for five minutes, then twice as long each time, up to
`repair_every_ms`; three uploads overtaken in a row count as one. A look that
ended in a doubt counts for an hour, so that a session too short for the second
look is followed by one that starts both over. The compactor's record waits after
a failure in the same way, since it is as large.

Both times are in the vault (`pin_repairs`, migration 0065). An app on a phone
starts many times a day, and kept in memory they were never reached. A time
further off than the longest wait was set by a clock since put back, and counts
as past.

### 3. A repair only adds, and two devices that repair one pin settle

Each names the pin it read (`?replaces=`), and the one that loses reads the
winner's record like any other. Once the pin reaches what each has held for
seven days, neither publishes again. A device that finds the pin complete
uploads nothing.

**A fork.** One device id can have signed two ops at one place, and different
devices then hold each: a vault that was copied, or that a build from before
[ADR-0079](./0079-a-restore-never-reuses-a-sequence-number.md) restored. Neither
side's frontier can state the other's chain, and each refused the other's record
as `other_history` and replaced it at once. So the relay lost what only that
record carried, and a repair and the compactor would have done it to each other
daily.

The state of a record is a join of writes under their own stamps, and it joins
with any other of the account's. So a device that finds a member's record of
another history joins the record's state, takes its frontier for every device
but the forked ones, and keeps its own chain of those. What it pins then has the
edits of both sides, and a device that holds neither gets both. A compactor that
was behind catches up from such a record too, since every other device's place in
it is as good as ever.

A record of the longer side shows no disagreement to a device that holds the
shorter: its frontier states only the end. That device has seen the fork all the
same, once it received an op of the other side (`fork_evidence`) or a digest
(`chain_divergence`), and then adds its side as well.

A record with both sides has the frontier of one, so what was added to it is not
stated anywhere in clear. A device that replaces a record by another member
therefore joins it first, also where its own covers all that it states. So does
one that only looks at it, where it knows of a fork, and one that catches up from
it, whether it knows of one or not, the recipient of a shared Stream among them.
Each has fetched the
record to compare it, so this costs a decryption. The exception is a record the
vault has stored, or that this process pinned: it knows all that is in those. A
record that this device's id signed is not one for that alone, since a second
copy of the vault signs with the same id.

The two still pin different frontiers, so one has to stop. It is the device that
is not the compactor. It adds its side for each forked device, once
(`pin_repairs.added`): a record it pins has its side of every fork it knows of
by then, however it learned of each. After that it takes a record of the other
history that reaches everything for complete. A later pin can lose that side
again, by a build that replaces what it does not read or by a revoked device. So
in a stream with a fork it also compares which entities the record names with
those it has held for `repair_after_ms`, counted from when they arrived as in §1
and from the stamp once the op that made one is folded away, and adds its side
again where one is missing. A `core-v0.2.0` compactor on the other side would
answer each, so it does that eight times at once and then once a week. The rate is
bounded and not the number: an edit that comes later still gets there, a week late
at most. `pin_repairs.adds` has the day by which all eight are given back, and a
count from before is a day long over.

A record can also hold an op at a forked place that is not in its state, such as
a focus record. This device has another op there and could only drop it, so a
repair leaves such a pin alone; the compactor replaces it, since otherwise no
record of the stream would be written again.

In each case the stream is in `SyncStatus::forked`, which `sunrise sync status`
prints, and `sync.snapshot.forked` is logged. It stays there: the histories never
agree again.

Rejected: never replacing a pin of another history. Where the compactor lacks
ops the relay evicted, it would stay behind for good. Rejected: letting each
replace the other's as refused. That loses one side. Rejected: joining the forked
device's place as well. Two replicas would then state one root for chains that
differ.

### 4. The repair has an entry point that asks no question

`crates/sunrise-core/src/snapshot_sync/pins.rs#repair_pin` makes the relay's pin of
one stream cover what this vault holds, and does not ask whether it is due or
who compacts. It does ask whether this vault could publish a record at all,
before it writes one. It keeps no count of how often it is called: its caller
paces itself. Whoever has other evidence that the relay lacks something, such as
a relay restored from a backup, calls that.

## Limits

- **It takes a week, and a day.** Until a pin is overdue the device behind stays
  `Degraded`. Ops the holder has already held that long are repaired at its next
  look.
- **A device holding the ops has to come online.** Ops that no device holds and
  no readable record carries are gone.
- **A device with a gap repairs nothing.** One that holds any op of the stream
  above a gap can write no record, since no frontier states what it holds. So it
  leaves the pin as it is, also where it holds ops the pin lacks, until its gap
  has closed or has been passed after 37 days
  ([ADR-0086](./0086-a-device-gives-a-relay-back-what-it-lost.md) §9). Where every
  device that holds a missing op has a gap of its own, none repairs the pin before that.
- **An older build goes on overwriting.** `core-v0.2.0` replaces the repaired pin
  with its own daily record until it has caught up, and it catches up from the
  pin only at the start of a session. Whichever record is pinned then decides, so
  the account converges once a session of it starts after a repair and before its
  next record. Updating it ends this. As a compactor above a gap it writes no
  record, as every build does, and catches up from the one another member pins.
- **What a device acknowledged and lost is not noticed.** `peer_frontiers` never
  falls. A compactor put back to an older copy of its vault is believed to hold
  what its digests once said.
- **A missing digest alone is noticed late.** A device that lacks only another's
  digest is `Degraded` with every edit in place. The compactor's next record
  brings it, or where it is the compactor that lacks it, the record another
  member writes in its place (§2), a week later at the earliest and three at the
  latest. Where no other member can write one, as where all of them are of
  `core-v0.2.0`, it waits until one can.
- **A member is believed.** A record signed by a device that is not revoked
  counts for as far as it says it reaches, so one that lies about it is taken for
  complete until its writer is revoked. A device that reads it believes less: a place
  counts only as far as the relay has had ops of that device, the reader's own among
  them ([ADR-0086](./0086-a-device-gives-a-relay-back-what-it-lost.md) §8, which says
  where the relay cannot vouch for that). A removed device can write such a record for one
  that has not heard of the removal. **A device that it made up can write one for all**,
  with the secret of an account identity that was replaced since: no revocation names that
  device, and a record is checked against every identity on the chain
  ([ADR-0041](./0041-peer-side-revocation-is-a-fold.md) §Decision 4). The places in that
  one count no further either, and what it says of the tasks themselves is believed.
- **A refused pin can still be blocked.** One refused as `revoked_writer` or
  `unverified` waits for the whole vault-meta stream here as it does for the
  compactor. An op of that stream nobody can open keeps it for good
  (`sync.snapshot.blocked`).
- **A forked device's edits are followed only so far.** What it makes is seen to
  be missing. A change it makes to something both sides have, after its side was
  added and at a place the other side has used, is not added again. Neither is an
  op at such a place that is not an item of the stream: it is only on the devices
  that received it. A fork below the compaction floor of both sides is not seen,
  nor is one whose longer side is pinned, by a device that holds the shorter and
  has received no op and no digest of the other. So a device that joined the
  account from a record with one side lacks the other's edits while nobody writes
  in the Stream ([#1647](https://github.com/justin13888/Sunrise/issues/1647)). The
  next op there, by any device, brings a digest that shows it the fork, and it
  reads the pin the same day. The recipient of a shared Stream reads the pin only
  where the relay reports a gap, and lacks that side until then. No fork is made any more: a
  restored vault skips the places it had used (ADR-0079).

## Consequences

- No wire, relay or record change. Older builds read a repaired pin as any other,
  except that one refuses a record of another history as before.
- Migration 0065 adds `pin_repairs`, which is local.
- `SyncStatus` gains `forked`.
- `CompactionPolicy` gains two fields, so code that builds one names them or
  takes the default.
- `sync.snapshot.published` can come from a device that is not the compactor.

## Revisit if

- Peers serve each other's ops. A device behind could then be sent what it lacks
  without a record.
- The compactor's cadence becomes longer than `repair_after_ms`.
