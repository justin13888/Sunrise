# 0081 — Every device authenticates to a calendar itself, and EventKit is the first source, local to its device

**Status:** accepted

**Amends** [ADR-0049](./0049-calendar-integrations-per-device-oauth.md). Its
decision 2 (credentials are per device and never in the vault) stands. Two of
the reasons it gives are corrected here, and its rejection of EventKit is
withdrawn.

**Amends** [ADR-0071](./0071-calendar-read-write-through-synced-intents.md).
Its statement that ADR-0049's decision 5 stands is narrowed (§4 below), and its
"EventKit stays out" is withdrawn.

**Tracked by** [#1483](https://github.com/justin13888/Sunrise/issues/1483)
(EventKit), [#930](https://github.com/justin13888/Sunrise/issues/930) (Google) and
[#4](https://github.com/justin13888/Sunrise/issues/4) (Microsoft and CalDAV).
Nothing here is built.

## Context

No live calendar works in Sunrise. ADR-0049 keeps every credential on the device
that obtained it. Reviewing it before the first provider is built showed that
some of its reasoning is stronger than the facts.

- **Microsoft.** ADR-0049 says a refresh token is consumed when it is used, so
  two devices sharing one race and one loses.
  [Microsoft documents](https://learn.microsoft.com/en-us/entra/identity-platform/refresh-tokens)
  that refresh tokens replace themselves on use and that the old one is not
  revoked. A shared token may well work. Nobody has tested it.
- **Google.** ADR-0049 says one token cannot serve both a Mac and an iPhone. The
  two apps share one iOS-type client
  ([`google-calendar.md`](../09-integrations/google-calendar.md) §Auth), so it
  could. It still cannot serve Apple, Windows, Linux and Android together.
- **CalDAV.** An app password is static and would work from anywhere.

What remains is the security argument, and it is enough. A credential in the
vault reaches every device, snapshot and export, and removing a Sunrise device
cannot recall a credential that device has already read. One device's credential
names the one grant to revoke.

Separately, Google and Microsoft both need client registrations and reviews that
only the project's owner can complete
([#1082](https://github.com/justin13888/Sunrise/issues/1082)). A Mac or iPhone
usually already has the user's calendars. EventKit reads them after one prompt.

## Decision

**1. Configuration syncs per account. Authentication does not.** The vault holds
the account, its chosen calendars, colours and busy treatment. A device that has
not authenticated shows what others fetched and offers **Connect on this
device**. This is ADR-0049 decisions 2, 3 and 7, now resting on security alone.

**2. OAuth is the recommended route. An app password needs an accepted
warning.** Where a provider offers OAuth, the connect screen leads with it. An
app password, which iCloud and most CalDAV servers require, is entered only after
the user accepts a warning that says:

- it can grant more than calendars, depending on the provider;
- it works until revoked at the provider, and removing this device from Sunrise
  does not revoke it;
- it stays in this device's keychain, and each device needs its own.

The acceptance is per device and per account, and is not synced. An app password
is a credential like any other: it never enters the vault.

**3. EventKit comes first, as a device-local source.** On macOS and iOS, after
the system's full-access prompt, the user picks which device calendars to show.

- **Its events never enter the vault.** They appear in no op, snapshot, export,
  search index, log or diagnostic. They are read when shown and may be cached
  only in memory. This is what answers ADR-0049's objection: identifiers that
  differ per device matter only if they are stored somewhere shared.
- **Which calendars are chosen is per device**, because their identifiers are.
- **They are fixed busy time for the planner on that device.** Another device may
  plan the same day without them. A plan that is committed holds only Sunrise's
  own items, so nothing about the event leaves in it, except that an item
  was not placed there.
- **It is read-only.** Writing goes through a provider and an intent (ADR-0071).
- **A calendar may be reachable both ways** once a vault account exists. Sunrise
  cannot reliably tell that two are the same, so it does not guess. When an
  account is connected on a device showing EventKit calendars, it asks which to
  keep showing.

Settings says plainly that these events show only on this device.

**4. The provider revision decides a write, not a value comparison.** ADR-0049
decision 5 has two halves. *Any device with a credential fetches, and none is
elected* stands. *A device writes a field only when its fetched value differs,
converging under per-field LWW* does not: ADR-0071 §3 and §4 replace it with one
whole register per provider resource, written when the provider's revision
differs. [#929](https://github.com/justin13888/Sunrise/issues/929) builds the
second.

**5. Order.** EventKit, then the shared entity (#929) and Google, then CalDAV and
Microsoft, then writing. The probes in
[#925](https://github.com/justin13888/Sunrise/issues/925) still come before the
entity's shape is frozen, and gain one: what Microsoft does with a replaced
refresh token.

## Alternatives considered

| Option | Why not |
|---|---|
| **Sync credentials through the vault** | Looks feasible for CalDAV, for Google between Apple devices and probably for Microsoft, and saves a sign-in per device. The owner chose per-device authentication: a lost device, an old backup or an export would each carry standing access to the user's calendars. |
| **Let the user choose per account** | Two security models to explain, test and revoke, to save one sign-in. |
| **Sync EventKit events into the vault** | Two Macs would each write their own copy of one event under different ids. |
| **Google first** | Shipping it waits on registration and verification that code cannot speed up. |

## Consequences

- The first calendar a user sees costs one permission prompt and no account.
- An EventKit-only user sees meetings on their Macs and iPhones but not in the
  CLI or on a platform without EventKit. That is the reason to connect an account.
- Today and the planner must accept a source of events that is not in the
  projection. The planner already takes external events as an input.

## Revisit when

- Apple offers a stable cross-device event identifier.
- A probe shows a provider that limits how many devices can each hold a grant.
