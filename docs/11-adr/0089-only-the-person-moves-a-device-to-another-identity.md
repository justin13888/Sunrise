# 0089 — Only the person moves a device to another account identity

**Status:** accepted

**Amends** [ADR-0037](./0037-identity-transition.md) §4 and §Consequences, which ranked
competing replacements, and
[ADR-0070](./0070-a-recovery-code-survives-a-rotation-that-carries-it.md) §1 and
§Security, on when a removal keeps the recovery code.
**Supersedes in part** [ADR-0040](./0040-sibling-admission-is-a-rank.md): there is no cap
on the replacements of one identity, and none is evicted. Its purge of forged ones stays.
**Built by** [#1642](https://github.com/justin13888/Sunrise/issues/1642),
[#1645](https://github.com/justin13888/Sunrise/issues/1645) and
[#1646](https://github.com/justin13888/Sunrise/issues/1646).

## Context

Whoever holds the secret of an account identity can sign a replacement of it. Two honest
devices can do that at once. So can a device that was removed: it still has the secret of
the identity it was removed from.

The rule between two was a rank, with the highest vault-meta epoch first. The argument
was that a removed device holds no epoch above the one it was cut off at. But it can make
one. It mints epochs of its own and seals each to every member, and a member keeps any key
it is sent, so that what is written under it stays readable. The removed device then signs
another replacement of the old identity under its highest epoch. Every member moved to it,
and from then on the removed device decided who is in the account.

Any other field has the same weakness, because its maker chooses the time, the epoch and
the roster. Removals do not settle it either: a removed device can write a removal of the
honest one, and which of two removals counts depends on which identity is in force.

We looked for a rule that lets devices settle it among themselves: votes of the devices
that each replacement names, with or without the removals heard. A model of a few devices
and a relay broke every one. Either a removed device won with a roster that it chose, or
two honest halves never came together, or a device that had won a race was thrown out by a
late vote. The rules grew with each repair, and we stopped.

## Decision

### 1. A device keeps what it follows

**A device never leaves a replacement it follows for a competing one by itself.** What it
follows is stored once for each replaced identity, in `identity_choices`. It is:

1. what it made itself, or what its sponsor or its recovery code gave it: every step from
   the account's first identity to the one it holds;
2. else the first replacement that arrives here.

A replacement of the identity that a device follows now is a further step on the same way,
and is taken by the same rule. While a device lacks one of the replacements on the way to
the identity it holds, it follows none.

### 2. It takes nothing from a device it knows to be removed

Where nothing is stored yet, a device passes over a replacement whose maker it knows to be
removed. If that leaves none, it waits and says so. "Knows" means that a removal of that
device was ever believed here, and it is judged when the replacement would be taken and
not when it arrived. A device takes its own replacement whatever is said of it.

The rule is `takes` in `crates/sunrise-core/src/engine/identity_contest.rs`.

### 3. The person is told, and chooses

A device that has a replacement which it does not follow raises a security notice. Since
nothing but the choice moves a device, a removed device that wants the account back has to
be chosen. So the question is put as **which of these do you still have and trust**, and
what it is answered by has to be true. It is not "which is yours": a stolen laptop is still
the person's, and after an honest race both devices are. Then the same one is to be chosen on
every device.

- **The name is the maker's own word.** It stands in the certificate that the maker holds,
  and a removed device can certify one that it made up under the name of an honest one. So
  the start of the device's id is always beside the name, and the whole id where two that
  are known here begin alike. A device shows its own id whole in its device list, which is
  what the person compares with.
- **What this device knows of the maker is said:** when it first heard of it, and whether
  that was after a device was removed; whether anybody removed it, by which device, and
  whether that one was removed as well. A removal is said also where it does not count here,
  because its maker is not on the list this device goes by (ADR-0041 §Decision 4).
- **A list never vouches for its maker, or against another.** On a device that follows a
  removed one's replacement, the list in force is the removed device's: its maker is on it,
  and the honest one can be left out. So nobody is said to be in the account or not. What
  this device heard before the two parted does not settle it either, because the removed
  device can have made a device up by then.
- **Each that another device made costs one more step, to follow it and also to keep it**
  (`IdentitySide::needs_care`). None is offered as the safe answer. Only what this device
  made itself is without that step.
- **The list starts with the makers that this device has known longest**, the first
  replacement of each before others. A removed device can make up any number of makers, and
  only one that it made up before an honest device joined is older than that one. It says how
  many more there are.
- **Only what was on screen is answered.** `FollowIdentity` names what was shown, and the
  person is asked about any other.
- **A choice can be taken back.** What was answered stays listed and can be chosen, without
  a notice.
- **The person is asked again** when somebody removes the maker of the one this device goes
  with after they chose it, once for each choice. The notice names who did it and does not say
  who is right.
- **They are asked again about a removal by a device on another list**, which does not count
  here, for each that they were not shown before. Each is named with the device that made it,
  and it is said whether that device made the list. A list is its maker's word, so a removed
  device can put an honest one on its own.
  - What was shown is kept as one device *by* another (`identity_removals_shown`). A removed
    device that names the phone first does not use up the question about the honest removal.
  - They are asked about eight by one device on one list, and the rest is only listed. The
    limit is each device's own, so a removed one cannot use up an honest one's.
  - About a list whose maker counts as removed here they are asked once more, and the notice
    says who removed that device. It is most likely the removed one, which must not go on
    asking. But on a device that was fooled the false list can have removed the honest one.
    What comes after that question is only listed.
- **What arrives while they read does not count as shown.** The clients read the lists again
  before they submit. If the chosen one is not as it was shown, they say so and ask again.
  - They compare a mark that the core makes of ids and facts. A device writes its own name,
    so one that renames itself changes nothing.
  - They ask again once. A removed device could go on sending removals, and no choice could
    be made. If the list changed once more, the choice is made, and what is new about that
    list does not count as shown.

  In the apps any other that changed is left out of what was shown, so it is asked about
  later. The command line takes back a mark that it printed with the question, and lists the
  others as they are after the choice.

`sunrise identity choose`, or the action in the Mac and iOS apps, follows one of them on
that device. If the chosen replacement names the device, it finds its share there and goes
on. If not, it has to be paired again, which starts from an empty vault. The client then
sends first what it has, reads again what is known of the maker, and says before the choice
that anything not sent stays behind. In
both cases a recovery code made for the identity that was left is dead, and the client
leads to a new one.

### 4. Fewer honest races

A removal and a new recovery code first take in what the other devices did. If one of them
has replaced the identity, the next replacement builds on that one. Without a connection
the client says that this is better done online, and goes on if the person wants to: the
device to be removed may be the one that was just stolen.

### 5. A removal keeps the recovery code only past devices that were paired here

The founding device and every vault restored from the code hold the key that the code
gives. A removal sealed the next identity to that key, so that the code goes on working,
and with it to the removed device. It left that copy out only where the vault had recorded
the removed device as the founder.

So the rule is turned round. A device records which devices it paired itself
(`paired_here`), and those did not get the code by that. A removal keeps the code only
where neither the removed device nor **any device removed before** may hold it. Else it
retires the code: the identity is replaced first, with no copy for the old one, and the
Streams' new keys are made under the new identity, all in one transaction.

A device may hold the code unless it was paired here, or a replacement shut it out: one
that was not sealed to the code, made by another device, after the identity that the
device was last certified under. `sunrise identity rotate --keep-code` is refused for the
same reason.

A vault from before this has no record of what it paired, so its removals retire the code.

### 6. A removal that is not finished is said to be so

A device that was paired cannot replace the identity (ADR-0037, #105). It can remove the
founding device, which then still holds the secret in force. That was only in the log.

- **On the device that removes:** before the removal and after it, the client says that it
  has to be finished on the device the account was created on, or on one restored with the
  recovery code.
- **On every device that can replace the identity:** a notice, and a mark on the removed
  device, as long as the identity in force still names it and it may hold the secret.
  Removing the device again there finishes it.

The same notice comes where the identity in force still names a device that somebody
removed. No device replaces the identity for that by itself.

## What holds, and why

**No device moves without the person.** What a device follows is read from
`identity_choices` and from the stored replacements alone. A row there is written with
`INSERT OR IGNORE`, and only the person's command overwrites one. A stored replacement
that its predecessor signed is never deleted. So what a device follows can only grow at
its end.

**A removed device's own replacement is taken by nobody who heard of the removal first.**
Let X be the
removed device and R a replacement that X made. A device follows R only by storing it, and
it stores what `takes` returns, what it made, what it was let in with, or what the person
chose. `takes` returns no replacement of a maker that is known to be removed, and a
removal that was heard stays known here: no other device's removal undoes it, and only its
own maker withdraws it (ADR-0056). So whatever X and the relay do, nobody who heard of
the removal before R follows R by itself. Nor does anyone who took the honest replacement
before R, by the first property. This says nothing of a replacement by a device that X made
up: see "What is left".

**Every device that has both says so.** The notice is a query over the stored
replacements of each identity on the device's way, and none is dropped.

The first two are checked in `identity_contest/model.rs` over `takes` itself, with a relay
that orders, repeats and withholds, an honest race, a false removal and several
replacements of X's. `engine::tests::planted_keys::contest` checks them on the engine.

## The price

- **An honest race waits for the person.** Two replacements made at the same time leave
  the devices on two sides until somebody chooses on each device of one side.
- **A device that was fooled before it heard of the removal stays so** until the person
  chooses there. It takes nobody with it.
- **A false removal can hold a device up, and reverses what the person is told.** Any
  paired device can write a removal of N, a stolen phone without any secret among them. A
  device that hears it before N's replacement waits, with an honest relay too, and so does
  every other one that heard the phone first. If N removes the phone in turn, this device
  has a removal of each and cannot tell which is right. So the notice names who removed N,
  says that this one was removed as well, and recommends neither. The person chooses N on
  each of these devices.

## What is left

- **A device that the removed one made up.** With the secret of an identity, a removed
  device can certify any number of devices, and one of those can sign the replacement. A
  device that heard of the removal, and not yet of N's replacement, takes it, because
  nobody can tell it from a vault that was restored from the code. That holds after a
  complete removal too, if the relay delivers the removal and holds back the replacement
  that came with it. Such a relay could hold back the removal as well. Once N's arrives, the
  person is told, and both take the extra step.
- **A removal made on the other side does not count until the person chooses.** Whoever is
  not on the list a device goes by removes nobody there (ADR-0041 §Decision 4). The device
  goes on sealing new keys to the one that was removed. There are two cases.
  *A fooled device* follows the removed laptop's list, which leaves N out, and hears N remove
  the laptop. The laptop decides about that list anyway, and could give itself any member.
  *After an honest race* two devices are on two lists, and one of them removes a stolen phone
  that holds no secret of the account. A device on the other list goes on giving the phone
  its new keys. Only the relay keeps the phone out, and one that helps it does not. In both
  the notice and the choice name the device that was removed, and say that it does not count
  yet. They cannot where the remover was let in on its own list after the two parted: this
  device does not know it, and does not read what it writes until the person chooses.
- **A removed device whose secret is still in force.** Where a paired device removes the
  founding one and nobody finishes that (§6), the same works with any relay. The notice of
  §6 is there to close it. **Finishing the removal does not remove a device that was made up
  before**, because N's list keeps every device that is current. So the notice, and what is
  said after each removal, ask the person to look for devices they do not know.
- **A device that comes back takes what the snapshot's writer followed.** The snapshot of
  the vault-meta stream has that replacement first. If its writer was fooled, so is the
  device, until the person chooses.
- **A removed device that got the new recovery code as well.** If it also has the secret
  of an older identity, it can certify itself under that one and look shut out (§5).
- **A device that was paired here and on which somebody typed in the code.** Its removal
  keeps the code.
- **A removal by an older build.** It may have sealed the next identity to the code of a
  removed device that holds it. The next removal, or `sunrise identity rotate`, ends that.
  There is no notice, because this device cannot tell it from a removal that was right to
  keep the code.
- **Notices without end.** A removed device can make up any number of makers, and each
  replacement they sign is a notice: eight at a time, and the next eight after an answer. It
  tires the person and moves no device.
- **"Cannot tell which" by the removed device's own doing.** It can remove N in return. The
  notice and the choice then say that both were removed, and that is true. Only the person
  knows which of the two they lost.
- **More replacements than are shown.** Eight that were not answered are listed, and eight
  that were. The honest one is hidden only behind devices that were here before it.
- **Older builds.** core-v0.2.0 still follows the highest rank. In a contest it can move to
  the other side by itself, the removed device's included. Updating ends that: the vault
  keeps what it follows at that moment, and the person is told of the other.

## Rejected

- **Votes, a majority or a rank among the devices.** See Context.
- **Refuse a replacement from a removed device on every device, also later.** Circular:
  each side can remove the other.
- **Tell the others what each device follows** (an op of its own). Nothing needs it once
  nobody counts it. The notice shows makers and rosters, which are in the replacements.
- **Always keep the code, and warn.** The removed device would read everything written
  after its removal.
- **Ask who has the code.** An op could record each restore. A removed device can restore
  one more vault and say nothing.

- **Hold new keys back from a device whose removal does not count yet.** It would keep little
  from it: such a removal makes nobody mint a key, so the device reads on under the one it
  has. A key names the devices it was sealed to, and the others take one that is missing as
  perhaps cut off. So leaving out an honest device would spoil sound keys. And that device
  gets the missed keys late: it asks for them ten minutes after it finds one lacking (ADR-0088).

## Consequences

- `STORAGE_V` 71: `identity_choices`, `paired_here` and the order in which replacements
  arrived, with whether the person was shown it; and when a device was first heard of, which
  is not known of one from before. All are local and do not sync. The document schema does not change, and
  no floor is raised.
- `STORAGE_V` 72: `identity_removals_shown`, which is local too and starts empty.
- Two devices with the same ops can follow different replacements. Before, the ops alone
  decided, and that was what the attack used.
- Removing a device that another device paired costs the person a new recovery code.

## What would force revisiting this

Honest races that people meet often. The way to fewer of them is §4, for example a claim
on the relay before a replacement, and not a rule that moves devices.
