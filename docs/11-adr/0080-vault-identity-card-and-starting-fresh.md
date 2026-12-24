# 0080 — A vault carries a plaintext identity card, and a vault that will not open can be set aside to start fresh

**Status:** accepted

**Amends** [`../04-storage/migrations.md`](../04-storage/migrations.md)
§Migration rigor and the Apple apps' rule that a screen for an unopenable vault
never offers a new one ([#1115](https://github.com/justin13888/Sunrise/issues/1115)).

**Tracked by** [#1462](https://github.com/justin13888/Sunrise/issues/1462). Not
built when this record was written.

## Context

A vault on disk whose key is not in the keychain can be opened by pairing or by
a recovery code. Someone with neither has no way forward: the locked screen
offers only those two and a retry. It withheld a reset on purpose, because the
obvious repair is destructive and a locked screen is where people panic.

That reasoning assumed a reset deletes. It need not: `set_vault_aside` already
moves a vault whole, and the keychain can keep the key of a vault moved aside
under that directory's name
([#1222](https://github.com/justin13888/Sunrise/issues/1222)).

Two more facts shaped this.

1. **The screen cannot say which vault it is.** Everything that describes a
   vault is inside it, encrypted. A user cannot tell a forgotten test vault from
   the one holding five years of tasks, so they cannot make the choice.
2. **A build can lose a key it still has.** #1359 renamed the keychain services
   from `dev.sunrise.Sunrise.*` to `net.justinchung.sunrise.*` and migrated
   nothing, while the vault's directory stayed where it was.

## Decision

**1. `vault.json` sits beside `vault.db`, in plaintext.** It is rewritten
atomically on every successful open and holds:

| Field | Meaning |
|---|---|
| `v` | The card's own format version. A reader keeps fields it does not know |
| `vault_id` | 16 bytes, from the database's salt (below). Shown as 8 hex characters, `A1B2-C3D4` |
| `created_at`, `last_opened_at` | RFC 3339 UTC. `created_at` is absent when the vault is older than its card |
| `app_version`, `build_commit`, `storage_v` | The build that last opened it |
| `device_name` | This device's name for itself |

`vault_id` is the first 16 bytes of the SHA-256 of `vault.db`'s SQLCipher salt:
16 random bytes stored in the clear at the start of the file. It is taken when the
card is first written and then kept, even if the database file later carries
another salt. A vault with no card, or a corrupt one, therefore shows the same
fingerprint it will have once it has a card, which is when a locked screen needs
it. The salt is not secret, so the id reveals nothing about a key or an account.
It is never sent anywhere.

**2. The card holds nothing about the contents.** No task count, title, stream
name, email or account id. Someone who can read the directory already learns the
dates and sizes of its files; the card adds the build and the device's name.

**3. The card is a description, never an authority.** No code decides what to
open, migrate or delete from it. A missing or damaged card is rewritten at the
next open. Without one, a client shows the fingerprint from the salt, the directory's dates and size, and what
the snapshot sidecars say ([`snapshots.md`](../04-storage/snapshots.md) §Layout).

**4. "Start fresh" sets the vault aside and goes to first run.** It is
`OpenRemedy::StartFresh` in the core's shared table of remedies, and is offered
last, below the remedies that would open the vault. Every problem offers it except
"busy" and "backup failed", where the vault itself is not what is wrong. It is
also withheld while the keychain refuses to answer, because the key may be there.
It moves the directory whole, keeps its key, if there is one, under the set-aside
name, and deletes nothing. The confirmation shows the card.

**5. Vaults set aside are listed, and can be put back.** Settings → Data and the
first-run screen show each one's card. *Restore* swaps it with the vault in use, which is set aside in
turn. *Delete permanently* is the only operation that destroys data. It asks the
user to type the fingerprint, and removes the directory and its kept key. Only the
apps offer it.

**6. A renamed keychain service is a migration.** A Release build with the Release
identity looks under the names earlier releases used, and only when the current
name is empty and a vault is on disk. Development builds never look. It tries the
old root on the vault first. Copy, verify and delete run only after the vault has
opened, so a root that does not open it stays where it was. The relay device id
and the sign-in move at the same moment, best effort: losing them costs a sign-in,
not data. A future rename adds the old name to that list in the same change.

**7. The CLI does the same, short of deleting.** `sunrise vault info` prints the
card, `sunrise vault reset --yes` sets the vault aside, and
`sunrise vault restore <dir>` puts one back.

## Alternatives considered

| Option | Why not |
|---|---|
| **Keep refusing** | It protects data by leaving the user stuck. The way out they find is deleting the folder by hand, which is the loss the rule meant to prevent. |
| **Delete on reset** | Irreversible, on the screen where a user knows least about what they are deleting. |
| **Use the salt alone, with no card** | A snapshot or a restored copy may carry another salt, so the fingerprint could change, and it gives no dates and no build. |
| **Mint a random id with the card** | A vault that has no card yet, which is every vault locked today, would have no fingerprint, or one that changes when the card is written. |
| **Put a task count in the card** | The most helpful single fact, and also content metadata in plaintext, kept for ever and copied into every backup. |
| **Encrypt the card** | It is needed exactly when there is no key. |

## Consequences

- A user who sets a vault aside can later get its key back, by pairing or a
  recovery code, and restore it.
- Vaults set aside take space until deleted. Settings shows how much.
- Someone reading the disk learns when Sunrise was last opened and with which
  build. The threat model already gives an attacker with the disk the file dates.
- The card is one more file a backup carries. It is safe to lose.
