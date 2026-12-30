//! What a sponsor says of the Stream keys it grants (issue #1614, ADR-0041
//! §Decision 4).
//!
//! A `key_envelope` names the revocations its key comes after and the account
//! identity it goes with. A device that lacks one of them then does not hand the
//! key to somebody it cannot know was removed. A grant hands over keys as well, so
//! it says the same of each.
//!
//! ```cddl
//! KeyStatements = {
//!     1: bstr .size 16,          ; the sponsor's device id
//!   ? 2: [ + KeyStatement ],     ; omitted when the sponsor lacks nothing
//!   ? 3: { + bstr .size 16 => Keys },  ; those it has from a device's key bundle
//! }
//! KeyStatement = [
//!     Keys,
//!     [ * [ bstr .size 16,                   ; the revoked device
//!           bstr .size 16,                   ; who revoked it, or zeroes
//!           uint, uint,                      ; the revocation's own time
//!           bool ] ],                        ; the account identity signed it
//!     [ * [ bstr .size 16,                   ; an account identity
//!           bstr .size 16 / null ] ],        ; who made the keys, where known
//! ]
//! Keys = { + bstr .size 16 => [ + uint ] }   ; stream_id => epochs
//! ```
//!
//! A key no statement names goes with the identity the offer named, and comes
//! after no revocation the sponsor lacks. Of one from a key bundle the sponsor can say
//! neither, unless a statement names it too, because a bundle does not.

use std::collections::{BTreeMap, BTreeSet};

use ciborium::value::{Integer, Value};

use crate::codec::{arr16, int};
use crate::error::PairingPayloadError;

/// The most revocations one [`KeyStatement`] names after [`KeyStatements::merged`],
/// as many as one `key_envelope` names.
pub const MAX_TOLD_REVOCATIONS: usize = 64;

/// The most identities one [`KeyStatement`] names after [`KeyStatements::merged`].
pub const MAX_TOLD_IDENTITIES: usize = 16;

/// Keys of a grant, by Stream and epoch. It has one key at each.
pub type GrantedKeys = BTreeMap<[u8; 16], BTreeSet<u32>>;

/// What a sponsor says of the keys in its grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyStatements {
    /// The sponsor. What it says is believed while the joiner has not cut it off.
    pub named_by: [u8; 16],
    /// What it was told of some of the keys and lacks itself.
    pub told: Vec<KeyStatement>,
    /// The keys it has from a key bundle alone, by the device that published it. That
    /// device knows what they come after, and the sponsor does not.
    pub bundled: BTreeMap<[u8; 16], GrantedKeys>,
}

/// What a sponsor was told of `keys` and lacks itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyStatement {
    /// The keys.
    pub keys: GrantedKeys,
    /// The revocations the keys come after.
    pub after: Vec<ToldRevocation>,
    /// The account identities the keys go with.
    pub goes_with: Vec<ToldIdentity>,
}

/// A revocation a key comes after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToldRevocation {
    /// The device it cut off.
    pub device_id: [u8; 16],
    /// Who made it, or sixteen zero bytes where nobody can be named.
    pub revoked_by: [u8; 16],
    /// Its time, in milliseconds.
    pub hlc_ms: u64,
    /// The logical part of its time.
    pub hlc_logical: u32,
    /// Whether the account identity signed it.
    pub by_identity: bool,
}

/// An account identity a key goes with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToldIdentity {
    /// The identity, or sixteen zero bytes for one the key's maker had not moved to.
    pub identity_id: [u8; 16],
    /// Who made the key, which tells what the zero bytes stand for.
    pub made_by: Option<[u8; 16]>,
}

/// `items` in an order that names every device once before any device twice.
fn each_once_first(items: Vec<ToldRevocation>) -> Vec<ToldRevocation> {
    let mut seen: BTreeMap<[u8; 16], usize> = BTreeMap::new();
    let mut ranked: Vec<(usize, ToldRevocation)> = items
        .into_iter()
        .map(|r| {
            let nth = seen.entry(r.device_id).or_default();
            *nth += 1;
            (*nth, r)
        })
        .collect();
    ranked.sort_by_key(|(nth, _)| *nth);
    ranked.into_iter().map(|(_, r)| r).collect()
}

