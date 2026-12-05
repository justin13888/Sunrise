//! The recipient's side of a share, driven through two vaults: the owner's
//! writes the grant, the recipient's opens and accepts it. The relay's two
//! calls are handed in, so each answer it can give is one test.

use std::sync::atomic::{AtomicBool, Ordering};

use sunrise_core::Command;
use sunrise_domain::StreamDraft;

use super::*;

async fn vault(dir: &tempfile::TempDir, root: u8) -> Arc<SunriseCore> {
    SunriseCore::open(
        dir.path().to_string_lossy().into_owned(),
        vec![root; 32],
        "test".into(),
        None,
    )
    .await
    .expect("vault opens")
}

/// An owner with a Stream named "Garden", a recipient, and a third account.
struct Accounts {
    _dirs: [tempfile::TempDir; 3],
    owner: Arc<SunriseCore>,
    recipient: Arc<SunriseCore>,
    other: Arc<SunriseCore>,
    stream: EntityRef,
}

async fn accounts() -> Accounts {
    let dirs = [(); 3].map(|()| tempfile::tempdir().expect("tempdir"));
    let owner = vault(&dirs[0], 1).await;
    let recipient = vault(&dirs[1], 2).await;
    let other = vault(&dirs[2], 3).await;
    let stream = owner
        .inner
        .submit(Command::CreateStream(StreamDraft {
            name: "Garden".into(),
            ..Default::default()
        }))
        .await
        .expect("stream")
        .entity;
    Accounts {
        _dirs: dirs,
        owner,
        recipient,
        other,
        stream,
    }
}

impl Accounts {
    /// A link sharing the owner's Stream with `to`, until `expires_at_ms`.
    fn link_to(&self, to: &SunriseCore, expires_at_ms: Option<u64>) -> ShareLink {
        let grant = self
            .owner
            .inner
            .share_stream(
                self.stream,
                &to.inner.identity_signing_pub(),
                to.inner.identity_dh_pub(),
                expires_at_ms,
            )
            .expect("share");
        ShareLink::new([0xc1; 32], self.owner.inner.identity_signing_pub(), grant).expect("link")
    }

    fn link(&self) -> ShareLink {
        self.link_to(&self.recipient, None)
    }

    fn granter(&self) -> String {
        hex16(&self.owner.inner.identity_id())
    }
}

fn relay_grant(stream: EntityRef) -> ViewerGrant {
    ViewerGrant {
        grant_id: [0x9e; 16],
        stream_id: *stream.bytes(),
        expires_at_ms: None,
        created_ms: 1,
        claimed_ms: Some(2),
    }
}

/// A withdrawal that must not be asked for.
fn never_withdraw(_: [u8; 16]) -> std::future::Ready<Result<(), GrantError>> {
    panic!("nothing was claimed for another Stream, so nothing is withdrawn")
}

#[tokio::test]
async fn a_link_opens_for_its_recipient_with_the_stream_and_the_granter() {
    let a = accounts().await;
    let ends = a.owner.inner.now_ms() + 86_400_000;
    let link = a.link_to(&a.recipient, Some(ends));
    let opened = a.recipient.open_share_link(link.to_token()).unwrap();
    let ShareOpening::Offered { offer } = opened else {
        panic!("offered, got {opened:?}");
    };
    assert_eq!(offer.stream, a.stream);
    assert_eq!(offer.granter_identity_id, a.granter());
    assert_eq!(offer.name, "Garden");
    assert!(!offer.color.is_empty());
    assert_eq!(offer.expires_at_ms, Some(ends));
    // Opening writes nothing.
    assert!(a.recipient.shared_streams().unwrap().is_empty());
}

#[tokio::test]
async fn a_link_for_another_account_or_none_at_all_is_refused_by_name() {
    let a = accounts().await;
    let refused = |r| ShareOpening::Refused { refusal: r };
    assert_eq!(
        a.other.open_share_link(a.link().to_token()).unwrap(),
        refused(ShareRefusal::OtherRecipient)
    );
    assert_eq!(
        a.recipient.open_share_link("not-a-token".into()).unwrap(),
        refused(ShareRefusal::NotALink)
    );
    // A grant checked under any key but its granter's is a forgery.
    let link = a.link();
    let forged = ShareLink::new(
        *link.claim_token(),
        a.other.inner.identity_signing_pub(),
        link.grant_bytes().to_vec(),
    )
    .unwrap();
    assert_eq!(
        a.recipient.open_share_link(forged.to_token()).unwrap(),
        refused(ShareRefusal::BadSignature)
    );
}

