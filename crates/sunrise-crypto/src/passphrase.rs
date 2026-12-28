//! A vault root wrapped under a passphrase, for a client with no OS keystore
//! to hold it (ADR-0087: the web client).
//!
//! ```text
//! header = magic("SR", 0x0A, u16be 1) || salt(16) || nonce(24)
//! key    = Argon2id(password = passphrase, salt, version = 0x13,
//!                   m = 65536 KiB, t = 3, p = 1, out_len = 32)
//! file   = header || XChaCha20-Poly1305_seal(
//!     key, nonce,
//!     plaintext = vault_root (32 B),
//!     aad       = "sunrise.vault_root.passphrase.v1" || header)
//! ```
//!
//! 93 bytes. The file states no Argon2id parameters: the format version fixes
//! them, so an edited file cannot make the derivation cheaper or make it take
//! all the memory there is.
//!
//! The passphrase is bytes here. A caller MUST pass the NFC form of what was
//! typed, in UTF-8, or the same passphrase typed on another keyboard does not
//! open the vault. `sunrise-core-wasm`'s `passphrase` module does.
//!
//! The recovery blob's `test-cheap-kdf` feature does not reach this module.

use crate::aead::{aead_open_xchacha, aead_seal_xchacha, AEAD_NONCE_LEN, AEAD_TAG_LEN};
use crate::keys::VaultRootKey;
use argon2::{Algorithm, Argon2, Block, Params, Version};
use rand_core::CryptoRng;
use sunrise_cbor::magic::{decode_prefix, write_prefix, MagicKind, MAGIC_LEN};
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

/// The wrapped-root format version this build writes and reads.
pub const WRAPPED_ROOT_FORMAT_V: u16 = 1;

const AAD_DOMAIN: &[u8] = b"sunrise.vault_root.passphrase.v1";
const SALT_LEN: usize = 16;
const HEADER_LEN: usize = MAGIC_LEN + SALT_LEN + AEAD_NONCE_LEN;

/// Length of a wrapped root: the header, the 32-byte root and the tag.
pub const WRAPPED_ROOT_LEN: usize = HEADER_LEN + 32 + AEAD_TAG_LEN;

/// Argon2id parameters, fixed by [`WRAPPED_ROOT_FORMAT_V`].
const ARGON2_M_KIB: u32 = 65536;
const ARGON2_T: u32 = 3;
const ARGON2_P: u32 = 1;

/// Why a root was not wrapped or not unwrapped. Holds no key material and
/// nothing derived from the passphrase.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WrappedRootError {
    /// An empty passphrase protects nothing.
    #[error("the passphrase is empty")]
    EmptyPassphrase,
    /// Not a whole wrapped root: cut short, too long, or something else.
    #[error("the wrapped vault root is damaged")]
    Damaged,
    /// A wrapped root of a format this build does not know.
    #[error("the wrapped vault root is format {version}, from a newer build")]
    Newer {
        /// The version in the file.
        version: u16,
    },
    /// The passphrase does not open it, or its bytes were changed. The two
    /// cannot be told apart.
    #[error("the passphrase does not open the vault root")]
    AuthFailed,
    /// Argon2id could not run: 64 MiB was not to be had.
    #[error("Argon2id error: {0}")]
    Kdf(String),
}

/// Whether `blob` is a whole wrapped root of the format this build reads. Only
/// the passphrase says whether it opens.
///
/// # Errors
/// [`WrappedRootError::Damaged`] or [`WrappedRootError::Newer`].
pub fn check_wrapped_root(blob: &[u8]) -> Result<&[u8; WRAPPED_ROOT_LEN], WrappedRootError> {
    let prefix = decode_prefix(blob).map_err(|_| WrappedRootError::Damaged)?;
    if prefix.kind != MagicKind::WrappedVaultRoot {
        return Err(WrappedRootError::Damaged);
    }
    if prefix.version > WRAPPED_ROOT_FORMAT_V {
        return Err(WrappedRootError::Newer {
            version: prefix.version,
        });
    }
    if prefix.version < WRAPPED_ROOT_FORMAT_V {
        return Err(WrappedRootError::Damaged);
    }
    blob.try_into().map_err(|_| WrappedRootError::Damaged)
}

