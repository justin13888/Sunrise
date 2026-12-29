//! The same storms, with a relay that keeps the revocation from one member
//! (#1600). That member gives the revoked device no key made after it.

use super::*;

/// The member that has not heard of the revocation.
pub(super) struct Deaf {
    device: usize,
    /// The op the relay keeps from it.
    kept_back: Vec<Vec<u8>>,
    /// The keys of the account from before the revocation.
    before: BTreeSet<[u8; 32]>,
    /// How many devices the account had then.
    devices: usize,
    /// Whether the relay gives it the op when the storm is over.
    hears: bool,
}

impl Deaf {
    /// What `reader` does not get.
    pub(super) fn kept_from(&self, reader: usize) -> &[Vec<u8>] {
        if reader == self.device {
            &self.kept_back
        } else {
            &[]
        }
    }

    pub(super) const fn hears(&self) -> bool {
        self.hears
    }
}

impl Storm {
    /// One of the two members that did not found the account revokes, and the
    /// other never hears of it. The founder does, and makes new keys. It is not
    /// the one that revokes: a member with a hole in the log of a key's maker
    /// passes that key on to nobody, whatever the key names.
    pub(super) async fn revoke_unheard(&mut self, first: bool, hears: bool) {
        let mut others = self.members();
        others.retain(|d| *d != self.account.founder);
        if first {
            others.reverse();
        }
        let (by, device) = (others[0], others[1]);
        let before = all_keys(self.core(by));
        revoke(self.core(by), self.core(self.revoked)).await;
        let kept_back = self.core(by).own_ops("device.revoke");
        assert_eq!(kept_back.len(), 1);
        self.deaf = Some(Deaf {
            device,
            kept_back,
            before,
            devices: self.account.devices.len(),
            hears,
        });
        self.share_meta().await;
        for stream in [META_STREAM, INBOX] {
            let stream = sunrise_id::EntityRef::new(sunrise_id::EntityKind::Stream, stream);
            let rotate = Command::RotateStreamKey { stream };
            let founder = self.core(self.account.founder);
            founder.submit(rotate).await.unwrap();
        }
    }

    /// The revoked device sends its certificate again, which asks for every key
    /// it lacks. `deaf` answers with none but those from before the revocation.
    pub(super) async fn asks_the_deaf(&self, deaf: &Deaf) {
        let (revoked, asked) = (self.core(self.revoked), self.core(deaf.device));
        // What it sent before the revocation is not taken for an answer.
        asked.forget_sent_to(&revoked.device_id());
        revoked.republish_cert();
        read_all_meta(revoked, asked, &[]).await;
        let joined = self.account.devices.len() > deaf.devices;
        let mut new = 0;
        for key in all_keys(self.core(self.account.founder)) {
            let sealed = asked.sealed_to(&key, &revoked.device_id());
            if !deaf.before.contains(&key) {
                new += sealed;
            } else if sealed == 0 {
                // A device that joined was sent the old keys as well, by members
                // that name the revocation. `deaf` then holds those back too.
                assert!(asked.is_early(&key), "it kept an old key back for nothing");
                assert!(joined, "it did not answer the certificate");
            }
        }
        assert_eq!(new, 0, "new keys for the revoked device");
    }
}

async fn weathers_deaf(place: usize, first: bool, hears: bool, steps: &[Step]) {
    let mut storm = Storm::unrevoked(Some(place)).await;
    storm.revoke_unheard(first, hears).await;
    storm.share_meta().await;
    weathers_in(storm, steps).await;
}

mod orders {
    use super::super::orders::storm;
    use super::weathers_deaf;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: sunrise_test_seed::proptest_cases(8),
            failure_persistence: Some(Box::new(
                proptest::test_runner::FileFailurePersistence::Direct(
                    "proptest-regressions/tests/repair_storm_deaf.txt",
                ),
            )),
            rng_seed: sunrise_test_seed::proptest_rng_seed(),
            ..ProptestConfig::default()
        })]

        /// A member that hears of the revocation late, or never, loses no op
        /// for it, and gives the revoked device no new key meanwhile.
        #[test]
        fn a_storm_settles_beside_one_that_has_not_heard(
            steps in storm(),
            place in 0..4_usize,
            first in any::<bool>(),
            hears in any::<bool>(),
        ) {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(weathers_deaf(place, first, hears, &steps));
        }
    }
}