#[test]
fn every_open_failure_the_person_can_act_on_is_a_refusal() {
    let grant = |e| CoreError::Keychain(KeychainError::ShareGrant(e));
    assert_eq!(
        open_refusal(CoreError::Keychain(KeychainError::IdentitySecretAbsent)).unwrap(),
        ShareRefusal::NoIdentityKey
    );
    // An owner cannot write a grant that has already ended, so the one a
    // recipient opens late is met here rather than through two vaults.
    assert_eq!(
        open_refusal(grant(ShareGrantError::Expired)).unwrap(),
        ShareRefusal::Expired
    );
    assert_eq!(
        open_refusal(grant(ShareGrantError::Open)).unwrap(),
        ShareRefusal::Unopenable {
            detail: ShareGrantError::Open.to_string()
        }
    );
    assert!(matches!(
        open_refusal(CoreError::Closed),
        Err(BindingError::Core(_))
    ));
}

#[tokio::test]
async fn accepting_claims_the_grant_holds_the_key_and_lists_the_stream() {
    let a = accounts().await;
    let link = a.link();
    let accepted = accept_through(
        &a.recipient.inner,
        &link,
        std::future::ready(Ok(relay_grant(a.stream))),
        never_withdraw,
    )
    .await
    .unwrap();
    let ShareAcceptance::Accepted { offer, relay_grant } = accepted else {
        panic!("accepted, got {accepted:?}");
    };
    assert_eq!(offer.stream, a.stream);
    assert_eq!(relay_grant, hex16(&[0x9e; 16]));

    let listed = a.recipient.shared_streams().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].stream, a.stream);
    assert_eq!(listed[0].granter_identity_id, a.granter());
    assert_eq!(listed[0].name, "Garden");
    assert!(listed[0].readable);
    assert!(a.owner.shared_streams().unwrap().is_empty());
}

#[tokio::test]
async fn a_link_that_does_not_open_sends_nothing_to_the_relay() {
    let a = accounts().await;
    let claimed = AtomicBool::new(false);
    let claim = async {
        claimed.store(true, Ordering::SeqCst);
        Ok(relay_grant(a.stream))
    };
    let outcome = accept_through(&a.other.inner, &a.link(), claim, never_withdraw)
        .await
        .unwrap();
    assert_eq!(
        outcome,
        ShareAcceptance::Refused {
            refusal: ShareRefusal::OtherRecipient
        }
    );
    assert!(!claimed.load(Ordering::SeqCst), "the claim was sent");
    assert!(a.other.shared_streams().unwrap().is_empty());
}

#[tokio::test]
async fn a_relay_grant_for_another_stream_is_withdrawn_and_nothing_is_held() {
    let a = accounts().await;
    let elsewhere = EntityRef::new(EntityKind::Stream, [0x77; 16]);
    let withdrew = std::sync::Mutex::new(None);
    let outcome = accept_through(
        &a.recipient.inner,
        &a.link(),
        std::future::ready(Ok(relay_grant(elsewhere))),
        |grant| {
            *withdrew.lock().unwrap() = Some(grant);
            std::future::ready(Ok(()))
        },
    )
    .await
    .unwrap();
    assert_eq!(
        outcome,
        ShareAcceptance::Refused {
            refusal: ShareRefusal::Mismatch
        }
    );
    assert_eq!(*withdrew.lock().unwrap(), Some([0x9e; 16]));
    assert!(a.recipient.shared_streams().unwrap().is_empty());

    // Gone already at the relay is as good as withdrawn.
    let gone = accept_through(
        &a.recipient.inner,
        &a.link(),
        std::future::ready(Ok(relay_grant(elsewhere))),
        |_| std::future::ready(Err(GrantError::NotHeld)),
    )
    .await
    .unwrap();
    assert_eq!(
        gone,
        ShareAcceptance::Refused {
            refusal: ShareRefusal::Mismatch
        }
    );

    // A withdrawal the relay refused leaves the grant held, and says so.
    let held = accept_through(
        &a.recipient.inner,
        &a.link(),
        std::future::ready(Ok(relay_grant(elsewhere))),
        |_| std::future::ready(Err(GrantError::Relay("unreachable".into()))),
    )
    .await
    .unwrap();
    let ShareAcceptance::Refused {
        refusal: ShareRefusal::MismatchHeld { grant, detail },
    } = held
    else {
        panic!("mismatch held, got {held:?}");
    };
    assert_eq!(grant, hex16(&[0x9e; 16]));
    assert!(detail.contains("unreachable"), "{detail}");
    assert!(a.recipient.shared_streams().unwrap().is_empty());
}

#[tokio::test]
async fn a_claim_the_relay_does_not_hold_is_a_refusal_and_any_other_is_an_error() {
    let a = accounts().await;
    let not_held = accept_through(
        &a.recipient.inner,
        &a.link(),
        std::future::ready(Err(GrantError::NotHeld)),
        never_withdraw,
    )
    .await
    .unwrap();
    assert_eq!(
        not_held,
        ShareAcceptance::Refused {
            refusal: ShareRefusal::NotHeld
        }
    );
    let failed = accept_through(
        &a.recipient.inner,
        &a.link(),
        std::future::ready(Err(GrantError::Relay("unreachable".into()))),
        never_withdraw,
    )
    .await;
    assert!(matches!(failed, Err(BindingError::Relay(_))), "{failed:?}");
    assert!(a.recipient.shared_streams().unwrap().is_empty());
}