/// Wrap `root` under `passphrase`, with a fresh salt and nonce from `rng`.
///
/// # Errors
/// [`WrappedRootError::EmptyPassphrase`] or [`WrappedRootError::Kdf`].
pub fn wrap_vault_root<R: CryptoRng>(
    root: &VaultRootKey,
    passphrase: &[u8],
    rng: &mut R,
) -> Result<[u8; WRAPPED_ROOT_LEN], WrappedRootError> {
    if passphrase.is_empty() {
        return Err(WrappedRootError::EmptyPassphrase);
    }
    let mut out = [0u8; WRAPPED_ROOT_LEN];
    let (header, sealed) = out.split_at_mut(HEADER_LEN);
    write_prefix(header, MagicKind::WrappedVaultRoot, WRAPPED_ROOT_FORMAT_V);
    let mut salt = [0u8; SALT_LEN];
    rng.fill_bytes(&mut salt);
    let mut nonce = [0u8; AEAD_NONCE_LEN];
    rng.fill_bytes(&mut nonce);
    header[MAGIC_LEN..MAGIC_LEN + SALT_LEN].copy_from_slice(&salt);
    header[MAGIC_LEN + SALT_LEN..].copy_from_slice(&nonce);

    let key = derive_key(passphrase, &salt)?;
    let ct = aead_seal_xchacha(&key, &nonce, root.as_bytes(), &aad(header))
        .map_err(|_| WrappedRootError::AuthFailed)?;
    sealed.copy_from_slice(&ct);
    Ok(out)
}

/// The root `blob` holds, if `passphrase` opens it.
///
/// # Errors
/// [`WrappedRootError::AuthFailed`] for a wrong passphrase or an altered file,
/// or what [`check_wrapped_root`] refuses it for.
pub fn unwrap_vault_root(blob: &[u8], passphrase: &[u8]) -> Result<VaultRootKey, WrappedRootError> {
    let (header, sealed) = check_wrapped_root(blob)?.split_at(HEADER_LEN);
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&header[MAGIC_LEN..MAGIC_LEN + SALT_LEN]);
    let mut nonce = [0u8; AEAD_NONCE_LEN];
    nonce.copy_from_slice(&header[MAGIC_LEN + SALT_LEN..]);

    let key = derive_key(passphrase, &salt)?;
    let opened = Zeroizing::new(
        aead_open_xchacha(&key, &nonce, sealed, &aad(header))
            .map_err(|_| WrappedRootError::AuthFailed)?,
    );
    let mut root = Zeroizing::new([0u8; 32]);
    root.copy_from_slice(&opened);
    Ok(VaultRootKey::from_bytes(*root))
}

fn aad(header: &[u8]) -> Vec<u8> {
    [AAD_DOMAIN, header].concat()
}

