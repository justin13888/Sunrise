//! The same storms, with a relay that keeps something from one member (#1600).
//!
//! Kept from the revocation, that member gives the revoked device no key made after it.
//! Kept from a replacement of the account identity, it makes keys for the old one, and
//! nobody who knows better writes under those.

use super::*;

/// The member that has not heard.
pub(super) struct Deaf {
    device: usize,
    /// The op the relay keeps from it.
    kept_back: Vec<Vec<u8>>,
    /// The keys of the account from before the revocation.
    before: BTreeSet<[u8; 32]>,
    /// How many devices the account had then.
    devices: usize,
    /// Whether it takes the revoked device for a member.
    trusts: bool,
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

    pub(super) const fn trusts(&self) -> bool {
        self.trusts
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
            trusts: true,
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

    /// The founder revokes and everybody hears. Then it replaces the account identity and
    /// hands the next one to no holder of the old, and one member does not hear of that
    /// until the storm is over. That member makes a new key for the Inbox.
    pub(super) async fn replace_unheard(&mut self, first: bool) {
        revoke(self.core(self.account.founder), self.core(self.revoked)).await;
        self.share_meta().await;
        let mut others = self.members();
        others.retain(|d| *d != self.account.founder);
        let device = others[usize::from(first)];
        let founder = self.core(self.account.founder);
        let keep_recovery_code = false;
        let replace = Command::RotateIdentity { keep_recovery_code };
        founder.submit(replace).await.unwrap();
        let kept_back = founder.own_ops("identity.transition").split_off(1);
        assert_eq!(kept_back.len(), 1, "the revocation made the first");
        self.deaf = Some(Deaf {
            device,
            kept_back,
            before: BTreeSet::new(),
            devices: self.account.devices.len(),
            trusts: false,
            hears: true,
        });
        self.share_meta().await;
        let known = all_keys(self.core(device));
        let stream = sunrise_id::EntityRef::new(sunrise_id::EntityKind::Stream, INBOX);
        let rotate = Command::RotateStreamKey { stream };
        self.core(device).submit(rotate).await.unwrap();
        self.outdated = &all_keys(self.core(device)) - &known;
        assert_eq!(self.outdated.len(), 1);
        self.share_meta().await;
        for d in self.members() {
            let holds = !all_keys(self.core(d)).is_disjoint(&self.outdated);
            assert!(holds, "device {d} reads with it");
        }
        self.all_write().await;
        self.nobody_writes_for_the_old_identity().await;
    }

    /// Every member writes, and has read what the others wrote before.
    async fn all_write(&mut self) {
        for d in self.members() {
            self.read(d, usize::MAX).await;
            self.write(d).await;
            self.share_meta().await;
        }
    }

    /// Whoever writes does so under another key, the same one for everybody who heard,
    /// and nobody mints a next one for it.
    pub(super) async fn nobody_writes_for_the_old_identity(&mut self) {
        if self.outdated.is_empty() {
            return;
        }
        self.all_write().await;
        let live: Vec<_> = self.members();
        let live: Vec<_> = live.iter().map(|d| self.core(*d).live_key(INBOX)).collect();
        for key in &live {
            assert!(!self.outdated.contains(&key.unwrap().1), "{live:?}");
            assert_eq!(*key, live[0], "they write under one key");
        }
        self.all_write().await;
        for d in self.members() {
            assert_eq!(self.core(d).live_key(INBOX), live[0], "device {d} minted");
        }
    }

    /// The revoked device sends its certificate again, which asks for every key
    /// it lacks. `deaf` answers with none but those from before the revocation.
    pub(super) async fn asks_the_deaf(&self, deaf: &Deaf) {
        if !deaf.trusts {
            return;
        }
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

async fn weathers_replaced(place: usize, first: bool, steps: &[Step]) {
    let mut storm = Storm::unrevoked(Some(place)).await;
    storm.replace_unheard(first).await;
    // Who knows the old identity alone cannot tell a device that joins now for a member.
    let steps: Vec<Step> = steps
        .iter()
        .map(|step| match step {
            Step::Pair => Step::Day,
            step => *step,
        })
        .collect();
    weathers_in(storm, &steps).await;
}

/// A vault that took its keys with the build before migration 0069 knows what they come
/// after once it is open, and before it applies what that build parked: here the
/// certificate that asks for them.
#[tokio::test]
async fn an_upgraded_vault_reads_what_its_keys_come_after_before_it_answers() {
    let mut storm = Storm::unrevoked(None).await;
    storm.revoke_unheard(false, false).await;
    storm.share_meta().await;
    let deaf = storm.deaf.take().unwrap();
    let revoked = storm.core(storm.revoked).device_id();
    let new = &all_keys(storm.core(storm.account.founder)) - &deaf.before;
    let asked = storm.core(deaf.device);
    asked.forget_sent_to(&revoked);
    asked.as_before_key_statements(&revoked);
    assert!(new.iter().all(|key| !asked.is_early(key)));
    storm.account.restart(deaf.device).await;
    let asked = storm.core(deaf.device);
    for key in &new {
        assert!(asked.is_early(key));
        assert_eq!(asked.sealed_to(key, &revoked), 0);
    }
    let old = deaf.before.iter();
    let answered = old.map(|key| asked.sealed_to(key, &revoked)).sum::<i64>();
    assert_ne!(answered, 0, "the parked certificate was applied");
}

mod orders {
    use super::super::orders::storm;
    use super::{weathers_deaf, weathers_replaced};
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

        /// Nobody who knows that the account identity was replaced writes under a
        /// key that a member made for the old one, and no edit is lost for it.
        #[test]
        fn a_storm_settles_beside_one_with_the_old_identity(
            steps in storm(),
            place in 0..4_usize,
            first in any::<bool>(),
        ) {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(weathers_replaced(place, first, &steps));
        }
    }
}
