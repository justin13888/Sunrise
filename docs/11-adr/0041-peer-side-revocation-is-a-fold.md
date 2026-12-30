# 0041 — Peer-side revocation enforcement covers the control ops whose effect can be re-derived, and the register becomes a fold

**Status:** accepted

**Amended by:** [ADR-0056](./0056-a-revocation-is-withdrawn-only-by-its-author.md)
— this record said an un-revoke op is what would settle the residuals of
§"What a user sees" item 4. It would not, and they do not need one: a revocation
from a third current device already settles them, and the one inverse ADR-0056
takes is a withdrawal by a revocation's own author. Item 4 and §Alternatives
(i) now say so. The fold, the gate, the discount and the read bound are
unchanged.

**Amended by:** [ADR-0058](./0058-the-account-identity-is-the-membership-authority.md)
— item 4's residual against two expelled devices one attacker holds is settled
by an authority the ledger did not carry: a revocation signed by the identity
in force, which the fold never gates and never discounts. Every row without
that signature is folded as this record says.

**Amended by:** [ADR-0063](./0063-peer-side-refusal-stands-where-the-relay-bound-is-in-force.md)
— revisit trigger 1 has fired: `require_device_sig` now defaults on wherever an
OIDC issuer is configured. Where this record says "the default deployment",
read single-tenant self-host and a multi-tenant relay with the flag set
`false`, where peer-side refusal is still the only line. On a multi-tenant
relay with the default config it is defence in depth. §Alternatives (a) still
fails and the decision is unchanged.

**Amended by:** [ADR-0075](./0075-an-editor-writes-a-shared-streams-contents-and-every-replica-is-the-boundary.md)
§9, decided and not built — §3's "entity writes are not gated" keeps its
reason, the missing projection rebuild, everywhere but a shared Stream. There,
ADR-0075 builds a rebuild scoped to the one Stream and gates an editor's
entity ops on it. The fold, its gate and the read bound are unchanged.

**Amends** [ADR-0034](./0034-revocation-bounds-reads-not-writes.md) §Decision
corollary 3, which reserved peer-side enforcement for after the relay bound and
required that it not reintroduce order dependence. This is that enforcement,
and the corollary is met by deriving the register rather than by refusing an op
where it lands. ADR-0034's decision about a revoked device's **entity** writes —
a task edit, a note, a focus session — is unchanged and is now load-bearing in a
narrower place.

