# 0089 — The devices' first words decide which replacement of the account identity stands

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
devices can do that at once, so there has to be a rule for which one stands. The rule was
a rank, and the highest vault-meta epoch came first in it. The argument was that a removed
device holds no epoch above the one it was cut off at.

It can make one. It mints epochs of its own and seals each to every member. A member keeps
any key it is sent, so that what is written under it stays readable. The removed device
then signs another replacement of the old identity under its highest epoch, and every
member moved to it. After that the removed device decided who is in the account.

Any other field in the op has the same weakness: its maker chooses the time, the epoch and
the roster. Refusing an op from a removed device does not work either. Which removals
count depends on which identity is in force, and that is the question.

What the maker cannot write is another device's signature.

## Decision

### 1. Each device says which replacement it followed

A new op, `IdentityFollow` (`DOC_SCHEMA_V` 43), says "I followed the replacement of this
identity by that one". A device writes it once for each identity that was replaced, when
it adopts the replacement, or when its vault opens if it had adopted it before there was
such an op. It is signed as every op is, and sealed under the vault-meta genesis, which is
the one key every device has whichever replacement it followed.

**A device counts by its first word**, the one at the lowest op number of its own log.

### 2. What a device starts from

A device starts from the replacement it said it followed. Where it has not said one, it
starts from the replacements that lead to the identity it holds. A paired device holds its
sponsor's identity from the pairing, and a vault restored from the code the one that the
code opened. While it lacks one of the replacements on that way, it follows none.

Only a device with neither uses the rank: the highest replacement that names it, and else
the highest.

### 3. When it leaves that one for another

Two replacements are **contested** where one leaves the other's maker out. One of the two
can then be of a device that was removed. They are not contested where both are sealed to
the recovery code, because then neither shuts out a holder of the code.

- **Contested:** a device leaves its own for the other only when more than half of the
  devices that its own names followed the other. The maker counts among them.
- **Not contested:** the one that more of the devices both name followed stands, and the
  rank breaks a tie. A device never leaves its own where more of the devices that its own
  names followed that one than the other, so a roster that leaves them out gains nothing.
  Where nobody has said a word, the rank alone decides, as before.

In both cases **only the devices that one's own replacement names have a say**, less those
that a later replacement on the same side left out. The other roster gives nobody a say,
since its maker can name any number of devices that it made up.

The rules read replacements, words, and the identity the device holds. They do not read
the revocation register or the head, which depend on the answer. The same goes for the
rule that a device certified by a retired identity plants no key (ADR-0041 §Decision 4).
That one reads the head and gives nothing back to this one, so there is no circle.

They are in `crates/sunrise-core/src/engine/identity_contest.rs`, each under its own name.

### 4. What makes the words hold

- **A roster cannot give a device another signing key.** One could otherwise write that
  device's words.
- **A replacement belongs to a maker that it keeps.** An op whose sender is not in its own
  roster is stored, and a later copy from a sender that is takes its place. So a removed
  device cannot pass an honest replacement on as its own and have it called contested.
- **All replacements of an identity are kept** once their signature is checked. With a cap
  of sixteen a removed device could push the honest one out.

### 5. A removal keeps the recovery code only past a device that was paired here

The founding device and every vault restored from the code hold the key that the recovery
code gives. A removal sealed the next identity to that key, so that the code goes on
working, and with it to the removed device. It left that copy out only where the vault had
recorded the removed device as the founder. A restored vault records itself there, and
nothing says who else has the code.

So the rule is turned round. A device records which devices it paired itself
(`paired_here`, migration 0071), and those did not get the code by that. **A removal of
any other device retires the code.** The identity is replaced first, with no copy for the
old one, and the Streams' new keys are made under the new identity. All of it is one
transaction, so no key is ever sealed to an identity that the removed device can open.

A vault from before this has no such record, so its removals retire the code.

