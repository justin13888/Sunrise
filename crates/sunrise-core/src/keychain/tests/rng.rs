//! The adapter that hands the injected randomness to the crypto crate.

use super::*;
use rand_core::TryRng as _;

/// Fills with `1, 2, 3, …`, starting over at each call.
#[derive(Debug)]
struct Counting;

impl crate::config::Rng for Counting {
    fn fill_bytes(&self, dest: &mut [u8]) {
        for (byte, n) in dest.iter_mut().zip(1u8..) {
            *byte = n;
        }
    }
}

/// Every way to draw from the adapter draws from the injected source. The
/// crypto crate fills byte arrays today and calls neither integer method, but
/// `rand_core` requires both, and a key made from one that returned a constant
/// would be guessable.
#[test]
fn every_draw_comes_from_the_injected_source() {
    let mut rng = RngAdapter(&Counting);
    assert_eq!(rng.try_next_u32(), Ok(0x0403_0201));
    assert_eq!(rng.try_next_u64(), Ok(0x0807_0605_0403_0201));
    let mut bytes = [0u8; 5];
    rng.try_fill_bytes(&mut bytes).unwrap();
    assert_eq!(bytes, [1, 2, 3, 4, 5]);
}
