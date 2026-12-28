//! The passphrase that protects a web vault at rest (ADR-0087): the wrapped
//! root's format, for the worker that keeps the file.
//!
//! | JS (`wasm-bindgen`)              | Rust                   |
//! |----------------------------------|------------------------|
//! | `wrapRoot(root, passphrase)`     | [`wrap_root`]          |
//! | `unwrapRoot(file, passphrase)`   | [`unwrap_root`]        |
//! | `wrappedRootState(file)`         | [`wrapped_root_state`] |
//!
//! A passphrase crosses as the UTF-8 bytes of what was typed, not as a string,
//! so that both sides can wipe it: each export owns the copy it was handed and
//! wipes it when it returns, and the worker wipes its own.
//! Nothing here puts a passphrase, a key or a root in an error.

use sunrise_crypto::keys::VaultRootKey;
use sunrise_crypto::{check_wrapped_root, unwrap_vault_root, wrap_vault_root, WrappedRootError};
use thiserror::Error;
use unicode_normalization::UnicodeNormalization as _;
use zeroize::Zeroizing;

/// Why a root was not wrapped or unwrapped.
#[derive(Debug, Error)]
pub enum PassphraseError {
    /// The passphrase bytes are not UTF-8.
    #[error("the passphrase is not UTF-8")]
    NotUtf8,
    /// The root to wrap is not 32 bytes.
    #[error("vault root must be 32 bytes, got {len}")]
    BadVaultRoot {
        /// The length the caller passed.
        len: usize,
    },
    /// The format refused it.
    #[error(transparent)]
    Wrapped(#[from] WrappedRootError),
}

/// `root` wrapped under `passphrase`: the file to store.
///
/// # Errors
/// A root of the wrong length, or an empty passphrase.
pub fn wrap_root(root: &[u8], passphrase: &[u8]) -> Result<Vec<u8>, PassphraseError> {
    let bytes = Zeroizing::new(
        sunrise_client_core::host::vault_root(root)
            .map_err(|e| PassphraseError::BadVaultRoot { len: e.len })?,
    );
    let passphrase = nfc(passphrase)?;
    let wrapped = wrap_vault_root(
        &VaultRootKey::from_bytes(*bytes),
        passphrase.as_bytes(),
        &mut rand_core::UnwrapErr(rand::rngs::SysRng),
    )?;
    Ok(wrapped.to_vec())
}

/// The root `wrapped` holds, or `None` when `passphrase` does not open it.
///
/// # Errors
/// A file that is damaged or from a newer build.
pub fn unwrap_root(
    wrapped: &[u8],
    passphrase: &[u8],
) -> Result<Option<Zeroizing<Vec<u8>>>, PassphraseError> {
    let passphrase = nfc(passphrase)?;
    match unwrap_vault_root(wrapped, passphrase.as_bytes()) {
        Ok(root) => Ok(Some(Zeroizing::new(root.as_bytes().to_vec()))),
        Err(WrappedRootError::AuthFailed) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// What a stored file is, without a passphrase: `"whole"`, `"damaged"`, or
/// `"newer"` for a format a later build wrote.
#[must_use]
pub fn wrapped_root_state(wrapped: &[u8]) -> &'static str {
    match check_wrapped_root(wrapped) {
        Ok(_) => "whole",
        Err(WrappedRootError::Newer { .. }) => "newer",
        Err(_) => "damaged",
    }
}

/// The NFC form, so that a passphrase typed as a letter and a combining accent
/// opens what the precomposed letter closed.
fn nfc(passphrase: &[u8]) -> Result<Zeroizing<String>, PassphraseError> {
    let typed = core::str::from_utf8(passphrase).map_err(|_| PassphraseError::NotUtf8)?;
    // NFC is at most three times as long in UTF-8, so the string never grows
    // and leaves no unwiped copy behind.
    let mut out = Zeroizing::new(String::with_capacity(typed.len() * 3));
    out.extend(typed.nfc());
    Ok(out)
}

/// The browser exports.
#[cfg(all(target_family = "wasm", target_os = "unknown"))]
pub mod web {
    use crate::web::js_err;
    use js_sys::Uint8Array;
    use wasm_bindgen::prelude::*;
    use zeroize::Zeroizing;

    /// `wrapRoot(root, passphrase)`: the file to store.
    #[wasm_bindgen(js_name = wrapRoot)]
    pub fn wrap_root(root: Vec<u8>, passphrase: Vec<u8>) -> Result<Vec<u8>, JsError> {
        let (root, passphrase) = (Zeroizing::new(root), Zeroizing::new(passphrase));
        super::wrap_root(&root, &passphrase).map_err(js_err)
    }

    /// `unwrapRoot(file, passphrase)`: the root, or `undefined` when the
    /// passphrase does not open it. The caller wipes what it gets.
    #[wasm_bindgen(js_name = unwrapRoot)]
    pub fn unwrap_root(wrapped: &[u8], passphrase: Vec<u8>) -> Result<Option<Uint8Array>, JsError> {
        let passphrase = Zeroizing::new(passphrase);
        // A `Uint8Array` and not a `Vec`, which the binding would free in this
        // module's memory without wiping.
        super::unwrap_root(wrapped, &passphrase)
            .map(|root| root.map(|root| Uint8Array::from(root.as_slice())))
            .map_err(js_err)
    }

    /// `wrappedRootState(file)`: see [`super::wrapped_root_state`].
    #[wasm_bindgen(js_name = wrappedRootState)]
    #[must_use]
    pub fn wrapped_root_state(wrapped: &[u8]) -> String {
        super::wrapped_root_state(wrapped).to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: [u8; 32] = [7; 32];

    fn wrapped(passphrase: &str) -> Vec<u8> {
        wrap_root(&ROOT, passphrase.as_bytes()).unwrap()
    }

    #[test]
    fn a_wrong_passphrase_is_an_answer_and_not_an_error() {
        let file = wrapped("four words in a row");
        assert_eq!(wrapped_root_state(&file), "whole");
        let opened = unwrap_root(&file, b"four words in a row").unwrap();
        assert_eq!(opened.unwrap().as_slice(), ROOT);
        assert!(unwrap_root(&file, b"three words in a row")
            .unwrap()
            .is_none());
    }

    /// The same word from a keyboard that sends a letter and an accent.
    #[test]
    fn a_passphrase_opens_in_either_unicode_form() {
        let file = wrapped("cre\u{300}me bru\u{302}le\u{301}e");
        assert!(unwrap_root(&file, "cr\u{e8}me br\u{fb}l\u{e9}e".as_bytes())
            .unwrap()
            .is_some());
    }

    /// U+FB2C grows from 3 bytes to 6 and U+1D160 from 4 to 12, the threefold
    /// bound itself.
    #[test]
    fn normalising_never_outgrows_the_buffer_it_reserves() {
        for typed in ["\u{fb2c}", "\u{1d160}", "\u{1d160}\u{1d160}\u{1d160}"] {
            let out = nfc(typed.as_bytes()).unwrap();
            assert!(out.len() > typed.len(), "{typed:?} does not expand");
            assert!(out.len() <= typed.len() * 3);
        }
    }

    #[test]
    fn a_file_that_cannot_be_read_is_an_error_whatever_the_passphrase() {
        let mut newer = wrapped("four words in a row");
        newer[4] = 2;
        for (file, state) in [
            (&newer[..], "newer"),
            (&newer[..20], "newer"),
            (&[], "damaged"),
        ] {
            assert_eq!(wrapped_root_state(file), state);
            unwrap_root(file, b"four words in a row").unwrap_err();
        }
    }

    #[test]
    fn what_cannot_be_wrapped_is_refused_without_saying_what_it_was() {
        let short = wrap_root(&[7; 31], b"secret words").unwrap_err();
        assert!(matches!(short, PassphraseError::BadVaultRoot { len: 31 }));
        let empty = wrap_root(&ROOT, b"").unwrap_err();
        assert!(matches!(
            empty,
            PassphraseError::Wrapped(WrappedRootError::EmptyPassphrase)
        ));
        let not_text = wrap_root(&ROOT, b"secret\xff").unwrap_err();
        assert!(matches!(not_text, PassphraseError::NotUtf8));
        for e in [short, empty, not_text] {
            assert!(!format!("{e} {e:?}").contains("secret"), "{e:?}");
        }
    }
}
