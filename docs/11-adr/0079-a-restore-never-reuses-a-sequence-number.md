# 0079 — Restoring a vault never reuses a sequence number

**Status:** accepted

**Amends** [ADR-0043](./0043-commit-tree.md) decision 6, which named a new
device id on restore as the remedy and left it to the restore flow.

**Issue:** [#1460](https://github.com/justin13888/Sunrise/issues/1460)

## Context

A device signs each op at `(stream, device, seq)`, and its next `seq` is one
past the last op of its own that its log holds. Putting an older copy of the
vault back, from a snapshot or a copy beside it, shortens that log. An edit
made before the relay had replayed the missing ops was signed at a position
whose op the device had already sent.

Every replica keeps the first op it holds at a position and never applies
another ([ADR-0043](./0043-commit-tree.md) §4). So a two-device test over a
real relay lost data on both sides: the peer never applied the new edit, and
the restored device never applied its own earlier one. That breaks the
invariant the project is ranked against, on a path the app offers as the way
to get data back.

ADR-0043's remedy, a new device id, is not one a restore can apply. A device
is admitted by a cert the account identity signs, and a device that joined by
pairing does not hold that key. It would also leave a dead device in every
peer's compaction frontier.

## Decision

**1. A restore names what it replaced.** The restore runs with no key, so it
cannot read the file it moves aside. It writes the file's name to
`vault.db.replaced-by-restore`, before the move and again after it, so a crash
at any point leaves the next open able to tell what happened. The `-wal` moves
first, so one found at the new name means the move began. When there is no
`vault.db` to move, the note names a file that does not exist, which decision 5
treats as one that cannot be read.

**2. The next open raises a floor before it can sign anything.**
`own_seq_floor` (migration 0062) holds the highest `seq` the replaced file had
used in each stream, compacted ops included. The next `seq` is above it, for
good. A floor says nothing about the ops below it, which is why it is not a
`compaction_floor`. In the same transaction it takes the Stream keys the file
held, with the devices known to hold each. The log does not carry them all: a
paired device never seals a key envelope to itself, so its vault has the only
copy it can open of a key it minted.

**3. Then it replays the replaced file's ops** through the ordinary receive
path, which verifies each signature again and merges it as a delivery. That
includes the ops in `deferred_ops`, which were waiting for their key: they are
parked again, since the relay may have evicted them. An op whose key is now
held is applied. Ops the relay never acknowledged go back in the outbox, and
attachments still waiting to upload are queued again. The device's chain ends
up whole. The note is deleted once this succeeds. The replay is safe to
repeat: an op already applied is not applied again, but it is still queued if
the file shows it unacknowledged.

**4. A vault that never synced is left at the copy.** No op was acknowledged
and none came from another device, so nobody else holds a position. The
replaced file and the copy both have to say so.

**5. A replaced file that cannot be read** gives no floor, so the device skips
2^20 positions ahead in every stream. It does so even when the restored copy
never synced: the vault may have synced after the copy was taken, and only the
file that cannot be read would have shown it.

## Consequences

- **In a synced vault, restoring repairs the file; it does not undo edits.**
  That was already true a moment later, when the relay replayed them. To get
  old content back, open the snapshot read-only and copy from it.
- After an unreadable replacement, positions the relay no longer holds stay a
  gap in that device's chain. No edit is lost, and since
  [ADR-0086](./0086-a-device-gives-a-relay-back-what-it-lost.md) §4 the gap is
  shown as skipped and peers no longer re-fetch its later ops on every catch-up.
  Compaction still waits for it, and no snapshot record of the stream can be
  written by a device that holds an op above the gap. Removing the device does not
  clear that, and neither does pairing it again. A vault that truly never synced pays the same for
  an unreadable or missing file, because nothing can tell the two apart.
- After an unreadable replacement, a Stream key this device minted after the
  copy and never sent is gone, and so is what was written under it.
- Between a device's first send and the first acknowledgement, a vault looks
  as if it never synced. A restore in that window can still reuse a position.
- State that is not in the op log and was written after the copy is not
  carried, other than Stream keys, ops waiting for a key, and queued uploads.
- Replacing `vault.db` by hand leaves no note and gets none of this. Restore
  through Sunrise.

## Alternatives considered

| Option | Why not |
|---|---|
| **A new device id** | A paired device cannot certify one, and the old id stays in every peer's frontier. |
| **A floor with no replay** | Ops never sent would be a permanent gap, and the relay may have evicted the others. |
| **Refuse edits until the relay catches up** | Locks the vault for as long as the relay is unreachable, which can be forever. |
| **Apply both ops at a forked position** | Needs every replica of every version to agree on it. ADR-0043 leaves it as follow-up work, and it would not help builds already released. |
