# 0086 — A device gives a relay back what it lost

**Status:** accepted

**Depends on** [ADR-0043](./0043-commit-tree.md) (per-device chains and the
digest), [ADR-0068](./0068-a-streams-snapshot-travels-as-a-pinned-blob.md) (a
stream's pinned record) and
[ADR-0084](./0084-any-device-repairs-an-incomplete-snapshot-pin.md) (any device
repairs one). **Amends**
[ADR-0079](./0079-a-restore-never-reuses-a-sequence-number.md), whose gap
after an unreadable restore this shows and stops fetching around.
**Built by** [#1467](https://github.com/justin13888/Sunrise/issues/1467), which
took over [#1469](https://github.com/justin13888/Sunrise/issues/1469).

## Context

A device that has an acknowledgement for an op never sends it again. A relay put
back from a backup has lost every op it acknowledged since the backup, and does
not know it: it reports no gap, and its replay ends as if whole. The ops stay on
the devices that had them. A device that was away, or is paired later, never gets
them, and no screen says so.

The next op a device writes makes it worse. It stands above the ones the relay
lost, and from then on the relay's highest `seq` of that device looks right.

Two more things were known to the vault and shown to nobody: a chain with two
histories, and an op that others name and this vault does not hold. And a device
whose restore could not read the vault it replaced skips 2^20 numbers
(ADR-0079 §2). Its peers' contiguous prefix ends below that gap for ever, so
each `Subscribe` fetched everything above it again.

## Decision

### 1. A session asks how far the relay reaches before it sends anything

`POST /api/v1/sync/heads` answers, for each stream asked about, the highest `seq`
the relay has had of each device: what is in its log, and what it evicted. The
driver asks once a session, for every stream it syncs, before it subscribes and
before it empties the outbox.

If the question fails, the session ends and nothing is sent in it, since an op
sent then would hide what is lost below it. A relay too old to have the route
(404 or 405) is synced with as before.

Once a session is enough, since a log cannot go back under one. The relay must be
stopped for a backup to be put in place, and that ends every session. Swapping
the database file under a running relay is not supported.

Rejected: comparing chain roots. A root says that two logs differ and not where,
and the relay cannot compute one: it does not read an op's hash. Rejected: having
the relay announce an epoch that a restore changes. It relies on the operator to
say that they restored, and names no op.

### 2. A device sends its own lost ops again

Each op this device wrote above the relay's head goes back into its outbox, in
order, unless it is waiting there already. That is written to the vault before
anything is sent, so a session that breaks off half way loses nothing: the rest
still wait, whatever the head says next time. An op that arrives twice is stored
twice and applied once ([ADR-0033](./0033-relay-batch-dedup-is-whole-batch.md)).

The outbox is sent in batches of at most 1 MiB, since this can be months of ops.
The ops of a stream go in the order of their numbers, whatever the clock said when
each was written, so a session that is cut off leaves none above one it did not send.

### 3. A snapshot record carries the rest

Three kinds of op cannot be sent again as ops: those another device wrote, this
device's own that were folded into a snapshot, and those of a device that is gone.
Their effects are in this vault, so a record of the stream carries them. When the
relay has every op this device can send, the device looks at the pinned record,
and if it does not reach what was lost, repairs it at once through ADR-0084's
path instead of after seven days. No second way to repair a pin is added, and a
pin that already reaches it costs one read.

It looks before it publishes any record of its own. A compactor's daily record would
carry what was lost as well, and the relay would be whole again with nobody told
that it had been behind.

A device behind does not hear of a gap from such a relay. So once a stream has
replayed whole, a device that knows it lacks an op of it (an op it holds names
it, or a digest reaches further) reads the pinned record, once an hour at most.
That does not make the session `Degraded`, which says that the relay reported a
gap.

**Peers do not serve each other's ops yet.** A device could hand on another
device's sealed op: its writer signed it, and the relay does not ask who brings
it. But every device that holds the lost ops would find the same loss when it
connects and send all of them, and the relay deduplicates whole batches and not
ops, so each device's copy would be stored and fanned out. Choosing the one that
sends takes an agreement the devices have no channel for. A record does not have
the problem: the relay keeps one per stream, and the second device to look finds
it there. What a record does not carry is an op that is not one of a stream's
items, such as a focus record ([compaction.md](../04-storage/compaction.md)). One
of those comes back only from the device that wrote it. This is looked at again
when that is seen to matter.

### 4. A leap is shown, and is not fetched around

The first op above a leap says that it is one. It names no predecessor, which
only a device that does not hold it leaves out, and the gap is at least 2^19
wide, more than a device writes in years. Where that holds, and nothing names an
op in between, a `Subscribe` starts from the end of the run above the leap.

The contiguous prefix does not move. It is what a digest and a record state, and
both must go on saying that nothing is known between. So the cursor sent to the
relay is worked out each time and stored nowhere. An op that names one inside the
gap brings it back down, and the relay is asked for all of it again.

That is safe for a peer. It was sent the op above the leap, and the relay sends a
device's ops in order, so it has been sent what the relay has below. The device that
leapt wrote that op itself, and what its restore lost may still be on the relay. So
each time its vault is opened it asks from the end of its own prefix, until one
replay has ended.

A leap is counted as skipped and not as missing.

### 5. Each client says it in words

`SyncStatus` carries the ops known to be missing, the forked streams, the streams
the relay was behind on with what became of each, and the leaps.
`sunrise_client_core::sync_health` turns them into one ordered list, and
`sunrise sync status` and Settings › Sync print it. With nothing on it they say
that nothing is **known** to be missing, which is all a device can say.

The badge does not change. It is about the connection.

## Consequences

- A relay restored from a backup gets back every op whose writer still has it, and
  the effects of the others from any device that has them, as soon as each
  connects.
- **A hole below the head is not found.** A head is a maximum. If a device that
  runs a build without this has written since the restore, its new op hides what
  is lost below it. Its peers still count the ops as missing where an op or a
  digest names them.
- A stream shared by another account is not compared: this account may not send
  ops of the owner's, and its owner's devices do this for it.
- A device that holds an op above a gap, a leap included, can write no record of
  that stream (ADR-0059). It says that the relay is behind and that it cannot put
  it right, and another device has to.
- A relay's log is not all that a backup lacks. Device revocations and attachment
  bytes given to it since are not sent again by this
  ([#1593](https://github.com/justin13888/Sunrise/issues/1593)).
- Asking costs one request a session. The answer names devices and numbers that
  the relay already keeps, and is given only to a device of the account.