impl KeyStatements {
    /// Everything said of any key said of all of them, which takes far less room.
    ///
    /// A member can have a sponsor told something else of each key, until what is
    /// said outgrows the message and nothing can be paired. Saying more of a key
    /// than was heard only keeps it back for longer. Leaving something out could
    /// hand it on, so what the caps drop is a second word on a device before the
    /// only one.
    #[must_use]
    pub fn merged(&self) -> Self {
        let mut all = KeyStatement::default();
        for one in &self.told {
            for (stream, epochs) in &one.keys {
                all.keys.entry(*stream).or_default().extend(epochs);
            }
            for r in &one.after {
                if !all.after.contains(r) {
                    all.after.push(*r);
                }
            }
            for i in &one.goes_with {
                if !all.goes_with.contains(i) {
                    all.goes_with.push(*i);
                }
            }
        }
        all.after = each_once_first(all.after);
        all.after.truncate(MAX_TOLD_REVOCATIONS);
        all.goes_with.truncate(MAX_TOLD_IDENTITIES);
        Self {
            named_by: self.named_by,
            told: if all.keys.is_empty() {
                Vec::new()
            } else {
                vec![all]
            },
            bundled: self.bundled.clone(),
        }
    }

    /// The device whose key bundle the sponsor has the key at `(stream, epoch)` from.
    #[must_use]
    pub fn publisher_of(&self, stream: &[u8; 16], epoch: u32) -> Option<[u8; 16]> {
        let has = |keys: &GrantedKeys| keys.get(stream).is_some_and(|e| e.contains(&epoch));
        let of = self.bundled.iter().find(|(_, keys)| has(keys));
        of.map(|(publisher, _)| *publisher)
    }

    pub(crate) fn to_value(&self) -> Value {
        let bytes = |b: &[u8; 16]| Value::Bytes(b.to_vec());
        let uint = |n: u64| Value::Integer(Integer::from(n));
        let keys_of = |keys: &GrantedKeys| {
            let keys = keys.iter().map(|(stream, epochs)| {
                let epochs = epochs.iter().map(|e| uint(u64::from(*e))).collect();
                (bytes(stream), Value::Array(epochs))
            });
            Value::Map(keys.collect())
        };
        let told = self.told.iter().map(|one| {
            let after = one.after.iter().map(|r| {
                Value::Array(vec![
                    bytes(&r.device_id),
                    bytes(&r.revoked_by),
                    uint(r.hlc_ms),
                    uint(u64::from(r.hlc_logical)),
                    Value::Bool(r.by_identity),
                ])
            });
            let goes_with = one.goes_with.iter().map(|i| {
                let made_by = i.made_by.as_ref().map_or(Value::Null, bytes);
                Value::Array(vec![bytes(&i.identity_id), made_by])
            });
            Value::Array(vec![
                keys_of(&one.keys),
                Value::Array(after.collect()),
                Value::Array(goes_with.collect()),
            ])
        });
        let mut map = vec![(int(1), bytes(&self.named_by))];
        if !self.told.is_empty() {
            map.push((int(2), Value::Array(told.collect())));
        }
        if !self.bundled.is_empty() {
            let bundled = self
                .bundled
                .iter()
                .map(|(by, keys)| (bytes(by), keys_of(keys)));
            map.push((int(3), Value::Map(bundled.collect())));
        }
        Value::Map(map)
    }