#[tokio::test]
async fn the_exports_check_the_link_and_the_relay_before_sending_anything() {
    let a = accounts().await;
    let not_a_link = a
        .recipient
        .accept_share_link(
            "not-a-token".into(),
            "https://relay.example".into(),
            "bearer".into(),
            "device".into(),
        )
        .await
        .unwrap();
    assert_eq!(
        not_a_link,
        ShareAcceptance::Refused {
            refusal: ShareRefusal::NotALink
        }
    );
    let insecure = a
        .recipient
        .accept_share_link(
            a.link().to_token(),
            "http://relay.example".into(),
            "bearer".into(),
            "device".into(),
        )
        .await;
    assert!(
        matches!(insecure, Err(BindingError::Relay(_))),
        "{insecure:?}"
    );

    // Declining what is not held sends nothing and drops nothing.
    let declined = a
        .recipient
        .decline_shared_stream(
            a.granter(),
            a.stream,
            "http://relay.example".into(),
            "bearer".into(),
            "device".into(),
        )
        .await
        .unwrap();
    assert!(!declined);
    let bad = a
        .recipient
        .decline_shared_stream(
            "zz".into(),
            a.stream,
            "https://relay.example".into(),
            "bearer".into(),
            "device".into(),
        )
        .await;
    assert!(
        matches!(bad, Err(BindingError::BadFixedBytes { .. })),
        "{bad:?}"
    );
}

/// The recipient accepts the share at two epochs, through relay grants
/// `0x9e` and `0x9f`, so the held share records both: the owner revokes and
/// shares again between the two, which rotates the Stream key.
async fn held_twice(a: &Accounts) -> Vec<[u8; 16]> {
    for id in [0x9e, 0x9f] {
        if id == 0x9f {
            a.owner
                .inner
                .revoke_share(a.stream, a.recipient.inner.identity_id())
                .expect("revoke rotates the key");
        }
        let grant = ViewerGrant {
            grant_id: [id; 16],
            ..relay_grant(a.stream)
        };
        let accepted = accept_through(
            &a.recipient.inner,
            &a.link(),
            std::future::ready(Ok(grant)),
            never_withdraw,
        )
        .await
        .unwrap();
        assert!(matches!(accepted, ShareAcceptance::Accepted { .. }));
    }
    let held = a.recipient.inner.held_shares().unwrap();
    assert_eq!(held.len(), 1);
    held[0].relay_grant_ids.clone()
}

#[tokio::test]
async fn declining_withdraws_every_relay_grant_and_then_drops_the_key() {
    let a = accounts().await;
    let grants = held_twice(&a).await;
    assert_eq!(grants, vec![[0x9e; 16], [0x9f; 16]]);
    let withdrew = std::sync::Mutex::new(Vec::new());
    let declined = decline_through(
        &a.recipient.inner,
        a.owner.inner.identity_id(),
        *a.stream.bytes(),
        grants,
        |grant| {
            withdrew.lock().unwrap().push(grant);
            // One the relay already let go of settles like one it withdraws.
            std::future::ready(if grant == [0x9e; 16] {
                Err(GrantError::NotHeld)
            } else {
                Ok(())
            })
        },
    )
    .await
    .unwrap();
    assert!(declined);
    assert_eq!(*withdrew.lock().unwrap(), vec![[0x9e; 16], [0x9f; 16]]);
    assert!(a.recipient.shared_streams().unwrap().is_empty());
    assert!(a.recipient.inner.held_shares().unwrap().is_empty());
}

#[tokio::test]
async fn a_refused_withdrawal_keeps_the_share_for_a_retry() {
    let a = accounts().await;
    let grants = held_twice(&a).await;
    let withdrew = std::sync::Mutex::new(Vec::new());
    let refused = decline_through(
        &a.recipient.inner,
        a.owner.inner.identity_id(),
        *a.stream.bytes(),
        grants.clone(),
        |grant| {
            withdrew.lock().unwrap().push(grant);
            std::future::ready(Err(GrantError::Relay("unreachable".into())))
        },
    )
    .await;
    assert!(
        matches!(&refused, Err(BindingError::Relay(why)) if why.contains("unreachable")),
        "{refused:?}"
    );
    assert_eq!(
        *withdrew.lock().unwrap(),
        vec![[0x9e; 16]],
        "nothing past the first refusal is sent"
    );
    let listed = a.recipient.shared_streams().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].stream, a.stream);
    let held = a.recipient.inner.held_shares().unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].relay_grant_ids, grants);
}

#[test]
fn a_grant_the_relay_no_longer_holds_is_as_good_as_withdrawn() {
    assert!(withdrawal_settled(&Ok(())));
    assert!(withdrawal_settled(&Err(GrantError::NotHeld)));
    assert!(!withdrawal_settled(&Err(GrantError::Relay("x".into()))));
}