/// The wrapping key. Argon2id's memory is wiped too: its last block is what
/// the key is hashed from.
fn derive_key(
    passphrase: &[u8],
    salt: &[u8; SALT_LEN],
) -> Result<Zeroizing<[u8; 32]>, WrappedRootError> {
    let kdf = |e: &dyn core::fmt::Display| WrappedRootError::Kdf(e.to_string());
    let params = Params::new(ARGON2_M_KIB, ARGON2_T, ARGON2_P, Some(32)).map_err(|e| kdf(&e))?;
    // Reserved fallibly, so a phone without the memory gets an error to show
    // and not an abort.
    let mut blocks: Vec<Block> = Vec::new();
    blocks
        .try_reserve_exact(params.block_count())
        .map_err(|e| kdf(&e))?;
    blocks.resize(params.block_count(), Block::default());
    let mut key = Zeroizing::new([0u8; 32]);
    let hashed = Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into_with_memory(passphrase, salt, key.as_mut_slice(), &mut blocks);
    for block in &mut blocks {
        block.as_mut().zeroize();
    }
    hashed.map_err(|e| kdf(&e))?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand_chacha::ChaCha20Rng;
    use rand_core::SeedableRng;

    const PASSPHRASE: &[u8] = b"four words in a row";

    fn root() -> VaultRootKey {
        VaultRootKey::from_bytes([0x5c; 32])
    }

    fn wrapped(seed: u64) -> [u8; WRAPPED_ROOT_LEN] {
        wrap_vault_root(&root(), PASSPHRASE, &mut ChaCha20Rng::seed_from_u64(seed)).unwrap()
    }

    #[test]
    fn a_root_round_trips_under_its_passphrase_and_no_other() {
        let blob = wrapped(1);
        assert_eq!(unwrap_vault_root(&blob, PASSPHRASE).unwrap(), root());
        for wrong in [&b"four words in a rov"[..], b"", b"four words in a row "] {
            assert_eq!(
                unwrap_vault_root(&blob, wrong).unwrap_err(),
                WrappedRootError::AuthFailed
            );
        }
    }

    #[test]
    fn every_wrap_has_its_own_salt_and_nonce_and_never_shows_the_root() {
        let (a, b) = (wrapped(1), wrapped(2));
        let salt = MAGIC_LEN..MAGIC_LEN + SALT_LEN;
        assert_ne!(a[salt.clone()], b[salt]);
        assert_ne!(
            a[MAGIC_LEN + SALT_LEN..HEADER_LEN],
            b[MAGIC_LEN + SALT_LEN..HEADER_LEN]
        );
        assert!(!a.windows(32).any(|w| w == root().as_bytes()));
    }

    #[test]
    fn an_empty_passphrase_is_refused() {
        let refused = wrap_vault_root(&root(), b"", &mut ChaCha20Rng::seed_from_u64(1));
        assert_eq!(refused.unwrap_err(), WrappedRootError::EmptyPassphrase);
    }

    /// One flip in the salt, the nonce, the ciphertext and the tag. The first
    /// two are bound twice: by the key or keystream, and as associated data.
    #[test]
    fn a_changed_byte_does_not_open() {
        let good = wrapped(1);
        for at in [
            MAGIC_LEN,
            MAGIC_LEN + SALT_LEN,
            HEADER_LEN,
            WRAPPED_ROOT_LEN - 1,
        ] {
            let mut blob = good;
            blob[at] ^= 1;
            assert_eq!(
                unwrap_vault_root(&blob, PASSPHRASE).unwrap_err(),
                WrappedRootError::AuthFailed,
                "byte {at}"
            );
        }
    }

    #[test]
    fn a_file_that_is_not_a_whole_wrapped_root_is_damaged() {
        let good = wrapped(1);
        assert!(check_wrapped_root(&good).is_ok());
        let mut other_kind = good;
        other_kind[2] = MagicKind::RecoveryBlob.as_byte();
        let mut version_zero = good;
        version_zero[4] = 0;
        let long = [&good[..], &[0]].concat();
        for blob in [
            &[][..],
            &good[..3],
            &good[..WRAPPED_ROOT_LEN - 1],
            &long,
            &[0; WRAPPED_ROOT_LEN],
            &other_kind,
            &version_zero,
        ] {
            assert_eq!(
                check_wrapped_root(blob).unwrap_err(),
                WrappedRootError::Damaged
            );
        }
    }

    /// Told apart from damage, so that nothing overwrites it, whatever length
    /// a later format has.
    #[test]
    fn a_later_format_is_named_as_one() {
        let mut blob = wrapped(1).to_vec();
        blob[4] = 2;
        for blob in [&blob[..], &blob[..40]] {
            assert_eq!(
                unwrap_vault_root(blob, PASSPHRASE).unwrap_err(),
                WrappedRootError::Newer { version: 2 }
            );
        }
    }
}