**Depends on** [#80](https://github.com/justin13888/Sunrise/issues/80), which is
closed, and whose state is asserted from the tree in §Context rather than taken
from the issue.

**Storage:** `STORAGE_V` 26 → 28, migrations `0027_device_revoke_ops.sql` (the
ledger the register folds from) and `0028_device_read_bounds.sql` (the monotone
read bound the register can no longer be). §Decision 4 took `STORAGE_V` to 29
with `0029_stream_key_senders.sql` (who delivered each absorbed Stream key), and
to 68 with `0068_stream_key_holders.sql` (who is said to hold each, and by whom,
and whose word there is that this is all of them), and to 69 with
`0069_stream_key_revocations.sql` (which revocations each comes after, which
account identity it goes with, and which of those were replaced to shut a device out).
§Decision 5 took it to 30 with `0030_read_bounds_from_sponsor.sql` (which read
bounds a paired device adopted), and added one optional field to the pairing
grant and the pairing payload. No new op and no primitive change:
`DOC_SCHEMA_V`, `CRYPTO_SUITE_V` and `ENVELOPE_FORMAT_V` stay where they are.

## Context

### #80 landed, read out of the tree

ADR-0034's §"What would force revisiting this" names #80 landing as the first
trigger and #82 as the re-entry point. It has landed, on both sides:

- **Client.** `Command::RevokeDevice` records a durable intent in the same
  transaction as the op — `relay_revocation_intents`, migration 0020 — and
  `relay_intents::drain` drains it with retry on every connect
  and reconnect, clearing the row on success and on a relay that never knew the
  device, and counting attempts otherwise. `Core::relay_revocation_pending`
  crosses the seam so a client can tell "revoked locally" from "the relay has
  stopped accepting it", and both Apple clients show it.
- **Relay.** `DELETE /api/v1/devices/{id}` refuses self-revocation, sets
  `revoked = 1` and deletes the device's push tokens in one transaction.
  `store.rs::active_device`'s SQL ends `AND revoked = 0`, so every signed route
  — `/sync/ops`, `/sync/session`, `/sync/subscribe`, `/sync/session/refresh` —
  resolves the device to `None` and answers 401. `GET /sync/events` re-runs the
  lookup on a `device_recheck_ms` interval and closes a live session with
  `AuthDeviceRevoked`.

**How a peer learns its upload was refused:** it does not learn it as a per-op
answer. It learns it as a 401 on the whole request, or as a `closed` frame on
the events stream — the device is cut off from the relay wholesale, not
op-by-op. That is the shape that matters here, because it means there is no
per-op refusal for a peer to reconcile and no cursor that can freeze against a
climbing `max_seq`. The dilemma #82 records is dissolved for entity ops by #80
rather than resolved by this record.

**And it is conditional.** Every relay-side check runs only when the request
carries a device signature. With no `header_sig_v2` and `require_device_sig`
false, `verify_bytes` returns `Ok(None)`, no device is resolved, and no
revocation check happens. `require_device_sig` **defaults to false**, and
`ServerConfig::validate` refuses to let it be true in single-tenant self-host.
So in the default deployment the relay bound is not in force, and peer-side
enforcement is not decoration — it is the only line there is.

### The hole nobody had named

Reading the apply path for what a revoked device can still do turns up something
worse than the churn #82 is about. The `DeviceRevoke` arm of `apply_control_op`
refused exactly one thing: an op naming **its own sender**. Nothing stopped a
revoked device revoking somebody *else*.

It has everything it needs. Its cert is still on the chain, because
`lookup_device_cert` identifies a device without judging its standing and says
so at length. It still holds the vault-meta Stream key for the epoch it was cut
at — `revoke_device` seals its own ops under the old epoch, deliberately, so
that the departing device and the remaining ones still share it. Peers keep old
epoch keys. So the op verifies, decrypts and applies on every replica.

And revocation has no inverse. Nothing in the tree deleted a
`device_revocations` row, and `Engine::is_revoked` is presence and nothing else.
So a laptop the account had already expelled could expel the account, on every
replica, permanently. That is strictly worse than the harm revocation exists to
answer, and it is the gap this record closes.

### Why refusing where the op lands does not work

Refuse a `device_revoke` at the point it arrives and the register depends on
delivery order: a replica that applied it before learning its sender was revoked
keeps the row, one that met the two ops the other way round does not, and
nothing ever reconciles them. That is the divergence ADR-0034 exists to keep
out, and corollary 3 forbids peer-side enforcement from reintroducing it.

## Decision

**Peer-side enforcement is wanted, and it covers the control ops whose effect
this engine can re-derive. It does not cover entity writes, which stay as
ADR-0034 left them.**

Two gates, and a shape.

### 1. `device_revocations` becomes a fold over a kept ledger

Every `device_revoke` op is **stored whatever its sender's standing**, in
`device_revoke_ops` (migration 0027), and the register is recomputed from it
each time one lands. The ledger holds one row per `(sender, revoked_device_id)`
pair, the one with the highest stamp, because the fold reads nothing from the
pair's other rows, and at most 256 pairs per sender (§Consequences). Before the walk the fold builds
`revokers_all` — for each device, the set of *other* devices the ledger records as having revoked it,
over every row and not over any part of one — and then makes a **second pass
over that frozen map, discounting `s` from `v`'s set when the ledger holds a
row revoking `s` whose sender is not `v`**. Both passes read the row set and
neither reads the walk. It then walks the ledger in one
canonical total order — `(op_hlc_ms, op_hlc_logical, sender, revoked_device_id)`,
the order the register's LWW comparator already used, extended by the one
column that makes it total — and:

- **skips a row naming its own sender.** Unchanged, and now held in the fold as
  well as at ingest, because the fold is the sole author of the register and a
  rule enforced only on the way in would be absent for every row already in the
  ledger.
- **skips a row whose sender survives in the discounted map as a revoked
  device — unless the only party to have revoked it is the device that row is
  about.**
- otherwise lands it, later overwriting earlier, which is the LWW register
  written as the fold it always was.

The order decides the register and no longer decides the gate. That separation
is the whole of this decision's security content, and §"The gate reads the
whole ledger" below is why.

This is the "stored but never folded" idiom the engine already has for a
transition signed by a stranger
(`a_transition_from_a_stranger_is_stored_and_never_folded`) and for a forged
sibling under ADR-0040: the row is kept, it is judged, and the judgement is
re-taken when the truth about it changes. Here it is exactly what corollary 3
asks for, because the answer is a pure function of the op set: two replicas
holding the same ops walk the same sequence and reach the same register, in any
delivery order. `the_register_is_the_same_whichever_order_the_two_revocations_arrive`
is that property, asserted from the losing order.

**The exception is not a softening; it is what keeps the gate from being an
attack.** An HLC sorts first by being dated earlier and nothing charges for
that. A bare rule of "whoever revoked first silences the other" would hand a
stolen laptop the account: back-date a revocation of the owner's Mac by a year,
and the Mac's answer sorts second, is skipped, and never lands. So "B says A is
out" is not on its own a reason to disbelieve "A says B is out" — the two claims
are symmetric, and the engine's existing resolution, that both devices end up
revoked, is the safe one. It becomes a reason the moment A reaches for a *third*
party, or the moment anyone other than B has also revoked A. Both are the one
condition. `a_gate_on_the_sender_does_not_let_a_back_dated_revocation_silence_its_target`
is the test that would have caught the bare rule; it did, during this change.

#### The gate reads the whole ledger, because the sort key is the sender's

An earlier draft of this decision judged a sender against the **prefix** of the
walk: a row was skipped when some revocation of its sender sorted below it. That
is one subtraction away from no gate at all. The sort key is the op's HLC, the
HLC is whatever its sender wrote, and nothing bounds it downwards — `Hlc`'s
`MAX_DRIFT_MS` bounds only the future, `crates/sunrise-core/src/engine/sync.rs`
says outright that a reading in the past is fine and common, and nothing ties an
op's stamp to that sender's own `seq`, to its meta epoch, or to any earlier
stamp it sent. So a revoked device dated its `device_revoke` ops a millisecond
below its own cut, they sorted first, the prefix had not yet revoked their
sender, and they landed. Iterating the remaining device ids revoked the whole
account — the exact outcome §Alternatives (f) rejects a rival design for
admitting, and the one #82 exists to stop.

Judging the sender over the whole ledger closes it, and closes it completely: a
set built from every row is not a number an attacker can pick, and
`revokers_all[X]` holds X's own revoker by construction, so there is no
no-history corner either. It is still a pure function of the ledger's row set
rather than of delivery order, which is corollary 3's requirement — if anything
more obviously so, because the answer no longer depends on where in the walk a
row sits. `a_revoked_device_cannot_revoke_a_third_party_however_it_dates_the_op`
is the test.

**And the discount is what stops that set from being a weapon of its own.**
Building from every row while only the walk judges one means a row the walk
*gates* has already seated its sender in its target's set — so a revoked device
named each remaining device in one ordinary op apiece, every op correctly gated
and revoking nobody, and gated the whole account out of revoking anything for
good. The second pass above removes exactly the claims the ledger itself shows
disowned, and `sender != v` is what keeps it from becoming §Alternatives (h)'s
wider form. §Alternatives (i) is the argument;
`a_gated_revocation_does_not_seat_its_sender_in_its_targets_revoker_set` is the
test, and §"What a user sees" item 4 states the bound and the residual.

**The gate reads no clock at all — not this device's, and not the op's.**
`is_revoked`'s doc explains at length why comparing a stored `cut_ms` against
this device's own HLC is unsound — `MonotonicHlc` is not persisted, so after a
restart the reading is 0 and the test collapses to a bare wall clock. This gate
does not compare times; it asks a set question about who revoked whom, and the
answer is the same on every replica holding the same ops.

#### What that gives up: revocation here **is** retroactive

An earlier draft of this decision also claimed revocation stays
**non-retroactive** — a revoked device's revocations from before its own cut
still stand, because they sort below it. That property is retired, deliberately
and for this op family only, because it *was* the vulnerability. "Before its own
cut" is not a fact the ledger holds: the cut and the op stamp are both numbers
the same sender chose, and nothing distinguishes an honestly-earlier revocation
from one back-dated a minute ago. A rule that preserved the distinction only for
senders with prior history is evaded by a sender that files none.

So a revoked device's revocations are unwound whatever date they carry
(`a_revocation_written_before_the_senders_own_cut_is_unwound_when_the_sender_is_revoked`).
Revocation stays non-retroactive everywhere else in the module — a cert issued
under a superseded identity still identifies its device — and this family is the
exception for the same reason §3 gives for scoping the gate to control ops: its
effect can be re-derived, and a task edit's cannot. What is lost is an
administrative act by a device the account has expelled, which a human can do
again from a device the account still trusts.

The visible consequence is that `core.device.revocation_unwound` is a routine
signal rather than an exotic one: a revocation this replica already believed
stops being believed the moment it learns its author had been revoked. That is
the correct thing to say out loud, and
`a_revocation_the_fold_stops_believing_is_announced` pins that it is said.

### 2. A read-bounded device's third-party `key_envelope` claim is not believed

A `key_envelope` addressed to another device says that device has the key.
`backfill_key_envelopes` reads that to decide a device has already been served,
and since [#1558](https://github.com/justin13888/Sunrise/issues/1558) the live
epoch is chosen over it (§4). The receiver holds no key for the ciphertext, so
nothing about the claim is checkable. A revoked device's reads are bounded by
the rotation and its writes were bounded by nothing, so it could make such a
claim about a key it could not read, to withhold it. That claim is not believed.

It used not to be stored either. `stream_key_holders` (migration 0068) stores it
with its author, and whoever reads the table asks whether the author is
read-bounded then. So a claim made before the revocation arrived stops counting
when it does.

**The gate is the bounded set and not the revoked one, which is wider than
"a revoked device".** The sentence above names a class by the property that
makes it dangerous — *reads are bounded* — and since migration 0028 that
property is `device_read_bounds`, which the register is only a subset of. So
the refusal reaches the unwound device too: `read_bounded: true, revoked:
false`, a device the fold has stopped calling revoked while the keys stay cut
off, which is precisely the member the sentence describes and precisely the
member the register no longer names. Read every "a revoked device" in this ADR
about *this* gate as "a read-bounded device": each such sentence is true as
written and strictly narrower than the code. Widening costs nothing here for
the reason the next paragraph gives, and that is what makes it affordable to
gate on a predicate that does not converge.

For the backfill this needs no fold and raises no convergence question: a
replica that does not believe a claim emits the backfill, so the test can only
ever cause *more* key distribution, never less. For the live epoch, §4 says what
two replicas with different bounds do.

### 3. What is deliberately not gated

- **Entity writes.** ADR-0034 stands. There is no projection rebuild in this
  engine, so a fold gate over task ops needs an un-materialization that does not
  exist, and building one would make a cut correction destructive — the thing
  the move away from "earliest cut wins" was for. After #80 the relay is the
  bound for these, where it is in force.
- **`device_cert` publication.** A cert is a fact about a device, not a grant of
  standing: `lookup_device_cert` identifies without judging, and the separation
  is what makes the identity fix convergent. Membership is
  `devices.identity_id == head`, tested at every point of use, and a revoked
  device gains nothing by republishing its own cert because it is a recipient of
  nothing. Gating here would re-merge the two questions the code keeps apart.

  **"A recipient of nothing" holds because of `device_read_bounds`, and did not
  hold without it.** §"What a user sees" item 2 says the register routinely
  stops calling a device revoked — so while the recipient gate read the
  register, an unwound device *was* a recipient again, and this bullet's
  justification failed in exactly the case the fold is designed to produce. The
  contradiction was real and it is repaired in the code rather than talked
  away: migration 0028 gives the read bound its own monotone table, so
  `emit_key_envelopes` and `backfill_key_envelopes` no longer read anything the
  fold can take a row out of. **On a replica that bounded the publisher**, the
  republish restores `d_d_pub` and restores nothing else, and both sentences
  are true at once. That qualification is the whole of what 0028 buys and it
  is not decoration: §"What a user sees" item 5 works a replica that met two
  ordinary retirements in the other order and **never wrote the bound**, and
  says of the same code path that one `DeviceCertPublish` there "recovers
  every held epoch of every stream". The two passages describe one path at two
  replicas, and they must be read together. A device freshly paired from a
  sponsor that bounded the publisher is the first replica, not the second,
  because it adopts that bound (§Decision 5).
  [#1167](https://github.com/justin13888/Sunrise/issues/1167) is the gap.

  **This bullet's own opening sentence stands as written**, and the reason is
  worth stating rather than leaving as an omission: on that same replica the
  publisher has no `device_revocations` row either, so it is not *locally* a
  revoked device, and "a revoked device gains nothing by republishing its own
  cert because it is a recipient of nothing" is **vacuous** there rather than
  false. What fails on that replica is this paragraph's mechanical claim about
  what the republish restores, which is unconditional, and not the membership
  argument above, which is not. So the qualification lands here and the
  decision itself is unchanged: nothing in the read bound's split touches the
  republish path, and `backfill_key_envelopes`' early return is exactly the
  per-replica test.
- **`Command::RevokeDevice` locally.** No "this device is revoked, refuse the
  command" guard. The one revocation a revoked device must still be able to make
  is of the device that revoked it — that is the fold's exception, and it is the
  recovery path when a compromised device gets its op in first. A local guard
  would close the recovery path to buy a clearer error for the case that does
  not matter.

### 4. A device writes under no key it knows a cut-off device holds

Added by [#280](https://github.com/justin13888/Sunrise/issues/280), and made
one rule by [#1558](https://github.com/justin13888/Sunrise/issues/1558).
`emit_key_envelopes` keeps a read-bounded device from being *given* a key by a
device that has bounded it. That leaves two ways such a device reads what is
written afterwards. It can send a key of its own choosing, which an honest
device then writes under. Or a device that has not heard of the revocation
gives it one: that device creates a Stream, rotates one, or revokes somebody
else at the same moment, and seals the new epoch to everybody it still trusts.

> **The rule.** A device writes to a Stream under the account's highest epoch,
> and only while no device in its own `device_read_bounds` is known to hold a
> key of the account's at that epoch, and, where that table names any device,
> while it was told who holds the key it writes under. Otherwise its next write
> mints the epoch above.

So whoever knows the most cuts rotates above whoever knew fewer, and the epoch
left standing is one minted by a device that knew every cut the others know.
Four definitions carry it.

**Who is known to hold a key.** Every `key_envelope` says so. It is addressed to
a device, it was sent by one, and `held_by` lists others. A device that mints an
epoch lists in each envelope every device the key is sealed to, so whoever
opens one learns the whole list with the key and does not depend on the order
the other envelopes arrive in. An envelope addressed to somebody else counts
too, although it cannot be opened: that is how an epoch minted by a build that
lists nobody, `core-v0.2.0` included, is known to have been sealed to a revoked
device. `stream_key_holders` (migration 0068) stores each statement with the
device that made it. **A statement is believed only while its author is not
read-bounded here**, except that a key a device sent, and that opened, proves
that device holds it. Statements are stored whoever makes them and believed when
they are read, as §1 folds a revocation, so what is believed does not depend on
arrival order.

**When that list can be relied on.** `core-v0.2.0` lists nobody. A key a cut-off
device planted with it, it passes on to a new device as its own, and the reader
would write where the cut-off device reads. So an envelope also says who made
the key, and `stream_key_origins` (migration 0068) stores who was said to have
made it, and by whom. A sender says so only of a key it made, or one whose maker
told it so itself: the maker is then first in `held_by`, and the sender, which is
otherwise never listed, is on it too. Both have to be devices that are not
read-bounded here. What a third device said of a key is used and not repeated,
so nothing a device said before it was cut off comes back as another's word.

`core-v0.2.0` says it without knowing it. It seals a key it *mints* to
every member and then to the account identity, and a key it passes on to one
device and never to the identity. So an identity copy that lists nobody says
that its sender made the key. It holds once every vault-meta op that device wrote
before the copy has arrived too, because those say whom the key was sealed to.

A key whose maker nobody names is not refused, and it counts as the account's:
an honest device may be writing under it. But no device that has cut another off
writes under it. It mints above, which also moves `core-v0.2.0` off it.
Beside a key it can write under at the same epoch, such a key is passed over and
costs nothing.

**Which keys are the account's.** The ones this device minted or was given with
its vault, and the ones some device that is not read-bounded sent or spoke for.
A key known only from read-bounded devices is *planted*. It is kept, because an
honest device that had not heard may have written under it, and refusing it
would make what a replica can read depend on delivery order (ADR-0034
corollary 3). It decides nothing else. It is not written under, it supersedes no
epoch, and it costs none.

**Which epoch is the highest.** The highest that holds a key of the account's
and is reached in steps of at most `MAX_EPOCH_LEAP` (64), over every epoch
anybody has named in an envelope, whoever sent it and whoever it was for
(`Keychain::counted_epoch_tx`). The limit used to be a refusal on arrival,
measured from the receiver's own highest epoch. A key planted with one device at
exactly the limit then made that device mint one epoch past what every other
device accepted, and they refused it for good
([#1559](https://github.com/justin13888/Sunrise/issues/1559)). Now nothing is
refused for its distance. Every device is sent every envelope, the planted one
included, so the steps one device climbed are steps the others can follow. The
limit still keeps a single envelope from putting a Stream at `u32::MAX`, where
nothing could be minted above it.

A mint lands one above that epoch, or above a planted key less than 64 beyond
it. That is within what `core-v0.2.0` accepts from a device it is level with.

#### What was written under a planted key

A device that has not heard writes under a planted key like any other, and no
other member need hold it. On the vault-meta stream what it writes can be a
certificate, or the envelopes of another Stream's new epoch. Left there, those
would stay closed to the account for good. So when a device applies a revocation,
it looks for what it wrote itself under a key the cut-off device holds or has
said anything about, or one whose maker nobody names
(`Keychain::touched_by_tx`). Where a member has not been sent such a key, as far
as the devices still believed say, it mints an epoch above the key and seals the
key to that member, naming its holders
(`Engine::share_what_was_written_under`). They read with it, and nobody writes
under it, a build that ignores `held_by` included, because it was sent an epoch
above it first.

Whether the key counts as the account's does not decide this. It counts as soon
as any device that had not heard has passed it on, which one certificate
published again is enough for. And the writer need not be the device the cut-off
one sent it to.

A key a member is known to have made is never shared this way, whatever it was
passed through. Its maker sealed it to every device it meant to have it. One it
left out may be one it had cut off, and the sharing device may not have heard of
that yet: a device taken back is sent the account's keys before it can read all
the revocations made while it was gone. Nor does a device look for such keys on
hearing that it is itself cut off.

That key's maker can be cut off here by the very device it had cut off. So the share
also leaves out each member the key was said to be kept from, a key that goes with an
account identity this device does not know, and one left to the publisher of a key
bundle (*What a cut-off device said of a key*, below).

It looks once more for each certificate it applies
(`Engine::share_what_a_newcomer_wrote_under`). A device paired by one that had
not heard seals its certificate under what the grant carried. The others can
open nothing it sends until they have that key, so it cannot send it to them,
and the certificate may arrive after the revocation did.

On the vault-meta stream it does so for a key anybody's op is sealed under, the
cut-off device's included. That device can seal the envelope that carries one
planted key under another. The others then read nothing of the step, and would
not count an epoch an unaware device minted beyond it. With the key they do.

#### What this costs, and why it stops

A write mints, and a pairing or a backfill does where a write would
(`Engine::mint_missing_epochs`). Hearing of a revocation mints only as the
section above says, once for each Stream at most. So a Stream nobody writes to costs nothing.

- *Honest devices settle.* A device mints above an epoch only for a cut its
  minter did not know. The new epoch is sealed to nobody the minting device has
  cut, so it is replaced only by a device that knows of yet another. Once the
  revocations have reached everybody, each device mints at most once more, and
  only if it writes before it has the others' epoch. Two revocations made at
  once settle this way: each rotation was sealed to the device the other
  removed, and the first write by a device that knows both ends it.
- *A cut-off device cannot cause a mint* on a device that knows it is cut. What
  it sends is planted, and what it says is not believed. Through a
  `core-v0.2.0` device it can: that build passes a planted key on as its own,
  and the reader mints above it once. The build does so only when a device's
  certificate reaches it, and sends that device each epoch once.
- *On a device that has not heard yet* it is still a member. It can name a
  device already cut off as a holder of the live key, alone and as often as it
  likes, and that device rotates each time it writes and seals each epoch to the
  sender ([#1574](https://github.com/justin13888/Sunrise/issues/1574)). It can
  place those epochs above the revoker's rotation. This ends when the revocation
  arrives, and the next write is above all of them.

#### The vault-meta stream

What a person writes there, a Stream's name or a routine, follows the rule and
mints. The envelopes of a vault-meta epoch are always sealed under the
vault-meta genesis, the one epoch every admitted device holds. Under the epoch
being minted no other device could open them. Under the one before, a device that
had been given a planted key and had not heard would send the new key where no
other member could open it.

A revocation is sealed under the genesis too, and so is a `device_read_bound`
(`Engine::revocation_key`). Whoever can open an epoch can then read why it was
minted. A revocation used to go under the live epoch, whose key a cut-off device
may have planted with its author alone. The others held the new epoch and could
not read the revocation, so one more certificate from the revoked device had
them seal that epoch to it.

What else the engine writes there itself does not mint: the envelope of another
Stream's key, a certificate, a withdrawal (`Keychain::control_key_tx`). Every
device writes one or more of those on applying the same revocation, and they have
to reach devices that do not have the rotation. Where the highest epoch is one a cut-off
device holds, such an op is sealed under it and that device reads it. It learns
what it could already learn from the envelopes sealed under the genesis
(ADR-0056 §4), and never a Stream key.

#### What a key comes after

A device that is sent an epoch, and not the revocation it was minted for, takes
the revoked device for a member. It would answer that device's certificate with the
epoch ([#1600](https://github.com/justin13888/Sunrise/issues/1600)). An honest
relay does not bring that about, since it keeps the order ops reached it in. One
that holds the revocation back does, and needs no key for it.

So every `key_envelope` names the revocations its sender knew of
(`KeyEnvelopePayload::after`, `DOC_SCHEMA_V` 41). For each device the sender has
read-bounded it names that device, who revoked it, whether the account identity
signed that, and the revocation's own time, once for each revocation of it that
stands. To those it adds the ones it was
told of with the key and lacks itself, so they travel with the key.
`stream_key_revocations` (migration 0069) keeps them for each key with the device
that said so, and they are believed as who holds a key is: while that device is not
read-bounded here.

> **The rule.** A device does not answer a certificate with a key that is said to
> come after a revocation it lacks.

It lacks one while it neither bounds the revoked device nor knows of a withdrawal
later than that revocation, by the same device and of the same kind: one the
identity signed is not taken back by an ordinary withdrawal (ADR-0058 §6). To have seen the revocation is not enough. Where this
device's fold does not believe it (ADR-0078), the one that named it did.

- *Nothing else waits for it.* The device reads with the key, writes under it and
  mints as before. Where the device shares a planted key with the
  members that lack it, only the devices named as revoked are left out, and the people
  the Stream is shared with. A removed device can have granted such a share, to an
  identity of its own. They read from the epoch minted above.
- *A withdrawal sends every other key all the same*, since it is the user's word and
  not the device's own. It says nothing of a revocation somebody else made of the
  same device. So a key that comes after one of those, which the sender lacks, is not
  sent to that device. It gets it once that revocation is withdrawn too. Nor is one that
  goes with an account identity the sender does not know (below).
- *The device that made a key answers whatever is said of it.* So does every device
  that has the revocation.
- *If the revocation never arrives*, this device never answers for that key, for
  anybody. An honest new device then has it from its maker, from any device that has
  the revocation, or from its pairing grant. If all of those are gone it lacks the
  key, and what was written under it. Once the revocation does arrive, the new device
  is sent the key when it publishes its certificate again.
- *A revocation can be named with no revoker*: where the sender has the cut from its
  sponsor alone, or whoever revoked the device is cut off too and could not withdraw.
  The name then has the time of the last revocation, or of the cut where the sender
  has none, and a later withdrawal by anybody who is not cut off answers it. A new
  device whose sponsor had not heard of a withdrawal names a cut that is over, at a
  time after the withdrawal. The keys it made or passed on until it hears are then
  left to it and to whoever else sent them, for as long as they are kept.
- *It is a claim and is not checked.* A member that lies can have the others leave a
  key to its maker, until that member is cut off. It gives nobody a key.
- *An envelope names at most 64.* Devices with a certificate here come first, and the
  latest cut before older ones. In an account that has cut off more than that, the
  oldest are not named, and a key says nothing of them.
- *What a device named goes on counting once it is cut off itself*, by the section
  "What a cut-off device said of a key".
- *An envelope without the field says nothing*, and the key is passed on as before.
  Refusing it would lock new devices out of every account that has an older build. A
  build before migration 0069 takes such an envelope and ignores what it names. The
  first open after the migration reads that again from the op log
  (`Engine::read_key_statements`). The log keeps every envelope.

The revocations are named and not the sender's heads, the last op it had of each
device. Heads would cover every op the sender had read, but one op nobody can open
leaves a hole for good, and the key would then never be passed on. They are named by
what the ledger of revocations keeps of one and not by `seq`, because a compacted
log no longer says which op it was, and because a withdrawal is told from an earlier
one by that time.

#### Which account identity a key goes with

A device also seals keys to the account identity: every key in the key bundle, and a
copy of each key it mints or shares. Its founding device, and one restored from the
recovery code, hold the secret of it. To shut one out the account revokes it and
replaces the identity with no copy for the old one (ADR-0070), which mints every
Stream again. A relay can send a member those keys and hold the replacement back. The
member then takes the old identity for the one in force. It would pin a bundle with
the new keys for it, and the removed device could open that.

So every `key_envelope` also names the account identity its sender was under
(`KeyEnvelopePayload::identity`, `stream_key_identities`), or one it was told the key
goes with and does not know, so that this too travels with the key. A key made for the
next identity before its maker moves to it names sixteen zero bytes. The epoch a
replacement is sealed under is one. A device then knows what the key goes with once it
has a replacement the key's maker sealed under that epoch or a later one. A later one
counts because a replacement can be interrupted after its first step and tried again,
which mints the next epoch. Who made the key is what the envelopes say (`held_by`), so
that a device which passes the key on before it has the replacement repeats the zero
bytes as the maker's and not as its own. Where members name more than one maker, each of
them must have sent such a replacement: a removed device could otherwise say that it
made the key and replace the identity itself. A maker this device itself removed
does not count, so where that was the only one the zero bytes stop counting.

> **The rule.** A device seals a key neither to the account identity nor to another
> device while a member says that the key goes with an identity the device does not know.

Not to another device either, because whoever that identity shut out can certify a new one
under the identity before it, with any name. No revocation names that device, and the log
of the key's maker need not have a hole: the relay can stop just before the replacement.

- *An honest device that waits for such a key* gets it from its maker, from whoever knows
  the identity, and from this device once it does. It asks again by itself
  ([ADR-0088](./0088-a-device-asks-again-for-a-key-it-lacks.md)). A device being paired has
  it from its grant, with what is said of it.
- *Who puts the key into the bundle.* The device that made it, before its session is
  live (ADR-0069 §3), and every device that knows the identity. This device does so
  once the replacement arrives, whether or not the revocation ever does.
- *Nothing is lost meanwhile.* A device that was told of an identity it does not know
  does not replace a pinned bundle that is of that identity: that one has the keys it
  leaves out. It goes on replacing a bundle of an identity nobody named. If a member
  lies about one, and pins a bundle to match, the others leave that in place until the
  member is cut off. A member could always pin a bundle of the account's own identity
  that claims to have every key, with the same effect.
- *Where the identity did not change, nothing is left out*, whatever revocation is
  missing. Whoever made the key sealed it to the same identity.
- *What is left out is logged* (`core.key.left_out_of_bundle`).
- *A replacement that was begun and never finished* keeps the key of its first step out
  of every bundle but its maker's, and no device but its maker gives it to one that lacks
  it, until the maker tries again or is removed. What was written to the vault-meta
  stream under that key is not in a restore from the recovery code before that. If the maker had pinned a bundle with that key, the others leave the
  pin in place, since it has a key theirs lack, and none of their later keys reaches a
  pinned bundle either. They cannot do better, because they cannot tell such a bundle
  from the account's next one: replacing it would lose the only copy, and the two sides
  would replace each other's in turn. The rule by which a device replaces its own bundle
  (ADR-0069 §3) does not help either, since the maker still needs the key. A restore then lacks everything written under those. The maker
  ends it by replacing the identity again. If it is lost, removing it ends it
  ([recovery.md](../03-crypto/recovery.md)).
- *A false word on who made a key* does the same to a key that names sixteen zero bytes:
  a member says that another one made it, and that one never replaces the identity. It
  ends, on the device that does it, when either of the two is removed there. A later key is not held back by the false word, but reaches the pinned bundle
  only from a device that has the first one in its own, as its maker does. A member could already do as much by naming an identity nobody has.

The other direction is a device that has not heard and makes a key. It seals that to the
old identity, which it takes for the one in force, and names it. If the account went on
writing under the key, the removed device would read that for good, also once everybody
has heard everything.

> **The rule for writing.** A device does not write under a key that a member says it
> sealed to an account identity that was replaced to shut a device out. It reads with
> the key, and its next write mints above it.

- *Which identities those are.* Every one from before a replacement that has no copy for
  the outgoing identity. An ordinary removal by the founding device has one, and hands
  the next identity to whoever holds the one before. So it costs no Stream an epoch.
  `shut_out_identities` (migration 0069) has them, from the replacements this device
  verified.
- *It ends.* Each device that knows better mints at most one epoch above such a key, and
  names the identity in force. The one that has not heard writes under that epoch as
  well, and makes another key for the old identity only when it rotates once more.
- *A lie costs an epoch.* A member can say of each live key that it sealed it to an
  identity that was shut out, and so can a removed device where its removal is not known
  yet. Each such statement costs the Stream one epoch, with the next write or after a
  week without one, and gives nobody a key. It goes on until the liar is cut off, as
  with a false word on who holds a key
  ([#1574](https://github.com/justin13888/Sunrise/issues/1574)).
- *A Stream nobody writes to again* gets its epoch as the section on those says, also
  where no device was ever cut off. Until then no snapshot of it is written by a device
  that knows better.
- *The removal itself.* A restored vault that removes the founding device mints every
  Stream before it replaces the identity, so those epochs are sealed to the old one too.
  They are minted again with the next write.
- *A key that names nothing is written under as before*: one from a build before
  `DOC_SCHEMA_V` 41, or from a pairing grant such a build gave. No Stream gets an epoch
  for the upgrade. A key from a key bundle names nothing either, but the bundle is of one
  account identity, and the reader records that identity for each key in it. A restored
  vault then stops writing under those keys once it hears that the identity was replaced
  to shut a device out.
- *It stays in the key bundle.* A restore needs it to read what was written.

Leaving out what comes after a missing revocation was the other choice. It is wrong in
both directions. The relay can deliver the revocation and hold back only the
replacement, and the key then goes to the old identity. And where a paired device
revoked, the identity stays, and a member that never gets the revocation would keep
the key out of its bundle for good. Not to replace the pinned bundle at all, as the
only measure, does not help either: the relay can say that there is none.

#### What a cut-off device said of a key

Who holds a key is believed only while whoever says so is not cut off. What a key comes
after, and the identity it goes with, used to be the same. A removed device could then
undo both ([#1640](https://github.com/justin13888/Sunrise/issues/1640)). Its removal is
held back from C, and it revokes the device that removed it. C takes *that* one for cut
off, and no longer believes what it said. To C its keys are ones a cut-off device had a
hand in. C sealed those it had written under, and each vault-meta one anybody had, to
every member that lacked them, the removed device among them, and to the account
identity C knows, which a removed founding device holds.

> **The rule.** What a device said a key comes after, and goes with, counts after that
> device is cut off here, where it gave this device the key.

C cannot tell which of the two was rightly removed: each says so of the other. So it
gives the key to neither. The rule holds wherever those statements are read: the share
of what was written under a key, the answer to a certificate and to a request
([ADR-0088](./0088-a-device-asks-again-for-a-key-it-lacks.md)), the key bundle, and what
a pairing grant passes on. A key from a grant or a bundle names no giver, so there it
counts whoever said it. A key from a bundle alone stays with its publisher in the same way
once the publisher is cut off.

*What it costs.* A device that was rightly removed can keep a key it gave this device
from an honest member, by naming that one, and out of the bundle, by naming an identity
nobody has. It is bounded and it ends:

- *Only keys the device had.* It cannot give a key it was never sent, so it can say
  nothing of one made after its removal.
- *Only what it said before it was cut off*, or in the envelope that brought the key. What
  it adds later to a key this device has is not recorded.
- *It gets nobody a key.* Such keys are old ones or planted ones. The account writes
  above them, so what is lost is reading what was written under them.
- *A snapshot ends it.* What was written is in the Stream's next record, which goes under
  a later key. A member takes that once the relay has dropped the op, and from the
  pinned record where it finds a hole. A request does not end it: the same rule answers.
- *The maker of a key answers whatever is said*, as before.
- *It ends at once on a device that removed the liar itself*, since its own user said so.
  That device answers for the keys and bundles them. So removing a device that lies from
  the device one uses is worth more than having it removed elsewhere.

The last point has a price as well. If the user of C, which has not heard, removes the
device that removed the other one, C believes nothing that it said.

#### Every place that seals a key

A device seals a Stream key in the places below and in no other. Each was checked against
three things the sender can be missing: a **revocation** the key comes after, the account
**identity** it goes with, and the word of a device that was **cut off** since. For the
third, "same" means that what that device said still decides, by the section above. A new
place has to be added here, with its answers.

| Place | A revocation it lacks | An identity it lacks | A speaker cut off since |
| --- | --- | --- | --- |
| **A new epoch**: a rotation, a revocation, a first write, a replaced identity (`emit_key_envelopes`) | Nothing is said yet of a key the sender has just made. It goes to every member the sender knows, a removed one too, and to every share in force there. Those who know better do not write under it. | The same: sealed to the old identity, and not written under by those who know better. | Does not arise. |
| **Sharing what was written under a key** (`share_what_members_lack`) | Not to a device it names, and to no share of the Stream. | To nobody. | Same. |
| **The answer to a certificate** (`BackfillScope::Missing`) | To nobody. | To nobody. | Same. |
| **The answer to a request** (`BackfillScope::Asked`) | To nobody. | To nobody. | Same. |
| **A withdrawal** (`BackfillScope::All`) | Not to a device it names. | To nobody. | Same. |
| **The key bundle** (`account_stream_keys_tx`) | Sealed. The bundle is for the account identity, which a revocation alone does not change. | Left out. A device keeps it in a bundle it pinned itself with that key, which has given it to that identity already. | Same. |
| **A pairing grant** (`granted_statements_tx`) | Given, with what is said of it. The user is admitting the device. | Given, with what is said of it. | Same, and the joiner has it as its sponsor's word. |
| **Sharing a Stream with somebody** (`share_stream`) | Given: the user names the person. | The same. | The same. |
| **The answer to a re-seal request** (`backfill_share_grants`) | To nobody until the sender has heard. Whoever asks can be the removed device, for a share it granted itself: it reads the key's id wherever a member that has not heard either names the key. | To nobody. Once the sender hears, it answers if it still signs for the account, which it does where the replacement keeps the recovery code. If not, whoever replaced the identity answers. | Same. |

A key known from a key bundle alone comes with nothing said, so it is left to the bundle's
publisher by the share, a certificate and a request. A withdrawal sends it all the same.
A vault restored from the recovery code has every key from the bundle, so otherwise its
user could bring no device back once the publisher is gone. What that leaves open is case 5 of the
[threat model](../01-architecture/threat-model.md).

A vault that holds what the account signs with also answers a re-seal request with a key it
has from a bundle alone. It is often the only one that can, and whoever asks has to name
the key's id. That is part of case 5 too.

A restore seals nothing by itself. It takes the keys of a bundle or a file and what is
said of them.

#### What a device of a replaced identity can still say

Whoever holds the secret of an identity that was replaced can certify as many devices as it
likes: a removed founding device, or whoever has an old recovery code. No revocation names
those. Each such certificate is recorded, and used to make its device no recipient and
nothing else. The device was still believed in the rest
([#1643](https://github.com/justin13888/Sunrise/issues/1643)): it could plant a key the
members wrote under, and share a Stream with itself.

> **The rule.** What counts is the word of a device that the identity in force certified and
> whose reads are not bounded. A device certified by an identity that was replaced is cut
> off as a removed one is, until the identity in force certifies it.

The view `cut_off_devices` (migration 0070) says which devices those are, and
`replaced_identities` which identities. Whether the replacement kept the recovery code does
not matter. This is what stops each op such a device can write:

| Op | What stops it |
| --- | --- |
| A certificate | It is recorded and makes no member. One that is older than what the device's row has changes the labels only, so it takes no member's place away. |
| A key (`KeyEnvelope`) | Read with, and not written under. What it says of a key counts as a cut-off device's word does. |
| A request for keys | Only a member is answered. |
| A revocation, or a claim that reads are bounded | Stored, and it removes nobody. It does not take a member's own revocations out of force either. |
| A withdrawal of a revocation | It takes back only what its own author said, and that counted for nothing. |
| A share, the end of one, a request to seal one again | Stored, and counts for nothing. A share that members had sealed again before is out of force too, since that carries a share on and grants none. |
| A list of what it can do (`DeviceFeatures`) | Stored. No feature waits for such a device. |
| A feature the vault is to require | It counts. Whoever writes to the vault-meta stream can require one, and an older build then stops. It reveals nothing. |
| Another replacement of the identity | No device leaves the replacement it follows for it by itself ([ADR-0089](./0089-only-the-person-moves-a-device-to-another-identity.md)). |
| A snapshot record | **It is believed**, as any member's, until its writer is revoked, and nobody revokes a device that they have not heard of. The places it states count only as far as the relay has had ops of the device they name ([ADR-0086](./0086-a-device-gives-a-relay-back-what-it-lost.md) §8). It can still leave out an edit below that, and keep it from a device that takes the record ([#1653](https://github.com/justin13888/Sunrise/issues/1653)). |
| Tasks, settings, attachments and the like | Members do not refuse them, as from a removed device. The relay is what refuses its writes. |

A build before this one, `core-v0.2.0` among them, believes such a device as before. It can
list a removal that the others do not, until it is updated.

*An honest device can have such a certificate too*, and must not be lost:

- *It was away when the identity was replaced.* The replacement has a new certificate and a
  copy of the next identity for each member that whoever made it knew. So the others count
  it as a member from that op on, and it takes both once it hears. What it wrote before is
  read, and the keys it made meanwhile are read with and written under as any member's,
  unless the replacement shut a device out: then they are read with only. Its own old
  certificate, arriving late, takes nothing back. In an older build it did, and the first
  open after the update puts that right from the replacement's list.
- *It was restored from a recovery code that the replacement kept.* It opens the copy for the
  old identity, certifies itself and publishes that.
- *It was paired meanwhile, by a device that had not heard.* Whoever replaced the identity did
  not know it, so nothing certifies it, and nobody can tell it from a device made up with the
  old secret. Only the user can. What it wrote is read, also later. It gets no new keys until it
  is paired again with a member, which certifies it and sends it every key. It keeps what it
  has.
- *Two replacements arrive in the wrong order.* The members are those of the last one, whichever
  came first.

*Shares outlive a replacement*, because the devices that granted them are certified again. A
share granted by a device that was not kept is out of force until somebody shares again, as was
already so for a removed one. The user sees that it is gone from the Stream's shares. Where the
removed device had *ended* a share that another granted, the remover first says so again, or
the share would come back with the removal and get its next key.

#### What a backfill sends

A device that applies a certificate, or withdraws a revocation, seals its keys
to the device in question. It cannot tell which build will read them, and one
before `DOC_SCHEMA_V` 38 ignores `held_by` and credits every key to its sender.
So the choice is the same for every recipient.

- *Every Stream first gets an epoch the sender would write under.* Without one
  the recipient would be left under the epochs below, which a device cut off
  earlier may hold ([#1572](https://github.com/justin13888/Sunrise/issues/1572)).
- *The account's keys at that epoch are sent, and every key below it.* The
  recipient writes under the highest it is sent.
- *A planted key at that epoch or above it is kept back*, and so is one whose
  maker nobody names while a device is cut off, and on the vault-meta
  stream one beside a key of the account's at any epoch, because an older build
  can fall back to a lower epoch there.
- *Unless something was written under it.* Where the sender holds an op sealed
  under it by a device it has not cut off, that device had not heard and the
  recipient needs the key to read what it wrote. The sender mints above the key
  first, unless it is above it already, and sends both.
- *For a certificate, a key another member made is left to that member* where
  the sender lacks something it wrote: its vault-meta log has a hole here, or
  only others have said that it made the key. What is missing can be its
  revocation of the very device that asks. The maker answers the same
  certificate. If it never does, the device lacks that key until it publishes a
  certificate once the hole is filled. A withdrawal sends the key all the same.
  The same holds for a key that comes after a revocation the sender lacks, by the
  section above.
- *A Stream whose live key is damaged on the sender is left out whole*, and
  logged ([#1573](https://github.com/justin13888/Sunrise/issues/1573)). Its older
  epochs were superseded. The vault-meta stream is sent without that key.

A recipient therefore misses two things:

- *Ops under a key that was kept back, where they reached the sender after it sent
  the rest.* Repeating the withdrawal sends that key. A newly certified device is
  sent it when it publishes a certificate again, or by another device that
  applies its certificate later.
- *What a cut-off device itself wrote under a key that was kept back*: one at the
  live epoch or above it, or one beside a key of the account's on the vault-meta
  stream. The sender can read that and the recipient cannot, so the two show
  different things. A key only cut-off devices wrote under is not sent for it,
  because that would let such a device have an epoch minted, and its key passed
  on, by writing one op. For a Stream it lasts until an epoch above the key is
  minted for another reason: a key below the live epoch is sent with the rest at
  the next certificate or withdrawal. One beside a key of the account's on the
  vault-meta stream stays back for good.

`held_by` is recorded only for a device with a certificate here or a read bound.
An id nobody has cannot be revoked, and recording it would let a member grow the
table and push the real holders out of the 64 an envelope names. The device an
envelope is addressed to is recorded without that check: it is one row for one
op.

**The other ways a key is passed on.**

- *A pairing grant* has no field for a holder. The sponsor gives every Stream an
  epoch it would write under first. The grant then carries one key per epoch, up
  to that one: one of the account's where there is one. On the vault-meta stream
  planted keys are left out. A Stream whose live key is damaged is left out as
  above, and the pairing goes through.
  What the sponsor was told of a key and lacks itself goes with the grant, by the
  section below.
  Leaving out every key known only from a grant was tried. No device then says that
  the others have those keys, so each paired device mints an epoch of its own on its
  first revocation.
- *The key bundle* carries the account's keys up to the counted epoch, and at
  that epoch only those the publisher would write under. A planted key goes in to
  read with, where the bundle has a key of the account's at a higher epoch: a bundle is
  one piece, so its reader never writes under the lower one. On the vault-meta stream it
  goes in only at an epoch where the account has no key. At most four at an
  epoch, and 4096 in all, so that a cut-off device cannot fill the bundle. One that
  another device passed on to read with counts as that device's,
  and is always below the epoch it was sent with. A publisher that has not heard
  of the revocation includes planted keys, and so does a sponsor. Neither a grant
  nor a bundle says who holds a key. So while the reader has a device cut off it
  writes under none of them until an envelope says who made it. A newer
  device sends those for the reader's certificate. A write before they arrive
  mints one epoch for its Stream. The certificates of the others, which it
  applies first, do not: for a Stream it knows only from its grant, and has
  not written to, it passes nothing on, since the sponsor holds the same keys
  and does.
- *The recovery blob* carries only vault-meta genesis keys, in the order they
  were stored. A restored vault writes under the first.
- *The file a restore replaced* gives the restored vault its keys with every
  statement about them. A file from before migration 0068 is read as the
  migration reads one.
- *A rotation* seals only the key it just minted. *A snapshot* carries no key,
  and is written only under an epoch this device would write under.

#### What a grant and a bundle say of their keys

A sponsor that lacks a revocation, or the account's next identity, was told of either by
the envelope that brought it the key. Its grant used to drop that. The joiner then
answered the removed device's certificate with the key, and sealed the key to the old
identity in its own key bundle, where a removed founding device opens it
([#1614](https://github.com/justin13888/Sunrise/issues/1614)).

So the grant carries it (`KeyStatements`, grant field 5): for each key the revocations
the sponsor was told of and lacks, and the account identities it was told the key goes
with and does not know. The joiner stores each as the sponsor's word, as if the sponsor
had sent it the key in an envelope. The rules above then hold for the joiner as they do
for its sponsor, and for whoever the joiner pairs.

- *The sponsor's own revocations are not repeated.* The joiner adopts those (§5).
- *A key with no word on its identity goes with the one the joiner is paired under.* The
  sponsor would seal it to that one. Should that identity be replaced to shut a device
  out, the joiner stops writing under the key, as its sponsor does.
- *A key made for an identity its maker had not moved to* names sixteen zero bytes and
  the maker, since the grant does not say who holds a key.
- *What the sponsor has from a key bundle alone* is named with the bundle's publisher. The
  joiner stores the key as that publisher's and not as its sponsor's.
- *It is a claim and is not checked.* A sponsor hands over every key of the account, so a
  false word is the least it can do with them. The joiner refuses a grant that speaks
  in the joiner's own name.
- *Too much to carry is made coarser and never dropped.* A grant has one size limit. A
  sponsor told of so much that the grant would not fit says all of it of all the keys,
  up to 64 revocations with each removed device once before any is there twice. A key
  then waits for its maker where it need not.
- *An older build on either side ignores the field.* An older sponsor sends none, and
  says nothing of its keys.

**The key bundle cannot say it.** `core-v0.2.0` refuses a bundle with a field or a version
it does not know, and replaces a pinned one it refuses. A bundle that said more would
be lost to the next device of that build. So the reader leaves the keys to the one that
knows:

> **The rule.** A device does not answer a certificate with a key it has from a key
> bundle alone, while the bundle's publisher is a member and has said nothing else of
> the key.

- The publisher holds every key it bundled and applies the same certificate. It answers,
  unless it was told to keep the key.
- It ends when the publisher sends the key in an envelope, which says what it comes
  after, and when the publisher is cut off here. What another device says does not end
  it: that can be the removed one.
- A withdrawal still sends every key, as the user's word.
- If the publisher is gone and nobody removed it, a new device lacks the key until
  another member with the key answers. Removing the lost device ends it.

The other way would be to leave a key out of the bundle where a revocation is missing.
"Which account identity a key goes with" says why that is wrong.

**The recovery code needs nothing.** It carries only the vault-meta genesis keys. Every
device ever admitted holds those, the removed ones too, so there is nobody to keep them
from.

#### A Stream nobody writes to

A Stream whose live key this device may not write under gets an epoch from the
next write. Until then the key is in no key bundle this device publishes, and no
snapshot of the Stream is written here. The relay drops an op after thirty days,
so a Stream nobody writes to again would be lost to a recovery from the code. Two
devices that each lack a key the other bundles also wait for each other
(ADR-0069), and then no later key reaches the bundle either. This is every vault
that had cut a device off before migration 0068, which knows no maker for a key
that arrived before it. It is also a Stream made by a device that had not heard of
a revocation, or of a replacement of the account identity. The second needs no device
to have been cut off: retiring the recovery code is enough.

So a session that has read everything mints for such a Stream before it publishes
(`Engine::mint_for_resting_streams`):

- *Once its live key has been here for a week.* The envelope that says who made a
  key can be a moment behind the key itself, as after every pairing. An epoch
  minted here is new too, so no Stream gets more than one a week from a device,
  whatever the reason.
- *Not while a device with a lower id that made the key itself, and said so, is
  still heard from.* That one mints when it hears of the revocation. If it never
  does, because the two read bounds do not agree, each device finds the other's
  next epoch sealed to a device it has cut off, and they would mint in turn for
  ever. After a week of silence there is nobody to take turns with. A maker that
  only another device names is not waited for: it runs `core-v0.2.0`, which mints
  for nothing but a write.
- *The one with the lower id does not wait.* It mints once after the week, and the
  other one then waits for it. If each waited, each for a Stream whose live key
  the other made, neither bundle would cover the other and the pinned one would
  never get the waiting device's key. Once the relay had trimmed, an account
  restored from the recovery code could not read that Stream. The price is one
  epoch where the maker had only not heard yet.
- *Not for a Stream known only from a device that is cut off*, which could
  otherwise have epochs minted by sending keys.

The two devices left after an upgrade then mint once each at most for a Stream,
and once between them where one syncs before the other. Where one still runs
`core-v0.2.0` the other does it for both, since that release bundles and
snapshots under whatever it holds and mints for nothing but a write.

The bundle could instead have carried the old keys as they are. A reader writes
under the highest key it is handed, and `core-v0.2.0` does so whatever it knows.
Any of those keys may be one a cut-off device planted there and an older build
passed on, so that would have had a restored vault write where that device reads.

#### Beside `core-v0.2.0`

That build keeps syncing, and it keeps its own rule: it writes under the highest
epoch it holds unless a device it has bounded *sent* it the key, and it refuses
an epoch more than 64 above its highest.

- It never looks at who else an epoch was sealed to. Until a newer device writes
  to the Stream it goes on writing under an epoch an unaware device sealed to
  the revoked one. The newer device's epoch is above that and is sealed to it,
  so it moves there on receipt. An account with only such devices keeps #1558.
- A planted key still makes it mint, once for each.
- Where a cut-off device has pushed a *newer* device that had not heard, by
  itself or in several steps, that device's next epoch can be more than 64 above
  what `core-v0.2.0` holds. It refuses that epoch and the ones after it, and
  does not read what is written under them until it is updated and paired again.
  Newer devices follow. An aware newer device mints that far only above such an
  epoch.
- **On the vault-meta stream such a push closes every later key of every Stream
  to it**, however near its epoch. An envelope that carries another Stream's key
  is sealed under the live vault-meta epoch, which is the one it refused. The
  cut-off device needs to push that one Stream, once, and loses the build its
  access. It gains no reading by it.
- It passes on the first key it stored at every epoch it holds, a planted one
  too, and says nothing of whom it had it from. A newer device that has cut the
  planter off does not write under such a key, by the rule above, and one that
  has not heard shares what it wrote when it hears. Another `core-v0.2.0` device
  takes the key for its sender's and writes under it, whatever it knows, until a
  newer device writes above.
- It ignores what a key comes after and which account identity it goes with, names
  neither, answers a certificate with every key it holds, and bundles all of those. Where it was sent an epoch and not the revocation before
  it, which takes a relay that holds an op back, it seals that epoch to the revoked
  device. A key it made or passed on says nothing to a newer device either, unless
  the maker's own envelopes reached that one too.
  It seals what it sends under the vault-meta epoch it writes under, so the
  revoked device opens it where the new vault-meta epoch was held back as well.
  That device then reads what was written under the epoch, until the next one.
  Updating every device before one is removed avoids it. A build at `DOC_SCHEMA_V` 38
  to 40 differs in one thing: it leaves a key to its maker where the maker's own log
  has a hole.
- It does not share what *it* wrote under a planted key, so that stays closed to
  every device it did not pass the key on to. Where that was an op on the
  vault-meta stream, those devices do not have its whole log either. They then
  cannot tell that a later epoch it mints is its own, and each such epoch costs
  one above it. A newer device that was passed the key shares it when it next
  applies a certificate, and that ends it.
- A pairing grant it gives carries planted keys, on the vault-meta stream too. A
  newer device it pairs writes no Stream under one, but its certificate can be
  sealed under one. The devices that lack the key then learn of the new device
  only if a newer device holds the key and passes it on. Otherwise it has to be
  paired again by a newer one.
- The others do not learn of steps the cut-off device told only it of, and an
  epoch it minted beyond those does not count for them. Where they were sent
  that epoch they read with it, and it reads what they write, but the two do not
  share an epoch until it is updated and paired again.

#### What is left open

- *A device that has not heard* writes where a revoked device can read. That is
  the propagation half of the read bound, and it ends when the revocation
  arrives. The revoked device can also give the key to another one, at any time and
  without a word of it, so what is written there in that time can be read by a
  device the writer knows is cut off. What it wrote under a planted key in that time
  reaches the others then.
- *A relay that holds a revocation back, or the replacement of the account identity.*
  The device it keeps it from goes on writing where the revoked one reads, for as long
  as it does. It does not pass on what the others made after the cut, by "What a key
  comes after" and "Which account identity a key goes with", with these exceptions:
  1. An older build does, as above, and so does any device for a key it has from such
     a build alone. Such a build also writes under a key made for an identity since
     replaced, and the others write under one that it made.
  2. A vault restored from a backup does for the keys of the file it replaced, where
     that is from before migration 0069. It writes under such a key too, until a device
     that knows better mints above. The relay also has to hold back what the key's
     maker sent, since that names both.
  3. Any device does for a removed device that was not among the 64 named.
  4. Any device does for a key of which only a device said what it goes with that this
     one removed itself, or that is cut off here and had not given it the key.

  A vault restored from the recovery code does not hand on the keys of its bundle, and
  does not write under them once it has the replacement of the identity they were
  sealed to. A paired device does what its sponsor would. Neither was so before
  [#1614](https://github.com/justin13888/Sunrise/issues/1614).
- *A device that is itself revoked* and has not heard that it was taken back. It
  may not mint, so what it writes to the vault-meta stream goes under the epoch
  the others share, also where another device it knows is cut off reads that.
- *Two honest devices whose read bounds never agree.* §5 and ADR-0078 say when
  that can last. If each has cut a device the other still trusts, each finds the
  other's epoch sealed to a device it has cut, and they mint in turn, one epoch
  each time the writer changes. It is the price of not writing where a cut-off
  device reads. Where nobody writes, the one with the lower id mints once for
  each Stream whose live key the other made, and its bundle and snapshots then
  carry them all.
  Revoking the two devices again from one current device ends it.
- *A device whose certificate has not arrived.* A `held_by` that names it is not
  recorded. The envelope addressed to it is, so this lasts until that arrives.
- *Exhausting the epochs.* A cut-off device can raise what counts as reached by
  64 with each envelope it sends, and an unaware device it plants the last key
  with mints there. That takes 2^26 envelopes to one Stream.
- *Keys from before migration 0068.* `key_envelope_recipients` had no key id, so
  each device it named at an epoch is taken to hold every key there. Where that
  is wrong it costs one rotation. Nobody named the maker of a key that arrived
  before it either, so where a device is cut off each such Stream gets one epoch,
  from the first write to it or after a week without one. A key
  absorbed before `STORAGE_V` 29 has no
  recorded sender.

### 5. A paired device adopts its sponsor's read bound

The read bound is the account's property in intent and a replica's history in
fact ([#282](https://github.com/justin13888/Sunrise/issues/282) asked which).
Item 5 below is the gap: a replica that applied a revocation after its author
had itself been revoked never bounds the device. A device that paired used to
start with no revocation state and learn every op from the relay afterwards, so
it was that replica by construction. Every freshly paired device was the
weakest replica in the account and sealed keys to devices its sponsor had cut
off.

**The pairing grant carries the sponsor's whole `device_read_bounds`, and the
joiner adopts it in the transaction that creates its vault.** The rules:

- **The bound travels, not the ledger.** The joiner folding the ledger would
  reach the account's final register. A replica that met the ops late computes
  exactly that, and the relay delivers every op anyway. What only the sponsor
  holds is its history.
- **The joiner does not verify the claim.** The sponsor is the device holding
  `ID_S_priv`, and the same message hands over every Stream key in the account.
  A sponsor that lied about the bound could more simply hand the keys over
  itself.
- **An adopted row is not released while it is still only adopted.**
  `release_orphan_read_bounds` deletes a bound whose id has no cert here and no
  ledger row naming it. The joiner holds neither when it adopts, so without an
  exemption its first `device_revoke` would release every adopted bound whose
  cert had not arrived yet. `from_sponsor = 1` (migration 0030) marks the
  adopted rows, and the release skips them. The cost is bounded: the exempt
  rows are the sponsor's table at one moment, written once.
- **An adopted row counts toward readmission only once the joiner's own fold
  bounds it.** The `DeviceCertPublish` arm's readmission check
  (`core.device.admitted_after_revocation`) counts `from_sponsor = 0` rows
  only. Counting adopted rows would mark the sponsor and every device that
  paired before any revocation as "joined after a device was removed" on the
  joiner's first sync, which no older replica does. The fold's bound write is
  therefore an upsert that sets `from_sponsor = 0` on an adopted row it bounds
  itself. Without that flip, a joiner that adopted C and then applied `A -> C`
  from the relay would count nothing, and would not mark a device that paired
  after the revocation although older replicas mark it. With both, the joiner
  counts a revocation when its own fold applies it, in the relay order an older
  replica met it in. The cost is that the flipped row loses the exemption
  above. It has no further need of it: the fold wrote it from a ledger row,
  which is the premise the release is built on, so it stands where the
  sponsor's own row for the device stands. A row the joiner's fold never
  bounds, which is the #282 case, keeps the exemption.
  `an_adopted_bound_marks_no_device_as_joined_after_a_revocation` pins both
  halves.
- **The field is optional on the wire.** Grant field 4 and payload field 15 are
  omitted when empty. A sponsor that predates them pairs a joiner that adopts
  nothing, which is where every joiner used to start. A joiner that predates
  them ignores the field, because both decoders ignore unknown keys.

What this does **not** close is two replicas that already exist and met the
same ops in different orders. No rule over the ledger alone can close that.
The honest sequence (A retires C, then B retires A) and the attack §Decision 1
exists for (a revoked X back-dates `X -> V` below O's cut) are the same rows
with the names changed, stamps included, because the stamp is the sender's to
choose. A rule that bounds C therefore lets any revoked device bound any honest
device, and a rule that bounds neither is the register that 0028 split the
bound from. Closing it needs information the ledger does not carry: a
replicated bound op, which waits on the same unknown-op-kind parking as
ADR-0056 §7, or an authority for membership such as
[ADR-0058](./0058-the-account-identity-is-the-membership-authority.md)'s, which
converges the bound only for the devices it revokes.
[#411](https://github.com/justin13888/Sunrise/issues/411) carries it.

## What a user sees when an op is refused

Nothing they typed is ever refused, and that is the point of the scope. What can
be refused is an administrative act by a device the account has expelled, and
there are five visible consequences:

1. **The attack produces no effect.** The device list is unchanged: the device
   the expelled one tried to revoke stays current. There is a `warn` line,
   `core.device.revoke_refused` with `reason = "revoked_sender"`, for an
   operator reading NDJSON.
2. **A revocation can disappear, and says so.** A re-fold can *remove* a row: a
   revocation of S arriving now skips every row S wrote — whenever S dated them
   — so a device S had revoked becomes current again. That is the fold being a
   pure function of the op set rather than a ratchet, and since the gate reads
   the whole ledger it is a routine outcome rather than a corner. It emits
   `core.device.revocation_unwound`, because a device list that quietly changed
   back is the one outcome of this design a user could be surprised by. **The
   remedy is to revoke that device again, from a device the account still
   trusts.**

   It does not stop at NDJSON. `CommandResult::revocation_unwound` carries the
   ids to the caller on the next revocation, the CLI prints them under
   `sunrise devices revoke`, and the Apple device list states the row's own
   condition. That is the same rule `log-events.md` already stated for
   `revoke_incomplete`, applied to a strictly larger consequence.

   **The relay half follows the register only while it is still queued.** The
   fold rewrites `device_revocations` and never `relay_revocation_intents`, so
   an intent can outlive the row it was queued beside. The drain and
   `Core::relay_revocation_pending` read only intents whose device the
   register currently holds, and the rest are held rather than deleted, so a
   later fold that revokes the device again owes the relay that revocation
   after all ([#257](https://github.com/justin13888/Sunrise/issues/257)).
   Clearing the intent on the unwind was rejected: it makes the fold write a
   table it does not own, and it loses the intent for exactly that later fold,
   leaving the relay behind the register. A revocation the relay has already
   been told is not taken back — the relay has no inverse of the `DELETE` — so
   under `require_device_sig` an unwound device stays refused there, in the
   same direction as its read bound (item 5).
3. **A cut correction does not recover a skipped revocation.** #82 offers two
   honest options — re-request the op, or accept the loss and say so where a
   user can see it — and this takes the second, because the first is not even
   needed: the op was never discarded, it is simply still gated. Correcting a
   cut adds a second revocation of the same sender by the same party, which
   changes which row wins the register and changes nothing about who has
   revoked whom, so the gate answers the same question the same way. The
   ledger keeps only one row for the pair, the one with the higher stamp, and
   that row's gate answer is the same as the other's.
   `a_cut_correction_does_not_re_fold_a_skipped_revocation` pins it.

   This is tolerable **here and would not be tolerable for a task edit**, and
   the difference is the whole reason for the scope. What is lost is an
   administrative act by a device the account has expelled: a human can make it
   again from a device that is still trusted, and it is an act they would want
   to look at again anyway. A sentence the user never typed twice cannot be
   re-typed.

4. **A device that has been in a mutual revocation can no longer revoke
   anybody else.** The mutual exception's cost, stated here because a user can
   reach it: once X and O have revoked each other, each one's only revoker is
   the other, so each is forgiven for revoking the other and gated for
   revoking a *third* party. That reaches the honest device of the pair too.
   One op from a device the account has already expelled therefore costs the
   device that expelled it its third-party administrative capability, until a
   third current device says which half of the pair the account meant.

   **The remedy is a third current device revoking the compromised half.**
   That row gives the compromised half a revoker other than the honest one, so
   its revocation of the honest half is gated; and it revokes the compromised
   half from a sender other than the honest one, so the discount drops the
   compromised half out of the honest half's revoker set. The honest half is
   current and ungated again.
   `a_third_current_device_settles_which_half_of_a_mutual_pair_the_account_meant`
   pins it. Its read bound stays on a replica that had taken it, which is item
   5's ratchet and [#1167](https://github.com/justin13888/Sunrise/issues/1167)'s
   to close. No withdrawal lifts the lockout
   ([ADR-0056](./0056-a-revocation-is-withdrawn-only-by-its-author.md) §3): a
   device withdraws only its own revocations, the row gating the honest half is
   the compromised half's, and the honest half withdrawing its own revocation
   reinstates the compromised half while leaving itself gated.

   The bound that makes a third device enough is the discount pass §Decision 1
   carries. For one revision it was not enough: the revoker map was built from every row while only the walk
   judged one, so a row the walk gated still seated its sender in its target's
   set, and a revoked device reached every current device with one ordinary op
   apiece. The claim in this paragraph was false for as long as that lasted,
   and it is worth saying so rather than quietly restoring it.

   What it is true of now: **a revoked device X can enter the revoker set of a
   device V only when V is the only device that has revoked X.** X is revoked,
   so some device O revoked it; X survives the discount in V's set only when
   no row revokes X from a sender other than V; so O is V. Two things follow
   that a reader can rely on. A device X merely *named* is untouched, because
   it never revoked X — that is the case
   `a_gated_revocation_does_not_seat_its_sender_in_its_targets_revoker_set`
   asserts. And a second device that also revoked X is untouched, because each
   of the two is then a revoker of X other than the other. So the lockout
   costs the two devices in the relationship and no third.

   The rest of the remedy is unchanged: revocation is not gated on `ID_S_priv`
   anywhere, identity rotation and pairing sponsorship are untouched, and any
   current device outside the pair still revokes whoever it likes. The lockout
   is total only in a two-device account, where there is no third device to
   ask — and there the survivor has nothing left to revoke but itself, which
   `Command::RevokeDevice` refuses anyway.

   **What the discount gives up, with its condition.** It asks its question of
   the ledger — has anybody other than V expelled S? — and not of the
   register, because asking the register is §Alternatives (h)'s wider form.
   The condition for the residual is that question answered yes, and it has
   two shapes.

   *Rehabilitation, of which only half is new.* O revokes X; a third party P
   then revokes O. X was already off the revoked list, because a revoked
   device's revocations are unwound whatever date they carry — that is
   §Decision 1's retroactivity and it predates the discount. What the discount
   adds is that X is no longer *gated*, so it revokes third parties again.
   `the_discount_rehabilitates_a_device_whose_sole_revoker_a_third_party_revokes`
   pins it.

   **P is not required to be a bystander**, which is the reading a threat model
   has to take. One attacker holding two devices the account revoked together
   reaches this with a single op: O revoked X1 and X2; X1 revokes O; the mutual
   exception lands it; O goes out, which both unwinds O's revocation of X2 and
   discounts O out of X2's set; and X2 then revokes the rest of the account.
   A device X2 reaches revokes it back and is left revoked itself.
   `the_discount_lets_one_of_two_devices_revoked_together_ungate_the_other`
   pins it. A current device T the attacker never reached then revokes X2,
   and X2 is gated again: that test pins this too.

   **That remedy lasts one op.** X1 names T. X1 is gated, so the op revokes
   nobody. But the discount counts every stored row, gated or not, and this
   one revokes T from a sender other than X2. So T is discounted out of X2's
   set, X2's set is empty again, and X2 revokes the account, T included.
   `a_second_expelled_device_discounts_the_third_device_that_revoked_the_first`
   pins it. Each honest revoker costs the attacker one op, so no current
   device settles this shape through the ledger. That is where it is worse
   than the mutual pair, which a third current device does settle, because a
   single expelled device can never discount a revoker out of its own set.
   It is still narrower than what the discount closes: that cost one op from
   *one* revoked device, and this needs two devices the same revoker
   expelled.

   *The chain, which is the hole.* One link further — O revokes X, P revokes
   O, Q revokes P — and Q's row gates P's, so O's revocation of X stands and X
   is **on the revoked list while being ungated**, which is the pair of facts
   this gate exists to keep apart. It costs three revocations in a chain, and
   X can author none of the two that matter: a device authors only rows whose
   sender is itself, and every discount of S from V's set needs a row from a
   sender that is not V, so X can never discount anything out of its own set.
   The rows that rehabilitate X are written by other devices — honest ones, or
   a second device the same attacker holds.
   `the_discount_leaves_a_revoked_device_revoking_when_a_chain_revokes_its_revoker`
   pins it.

   It is recorded rather than repaired because no ledger-only rule can do
   better. After a mutual revocation the two devices are symmetric in the
   ledger; nothing distinguishes the honest one from the compromised one, so
   ungating both hands an attacker the account, and exempting from a device's
   revoker set any revoker the final register revokes reopens §Decision 1's
   bypass with the arrow reversed. §Alternatives (f) and (h) price both.
   `a_mutual_pair_locks_both_devices_out_of_third_party_revocation` pins the
   behaviour so that it stays deliberate.

   Against two expelled devices one attacker holds, the ledger stays
   symmetric however many rows the account adds, because each honest row is
   answered by one gated row. Two rules that look like they close it do not:

   - **Counting a discounting row only when its sender is ungated under the
     first discount.** One more attacker op beats it: X2 revokes O, which
     ungates X1 at that level. Every finite number of levels falls the same
     way, and the limit is the fixpoint (f) declines.
   - **Counting a discounting row only when its sender has no revoker but
     the device it discounts.** This reopens §Alternatives (i)'s account-wide
     lockout for two attackers: once X1 and X2 both name O, O discounts
     neither of them out of anybody's set.

   What settles it is an authority for membership that the ledger does not
   hold.
   [ADR-0058](./0058-the-account-identity-is-the-membership-authority.md)
   takes it: a revocation signed by the `ID_S_priv` of the identity in force
   is never gated and seats a revoker the discount never removes, so neither
   expelled device can discount it.
   [#454](https://github.com/justin13888/Sunrise/issues/454) built it: on the
   holder of that key, `Command::RevokeDevice` signs once the vault requires
   `core.revoke_authority`, and the fold reads such a row as an authority row
   while its identity is the head of the chain.
   `an_authority_revocation_keeps_the_second_expelled_device_gated` runs the
   five steps above with the holder's revocations signed and pins X2 gated.
   The residual above still stands for every ordinary row: a revocation from
   a paired device, one the holder made before the vault required the
   feature, and every revocation in an account with no reachable holder of
   the key. The holder closes the shape after the fact by revoking both
   expelled devices by authority.

5. **An unwound device shows as current and still receives nothing.** The keys
   are *not* given back, and that is the one place this design deliberately
   stops being a pure function of the op set. `device_revocations` answers "is
   this device currently called revoked?" and has to converge, so it is derived
   and reversible; all four key-distribution sites read `device_read_bounds`
   instead, which the fold only ever adds to and never deletes a certed device
   from (migration 0028). Without the split an unwind released the read bound —
   the device re-entered `emit_key_envelopes`' recipient set for every
   subsequent epoch, and one `DeviceCertPublish` from it drove
   `backfill_key_envelopes` to hand back every held epoch of every stream.

   The price is order dependence on the bound, and it is **not** one-directional
   and **does not converge**. A replica that believed a revocation before
   learning it was unwound holds the row; one that met the two ops the other way
   round never held it and never will, because from then on both replicas
   compute the same gated register and the fold's bound write has nothing new
   to add. Retire laptop C from desktop A, then months later retire A from phone
   B: a replica applying `A -> C` first ends with the bound `{C, A}`, and a
   replica applying `B -> A` first ends with `{A}` — C is never bounded there, so
   it stays a recipient of every epoch that replica mints and one
   `DeviceCertPublish` from it recovers every held epoch of every stream. That is
   the same failure the split closes, at the new site, for a replica that met the
   ops in the other order.

   So the guarantee this decision earns is **per-replica** and is stated that
   way: once a replica has bounded a device, no later fold on that replica gives
   the bound back, which is the whole of the unwind as a single replica can
   observe it. Making the bound a function of the op set — so that two replicas
   converge — needs information the ledger does not carry, because the honest
   sequence above and a revoked device back-dating a revocation below its own
   cut are the same rows with the names changed (§Decision 5). The naive ledger
   seed lets a revoked device bound the whole account with N ordinary ops, and
   ordering by the cut reintroduces the back-dating exposure §Decision 1 exists
   to close. What §Decision 5 does close is the systematic case: a device that
   pairs adopts its sponsor's bound, where it used to start with none and be the
   weakest replica in the account
   ([#282](https://github.com/justin13888/Sunrise/issues/282)). Two replicas
   that already exist stay apart, and
   [#411](https://github.com/justin13888/Sunrise/issues/411) carries it.

   The *register* still could not be made the ratchet instead, for the reason
   §"What would force revisiting this" trigger 4 gives: a ratcheted register
   makes two replicas paint different device lists, which is the user-visible
   divergence ADR-0034 corollary 3 forbids. `DeviceRow::read_bounded` is what
   keeps the resulting asymmetry from being invisible.

## Alternatives considered

**(a) The relay is the only place it belongs.** #82's first question, and it
fails on #80's own deployment table: with `require_device_sig` at its default of
false an unsigned request is bound to no device at all, so the relay enforces
nothing. Under (a), the default deployment has no bound anywhere, and the
revoked-device-revokes-the-account hole stays open in it. Rejected.

**(b) Gate every op, advance the cursor.** #82's first horn. Refusal becomes
permanent, and a cut correction cannot bring honest work back. Rejected, for the
reason ADR-0034 rejects it.

**(c) Gate every op, do not advance the cursor.** #82's second horn. The stall
is unbounded, eviction raises `evicted_through` past the frozen cursor, and
`mark_degraded()` latches on every device in the account within retention.
Rejected. Note that #80 has already taken most of its premise away — a revoked
device's uploads are refused where the bound is in force — but it remains true
in the default deployment, which is precisely the deployment (a) fails in.

**(d) Gate every op, rebuild the projection.** ADR-0034's option (a), and the
only shape under which an entity-op gate converges. `ops` keeps the envelope
bytes, so an entity-scoped replay is imaginable rather than impossible. Rejected
for the reason it was rejected before — the machinery does not exist, the kind
table in `materialize_remote` is wide, and the UI story for applied, visible
user data vanishing when a revocation lands is unwritten — and because this
record's scope makes it unnecessary for the harm actually found. ADR-0034's
trigger 2 still stands: if a projection rebuild ever appears for another reason,
this trade should be re-taken.

**(e) Rank `device_revoke` ops by meta epoch, as ADR-0040 ranks siblings.**
Attractive, and it does not work here. ADR-0040's rank closes its attack because
a device cut by a rotation holds no vault-meta key above the epoch it was cut
at. But `revoke_device` seals its own ops under the **old** meta epoch — "the
epoch the departing devices and the remaining ones all still share" — so the
cutting op and the cut device's ops sort equal on epoch, and the rank decides
nothing. It would also be the wrong instrument: the register is keyed on the
revoked id, so a rank can only order two revocations *of the same device*, and
the hole is a revoked device revoking a *different* one.

**(f) Fold with the LWW cut instead of the prefix.** Tempting, because it would
make a cut correction recover a skipped op. It is not well founded: the gate
would consult a register that itself depends on the gate, so it is a fixpoint
rather than a fold, and the obvious iteration is not monotone. Computing the
gate against the *ungated* register instead terminates and is exploitable — a
revoked device could file a back-dated revocation of an honest device purely to
strip that device's own administrative acts out of the result. Rejected.

**(g) Order the ledger by the sender's own `seq` instead of by the op's HLC.**
The natural answer once §Decision 1's prefix rule is seen to be bypassable, and
the one a review of this change preferred: carry the sender's per-`(stream,
device)` `seq` into `device_revoke_ops` and refuse a row whose HLC inverts
against a lower-`seq` op from that sender. It is priced here because it is the
option a reader will reach for, and it fails twice.

*Not reachable.* The `seq` is in hand on the remote path, but not on the local
one. `revoke_device` must run `apply_control_op` before `ensure_stream_epoch`,
because the register has to be written before anything can mint a key that
would otherwise be sealed to the device being revoked; and `next_seq_tx` must
run *after* `ensure_stream_epoch`, because resolving the epoch can emit
`key_envelope` ops into the meta stream that each take a `seq`, and a number
read beforehand is already spent by the time this op reaches the log. That is
the `60ee61d` bug, and `ops`' `UNIQUE(stream_id, device_id, seq)` is what
catches it. The ordering is a security property with a test on it, not an
accident of writing.

*And ineffective even if it were.* The ledger holds `device_revoke` ops and
nothing else, so a sender that has never filed one has no lower-`seq` row for a
later op to invert against. The attacker's adaptation is to file none —
the first revocation a compromised device ever writes is the one that takes the
account. Widening the anchor to `ops` would answer that and is forbidden: `ops`
is a per-replica set, so a gate reading it is delivery-order-dependent, which is
what ADR-0034 corollary 3 exists to keep out.

Judging `revokers` over the whole ledger, which §Decision 1 takes, closes the
same hole with no schema column, no wire change and no `seq`. Rejected.

**(h) Discount from a device's revoker set any revoker the final register
itself revokes.** The natural answer to §"What a user sees" item 4, and it
**reopens §Decision 1's hole with the arrow reversed**: X, revoked by O, emits
`device_revoke(O)`; the mutual exception lands it; the first pass's register
revokes O; the second pass empties X's revoker set; X's third-party rows land.
That is (f)'s stated exploit, so (f)'s exploitability objection rejects this
too, and not only its monotonicity one.

The narrower variant — discount `s` from `v`'s revoker set only when `s` is
revoked by somebody other than `v` — converges and does not reopen the hole. It
also never fires in the case item 4 is about, because there X's only revoker
*is* O. It was deferred to #241's un-revoke on the reading that it was no help
for item 4 and only an improvement for a three-party variant. **It is taken, in
§Decision 1.** See (i).

**(i) Taking the narrower discount after all, because item 4 was not what it
was for.** The deferral above priced this rule against the mutual pair, where
it correctly does nothing. What it is actually for is the case the deferral did
not look at: the revoker map is built from every row and only the walk judges
one, so a row the walk *gates* still seats its sender in its target's set. A
device the account had expelled therefore named each remaining device in one
ordinary op apiece — every op gated, revoking nobody — and gated the whole
account out of revoking anything, permanently, for the price of N ordinary ops
and no crafted stamp at all. That is strictly worse than anything item 4
describes, and nothing else in the option set closes it: building the map only
from the rows the walk lands is §Decision 1's prefix rule and its back-dating
bypass, a fixpoint is what (f) declines as non-monotone, and refusing to store
a row from an already-revoked sender is delivery-order dependent, which ADR-0034
corollary 3 forbids.

`sender != v` is the whole of why this is not (h)'s wider form: X's only revoker
is O, and no row revokes O from a sender other than X, so nothing is discounted
and the mutual pair's lockout is preserved exactly. It is a second pass over the
frozen first map rather than a fixpoint — no entry's fate depends on another
entry's — so the register stays a pure function of the ledger's row set and
corollary 3 still holds.

What it does not close is above, in §"What a user sees" item 4, with its
condition: a device whose sole revoker a third party revokes is rehabilitated,
and with a three-link chain a device that is still on the revoked list revokes
third parties anyway. Both are narrower than what it closes — that cost one op
from one revoked device, was permanent, and reached the whole account — and
neither is reachable by a revoked device out of its own rows. Neither is out of
an attacker's reach either, where the attacker holds a second device the same
revoker expelled. The question the discount has to guess at is settled by a
revocation from a current device outside the relationship, which is a revoker
nobody discounts; no un-revoke is needed for it
([ADR-0056](./0056-a-revocation-is-withdrawn-only-by-its-author.md) §3). That
holds against one expelled device. Against two that one attacker holds, it
does not: the second device's gated row discounts that current device, and
§"What a user sees" item 4 states it with its test, and
[ADR-0058](./0058-the-account-identity-is-the-membership-authority.md) is the
authority that settles it. Taken.

## Consequences

- **`key-rotation.md` §Revocation gains the write bound it did not have**, and
  the interim paragraph about the cursor waiting and the relay churning is
  replaced by what actually happens now.
- **`threat-model.md` A3's revocation mitigation is narrower and truer**: a
  revoked device cannot revoke another device, and a **read-bounded** device —
  which is every revoked one and, after an unwind, more — cannot claim a key
  was delivered to a third one.
- **#82 closes.** Its three questions are answered here: enforcement is wanted
  and is not the relay's alone; an op skipped under a cut that later moves is
  kept and stays gated, and the remedy is to make the act again; a self-naming
  `device_revoke` is still refused, now in the fold as well as at ingest.
- **Revocation is retroactive inside this one op family**, and nowhere else. A
  revoked device's revocations are unwound whatever date they carry, so
  `core.device.revocation_unwound` is a routine signal rather than an exotic
  one. That is the price of the gate not resting on a number the sender picks;
  §Decision 1 is the argument and `key-rotation.md` §"What converges, and what
  does not" is where a reader of the crypto docs meets it.
- **The register is rewritten on every `device_revoke`.** `DELETE` plus one
  `INSERT` per surviving row, inside the transaction that is already open, after
  a read of the whole ledger. So each applied op costs time proportional to the
  ledger, and what bounds the ledger is not "the number of revocation ops an
  account ever makes", which this bullet used to say. Nothing bounds that
  number: any member can send `device_revoke` ops, a revoked one included,
  because its ops are stored whatever its standing
  ([#250](https://github.com/justin13888/Sunrise/issues/250)).
  `Engine::compact_device_revoke_ops` keeps **one row per `(sender,
  revoked_device_id)` pair**: after each fold it deletes every row of a pair
  except the one with the highest stamp. The fold never reads the value of those
  rows. The gate reads pairs, all of a pair's rows are gated or ungated
  together, and a pair's highest stamp always outranks its other rows for the
  register. So every register comes out the same, and so does every read bound.
  Sending the same revocation again, correcting a cut, or a revoked device
  naming one target over and over no longer grows the table.
- **Each sender keeps at most 256 distinct targets**
  ([#315](https://github.com/justin13888/Sunrise/issues/315)).
  `apply_device_revoke` stores a row for an id no device on this account has
  ever had, on purpose: a cert can arrive after the revocation of its device.
  Pair compaction left that open, so an authenticated sender, a revoked one
  included, grew the ledger, the register and the read bound by one row per id
  it made up, and every later fold's cost with them.
  `Engine::cap_device_revoke_targets` closes it. Before the fold, it keeps each
  sender's `REVOKE_TARGETS_PER_SENDER` (256) pairs whose greatest stamp sorts
  highest, `(op_hlc_ms, op_hlc_logical, revoked_device_id)` descending, and
  deletes the rest of that sender's pairs. Unlike pair compaction this changes
  the fold, and it is still a function of the op set: whole pairs are kept or
  dropped, the 256th pair's key only rises as ops arrive, and a later row of a
  dropped pair is ranked on its own stamp. So the ledger ends as the same rows
  in any delivery order, and so does the register. The ledger is then at most
  256 rows per sender, and a fold costs time proportional to that.

  **What the cap costs, and whom.** It drops the flooding sender's own claims
  and no one else's. None of them can ungate that sender: the gate on a sender
  is built from rows revoking it, and the discount of one of its revokers needs
  a row from some other sender. So a revoked device cannot flood its way out of
  the gate (`a_gated_sender_flooding_past_the_cap_stays_gated`). A sender the
  account still trusts **can** withdraw its own earlier revocations by naming
  256 fresh ids (`a_sender_keeps_at_most_the_cap_of_distinct_revocation_targets`).
  Those revocations already depend on that sender's standing: they unwind the
  moment it is revoked. And a trusted device that has turned hostile holds keys
  to everything anyway. The remedy is this family's usual one: revoke again
  from a device the account still trusts. An honest device never reaches the
  cap, because `revoke_device` refuses a target this replica holds no cert for.
  A dropped op logs `core.device.revoke_refused` with
  `reason = "sender_over_cap"`, and unlike the other two reasons it is not kept.

  **The cap makes the read bound order-dependent a second way.** The ledger and
  the register converge; the read bound does not, and the cap adds a path to
  that beside [#411](https://github.com/justin13888/Sunrise/issues/411)'s. Take
  a pair naming a device this replica holds a cert for. On a replica where the
  pair lands before 256 newer pairs from the same sender, the fold writes the
  device's read bound, and the later eviction withdraws the revocation from the
  register but leaves the bound, because the device has a cert here. On a
  replica where the 256 newer pairs arrive first, the cap drops the pair before
  any fold sees it, and that replica never bounds the device. Both replicas then
  agree that the device is current, and only the first one withholds keys from
  it. This is taken, not fixed: releasing the bound on eviction would let a
  sender unbound any device it revoked by naming 256 fresh ids, which is the
  readmission the read bound exists to prevent, and bounding every pair a
  sender ever named is the unbounded table the cap exists to remove. The cost
  falls only on a device a flooding sender revoked, and it is the same
  per-replica shape #1167 already leaves open, so a bound derived from the op
  set would close this path too.

  **Why not the relay.** A per-sender upload quota at the relay was the other
  way to settle #315, and it cannot bound this. Envelopes are opaque to the
  relay, so a quota counts uploads of every kind, not revocations. With
  `require_device_sig = false`, the default, the relay knows the account and
  not the sending device, so a per-sender quota is a per-account one, and it
  throttles the honest devices along with the flooding one. And a rate is not a
  bound: at any rate a flood arrives in the end, and the ledger would still
  grow without limit on every replica.
- **The read bound is a second table and only gains devices**
  (`0028_device_read_bounds.sql`). The one thing the fold changes on an
  existing row is §Decision 5's `from_sponsor` mark. There is one exception
  to "only gains", for ids no device here has. `Engine::release_orphan_read_bounds` deletes a row whose id has no row
  in `devices` and no ledger row naming it. Pair compaction keeps every pair,
  so only the cap above can remove the last ledger row naming an id. Without
  the release, a sender over the cap would still grow this table by one row
  per made-up id, each landing in one fold and falling out of the ledger at
  the next. It never releases a device this replica holds a cert for, and
  every key-distribution site seals only to such devices. So an unwind still
  cannot readmit any device a key could reach. A released id whose cert
  arrives later is current, as the capped ledger says. A replica that held the
  cert first keeps its bound, which is the non-convergence #411 already
  records, reached here only through a sender over the cap. A bound a paired
  device adopted from its sponsor is exempt while it stays marked
  (`from_sponsor = 1`, §Decision 5): the joiner holds no cert or ledger row for
  it yet, and releasing it would readmit the device when its cert arrived. The
  fold writes one row per surviving register row with
  `INSERT ... ON CONFLICT(device_id) DO UPDATE SET from_sponsor = 0`, which
  clears that mark on an adopted row it bounds itself, immediately before the
  `DELETE` above, so no row passes through a window where it is in neither.
  `adopt_sponsor_read_bounds` is the table's only other writer, once, when a
  paired vault is created. `Engine::is_read_bounded` is the read, and the four
  key-distribution sites are **not** its only askers: a **fifth** asks it
  without distributing a key, a sender's authority to claim a third-party
  `key_envelope` recipient row (§Decision 2 above), which is the one this ADR
  first pointed at the register and then moved. `Engine::is_revoked` keeps the
  **two** that ask the convergent question — the device list, which reads
  `device_revocations` through a direct `LEFT JOIN` rather than through the
  function, and `CommandResult::revocation_gated`. Which of the two a new call
  site wants is the first question to ask of it, and `engine/revocation.rs`'s
  module doc is where the two are stated side by side — and is authoritative
  over this bullet, because it sits beside the functions and this does not.
- **A gated revocation now does nothing at all.** It was the op being discarded
  and everything else proceeding: the relay intent was already guarded, but
  every stream still rotated and the account identity still rotated with it —
  and the device doing the minting is, necessarily, the revoked one. It wrote
  each fresh key into its own `stream_keys` and sealed it to every honest peer,
  whose next writes were then readable by it. `Command::RevokeDevice` guards the
  rotation on the same `effective` predicate as the relay intent.
  `Command::RotateStreamKey` reaches the same mint-and-distribute chain one
  stream at a time, and refuses outright when the local register calls this
  device revoked ([#279](https://github.com/justin13888/Sunrise/issues/279)) —
  the local "refuse if revoked" guard §Decision 3 declines for
  `RevokeDevice`, taken here because rotating a key is no recovery path. Both
  guards are local, so they bind an unmodified build and cover the replicas
  that have not yet bounded the device. On a replica that has bounded it,
  §Decision 4 covers a modified build too: the key is absorbed and never
  written under.
- **An upgraded vault folds *from* what it already held, and not necessarily
  back to it.** 0027 seeds the ledger from the register, and what the seed
  preserves is the fold's **input**, not its output. It folds back to the same
  register whenever the seeded one holds no chain of revocations; the moment it
  holds one it does not, and the sequence that produces a chain is ordinary
  rather than adversarial — retire an old laptop from the desktop, and months
  later retire the desktop from the phone. `{C revoked by A, A revoked by B}`
  seeds `A -> C` and `B -> A`; the fold builds `A`'s revoker set as `{B}`, `B`
  is not `C`, so `A -> C` is gated and C shows current again at the next
  `device_revoke`. That is §Decision 1's retroactivity reaching an upgraded
  vault — a *removal*, landing at the next `device_revoke` rather than at
  migration time, with `core.device.revocation_unwound` as the only signal and
  this family's usual remedy. The trace is at the seed, in
  `crates/sunrise-storage/migrations/0027_device_revoke_ops.sql`, and
  `the_0027_seed_carries_a_chain_of_revocations_into_the_ledger` pins the shape
  it hands over.
- **Separately, the ops that lost an LWW contest before the migration are not
  recoverable.** They were never written down — that is the defect — so the
  ledger starts as the surviving register and grows from there. That is the
  conservative direction: the fold's input is a subset of the true op set, so it
  can only fail to skip a revocation it has no record of and never invent one.
  It is not an argument that the output is preserved, which the bullet above
  says it is not.

## What would force revisiting this

1. **`require_device_sig` ceasing to default to false**, or single-tenant
   self-host gaining device rows. Both change which line is load-bearing, and
   the argument in §Alternatives (a) turns on it.
2. **A projection rebuild appearing in the engine**, for the reason ADR-0034
   gives: option (d) stops being expensive and the scope of the gate should be
   re-taken.
3. **A third control-op family growing an effect that cannot be re-derived.**
   The scope here is not "control ops" as a category but "effects this engine
   can re-derive". A control op that upserts an entity row would not qualify,
   and adding one to the gate on the strength of the word "control" would be the
   mistake this paragraph exists to prevent.
4. **A revocation register that needs to be a ratchet.** The unwind in
   §"What a user sees" is the price of the register being a pure function of the
   op set. If a deployment cannot tolerate a revocation reverting, the answer is
   not to special-case the fold but to re-take the trade, because a ratchet and
   a fold cannot both be true of the same table.
