//! The list of holders a `key_envelope` carries: who gets recorded, and what a
//! flood of it costs (ADR-0041 §Decision 4).

use super::*;

/// The devices `n` has recorded as holding `key`.
fn recorded(n: &Node, stream: [u8; 16], epoch: u32, key: &StreamKey) -> Vec<[u8; 16]> {
    let mut stmt =
        n.db.conn()
            .prepare(
                "SELECT DISTINCT holder_device_id FROM stream_key_holders
                 WHERE stream_id = ? AND epoch = ? AND key_id = ? ORDER BY 1",
            )
            .unwrap();
    stmt.query_map(params![&stream[..], epoch, &stream_key_id(key)[..]], |r| {
        r.get::<_, Vec<u8>>(0)
    })
    .unwrap()
    .map(|id| to16(&id.unwrap()).unwrap())
    .collect()
}

/// `count` device ids nobody has, which sort before any real one.
pub(super) fn made_up(count: u16) -> Vec<KeyHolder> {
    (0..count)
        .map(|i| {
            let mut device_id = [0; 16];
            device_id[14..].copy_from_slice(&i.to_be_bytes());
            KeyHolder { device_id }
        })
        .collect()
}

/// **A flood of made-up holders does not hide the one that matters** (D5).
/// Nobody has heard that R is revoked. R plants a key with the founder, naming
/// as many holders as an envelope may, all sorting before R. The founder hands
/// the key to a new device, which is told R holds it and records nobody it has
/// never seen a certificate of. Once the new device hears, it does not write
/// under the key.
#[test]
fn made_up_holders_neither_get_recorded_nor_hide_the_planter() {
    for count in [64, 5_000] {
        let mut n = account(4);
        let r_id = n[R].id();
        n[A].revoke(r_id);
        let planted = StreamKey::from_bytes([9; 32]);
        let at = (PRIVATE_DOMAIN_BYTES, 30);
        let (r, founder) = two(&mut n, R, FOUNDER);
        plant_naming(r, founder, at, &planted, made_up(count));
        assert_eq!(recorded(founder, at.0, at.1, &planted), [r_id]);

        let j = joiner(&mut n[A], 9);
        n.push(j);
        let new = n.len() - 1;
        let (founder, j) = two(&mut n, FOUNDER, new);
        trust(&founder.e, &mut founder.db, &j.e);
        trust(&j.e, &mut j.db, &founder.e);
        let (r, j) = two(&mut n, R, new);
        trust(&j.e, &mut j.db, &r.e);
        let (founder, j) = two(&mut n, FOUNDER, new);
        deliver(&founder.e, &founder.db, &j.e, &mut j.db, true);
        let mut want = vec![r_id, founder.id()];
        want.sort_unstable();
        assert_eq!(recorded(j, at.0, at.1, &planted), want);

        settle_with(&mut n, false);
        assert_ne!(writes_under(&mut n[new], at.0).1, planted);
    }
}

/// **A holder with no certificate here is not recorded**, and an envelope
/// repeated with another list adds no row for it.
#[test]
fn a_key_has_at_most_one_row_for_each_device() {
    let mut n = account(4);
    let key = StreamKey::from_bytes([9; 32]);
    let at = (PRIVATE_DOMAIN_BYTES, 3);
    let real: Vec<KeyHolder> = n.iter().map(|d| KeyHolder { device_id: d.id() }).collect();
    for start in 0..4u16 {
        let mut held_by = real.clone();
        held_by.extend(made_up(500).into_iter().skip(usize::from(start) * 100));
        let (r, a) = two(&mut n, R, A);
        plant_naming(r, a, at, &key, held_by);
    }
    // Not A itself: that it holds the key says nothing about who else does.
    let a = n[A].id();
    let mut want: Vec<[u8; 16]> = real.iter().map(|h| h.device_id).collect();
    want.retain(|id| *id != a);
    want.sort_unstable();
    assert_eq!(recorded(&n[A], at.0, at.1, &key), want);
}