    /// Read what [`Self::to_value`] wrote.
    ///
    /// Anything malformed is refused and not skipped: the joiner would hand on a key
    /// its sponsor said to keep.
    pub(crate) fn from_value(value: Value) -> Result<Self, PairingPayloadError> {
        const BAD: PairingPayloadError = PairingPayloadError::BadField("key statements");
        let Value::Map(map) = value else {
            return Err(BAD);
        };
        let mut named_by = None;
        let mut told = Vec::new();
        let mut bundled: BTreeMap<_, GrantedKeys> = BTreeMap::new();
        for (k, v) in map {
            let Value::Integer(k) = k else {
                return Err(BAD);
            };
            match (i128::from(k), v) {
                (1, Value::Bytes(b)) => named_by = Some(arr16(&b, "key statements")?),
                (2, Value::Array(items)) => {
                    told = items
                        .into_iter()
                        .map(|one| read_one(one).ok_or(BAD))
                        .collect::<Result<_, _>>()?;
                }
                (3, Value::Map(items)) => {
                    for (by, keys) in items {
                        let (Some(by), Some(keys)) = (id16(&by), read_keys(&keys)) else {
                            return Err(BAD);
                        };
                        let of = bundled.entry(by).or_default();
                        for (stream, epochs) in keys {
                            of.entry(stream).or_default().extend(epochs);
                        }
                    }
                }
                (1..=3, _) => return Err(BAD),
                _ => {}
            }
        }
        Ok(Self {
            named_by: named_by.ok_or(BAD)?,
            told,
            bundled,
        })
    }
}

fn id16(v: &Value) -> Option<[u8; 16]> {
    v.as_bytes()?.as_slice().try_into().ok()
}

fn number<N: TryFrom<i128>>(v: &Value) -> Option<N> {
    N::try_from(i128::from(v.as_integer()?)).ok()
}

fn read_keys(keys: &Value) -> Option<GrantedKeys> {
    let mut out = GrantedKeys::new();
    for (stream, epochs) in keys.as_map()? {
        let epochs: Option<BTreeSet<u32>> = epochs.as_array()?.iter().map(number).collect();
        out.entry(id16(stream)?).or_default().extend(epochs?);
    }
    Some(out)
}

