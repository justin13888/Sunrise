//! Whose an op is, read from the op and a device's public key.
//!
//! An op envelope names the device that wrote it in the clear, and the relay
//! files it by that name. The name is a claim. Two things here check it, and
//! neither needs a key the relay may not have:
//!
//! - a device's id is derived from its signing key ([`device_id_of`]), so the
//!   key a request is signed with says which device's ops it may carry;
//! - the envelope carries its writer's signature ([`signed_by`]), so with the
//!   writer's public key an op in the log can be told from a forged one,
//!   however it got there.
//!
//! Both are restated from `sunrise-crypto`, which this crate does not name as a
//! dependency because the vault's secret keys are in it. The tests hold the
//! first to the shared vectors, and `sunrise-e2e` the second to real devices.

use std::collections::HashMap;

use base64::Engine as _;
use ed25519_dalek::{Signature, Verifier as _, VerifyingKey};
use sunrise_cbor::MAGIC_LEN;
use sunrise_wire_protocol::{decode_frame, OpBatchPayload};

/// Field id of `sig` in the envelope CDDL: the one field it does not cover.
const FIELD_SIG: i128 = 11;

/// The bytes of a base64url no-pad Ed25519 public key.
pub(crate) fn key_bytes(b64: &str) -> Option<[u8; 32]> {
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(b64.trim());
    raw.ok()?.try_into().ok()
}

/// The id of the device that signs with `key`, inside every vault.
pub(crate) fn device_id_of(key: &[u8; 32]) -> [u8; 16] {
    let mut hasher = blake3::Hasher::new_derive_key("sunrise.device_id.v1");
    hasher.update(key);
    let mut id = [0; 16];
    hasher.finalize_xof().fill(&mut id);
    id
}

/// Each device's signing key by the id it writes ops under, from the base64url
/// keys the devices of an account are registered with.
pub(crate) fn keys_by_id(
    device_pubs: impl IntoIterator<Item = String>,
) -> HashMap<[u8; 16], [u8; 32]> {
    let keys = device_pubs.into_iter().filter_map(|b64| key_bytes(&b64));
    keys.map(|key| (device_id_of(&key), key)).collect()
}

/// Whether `op`, an encoded envelope, carries the signature of `key`.
fn signed_by(op: &[u8], key: &[u8; 32]) -> bool {
    use ciborium::value::Value;
    let Some(mut body) = op.get(MAGIC_LEN..) else {
        return false;
    };
    let Ok(Value::Map(mut fields)) = sunrise_cbor::decode_value(&mut body) else {
        return false;
    };
    let is_sig =
        |(id, _): &(Value, Value)| matches!(id, Value::Integer(id) if i128::from(*id) == FIELD_SIG);
    let Some(at) = fields.iter().position(is_sig) else {
        return false;
    };
    let (_, sig) = fields.remove(at);
    let sig = sig.as_bytes().and_then(|b| Signature::from_slice(b).ok());
    let mut signed = Vec::new();
    let (Some(sig), Ok(()), Ok(key)) = (
        sig,
        ciborium::ser::into_writer(&Value::Map(fields), &mut signed),
        VerifyingKey::from_bytes(key),
    ) else {
        return false;
    };
    let mut input = b"sunrise.op_envelope.v1".to_vec();
    input.extend_from_slice(blake3::hash(&signed).as_bytes());
    key.verify(&input, &sig).is_ok()
}

/// Whether `frame`, one of `stream`'s in the log, holds an op above `seq` that
/// the device signing with `key` wrote.
pub(crate) fn frame_has_op_above(
    frame: &[u8],
    stream: &[u8; 16],
    key: &[u8; 32],
    seq: u64,
) -> bool {
    let Ok((_, payload)) = decode_frame(frame) else {
        return false;
    };
    let Ok(batch) = OpBatchPayload::decode(&payload) else {
        return false;
    };
    let writer = device_id_of(key);
    batch.ops.iter().any(|op| {
        sunrise_cbor::decode_envelope_header(op).is_ok_and(|head| {
            head.device_id == writer && head.stream_id == *stream && head.seq > seq
        }) && signed_by(op, key)
    })
}

