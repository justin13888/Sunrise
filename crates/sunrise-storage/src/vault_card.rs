//! A vault's identity card, `<vault>/vault.json`, and what can be said about
//! a vault with its key missing (ADR-0080,
//! `docs/04-storage/local-database.md` §The identity card).
//!
//! Everything inside `vault.db` needs the vault root to read, so a vault
//! whose key is gone could not say which vault it was. The card is the part
//! that answers that question in the clear: an id, when the vault was made
//! and last opened, and which build and device opened it. It holds no title,
//! no count of tasks and no account, because anyone who can read the
//! directory can read the card.
//!
//! It is a convenience and never a dependency. Nothing opens a vault by it,
//! a card that cannot be written is logged and the open goes on, and a
//! missing or unreadable card is answered from the files themselves
//! ([`Db::vault_facts`]).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::backup::sibling;
use crate::db::Db;
use crate::snapshot::write_durably;

/// The card's file name inside the vault directory.
pub const CARD_FILE: &str = "vault.json";

/// The card's own format version (ADR-0080 §1).
const CARD_V: u32 = 1;

/// The vault database inside the vault directory.
const VAULT_DB: &str = "vault.db";

/// How much of a card is read: far more than one holds, so a file that is
/// not a card is never read whole.
const CARD_MAX_BYTES: u64 = 64 * 1024;

/// What a vault says about itself without its key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultCard {
    /// The format version it was written at. A newer one is still read, and
    /// kept with the fields it added when this build rewrites the card.
    pub v: u32,
    /// 32 lowercase hex characters naming this vault: a hash of the random
    /// salt SQLCipher wrote at the head of the vault file when the card was
    /// first written. A vault made before cards existed therefore has the
    /// id it will be given, before it has a card.
    pub vault_id: String,
    /// When the vault was made, RFC 3339 UTC in the file. Absent when the
    /// vault is older than its card: a guess from the files is never written
    /// down as a fact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<Timestamp>,
    /// When it was last opened, RFC 3339 UTC in the file.
    pub last_opened_at: Timestamp,
    /// The version of the app that last opened it.
    #[serde(default)]
    pub app_version: String,
    /// The commit of the build that last opened it.
    #[serde(default)]
    pub build_commit: String,
    /// The name of the device it is on.
    #[serde(default)]
    pub device_name: Option<String>,
    /// The `STORAGE_V` it was at.
    #[serde(default)]
    pub storage_v: u32,
    /// Fields a newer build wrote. Kept when this build rewrites the card.
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

/// What an open records in the card.
#[derive(Debug, Clone, Copy)]
pub struct CardStamp<'a> {
    /// The opener's clock, Unix ms.
    pub now_ms: u64,
    /// Whether this open made the vault
    /// ([`Db::created_by_this_open`]), so that `now_ms` is its birth.
    pub created: bool,
    /// The app's version.
    pub app_version: &'a str,
    /// The build's commit.
    pub build_commit: &'a str,
    /// This device's name, when it has one.
    pub device_name: Option<&'a str>,
}

/// What can be said about a vault directory with nothing open and no key:
/// its card where it has one, and its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultFacts {
    /// The vault directory.
    pub path: PathBuf,
    /// Eight characters of the vault's id, `A1B2-C3D4`: what a person
    /// compares. `None` when there is neither a card nor a readable
    /// `vault.db`.
    pub fingerprint: Option<String>,
    /// When it was made, Unix ms: the card's, or the older of the file's
    /// birth and the oldest snapshot.
    pub created_at_ms: Option<u64>,
    /// When it was last opened, Unix ms: the card's, or when its file last
    /// changed.
    pub last_opened_at_ms: Option<u64>,
    /// The size of `vault.db` and its `-wal`, in bytes.
    pub size_bytes: u64,
    /// How many snapshots it keeps.
    pub n_snapshots: u32,
    /// When the newest snapshot was taken, Unix ms.
    pub last_snapshot_at_ms: Option<u64>,
    /// The card, when there is a readable one.
    pub card: Option<VaultCard>,
}

/// `t` in Unix ms, or `None` before the epoch.
fn card_ms(t: Timestamp) -> Option<u64> {
    u64::try_from(t.as_millisecond()).ok()
}

/// `t` in Unix ms.
fn unix_ms(t: std::io::Result<std::time::SystemTime>) -> Option<u64> {
    let since = t.ok()?.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(since.as_millis()).ok()
}

/// The id a vault with no card has: the first 16 bytes of the SHA-256 of the
/// 16-byte salt at the head of its file (ADR-0080 §1), which SQLCipher draws at random when it makes the file and
/// never rewrites. The salt is not secret, and the key is not derived here.
fn id_of_file(db: &Path) -> Option<String> {
    let mut salt = [0u8; 16];
    fs::File::open(db).ok()?.read_exact(&mut salt).ok()?;
    Some(
        Sha256::digest(salt)[..16]
            .iter()
            .fold(String::new(), |s, b| {
                use std::fmt::Write as _;
                let mut s = s;
                let _ = write!(s, "{b:02x}");
                s
            }),
    )
}

