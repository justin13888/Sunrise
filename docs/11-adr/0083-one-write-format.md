# 0083 — Every build writes one format from `core-v0.2.0` on, and data from a newer build waits or is named, never dropped

**Status:** accepted

**Amends** [ADR-0065](./0065-copy-on-write-entity-versions.md) §7 (its legacy
write mode, clarifications D9, D11, D13, D19 and D21, is removed),
[ADR-0045](./0045-schema-identity-and-feature-gating.md) §4 (which undecodable
ops park), [ADR-0057](./0057-cross-version-merge-harness.md) §6 and
[ADR-0042](./0042-v0-forever.md) §2 (the oldest build the invariant binds), and
[ADR-0059](./0059-client-op-log-compaction.md) §4 and
[ADR-0074](./0074-a-viewer-reads-a-shared-stream-through-a-relay-grant.md) §6 (what a
refused snapshot tells the user).

**Built by** [#1466](https://github.com/justin13888/Sunrise/issues/1466).

## Context

A vault one of whose devices had not advertised `core.field_ops` stayed in a
legacy write mode: every command wrote the whole entity, and of two concurrent
edits to different fields the later one erased the other. Nothing told the user,
and the way out was a confirmation no client showed. The mode existed for builds
before the feature. There are none in use: the oldest release, `core-v0.2.0`,
already has it.

Three other paths could lose or hide what a newer build wrote. An op of a newer
schema whose payload did not decode was dropped as corruption, although ADR-0045
§4 says it parks. So was a `Patch` this build judged ill-typed. A control op
refused for what it holds was logged as applied, so no update ever read it again.
And a stream snapshot from a newer build was refused as `rejected`, the same word
as a forged one, so a device that only needed an update said that changes were
missing for good.

## Decision

### 1. Every vault requires `core.field_ops`, from the open that creates it

`Core::open` makes the vault require `core.field_ops` when it does not yet,
without asking whether every paired device has advertised it, and the write path
does so again if no open ran. Commands write `Patch` and nothing else.

- The full-state write mode, its `op_group` mark and `Core::enable_field_ops` are
  gone. There is nothing to confirm, so no warning or override screen exists.
- The fold still reads the full-state ops and marked groups older builds logged,
  forever (ADR-0044 §7).
- A build without the feature keeps applying what it receives, and refuses to
  edit (ADR-0045 §8).

Rejected: keep the mode and show a screen that explains it. That is a setting for
losing edits, kept for builds nobody runs.

### 2. `core-v0.2.0` is the oldest build the invariant binds

The floor of ADR-0042 §2 and ADR-0057 §6 moves from `d9566ade` to
`core-v0.2.0`, `9b89787c39245e858aeb018a80ed92c88171f7e9`. That build parks an op
kind it does not know, merges by field and requires `core.field_ops`. One known
gap is left against it: it refuses the ops §3 parks. Each later core release joins
the cross-version matrix as the last step of releasing it, once its tag names a
commit. A build before the floor may still open a vault and sync, but nothing is
promised about it.

### 3. A newer schema's op that cannot be read is parked

An envelope that verifies and opens, whose `doc_schema_v` is above this build's,
is parked with reason `newer_schema` when:

- its payload does not decode;
- it is a `Patch` this build judges malformed or ill-typed;
- it is a control op this build refuses for what it holds: a device cert that
  does not decode or bind, a key envelope that does not open, an identity
  transition whose parts do not verify.

It counts as received, and it is replayed when a build with another `DOC_SCHEMA_V`
opens the vault. A control op refused because of who sent it (a device under a
read bound, a device naming itself) is not parked: no update changes that answer.
In a shared Stream's replica the same op is left unlogged and asked for again, as
every op a replica cannot read is. Nothing may then raise the replica's cursor or
floor past it, which is why §4 refuses a snapshot that retains one.

An op of **this build's own schema or an older one** that does not decode is still
refused, and reported as corruption. No update makes a build read what its own
schema says is malformed. This withdraws the last parking reason of ADR-0045 §4,
which was never built.

### 4. A newer build's snapshot is refused whole, and the stream is named

A snapshot record is refused whole when its format version, its `doc_state`
version or an entity kind in it is newer than this build. Applying the part this
build reads would raise the stream's floors over state it never merged, and the
relay would not send that state again.

A record of a shared Stream is also refused when an op it retains is one this
build cannot read and a newer one may: an unknown kind, a payload nested too
deep, or any op §3 parks. The replica did not log that op, so a joined floor
would cover it, and the updated build would drop it as a duplicate when it is
offered again. The refused record leaves the replica's floors where they were,
and the updated build joins the owner's current record. The vault needs no such
rule. It logs an op it parks out of a snapshot, a logged op is never covered by
a floor, and the update replays it.

The record's versions and kinds are checked before any op it carries is applied.
Whether a retained op reads is known only once it has been tried, so a shared
Stream's replica keeps the retained ops that did read. The refusal has its own
error (`EngineError::NewerBuild`) and its own outcome. The sync driver keeps the stream in `SyncStatus::needs_update`, with its name and, for
a Stream shared by someone else, the granter. An owned stream also latches
`Degraded`, as any gap does. A shared one does not, because the account's own data
is whole. The list is emptied when a session starts, which asks again.
`SyncStatus::other_gaps` says whether `Degraded` also stands for a gap no update
fills.

macOS, iOS and the CLI show those streams by name and say that updating brings
their changes. A client that knows of no other missing data does not call the vault
permanently incomplete.

The version of the record's outer format is read before its signature can be
checked, since a newer format may sign differently. A relay can therefore make a
device ask for an update by serving a forged version. It could already withhold
the record, and the message changes nothing in the vault.

For a shared Stream, the `doc_state` version and the entity kinds are also read
before the signature is checked, though only once the body has opened under the
Stream key. A relay alone cannot reach that check. Someone who holds the Stream
key can, with the relay's help, and gains the same message: nothing is joined. In
the account's own streams those checks come after the signature.

Rejected:

- **Apply the entities this build knows.** The floors would cover the rest.
- **Apply them and keep the floors.** The relay has trimmed the ops between the
  cursor and the floor, so the stream would look caught up and be asked for again
  forever.
- **Store the record and join it after the update.** The next session's gap
  fetches the current pin anyway, which is at least as new.
- **Park a shared Stream's unread op in its replica, as the vault does.** The
  record would join and the rest of the Stream would show at once. It needs a
  second replay path, under the share's keys and writers, for a read-only copy
  that can always be fetched again. Holding the join back loses nothing either,
  at the price that the share waits for the update.

## Consequences

- Two devices that each write `Patch` never lose an edit to different fields of
  one record, whoever else is paired.
- **There is a transition window in which an edit can still be lost.** A
  `core-v0.2.0` device whose vault is in legacy mode keeps writing full-state ops
  until, at the latest, it receives the `VaultRequires` this build emits. A
  full-state op writes every field at its own stamp
  ([ADR-0065](./0065-copy-on-write-entity-versions.md) D4), so one written in
  that window erases a concurrent `Patch` with a lower stamp, and the lost value
  is not shown as a conflict. The window closes for each such device when it
  syncs that op, and for the vault once every one of them has. A vault that
  `core-v0.2.0` had already switched to `Patch` has no window.
- A vault that `core-v0.2.0` left in legacy mode requires the feature at its next
  open by any build from this record on. A device older than the feature can then
  read and sync, and cannot edit until it updates.
- A hostile member can park ops of an invented schema version. They cost the space
  any op costs (ADR-0045 §4 has no cap either).

## What would force revisiting

- A schema change that this build could misread rather than fail to read. That is
  a new structural feature under ADR-0045 §7, not a parking rule.
- Snapshots large enough that refusing one whole costs too much. A record split by
  entity kind would need floors per kind.
