# 0087 — A passphrase protects the web vault at rest by wrapping its root, it is optional, and nothing remembers it

**Status:** accepted

**Amends** [ADR-0055](./0055-web-wasm-core.md) §3 (when the page may use the
`localStorage` stub), §4 and its amendment (the vault that is not protected at
rest is now the one with no passphrase, and the notice says how to get one).
**Depends on** [ADR-0004](./0004-crypto-primitives.md).
**Built by** [#1549](https://github.com/justin13888/Sunrise/issues/1549).

## Context

The web vault is a SQLCipher database in the browser's own storage (OPFS). Its
key is the vault root, 32 random bytes, and the root was stored as it is beside
the database. A browser gives a page no keystore to put it in. So whoever could
read the storage, or a copy of the browser profile, had both.

ADR-0055 accepted that and named what would close it: a passphrase that keeps
the key out of storage.

## Decision

### 1. The root is wrapped, not replaced

The vault root stays the key to the database. With a passphrase, OPFS holds only
the root sealed under a key derived from the passphrase with Argon2id. The
database is not touched: setting, changing or removing a passphrase rewrites one
93-byte file.

The format is
[data-encryption-format.md §Passphrase-wrapped vault root](../03-crypto/data-encryption-format.md#passphrase-wrapped-vault-root).
Two things about it are deliberate:

- **The file does not state the Argon2id parameters.** Its version fixes them, at
  the values the recovery blob uses. A file that stated them could be edited to
  make the browser spend all its memory, and would need a floor to refuse a
  cheap set.
- **The passphrase is normalised to NFC** before it is used, in the core and not
  in the page, so the same passphrase opens the vault from any keyboard.

`Unlock::Passphrase` in `sunrise-core` stays unused. It is for a root that *is*
the derived key. This root is random, and by the time the core sees it, it is
the same root as before.

### 2. A passphrase is optional

A new vault has none and opens as before. The list then carries the notice of
ADR-0055's amendment, with its last sentence changed, because the web client can
now do it itself:

> Sunrise on the web **does not protect** the tasks it stores on this device.
> Anyone who can use this browser profile can read them. To protect them on this
> device, set a passphrase.

The stub keeps the old last sentence: there is no vault to set one on.

It is not required because the web client has no recovery and no pairing. A
required passphrase would make every forgotten one a lost vault, including for
somebody trying the app out. What it costs is said before one is set:

- A forgotten passphrase loses the vault.
- The old, unprotected bytes of the key may still be recoverable from the disk.
  OPFS has no secure erase, and an SSD would not honour one. The root does not
  change, so those bytes would open what is added later too.
- **Changing the passphrase does not change the root either.** A copy of the
  profile from before the change, or the old wrapped bytes recovered from the
  disk, still gives up the root to whoever knows the old passphrase, and that
  root opens what is added later. The change form says so. A changed passphrase
  helps against somebody who has it and gets at the profile only afterwards.
- A passphrase the browser saves is in the profile it is meant to protect
  against.

The page accepts 12 characters or more. Whoever has the profile can guess for as
long as they like, at 64 MiB a guess, so a length is a floor and no promise.

### 3. Nothing remembers it

There is no "remember on this device". Script on the origin can use any key kept
in browser storage, a non-extractable `CryptoKey` in IndexedDB included, and its
bytes are in the browser profile. It would undo, for the person who has the
profile, the only thing the passphrase does. There is no idle lock either:
closing the tab is what locks the vault.

### 4. A locked vault is never replaced by the stub

`locked`, a wrong passphrase, and a vault that will not open are states of their
own, each with its own text. The page falls back to the `localStorage` stub only
once it has looked in OPFS itself and found neither a wrapped root nor a
database without its key (§5). That covers a
missing bundle, a worker that dies and a browser that cannot run the core at
all. A stub there would look like an empty vault and would take new tasks into
storage nothing protects.

A browser that has OPFS and will not say what is in it, as some private windows
do, gets the error and not the stub. The page cannot tell that apart from a
storage fault that hides a real vault. It can tell where the refusal comes: a
browser that will not hand over the storage at all is told about private windows
and the site's storage setting, since reloading would not help. A failure after
that is told to reload.

### 5. The files, and a tab that dies between two writes

| File in OPFS | Holds |
|---|---|
| `sunrise-vault-root` | the root as it is, while there is no passphrase |
| `sunrise-vault-root-wrapped` | the wrapped root |
| `sunrise-vault-root-wrapped.next` | the next one, while the passphrase changes |

- **Set:** write the wrapped file, read it back and open it, delete the raw root.
- **Change:** write `.next`, read it back and open it, copy it over the wrapped
  file, delete `.next`.
- **Remove:** write the raw root, read it back, delete the wrapped files.

The rules for what a dead tab leaves:

- A whole wrapped file wins over a raw root. A set or a remove cut short leaves
  the vault locked, never open.
- A wrapped file that is not whole loses to a raw root beside it. It is a set
  that died writing.
- With two whole wrapped files, either passphrase opens the vault, and the one
  used becomes the only one. The user was told of neither outcome and cannot know
  which was reached.
- Leftovers are deleted only once the vault has opened with the root chosen. If
  the browser will not delete the raw root, the app says that the passphrase does
  not protect the vault yet.
- **No root is minted while a wrapped file exists.** One that is damaged, with no
  raw root beside it, is an error. So is one from a newer build, whatever is
  beside it. A new root would open nothing and would hide that the old one is
  gone.
- **No root is minted while a database exists.** A database with no root file has
  lost its key, and the page says so in place of the stub. The worker and the
  page look for `vault.db` in the pool VFS's slots, by the name each slot starts
  with. The page also says so when the raw root is there and is not 32 bytes.
  Only an origin with neither root nor database starts a new vault.

**Two tabs** cannot do this at once. The core worker takes the `sunrise-vault`
lock (ADR-0055 §4) before it first reads any of these files and holds it until it
dies, locked or open. The second tab's worker waits, then reads what the first
one left. The page's own look, in §4, is outside the lock and changes nothing. It
reads whether a wrapped file exists, the size of the raw root and the header of
each slot in the pool, and uses them only to refuse the stub and to choose which
error to show.

An older build that opens a protected vault finds no raw root, mints one, and
fails to open the database with it. The wrapped file still wins, and the stray
root goes at the next unlock.

### 6. Secrets in memory

The page reads the passphrase from a field React does not control and sends it to
the worker as bytes, transferred rather than copied. The worker wipes them after
one use, and every root it handles. In the core the passphrase, its normalised
form, the derived key, Argon2id's whole memory and the root are wiped.

What is left is what the language does not allow: the field's own string and the
one read from it, in the page, until the browser collects them. No passphrase,
key or root is in a log, an error or a URL.

## What it protects, and what it does not

| Someone with | Before | With a passphrase |
|---|---|---|
| a copy of the browser profile, or the origin's storage, while the vault is closed | opens the vault | has to guess the passphrase |
| that copy, and the raw root recovered from the disk | opens the vault | opens the vault |
| a copy from before the passphrase was changed, and the old passphrase | opens the vault | opens the vault |
| the use of the tab while the vault is open | reads it | reads it |
| script on the origin, or a browser extension that can reach the page | reads it | reads it once it is unlocked, and can take the passphrase as it is typed |

## Alternatives considered

| Option | Why rejected |
|---|---|
| Derive the database key from the passphrase | A change of passphrase would rewrite the whole database, and there would be no root to give a paired device later. |
| Mint a new root when a passphrase is set or changed | It would make the old bytes on disk, and older copies of the profile, useless against later data, which wrapping does not. It means re-encrypting the database in OPFS with `sqlcipher_export` or `PRAGMA rekey`, and rewrapping every key the root wraps inside it, with no way back if the tab dies. The text says what is left instead. |
| Remember the key in IndexedDB as a non-extractable `CryptoKey` | §3. |
| A required passphrase | §2. |
| WebAuthn's PRF extension in place of a passphrase | It would be stronger, and needs an authenticator that supports it, which not every browser and device named in [`web.md`](../07-clients/web.md) has. It can wrap the same root later, as another file. |
| Accept a raw root over a whole wrapped one | A set cut short after its last check would then open unasked, although the wrapped file already works. |

## Consequences

- The browser specs in `apps/web/e2e/passphrase.e2e.ts` search everything the
  origin stores for the old root and the passphrase and find neither.
- `crates/sunrise-crypto/tests/frozen_wrapped_root.rs` holds the format to a
  vector that OpenSSL's Argon2id and a separate XChaCha20-Poly1305 computed. A
  change to the format is a new version, and a reader for this one stays.
- An unlock runs Argon2id once, a set twice and a change three times, since each
  new file is opened again before an old one goes.
- When the web client can pair or recover, a forgotten passphrase stops being the
  end of the vault, and §2's reason for keeping it optional goes. Revisit it then.
