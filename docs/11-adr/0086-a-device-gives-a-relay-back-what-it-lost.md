# 0086 — A device gives a relay back what it lost

**Status:** accepted

**Depends on** [ADR-0043](./0043-commit-tree.md) (per-device chains and the
digest), [ADR-0068](./0068-a-streams-snapshot-travels-as-a-pinned-blob.md) (a
stream's pinned record) and
[ADR-0084](./0084-any-device-repairs-an-incomplete-snapshot-pin.md) (any device
repairs one). **Amends**
[ADR-0079](./0079-a-restore-never-reuses-a-sequence-number.md), whose gap
after an unreadable restore this shows and stops fetching around, and
[ADR-0056](./0056-a-revocation-is-withdrawn-only-by-its-author.md) §5, whose
revocation any device may now tell the relay again.
**Built by** [#1467](https://github.com/justin13888/Sunrise/issues/1467), which
took over [#1469](https://github.com/justin13888/Sunrise/issues/1469), and by
[#1593](https://github.com/justin13888/Sunrise/issues/1593) (§6 and §7), and
[#1632](https://github.com/justin13888/Sunrise/issues/1632) (what retention keeps, in
§6), and [#1648](https://github.com/justin13888/Sunrise/issues/1648) (§8).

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

A record is believed only as far as the relay's heads reach (§8), and here they do
not reach what was lost. So a device that reads it shows the edits, and goes on
counting the ops as missing until the device that wrote them connects and sends them
again. Where that device has folded them, the gap closes with the next op it writes.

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

The contiguous prefix does not move until §9 lets it. It is what a digest and a
record state, and until then both must go on saying that nothing is known between. So the cursor sent to the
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

### 6. Any device tells it again which devices are revoked

A relay that forgot a revocation serves the revoked device: it sends it every op
and takes its own. That is open for as long as nobody says so, so it is closed by
the first device that connects and knows, whichever that is, and nobody has to do
anything.

- **The device asks first.** `POST /api/v1/devices/standing` answers, for each
  device named, whether the relay serves it, refuses it or has never heard of it.
  A session asks once, about the devices the vault holds revoked and those this
  device let back in, after the relay has replayed the vault-meta stream. A vault
  that never revoked a device asks nothing. It asks again when that set changes.
- **A revocation is told for the device that made it.** `POST
  /api/v1/devices/by-vault-id/{id}/revocation` names that device's key and the time
  of the revocation, and the relay records those and not the caller's. So it is
  still the one device ADR-0056 §5 names that can have it undone.
- **A device the relay has never heard of is recorded as revoked.** The backup may
  be older than its registration, and without a row it would register again.
- **The withdrawing device asks for its reinstatement again** where the relay
  refuses a device it let back in.

**The order holds without a clock.** The call says how far the caller has read the
ops of the revoking device: up to the first one that is missing, that waits for a key
or that this build cannot apply. A withdrawal is an op of the same device
(ADR-0056 §3), so if the relay has a later one, it changes nothing and says so, and
the caller asks again after it has read that op. It checks this in the transaction
that revokes. For it to hold, a device now sends the op of a withdrawal before it
asks for the reinstatement. The other way round, a reinstatement told again is
taken only from the device recorded as the revoker and only when it is signed after
the revocation (ADR-0056 §5), and only a device whose vault calls the target
current sends one. Repeating either call changes nothing.

A revocation signed by the account identity can be withdrawn by another device than
the one that sent it ([ADR-0058](./0058-the-account-identity-is-the-membership-authority.md)
§6). The relay's check does not see that op. What keeps the two in order there is
that a device asks only after the relay has replayed everything it has.

**An op counts only if the revoking device signed it.** The name in the open part of
an op is a claim, and the device being revoked gains by a false one: a single op in
the revoking device's name with a huge number would make every caller look behind,
and leave the revoked device served. Three things rule that out:

- **The relay takes from a device only that device's ops.** A device's id is derived
  from its signing key, so the key a request is signed with settles it, whatever id
  the device registered under. An op in another's name refuses the batch with `403
  AUTH_DEVICE_NOT_OWNER`. No client sends one: each queues only what it wrote itself,
  after a restore too, and a record (§3) is a file and not an op.
- **The relay checks the signature of each op it holds against the caller**, under the
  key the call names. So what was put there before this rule, or came back with a
  backup, does not count.
- **The revoking device is never behind.** It knows what it wrote, so what it tells is
  taken as it is.

Of an op that retention deleted only the number is left, and it is believed, because
the op may have been the withdrawal. So the signature is checked before the op goes:
retention keeps the highest number the named device signed, under the key that device
is registered with here, and leaves out an op it did not sign. Where the relay cannot
check, because it knows no key of the device or cannot read the frame, it keeps the
number as it is claimed. The same number tells a device that it missed ops retention
deleted, and to leave a real one out would hide that loss.

The check is made under the append's lock, on SQLite the lock of the whole store, and
a device can fill the log with bad signatures in its own name. A cap on the checks would
have to take the ops past it for honest, which gives such numbers their force back, or for
made up, which hides a loss. So nothing is decided about an op that was not checked: it
stays, with its frame. An append that has read 1024 bad signatures deletes no more once it
has freed the bytes it added, and the next one goes on from there. The log keeps its
size. What is past the age bound may stay longer, and the delay grows with the number of
bad signatures: a channel full of small ops that have them can take hundreds of appends,
or more, to clear.

What is believed without a check is then:

- A number of a device that had no row here when its op was deleted. A relay that
  requires signed requests has a row of every device it took an op from under this rule,
  so this is left of an older relay, or of one that does not require them.
- A number kept before retention checked. The op is gone, so nothing can tell it from an
  honest one. It stays as it is, a forged one too, and still makes the others look
  behind.

A device that has not read past a gap that nobody can fill is behind for good as well.
In each of these cases the revoking device puts it right when it connects. If it never
does, the device has to be revoked again from another one. Until then it is served, and
both sides say so in their logs (`srv.device.revocation_behind`,
`sync.device.revoke_behind`).

Rejected: a second number, for the checked ones only, so that a claim which cannot be
checked shows a gap but holds no revocation up. It needs a migration, and it would undo a
withdrawal by a device the relay does not know. The numbers from before could only be
put with the unchecked ones, where an honest withdrawal among them no longer counts.

A false number did harm elsewhere too, and the same rule ends it. §1 compares these
numbers with what a device has seen, so one could hide that the relay lost something,
and make peers look for ops that never were. It could not forge a fork: what §2
compares is signed. A relay that does not require signed requests cannot apply the
rule, and does not enforce a revocation either.

One order is left. If the relay lost the op of a withdrawal too, a device that never
read it may connect first and have the device refused. The device that withdrew puts
that right when it connects. **If that device is lost, or is itself revoked, nobody
else may do it**, and the device that was let back in stays refused until it is paired
again. Refusing it is still the safe side.

**Nobody gains a power.** A relay that lies about what it does with a device could
serve a revoked one anyway: the revocation bounds what an honest relay takes and
nothing else (ADR-0034), and what keeps the content from the device is the key
rotation. Saying "active" makes devices repeat what they have already told it, and
saying "revoked" brings a reinstatement of a device that the vault calls current. A
device that is compromised and not yet revoked can already revoke any other with a
`DELETE`. With this call it can also name another as the revoker, which makes the
revocation harder to undo by a withdrawal and is still a revocation.

Rejected: sending each revocation again at every connection. It costs a request for
each, for ever, and a device that does not know of the withdrawal would undo it
each time. Rejected: letting any device reinstate, which ADR-0056 §3 rejects.

An **unwound** revocation (ADR-0041) is told to nobody again. A device it named stays
refused at a relay that was told of it, and is served by one restored to a time
before that.

### 7. A device uploads again the files the relay lost

The bytes of a file are in no op and in no record. A device that has a file whole
asks (`POST /api/v1/blobs/missing`), and uploads what is missing through the queue
every attachment goes through: resumable, within the rate limits, behind anything
new. It asks once after it starts, once a day, and as soon as §1 shows that the
relay lost something.

It asks only about files that something live names. A removed one keeps to its 30
days ([attachments.md](../02-domain/attachments.md) §Deletion), and undoing a removal
asks the relay by itself.

**One device at a time.** Every device may have the file, and none hears from the
others. The device that attached it goes first. The others wait 30 seconds for each
device before them, in an order drawn from the file and the device, two minutes at
most, and ask again right before they send. So the devices do not all send the same
file, and different files go to different devices. Two can overlap over a large file.
The relay keeps one copy, and what is lost is the transfer. An agreement that rules
it out needs the channel that §3 found missing.

On a metered network a device sends again what it would fetch unasked there.

A device that has no copy learns of the loss when somebody opens the file. It then
says that the server does not have the file and that it comes back when a device
that has it syncs.

### 8. A record's places count as far as the relay has them

A record states, for each device, the place its state goes through. A reader raises its
floor there. It drops every op of that device that comes from below, and signs none of
its own there. So a record that states too much makes it lose the later edits of another
device without a word, or leaves a hole in its own log that keeps every other device from
writing a record. The writer's signature does not rule that out: a removed device signs
too, where the reader has not heard of the removal, and so does a member that lies. A
place one too high does the same harm as one that is 2^62 too high.

**A place counts only up to the relay's head of that device**, as `POST /api/v1/sync/heads`
gives it (§1). Every op a record can honestly state came through the relay, evicted ones
are in the head, and by §6 the relay takes a device's ops from that device alone. For a
place above the head, the reader joins the record's state and its ops, leaves its floor
and its cursor, and notes the place as one that is missing here, as it does for a digest
that reaches further. Its own places are treated like any other's, so a device skips none
on the word of a record alone. A vault put back by hand still learns from a record which
places it has used, as long as the relay had those ops.

- **The heads are read after the record**, since the record can state an op that came just
  before it. The relay is asked only where a record states a place the vault does not
  reach, and once in a sync round for each stream. A record read later in the round that
  goes past the answer waits for the next one.
- **No answer means that nothing of the record is applied.** It is read again later.
- **A relay that answers that it has no such route** (404 or 405) is believed as before,
  except that a place of the reader's own counts at most 2^20 above its last. A relay that
  lies can answer that. There a lie still hides later edits, and two devices that each
  skip a place of their own stop each other from writing records of the stream until the
  wait of §9 is over.
- **A place above 2^63 − 2^32 makes a record malformed**, whatever the relay says. No op
  would fit above it, and a device that believed one of its own could not write again.
- **What a removed device said of another's ops** no longer counts as missing.
- **A rebuild of the projection keeps what a record brought** where neither an op in the
  log nor a floor accounts for it.

What this does not close:

- **A relay that does not require signed requests cannot vouch for a head.** Sunrise's
  relay requires them by default where it has an OIDC issuer, and the operator can turn
  that off. Without an issuer, the single-tenant self-hosted setup, it cannot require
  them. There a removed device that still reaches the relay can put an op in another
  device's name, which raises the head, and the lie is believed.
- **A relay and a device that lie together** can do all of it, as the device could alone
  before.
- **A record that states no more than the relay has, and leaves an edit out**, still hides
  that edit. A reader that is behind raises its floor to the place, drops the op when it
  comes, and shows nothing as missing. The heads say how far a log goes and not what is
  in it ([#1653](https://github.com/justin13888/Sunrise/issues/1653)).
- **A vault file put back by hand beside a relay put back from the same backup** signs
  places it had used. The two agree, so §1 finds nothing lost, and the relay does not vouch
  for the record of a peer that says otherwise. The peers hold other ops there and drop
  the new ones. ADR-0079 covers a restore through Sunrise and not a file that was replaced
  behind its back, and restoring once more helps nothing, since the newer file is gone. The
  edits reach the others all the same, with the repair of the pin: a device that reads a
  record without its own edit adds it (§9). That takes up to nine days for an edit where it
  otherwise takes a second, and works for eight records in a Stream. It ends by itself once
  the device has written past the places it had used. Until then the device has to stay in
  the account and connect: removing it and pairing it anew loses what is not in a record
  yet ([#1656](https://github.com/justin13888/Sunrise/issues/1656)).
- **A member can still lie in the state of a record**, and its pin is still taken for
  complete by the others (ADR-0084).
- **A stream shared by another account** has no such check. The relay answers for the
  account's own streams, and the replica of a share is believed on its owner's word. The
  replica signs nothing, so it skips no places, but a lie by one of the owner's devices
  can hide the later edits of another there.

Rejected: ignoring a place above the reader's own last. A vault put back by hand would
sign its places twice, and nothing would be won for the other devices' places. Rejected:
only a bound on how far a place may be ahead, since a small lie does the same harm.
Rejected: believing a record about the reader's own places above the relay's head, up to
the 2^20 a restore skips. It would tell the vault of the case above which places it had
used. But one record can lie to two devices, each about its own log and by as little as
one. Once each has written again, each holds an op above the gap in the other's log, and
neither can write the record that would close it before the wait of §9 is over.
Rejected: a proof in the record, such as the device's signature over its head. It needs a
new format, and the op at the head may be folded away.

**A vault that believed one before this rule** is not repaired by itself, since the floor
it had is overwritten. The hole in its log closes for the others once they read a record
it writes, which they do by themselves, and the lie goes no further. After that, remove
that device and pair it again: a new vault has none of the false floors. In the other
order the hole stays until §9 passes it, and goes on being shown.

### 9. A gap that nothing can fill is passed

No record can be written above a gap, since no frontier states what is held there. A gap
used to last until its device closed it, and some never close: a restore that could not
read what it replaced (§4), an op the relay lost whose writer is gone, places skipped on a
false word (§8). The pinned record then stayed as it was that day, and an edit made after it
reached no device that was paired once the relay had dropped it.

**So a device goes on past a gap once it has held the op above it for 37 days**
(`CompactionPolicy::pass_gap_after_ms`). The relay keeps an op for 30 days, so none can still
come from it. The prefix then goes on over the gap, whatever its width, and the chain root
there folds the ops that are held: `root(above) = step(root(below), hash(above))`. Two
devices that hold the same ops have the same root, whichever day each went on. No record,
wire or relay format changes, and `core-v0.2.0` reads such a record like any other.

**Two that hold different ops around the gap have different roots.** That is a fork, and
ADR-0084 repairs it: each adds what it holds to the pinned record. So the root may leave the
gap out without saying so.

**An op that comes from inside the gap after that is applied**, though it is below the
floor. The device marks its writer's log as forked, which it says in `SyncStatus::forked` once a digest
or a record states the other history, and adds the op to the pin.

**A device that holds an op of the gap and not the one above it** sees no other root, since
the others' record goes further than it does. So a device compares what a record says with
what it holds. Where the record states a place it has not reached, and lacks a write that
stands here from below that place, or an op it would have to carry, the device takes the
place with a root of its own and adds its side to the pin. Where it does not
believe the place, it leaves that alone and only adds. It does so again for each later
record that lacks something of that log, in a Stream eight times at once and then once a week
(ADR-0084). So a member that keeps taking the edit out, by an older build or on purpose, puts
it off for a week at most each time.

**The gap goes on being shown.** An op that may be missing counts as missing until an op has
come for each place in the gap, or until the device reads a record that the gap's own device
wrote: that device knows what it wrote. Where it is gone for good, that never happens, and
the count stays, since an edit may be lost. A leap counts as skipped, as before.

**It goes on counting wherever a device asks whether it has heard all of a log:**

- *A copy of a file that the owner of a shared Stream removed* stays on a recipient's device,
  since the op that is missing may restore it. So it stays for as long as the gap counts, which
  is for good where the owner's device is gone. After a leap it goes when its time is over.
- *A key that `core-v0.2.0` made* is sent to nobody who asks for it, and is not written under
  while any device is removed. That build says in earlier ops, and not with the key, whom it
  had removed and whom it sent the key to (ADR-0041 §Decision 4). The next write makes a new
  key, and a new device has its keys from the one that pairs it. A build since says both with
  the key.
- *What a relay is told of a revocation* (§6) names the place below the gap, since a withdrawal
  may be in it. Where the revoking device is gone, its log keeps such a gap here. A relay
  put back from a backup that has a later op of that log then answers "behind" to this device
  for good. It serves the removed device until one without the gap tells it, or until somebody
  removes the device once more. That is a revocation of this device's own, which the relay
  takes without asking what was read. The command line does it (`sunrise device revoke`). The
  apps offer it for a device they show as removed only where that removal is unfinished.

**Whose clock.** The wait counts from when this vault got the op above the gap, by its own
clock and not by a stamp of the writer's. That clock can be set forward, and would then cut
the wait short. So another device has to have written something stamped after the wait as
well, in any stream. Where none has, as in an account with one device in use, or one nobody
writes in, the wait is 74 days. An op that came while the clock was ahead counts from
when the clock is right again, and never from before it was written. A clock that is wrong by more than that goes on too
early. It costs no edit, since what comes later is applied and added. It costs a fork that
is shown.

**A device that makes gaps on purpose** wins time and no edits. An op above a gap of its own
keeps the others from writing records for 37 days, and it can add a gap every month for as
long as it is a member. Once it is removed, the last wait runs out. How far a lie of its
own can skip is bounded by the op it signs there: an op above 2^63 − 2^32 no longer holds
up a record, since no record can state its place.

What this does not close:

- **From day 30 to day 37 a device that is paired gets the old record**, and lacks what the
  relay has dropped since then. It says so, and gets it with the record that comes after
  the wait. With no other device writing, that is day 74.
- **A device that was caught up by a record knows of no gap below it.** An op of the gap that
  comes to it later is covered, and dropped. The op's writer has another root, so the next
  digest shows the fork, and the edit comes with the pin.
- **Nor does it know whom a `core-v0.2.0` device had removed**, where the vault-meta stream is what
  it was caught up in, and the removal was in the gap. It may then send a key that device made
  to the one it had removed. That takes a lost op, a relay that has dropped the log since, and a
  key of that build. Updating every device before one is removed avoids it.
- **An op of the gap goes past a device that is not connected when it comes.** The cursor it
  sends is above the gap, so the relay does not send it that op later. It gets the edit the
  same way, from the pin. Rejected: a cursor that stays below the gap, for which the relay
  would send everything above it again at each connection.
- **An op that is no item of the stream**, such as a focus record, at a place in a passed gap
  is in the records of the devices that have it, and stays out of a vault that already holds
  the stream past that place.
- **The replica of a shared Stream adds nothing**, since it writes no records. It follows its
  owner's.
- **`core-v0.2.0` passes no gap by itself.** It reads a record that goes past one, and writes
  records again after that. An op of the gap that comes to it later is below its floor, and
  it drops the op. The other devices have the edit. Once it is updated and somebody writes in the
  Stream, a digest tells it of the other history within a day, and it reads the pin within a
  day of that. The next record it applies brings the edit too, but it reads one only where the
  relay reports a gap. An op of the gap that it holds itself it does not add to the pin, so the edit stays
  on it alone unless it comes to write the record. **Update every device** before one that
  was offline for more than a month is relied on to bring its edits.

Rejected: a record that names its gaps. Older builds refuse a new form, and the roots say
where two devices differ already. Rejected: to go on only past a leap, or only after the
device is removed. A gap in the log of a device that is still a member stops the records as
well, and two members can stop each other. Rejected: the relay's word that it has nothing
in the gap. A relay that lies would have the wait skipped, and one put back from a backup says it
of ops that are on their way again (§3).

## Consequences

- **An honest place above the heads is not believed either.** A relay restored from a
  backup, or a new one the account moved to, has lower heads than a true record states. A
  device that reads it then has every edit, and shows "Changes missing" for the device
  whose ops the relay lost until that device sends them again (§3). If it is gone, that
  stays.
  Such a device states less in its own record than one that holds the ops. Where it is
  the compactor, the other puts its record back once for each of the compactor's, so once
  a day at most.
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
  that stream (ADR-0059) until the wait of §9 is over. It says that the relay is
  behind and that it cannot put it right, and another device has to.
- A relay restored from a backup serves a device revoked since until the first
  device that has read the revocation connects, and not longer unless that one is
  behind (§6). If no such device is left, somebody has to revoke it again.
- In that time the revoked device can do what it could before: read what the relay
  sends, which is ciphertext it has no new keys for, write ops, and revoke the other
  devices with a `DELETE`. Each of those then records it as the only one that can undo
  the revocation.
- A file that no device holds any more, because each evicted it from its cache, is
  gone with the relay's copy.
- A relay without these calls answers `404`, and §6 and §7 do nothing with it. No
  client shows that as an error.
- What a session found that only a record brings back is kept until a pin is seen
  to carry it, for as long as the process runs. A later session may not find it
  again: an op sent meanwhile raises the head past it
  ([#1621](https://github.com/justin13888/Sunrise/issues/1621)).
- Asking costs one request a session. The answer names devices and numbers that
  the relay already keeps, and is given only to a device of the account.