/// When a vault whose card does not say was made, as far as its files can: its file's birth, or its oldest
/// snapshot when a restore made the file later than that.
fn created_from_files(db: &Path) -> Option<u64> {
    let born = fs::metadata(db).ok().and_then(|m| unix_ms(m.created()));
    let oldest = Db::list_snapshots(db)
        .iter()
        .map(|s| s.meta.created_at_ms)
        .min();
    born.into_iter().chain(oldest).min()
}

/// The card in `dir`, or `None` for one that is missing, unreadable or names
/// no id.
fn read_card(dir: &Path) -> Option<VaultCard> {
    let mut bytes = Vec::new();
    fs::File::open(dir.join(CARD_FILE))
        .ok()?
        .take(CARD_MAX_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let card: VaultCard = serde_json::from_slice(&bytes).ok()?;
    let id = &card.vault_id;
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(card)
}

/// Eight characters of `vault_id`, grouped to be read aloud.
fn fingerprint(vault_id: &str) -> String {
    let short = vault_id[..8].to_ascii_uppercase();
    format!("{}-{}", &short[..4], &short[4..])
}

impl Db {
    /// Write the card of the vault in `dir`, just opened: keep its id and
    /// when it was made, or take the id from the file and the time from an
    /// open that made the vault, and record this open. A field this build does not know is kept.
    ///
    /// # Errors
    /// The write's. The caller logs it: an open never fails over its card.
    pub fn record_open_in_card(dir: &Path, stamp: CardStamp<'_>) -> std::io::Result<()> {
        let db = dir.join(VAULT_DB);
        let known = read_card(dir);
        let Some(vault_id) = known
            .as_ref()
            .map(|c| c.vault_id.clone())
            .or_else(|| id_of_file(&db))
        else {
            return Err(std::io::Error::other("the vault file has no salt to read"));
        };
        let now = i64::try_from(stamp.now_ms)
            .map_err(std::io::Error::other)
            .and_then(|ms| Timestamp::from_millisecond(ms).map_err(std::io::Error::other))?;
        let card = VaultCard {
            v: known.as_ref().map_or(CARD_V, |c| c.v.max(CARD_V)),
            vault_id,
            created_at: known
                .as_ref()
                .and_then(|c| c.created_at)
                .or_else(|| stamp.created.then_some(now)),
            last_opened_at: now,
            app_version: stamp.app_version.to_owned(),
            build_commit: stamp.build_commit.to_owned(),
            device_name: stamp
                .device_name
                .map(str::to_owned)
                .or_else(|| known.as_ref().and_then(|c| c.device_name.clone())),
            storage_v: u32::from(crate::STORAGE_V),
            other: known.map(|c| c.other).unwrap_or_default(),
        };
        let json = serde_json::to_vec_pretty(&card).map_err(std::io::Error::other)?;
        write_durably(&dir.join(CARD_FILE), &json)
    }

    /// What can be said about the vault in `dir` without its key. Reads
    /// only; never fails, and leaves out what it cannot read.
    #[must_use]
    pub fn vault_facts(dir: &Path) -> VaultFacts {
        let db = dir.join(VAULT_DB);
        let card = read_card(dir);
        let meta = fs::metadata(&db).ok();
        let wal = fs::metadata(sibling(&db, "-wal")).ok();
        let changed = [&meta, &wal]
            .into_iter()
            .flatten()
            .filter_map(|m| unix_ms(m.modified()))
            .max();
        let snapshots = Self::list_snapshots(&db);
        VaultFacts {
            path: dir.to_path_buf(),
            fingerprint: card
                .as_ref()
                .map(|c| c.vault_id.clone())
                .or_else(|| id_of_file(&db))
                .map(|id| fingerprint(&id)),
            created_at_ms: card
                .as_ref()
                .and_then(|c| c.created_at)
                .and_then(card_ms)
                .or_else(|| created_from_files(&db)),
            last_opened_at_ms: card
                .as_ref()
                .and_then(|c| card_ms(c.last_opened_at))
                .or(changed),
            size_bytes: [&meta, &wal]
                .into_iter()
                .flatten()
                .map(fs::Metadata::len)
                .sum(),
            n_snapshots: u32::try_from(snapshots.len()).unwrap_or(u32::MAX),
            last_snapshot_at_ms: snapshots.iter().map(|s| s.meta.created_at_ms).max(),
            card,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_crypto::keys::VaultRootKey;

    const STAMP: CardStamp<'_> = CardStamp {
        now_ms: 5_000,
        created: false,
        app_version: "0.1.2",
        build_commit: "abc",
        device_name: Some("Desk"),
    };

    fn vault() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        drop(
            Db::open(
                &dir.path().join(VAULT_DB),
                &VaultRootKey::from_bytes([7; 32]),
            )
            .unwrap(),
        );
        dir
    }

    #[test]
    fn a_vault_with_no_card_is_known_by_the_id_its_card_will_have() {
        let dir = vault();
        let before = Db::vault_facts(dir.path());
        assert!(before.card.is_none());
        assert!(before.size_bytes > 0);
        assert!(before.last_opened_at_ms.is_some());
        Db::record_open_in_card(dir.path(), STAMP).unwrap();
        let after = Db::vault_facts(dir.path());
        assert!(before.fingerprint.is_some());
        assert_eq!(after.fingerprint, before.fingerprint);
        assert_eq!(after.last_opened_at_ms, Some(5_000));
        assert_eq!(after.card.unwrap().device_name.as_deref(), Some("Desk"));
    }

    /// The card as ADR-0080 §1 gives it, read as a stranger would.
    #[test]
    fn the_card_on_disk_is_the_one_the_adr_describes() {
        let dir = vault();
        let on_disk = || -> serde_json::Value {
            serde_json::from_slice(&fs::read(dir.path().join(CARD_FILE)).unwrap()).unwrap()
        };
        // A vault older than its card: no creation time, though the files
        // still give a reader one to show.
        Db::record_open_in_card(dir.path(), STAMP).unwrap();
        let card = on_disk();
        assert_eq!(card["v"], 1);
        assert_eq!(card["last_opened_at"], "1970-01-01T00:00:05Z");
        assert!(card.get("created_at").is_none());
        assert!(Db::vault_facts(dir.path()).created_at_ms.is_some());
        let salt = &fs::read(dir.path().join(VAULT_DB)).unwrap()[..16];
        let id = u128::from_be_bytes(Sha256::digest(salt)[..16].try_into().unwrap());
        assert_eq!(card["vault_id"], format!("{id:032x}"));

        // One whose first open wrote the card says when that was, and a later
        // open keeps it.
        fs::remove_file(dir.path().join(CARD_FILE)).unwrap();
        let made = CardStamp {
            created: true,
            ..STAMP
        };
        Db::record_open_in_card(dir.path(), made).unwrap();
        let later = CardStamp {
            now_ms: 9_000,
            ..STAMP
        };
        Db::record_open_in_card(dir.path(), later).unwrap();
        assert_eq!(on_disk()["created_at"], "1970-01-01T00:00:05Z");
        assert_eq!(Db::vault_facts(dir.path()).created_at_ms, Some(5_000));
    }

    #[test]
    fn two_vaults_have_different_fingerprints() {
        let (a, b) = (vault(), vault());
        assert_ne!(
            Db::vault_facts(a.path()).fingerprint,
            Db::vault_facts(b.path()).fingerprint
        );
    }

    #[test]
    fn a_later_open_keeps_the_id_the_birth_the_name_and_unknown_fields() {
        let dir = vault();
        Db::record_open_in_card(dir.path(), STAMP).unwrap();
        let path = dir.path().join(CARD_FILE);
        let mut json: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        json["from_the_future"] = 1.into();
        json["created_at"] = "1970-01-01T00:00:00.003Z".into();
        json["v"] = 2.into();
        fs::write(&path, json.to_string()).unwrap();
        let first = read_card(dir.path()).unwrap();
        let later = CardStamp {
            now_ms: 9_000,
            device_name: None,
            ..STAMP
        };
        Db::record_open_in_card(dir.path(), later).unwrap();
        let second = read_card(dir.path()).unwrap();
        assert_eq!(second.vault_id, first.vault_id);
        assert_eq!(second.created_at.and_then(card_ms), Some(3));
        assert_eq!(card_ms(second.last_opened_at), Some(9_000));
        assert_eq!(second.v, 2);
        assert_eq!(second.device_name.as_deref(), Some("Desk"));
        assert_eq!(second.other["from_the_future"], 1);
    }

    /// A card that is not one reads as none, and the next open replaces it
    /// with the same id.
    #[test]
    fn a_corrupt_card_falls_back_to_the_files() {
        let dir = vault();
        let expected = Db::vault_facts(dir.path()).fingerprint;
        for bad in [
            "",
            "{",
            "[]",
            r#"{"v":1,"vault_id":"é","last_opened_at":"2026-01-02T03:04:05Z"}"#,
            r#"{"v":1,"vault_id":"00000000000000000000000000000000","last_opened_at":"never"}"#,
        ] {
            fs::write(dir.path().join(CARD_FILE), bad).unwrap();
            let facts = Db::vault_facts(dir.path());
            assert!(facts.card.is_none(), "{bad}");
            assert_eq!(facts.fingerprint, expected, "{bad}");
        }
        Db::record_open_in_card(dir.path(), STAMP).unwrap();
        assert_eq!(Db::vault_facts(dir.path()).fingerprint, expected);
    }

    #[test]
    fn a_directory_with_no_vault_has_no_facts_to_give() {
        let dir = tempfile::tempdir().unwrap();
        let facts = Db::vault_facts(dir.path());
        assert_eq!(facts.fingerprint, None);
        assert_eq!(facts.created_at_ms, None);
        assert_eq!(facts.size_bytes, 0);
        assert!(Db::record_open_in_card(dir.path(), STAMP).is_err());
        assert!(!dir.path().join(CARD_FILE).exists());
    }
}