/// How far `frame`, one of `stream`'s that retention is about to delete, takes
/// the ops of the device signing with `key`: the highest number that device
/// signed, or `None` where it signed none of them.
///
/// `claimed` is what the frame was filed under for that device, and is the
/// answer where the frame cannot be read: it may have held honest ops, and
/// whoever lacks them must be told. `bad` is raised by the signatures that did
/// not hold, each of which cost a check.
pub(crate) fn signed_through(
    frame: &[u8],
    stream: &[u8; 16],
    key: &[u8; 32],
    claimed: u64,
    bad: &mut u64,
) -> Option<u64> {
    let batch = decode_frame(frame).map(|(_, payload)| OpBatchPayload::decode(&payload));
    let Ok(Ok(batch)) = batch else {
        return Some(claimed);
    };
    let writer = device_id_of(key);
    let mut named: Vec<(u64, &Vec<u8>)> = batch
        .ops
        .iter()
        .filter_map(|op| {
            let head = sunrise_cbor::decode_envelope_header(op).ok()?;
            (head.device_id == writer && head.stream_id == *stream).then_some((head.seq, op))
        })
        .collect();
    // The highest first, so that an honest frame costs one check.
    named.sort_unstable_by_key(|(seq, _)| std::cmp::Reverse(*seq));
    let signed = named.into_iter().find(|(_, op)| {
        let good = signed_by(op, key);
        *bad += u64::from(!good);
        good
    });
    signed.map(|(seq, _)| seq)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ciborium::value::Value;
    use ed25519_dalek::{Signer as _, SigningKey};
    use sunrise_cbor::version::ENVELOPE_FORMAT_V;
    use sunrise_cbor::{write_prefix, MagicKind};
    use sunrise_wire_protocol::{encode_frame, FrameFlags, MsgKind};

    const STREAM: [u8; 16] = [3; 16];

    /// An op of `stream` that says it is `device`'s `seq`th, signed by `key`,
    /// with a field no build knows.
    pub(crate) fn op(stream: [u8; 16], device: [u8; 16], seq: u64, key: &SigningKey) -> Vec<u8> {
        let int = |n: u64| Value::Integer(n.into());
        let mut fields = vec![
            (int(1), int(ENVELOPE_FORMAT_V.into())),
            (int(2), Value::Bytes(stream.to_vec())),
            (int(3), Value::Bytes(device.to_vec())),
            (int(4), int(seq)),
            (int(10), Value::Bytes(vec![1; 32])),
            (int(23), Value::Text("later".into())),
        ];
        let mut unsigned = Vec::new();
        ciborium::ser::into_writer(&Value::Map(fields.clone()), &mut unsigned).unwrap();
        let mut input = b"sunrise.op_envelope.v1".to_vec();
        input.extend_from_slice(blake3::hash(&unsigned).as_bytes());
        let sig = key.sign(&input).to_bytes().to_vec();
        fields.insert(5, (int(11), Value::Bytes(sig)));
        let mut out = vec![0; MAGIC_LEN];
        write_prefix(&mut out, MagicKind::OpEnvelope, ENVELOPE_FORMAT_V);
        ciborium::ser::into_writer(&Value::Map(fields), &mut out).unwrap();
        out
    }

    /// `ops` as the log keeps them.
    pub(crate) fn frame(stream: [u8; 16], ops: Vec<Vec<u8>>) -> Vec<u8> {
        let batch = OpBatchPayload {
            ops,
            batch_id: 1,
            stream_id: stream,
        };
        encode_frame(
            MsgKind::OpBatch,
            FrameFlags::EMPTY,
            &batch.encode().unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn a_devices_id_is_the_one_its_vault_gives_it() {
        for v in sunrise_crypto_test_vectors::DEVICE_ID_VECTORS {
            assert_eq!(device_id_of(&v.d_s_pub), v.device_id);
        }
    }

    #[test]
    fn only_an_op_its_writer_signed_counts() {
        let (key, other) = (
            SigningKey::from_bytes(&[1; 32]),
            SigningKey::from_bytes(&[2; 32]),
        );
        let public = key.verifying_key().to_bytes();
        let writer = device_id_of(&public);
        let has = |op: Vec<u8>, seq| {
            let junk = b"not an envelope".to_vec();
            frame_has_op_above(&frame(STREAM, vec![junk, op]), &STREAM, &public, seq)
        };
        assert!(has(op(STREAM, writer, 7, &key), 6));
        assert!(!has(op(STREAM, writer, 7, &key), 7));
        assert!(!has(op(STREAM, writer, 7, &other), 0), "forged");
        assert!(!has(op(STREAM, [9; 16], 7, &key), 0), "of another device");
        assert!(!has(op([4; 16], writer, 7, &key), 0), "of another stream");
        let mut changed = op(STREAM, writer, 7, &key);
        let at = changed.windows(16).position(|w| w == writer).unwrap();
        // The byte after the writer's id is the key of `seq`, and then `seq`.
        changed[at + 17] = 8;
        assert!(!has(changed, 0), "signed as the seventh, and says eighth");
        assert!(!frame_has_op_above(b"op", &STREAM, &public, 0));
    }
}
