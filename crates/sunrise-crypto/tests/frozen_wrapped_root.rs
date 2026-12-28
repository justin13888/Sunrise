//! The passphrase-wrapped vault root, anchored to a frozen literal (ADR-0087).
//!
//! The literal was not made by this implementation. It was computed once from
//! the written format by OpenSSL's Argon2id and a separate
//! XChaCha20-Poly1305, so it also checks that the format is the one written
//! down. A failure is a format version bump, not a test fix: the only copy of
//! a web vault's key is in one of these.

use rand_core::{Infallible, TryCryptoRng, TryRng};
use sunrise_crypto::keys::VaultRootKey;
use sunrise_crypto::passphrase::{unwrap_vault_root, wrap_vault_root, WRAPPED_ROOT_LEN};
use sunrise_crypto_test_vectors::at_rest::passphrase_wrapped_root as frozen;

/// Hands out the frozen salt and nonce.
struct Replay(std::vec::IntoIter<u8>);

impl TryRng for Replay {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        unreachable!("wrapping draws bytes")
    }
    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        unreachable!("wrapping draws bytes")
    }
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), Infallible> {
        for byte in dest {
            *byte = self.0.next().expect("no more than the salt and the nonce");
        }
        Ok(())
    }
}

impl TryCryptoRng for Replay {}

#[test]
fn the_frozen_wrapped_root_opens() {
    let root = unwrap_vault_root(&frozen::WRAPPED, frozen::PASSPHRASE.as_bytes()).unwrap();
    assert_eq!(root.as_bytes(), &frozen::VAULT_ROOT);
}

#[test]
fn wrapping_the_frozen_inputs_is_byte_exact() {
    let drawn = [&frozen::SALT[..], &frozen::NONCE].concat();
    let wrapped = wrap_vault_root(
        &VaultRootKey::from_bytes(frozen::VAULT_ROOT),
        frozen::PASSPHRASE.as_bytes(),
        &mut Replay(drawn.into_iter()),
    )
    .unwrap();
    assert_eq!(hex::encode(wrapped), hex::encode(frozen::WRAPPED));
    assert_eq!(WRAPPED_ROOT_LEN, frozen::WRAPPED.len());
}