A removal from a paired device replaces no identity and retires no code, as before
(ADR-0037, #105).

### 6. The person is told

- **Before the removal**, where it retires the code: the CLI refuses without
  `--retire-code`, and the app says it where the removal is confirmed. After it, both lead
  to a new code.
- **When another device replaced the identity:** a security notice names that device.
  Where the replacement is contested, the notice says that two devices replaced it and
  which one this device follows. Each says what to do if that is a device they had
  removed: remove this device as well, from one they trust, and pair it again.

## Answers

### Devices that have not said a word

*Paired after the honest replacement.* The attacker can name the new device under a higher
rank. It starts from its sponsor's identity, so that does not matter (§2).

*An account that replaced its identity before the update.* Every device says at its first
open what it follows, and starts from that before it has said so. An attacker cannot be
faster, because the device does not need to hear anything.

*A device of an older build.* It ranks as before and stays open to the attack until it is
updated. It parks the word and loses nothing. In an honest race an old and an updated
device can follow different replacements until both are updated.

### Words that outlive the relay

The relay drops ops after 30 days or 256 MiB. Replacements and words are control ops,
which are never compacted, and the vault-meta snapshot carries them whole. So a device that
comes back late, or a new one, gets them from there.

A relay can hold the words back. A device then stays with what it started from, so a
missing word delays a move and causes none. The exception is a device that has nothing to
start from. It reads the first replacement it is given, and the relay chooses which that
is. The snapshot has the one its writer follows before the others, whatever date they
carry.

### Which word is the first

An envelope's op number and the hash of the one before are signed by its writer. A relay
can hold the first word back, and the later one counts until the first arrives. It cannot
write one. A removed device cannot write below the end of its own log. A second envelope
at a number that was used is evidence of a fork and is not read as a word.

A member that says two words, or a restored backup of one, counts by the lower number on
every device that has both. A member with a changed build can sign two different ops at one
number and show each to half of the others. That is one voice. It decides only where one
voice does.

### A device that was shown the false replacement first

It takes an attacker and a relay that shows it the false one before the honest one.

| Members | Comes back by itself |
|---|---|
| 2 to 4 | no |
| 5 and more | yes, when more than half of the devices the false one names have followed the honest one |
| any, where the attacker's roster names devices it made up | no |

It stays alone: its word moves nobody else, however small the account is. In an account of
two the count includes the maker for this reason. What the person does is in the notice:
remove that device from one they trust, and pair it again.

Devices that are lost, sold or never updated stay in the count, so they make a device that
is right harder to move, and one that is wrong as well.

### Made-up devices

They never count, for whichever side names them, because a device asks only those that its
own side names (§3).

## What is left

- An honest device that follows the false replacement first and gets no majority. It has
  to be paired again.
- An honest race in which each side does not know two or more devices of the other's can
  leave the two sides apart. One of them has to be paired again.
- A device that was paired here and on which somebody typed in the code as well. Its
  removal keeps the code.
- Older builds, until they are updated.

## Rejected

- **Refuse a replacement from a removed device.** Circular, as said above.
- **Rank by something else in the op.** Its maker chooses all of it.
- **The first replacement a device hears always stands.** That is safe, and an honest race
  would never end.
- **Count every device that says a word.** An attacker certifies as many as it likes under
  the old identity.
- **Always keep the code, and warn.** The removed device would read everything written
  after its removal.
- **Ask who has the code.** An op could record each restore. A removed device can restore
  one more vault and say nothing.

## Consequences

- `DOC_SCHEMA_V` 43, `STORAGE_V` 71 (`identity_follows`, `paired_here`). No floor is
  raised and the relay does not change.
- An account of several devices gets one small op for each device for each replacement.
- Removing a device that another device paired costs the person a new recovery code.
- Two devices with the same ops can follow different replacements where they started from
  different ones. Before, the ops alone decided. That was what the attack used.

## What would force revisiting this

An account that wants a removal to hold with fewer than five members without pairing a
device again needs somebody to ask, such as the person on a second device.