fn read_one(one: Value) -> Option<KeyStatement> {
    let Value::Array(parts) = one else {
        return None;
    };
    let [keys, Value::Array(after), Value::Array(goes_with)] = parts.as_slice() else {
        return None;
    };
    let mut out = KeyStatement {
        keys: read_keys(keys)?,
        ..KeyStatement::default()
    };
    for r in after {
        let [device_id, revoked_by, hlc_ms, hlc_logical, Value::Bool(by_identity)] =
            r.as_array()?.as_slice()
        else {
            return None;
        };
        out.after.push(ToldRevocation {
            device_id: id16(device_id)?,
            revoked_by: id16(revoked_by)?,
            hlc_ms: number(hlc_ms)?,
            hlc_logical: number(hlc_logical)?,
            by_identity: *by_identity,
        });
    }
    for i in goes_with {
        let [identity_id, made_by] = i.as_array()?.as_slice() else {
            return None;
        };
        out.goes_with.push(ToldIdentity {
            identity_id: id16(identity_id)?,
            made_by: match made_by {
                Value::Null => None,
                by => Some(id16(by)?),
            },
        });
    }
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn revocation(device: u8, by: u8) -> ToldRevocation {
        ToldRevocation {
            device_id: [device; 16],
            revoked_by: [by; 16],
            hlc_ms: 1_700_000_000_000,
            hlc_logical: 3,
            by_identity: by.is_multiple_of(2),
        }
    }

    pub(crate) fn statements() -> KeyStatements {
        KeyStatements {
            named_by: [0xb0; 16],
            told: vec![
                KeyStatement {
                    keys: BTreeMap::from([([7; 16], BTreeSet::from([1, 4]))]),
                    after: vec![revocation(1, 2), revocation(1, 3)],
                    goes_with: Vec::new(),
                },
                KeyStatement {
                    keys: BTreeMap::from([([0; 16], BTreeSet::from([9]))]),
                    after: Vec::new(),
                    goes_with: vec![
                        ToldIdentity {
                            identity_id: [0; 16],
                            made_by: Some([5; 16]),
                        },
                        ToldIdentity {
                            identity_id: [6; 16],
                            made_by: None,
                        },
                    ],
                },
            ],
            bundled: BTreeMap::from([([8; 16], BTreeMap::from([([7; 16], BTreeSet::from([2]))]))]),
        }
    }

    #[test]
    fn statements_round_trip() {
        let s = statements();
        assert_eq!(KeyStatements::from_value(s.to_value()).unwrap(), s);
        assert_eq!(s.publisher_of(&[7; 16], 2), Some([8; 16]));
        assert_eq!(s.publisher_of(&[7; 16], 1), None);
        let nothing = KeyStatements {
            told: Vec::new(),
            bundled: BTreeMap::new(),
            ..s
        };
        let back = KeyStatements::from_value(nothing.to_value()).unwrap();
        assert_eq!(back, nothing);
    }

    /// Every part of a statement that is not what it should be refuses the message.
    #[test]
    fn a_malformed_statement_is_refused() {
        let Value::Map(good) = statements().to_value() else {
            unreachable!()
        };
        let Value::Array(told) = good[1].1.clone() else {
            unreachable!()
        };
        let Value::Array(parts) = told[0].clone() else {
            unreachable!()
        };
        let Value::Array(second) = told[1].clone() else {
            unreachable!()
        };
        let one = |parts: Vec<Value>| {
            Value::Map(vec![
                good[0].clone(),
                (int(2), Value::Array(vec![Value::Array(parts)])),
            ])
        };
        assert!(KeyStatements::from_value(one(parts.clone())).is_ok());
        let short = Value::Array(vec![Value::Array(vec![Value::Bytes(vec![1; 15])])]);
        let mut bad = vec![
            Value::Null,
            Value::Map(vec![good[1].clone()]),
            Value::Map(vec![(int(1), Value::Bytes(vec![1; 15]))]),
            Value::Map(vec![good[0].clone(), (int(2), Value::Null)]),
            Value::Map(vec![good[0].clone(), (int(3), Value::Null)]),
            Value::Map(vec![
                good[0].clone(),
                (
                    int(3),
                    Value::Map(vec![(Value::Null, Value::Map(Vec::new()))]),
                ),
            ]),
            one(parts[..2].to_vec()),
        ];
        for (at, from) in [(0, &parts), (1, &parts), (2, &second)] {
            let mut wrong = from.clone();
            wrong[at] = short.clone();
            bad.push(one(wrong));
        }
        let mut below_zero = parts.clone();
        below_zero[0] = Value::Map(vec![(
            Value::Bytes(vec![7; 16]),
            Value::Array(vec![Value::Integer((-1).into())]),
        )]);
        bad.push(one(below_zero));
        for value in bad {
            assert!(
                matches!(
                    KeyStatements::from_value(value.clone()),
                    Err(PairingPayloadError::BadField("key statements"))
                ),
                "{value:?}"
            );
        }
    }

    /// Merged, every key keeps a word on each device before any keeps two on one.
    #[test]
    fn merging_drops_a_second_word_on_a_device_before_the_only_one() {
        let told = (0..4)
            .map(|n| KeyStatement {
                keys: BTreeMap::from([([n; 16], BTreeSet::from([1]))]),
                // Sixty words on one device, and one on another.
                after: (0..60)
                    .map(|by| revocation(200, by + 1))
                    .chain([revocation(n, 1)])
                    .collect(),
                goes_with: vec![ToldIdentity {
                    identity_id: [n + 1; 16],
                    made_by: None,
                }],
            })
            .collect();
        let merged = KeyStatements {
            named_by: [9; 16],
            told,
            bundled: BTreeMap::new(),
        }
        .merged();
        let [all] = merged.told.as_slice() else {
            panic!("one statement for all")
        };
        assert_eq!((all.keys.len(), all.goes_with.len()), (4, 4));
        assert_eq!(all.after.len(), MAX_TOLD_REVOCATIONS);
        for n in [0, 1, 2, 3, 200] {
            assert!(all.after.iter().any(|r| r.device_id == [n; 16]), "{n}");
        }
    }
}
