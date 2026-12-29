//! The versioned, wire-stable op vocabulary.
//!
//! An `InnerOp` is the plaintext CBOR payload carried inside every
//! [`sunrise_crypto::OpEnvelope`]: the engine encodes one per command, seals it
//! under the Stream key, and appends the envelope to the op log. On the receive
//! side ([`crate::engine::Engine::apply_remote`]) the envelope is opened and the
//! inner CBOR is decoded back into an `InnerOp`.
//!
//! Because its CBOR encoding is what envelopes carry on the wire and at rest,
//! **the variant names and field shapes here are a wire contract**. They are
//! serialized with serde's default external tagging (a single-entry map keyed by
//! the variant name, e.g. `{"TaskCreate": <Task>}`). Renaming a variant, adding
//! or reordering a variant's payload fields, or changing a payload type is a
//! breaking format change and must go through the protocol-versioning process —
//! never edit casually.
//!
//! Focus ops are the one family that is **append-only rather than
//! last-writer-wins**: `FocusStart` / `FocusEnd` / `FocusInterrupt` each write
//! a record exactly once, keyed by the session's own `fcs_` id, so they never
//! contend with one another and re-delivery is a no-op. See ADR-0013 and
//! [`crate::engine`]'s `materialize_focus_remote`.
//!
//! Seventeen families are **control** ops rather than entities: `KeyEnvelope`,
//! `DeviceRevoke`, `DeviceRevokeByIdentity`, `DeviceRevokeWithdraw`,
//! `DeviceRevokeWithdrawByIdentity`, `DeviceReadBound`, `DeviceKeyRequest`, `DeviceCertPublish` and
//! `IdentityTransition` and `IdentityFollow` carry key material and trust, `StreamDigest` carries a replica's frontier in one
//! stream (ADR-0043 §5), and `VaultRequires` and `DeviceFeatures` carry the
//! vault's feature state (ADR-0045 §7), and `ShareGrant`, `ShareRevoke`,
//! `ShareDecline` and `ShareResealRequest` record one Stream shared with one
//! Person, the share's end, and an epoch a holder is to re-seal, and
//! `StreamWriterCert` and `StreamShareGrant` carry a device's cert and a
//! re-sealed grant inside a shared Stream for its recipients (ADR-0076). None has a row or a last-writer-wins
//! stamp, and all are classed `OpEffect::Control` so the compiler keeps them
//! out of the entity materializer. See [`crate::control_op`], ADR-0024 and
//! ADR-0032.
//!
//! Two shapes write entity state (ADR-0044):
//!
//! - **Full-state** ops, `TaskCreate`/`TaskUpdate`/`TaskDelete` and their
//!   siblings, carry the entire entity. Every one already in a log or on a
//!   relay stays readable forever. The merge reads one as a write to every
//!   field it carries, at its own stamp (ADR-0044 §7), so a history made only
//!   of them projects exactly as entity-level last-writer-wins did. A delete
//!   carries its entity with `deleted` set, never a bare id: see
//!   `InnerOp::TaskDelete` and ADR-0014.
//! - `InnerOp::Patch` carries only the fields its command wrote, each as a
//!   self-describing field op, and every field merges by its own CRDT type.
//!   See `PatchPayload` and [`crate::engine`]'s `merge` module.
//!
//! This build applies both and emits only `Patch` (`engine::write`). Every
//! vault requires `core.field_ops` from its first open (ADR-0083 §1).

use crate::control_op::{
    DeviceFeaturesPayload, DeviceKeyRequestPayload, DeviceReadBoundPayload,
    DeviceRevokeByIdentityPayload, DeviceRevokePayload, DeviceRevokeWithdrawByIdentityPayload,
    DeviceRevokeWithdrawPayload, IdentityFollowPayload, IdentityTransitionPayload,
    KeyEnvelopePayload, ShareDeclinePayload, ShareGrantOpPayload, ShareResealRequestPayload,
    ShareRevokePayload, StreamShareGrantPayload, StreamWriterCertPayload, VaultRequiresPayload,
};
use serde::{Deserialize, Serialize};
use sunrise_domain::{
    Attachment, Block, Context, FocusEnd, FocusStart, Interruption, ReviewSnapshot, Routine,
    Stream, Task, Unknowns,
};
use sunrise_id::{EntityKind, EntityRef};
use thiserror::Error;

/// Expands the entity registry ([`sunrise_id::for_each_entity!`]) into
/// [`InnerOp`] and its routing.
///
/// Every entity op variant, its payload, its `inner_kind`, its effect, its
/// target field and its entity are read from the registry; only the six
/// control families, which carry key material, trust and feature state rather
/// than an entity, are written here. An entity op therefore cannot be added without
/// every routing table below learning it.
///
/// The derived `inner_kind` and `target_kind` are what every path writes to
/// the op log: a remote op ([`crate::engine::Engine::apply_remote`]), a
/// control op (`emit_control_op`), and a local entity write, which reads
/// them off the op it seals (`Engine::append_and_fold`). A vault written
/// before that may still hold local defers logged as `task.defer`, the same
/// `TaskUpdate` a peer logged as `task.update`.
macro_rules! define_inner_op {
    (
        $(
            $(#[$kind_meta:meta])*
            $kind:ident {
                prefix: $prefix:literal,
                tag: $tag:literal,
                merge: $merge:ident,
                owner: $owner:ident $(($owner_field:literal))?,
                features: [$($feature:literal),* $(,)?],
                ops: [
                    $(
                        $(#[$op_meta:meta])*
                        $op:ident($payload:ty) = $inner_kind:literal, $class:ident, $target:ident;
                    )*
                ],
                records: [
                    $(
                        $record:ident @ $storage:tt {
                            $(
                                $field:ident $(as $wire:literal)?: $field_ty:ty => $crdt:ident $(($conflict:ident))? $(= $default:literal)?;
                            )*
                            $(..$unknown:ident)?
                        }
                    )*
                ],
            }
        )*
    ) => {
        /// The canonical op record. See the module docs: variant names + payload shapes
        /// are wire-stable.
        #[derive(Debug, Clone, Serialize, Deserialize)]
        pub(crate) enum InnerOp {
            $($(
                $(#[$op_meta])*
                $op($payload),
            )*)*
            /// Distribute one `(stream_id, epoch)` Stream key to one recipient
            /// (ADR-0024 decision 4). A **control** op: it has no entity and never
            /// reaches the LWW materializer.
            KeyEnvelope(KeyEnvelopePayload),
            /// Record that a device is no longer a member of this account (ADR-0024
            /// decision 5). Control op.
            DeviceRevoke(DeviceRevokePayload),
            /// Publish a device's identity-signed [`sunrise_crypto::DeviceCert`] as
            /// canonical CBOR, so every replica can verify that device's envelopes.
            ///
            /// Replaces `Command::TrustDevice`, which took a cert straight from a
            /// caller and accepted it if it was self-signed — which every cert is.
            /// This op is **self-authenticating**: the receiver checks the envelope
            /// signature against the cert's own `d_s_pub` and then checks the cert
            /// against the account identity, so a stranger's cert cannot enter the
            /// device list however it is delivered. Control op.
            DeviceCertPublish(#[serde(with = "serde_bytes")] Vec<u8>),
            /// Replace the account identity with a successor (ADR-0032,
            /// `docs/03-crypto/key-rotation.md` §Identity rotation). Control op.
            ///
            /// Boxed for the reason `RoutineCreate` is: the payload carries a roster
            /// and a share per device, and an unboxed variant would set the size of
            /// *every* `InnerOp` — including the task ops, which are the ones that
            /// actually occur in bulk — to the size of the largest rotation.
            IdentityTransition(Box<IdentityTransitionPayload>),
            /// Write some fields of one entity, each merged by its own CRDT
            /// type (ADR-0044 §1). It carries only the fields its command
            /// wrote. See [`PatchPayload`].
            ///
            /// Boxed for the reason `RoutineCreate` is: the field map is
            /// unbounded, and the task ops are the ones that occur in bulk.
            Patch(Box<PatchPayload>),
            /// A replica's frontier in the stream this op is routed in, and
            /// its digest (ADR-0043 §5). A **control** op: a receiver compares
            /// each device's chain root with its own and records what
            /// disagrees or what it is missing. See [`StreamDigestPayload`].
            StreamDigest(StreamDigestPayload),
            /// Add feature ids to the vault's grow-only required set (ADR-0045
            /// §7). Control op, on the vault-meta stream.
            VaultRequires(VaultRequiresPayload),
            /// The sending device's supported feature ids, read as its latest
            /// such op (ADR-0045 §7). Control op, on the vault-meta stream.
            DeviceFeatures(DeviceFeaturesPayload),
            /// Record that a device is no longer a member, on the word of the
            /// account identity in force (ADR-0058 §2). Control op, on the
            /// vault-meta stream, and emitted only into a vault that requires
            /// `core.revoke_authority`.
            DeviceRevokeByIdentity(DeviceRevokeByIdentityPayload),
            /// Withdraw the sender's own revocation of a device (ADR-0056
            /// §2). Control op, on the vault-meta stream, and emitted only
            /// into a vault that requires `core.revoke_withdraw`.
            DeviceRevokeWithdraw(DeviceRevokeWithdrawPayload),
            /// Withdraw the sender's own **authority** revocation of a device,
            /// on the word of the account identity in force (ADR-0058 §6).
            /// Control op, on the vault-meta stream, and emitted only into a
            /// vault that requires `core.revoke_withdraw_authority`.
            DeviceRevokeWithdrawByIdentity(DeviceRevokeWithdrawByIdentityPayload),
            /// Record one Stream shared with one Person: the sealed viewer
            /// grant and the recipient key a rotation re-seals to
            /// (`docs/03-crypto/sharing-with-others.md`). Control op, on the
            /// vault-meta stream.
            ShareGrant(ShareGrantOpPayload),
            /// Record that the owner revoked one share: the Stream's next
            /// rotation, and every later one, leaves the recipient out
            /// (`docs/03-crypto/sharing-with-others.md` §Revoking access).
            /// Control op, on the vault-meta stream.
            ShareRevoke(ShareRevokePayload),
            /// Record that a recipient declined one share, which ends it as a
            /// revocation does (`docs/03-crypto/sharing-with-others.md`
            /// §Granting access). Control op, on the vault-meta stream.
            ShareDecline(ShareDeclinePayload),
            /// Ask a device holding `ID_S_priv` to re-seal an epoch a device
            /// without it minted, to the shares the minter named
            /// (`docs/03-crypto/sharing-with-others.md` §Revoking access).
            /// Control op, on the vault-meta stream.
            ShareResealRequest(ShareResealRequestPayload),
            /// One device's identity-signed cert, in a shared Stream's own
            /// log, for a recipient that reads no vault-meta log of the
            /// account's (ADR-0076 §1). Control op, in an entity stream.
            StreamWriterCert(StreamWriterCertPayload),
            /// A re-sealed share grant, in the shared Stream's own log under
            /// the epoch its recipient holds (ADR-0076 §2). Control op, in an
            /// entity stream.
            StreamShareGrant(StreamShareGrantPayload),
            /// The sender's own revocation fold bounded a device's reads, on
            /// the strength of one ordinary revocation pair (ADR-0078 §1).
            /// Control op, on the vault-meta stream, and emitted only into a
            /// vault that requires `core.read_bound`.
            DeviceReadBound(DeviceReadBoundPayload),
            /// The sender lacks Stream keys and asks for them again (ADR-0088).
            /// Control op, on the vault-meta stream.
            DeviceKeyRequest(DeviceKeyRequestPayload),
            /// The sender adopted one replacement of an account identity (ADR-0089).
            /// Control op, on the vault-meta stream.
            IdentityFollow(IdentityFollowPayload),
        }

        impl InnerOp {
            /// The op-log `inner_kind` tag (e.g. `"task.create"`).
            pub(crate) fn inner_kind(&self) -> &'static str {
                match self {
                    $($( Self::$op(_) => $inner_kind, )*)*
                    Self::KeyEnvelope(_) => "key.envelope",
                    Self::DeviceRevoke(_) => "device.revoke",
                    Self::DeviceCertPublish(_) => "device.cert",
                    Self::IdentityTransition(_) => "identity.transition",
                    // One kind per entity, so the op log's `inner_kind` still
                    // names the family that wrote a row: `task.patch`.
                    Self::Patch(p) => match p.target.kind() {
                        $( EntityKind::$kind => concat!($tag, ".patch"), )*
                        // `EntityKind` is `#[non_exhaustive]`; every kind it
                        // has is listed above.
                        _ => "patch",
                    },
                    Self::StreamDigest(_) => "stream.digest",
                    Self::VaultRequires(_) => "vault.requires",
                    Self::DeviceFeatures(_) => "device.features",
                    Self::DeviceRevokeByIdentity(_) => "device.revoke_by_identity",
                    Self::DeviceRevokeWithdraw(_) => "device.revoke_withdraw",
                    Self::DeviceRevokeWithdrawByIdentity(_) => {
                        "device.revoke_withdraw_by_identity"
                    }
                    Self::ShareGrant(_) => "share.grant",
                    Self::ShareRevoke(_) => "share.revoke",
                    Self::ShareDecline(_) => "share.decline",
                    Self::ShareResealRequest(_) => "share.reseal_request",
                    Self::StreamWriterCert(_) => "stream.writer_cert",
                    Self::StreamShareGrant(_) => "stream.share_grant",
                    Self::DeviceReadBound(_) => "device.read_bound",
                    Self::DeviceKeyRequest(_) => "device.key_request",
                    Self::IdentityFollow(_) => "identity.follow",
                }
            }

            /// The op-log `target_kind` tag: the registry's `tag` for an entity
            /// op (`"task"`, `"focus_session"`, …).
            pub(crate) fn target_kind(&self) -> &'static str {
                match self {
                    $($( Self::$op(_) => $tag, )*)*
                    Self::KeyEnvelope(_) => "stream_key",
                    Self::DeviceRevoke(_)
                    | Self::DeviceRevokeByIdentity(_)
                    | Self::DeviceRevokeWithdraw(_)
                    | Self::DeviceRevokeWithdrawByIdentity(_)
                    | Self::DeviceCertPublish(_)
                    | Self::DeviceFeatures(_)
                    | Self::StreamWriterCert(_)
                    | Self::DeviceReadBound(_)
                    | Self::DeviceKeyRequest(_) => "device",
                    Self::IdentityTransition(_) | Self::IdentityFollow(_) => "identity",
                    Self::Patch(p) => p.target.kind().tag(),
                    Self::StreamDigest(_)
                    | Self::ShareGrant(_)
                    | Self::ShareRevoke(_)
                    | Self::ShareDecline(_)
                    | Self::ShareResealRequest(_)
                    | Self::StreamShareGrant(_) => "stream",
                    Self::VaultRequires(_) => "vault",
                }
            }

            /// The entity this op targets.
            pub(crate) fn target_ref(&self) -> EntityRef {
                match self {
                    $($( Self::$op(p) => p.$target, )*)*
                    // Control ops target no entity. The op log's `target_id` column is
                    // nullable and the engine passes `None` for these, so this arm is
                    // only reachable through a caller that asked for a ref it will not
                    // use; a stream-shaped ref over the stream id is the least
                    // misleading answer.
                    Self::KeyEnvelope(p) => EntityRef::new(EntityKind::Stream, p.stream_id),
                    Self::DeviceRevoke(p) => EntityRef::new(EntityKind::Device, p.revoked_device_id),
                    Self::DeviceRevokeByIdentity(p) => {
                        EntityRef::new(EntityKind::Device, p.revoked_device_id)
                    }
                    Self::DeviceRevokeWithdraw(p) => {
                        EntityRef::new(EntityKind::Device, p.revoked_device_id)
                    }
                    Self::DeviceRevokeWithdrawByIdentity(p) => {
                        EntityRef::new(EntityKind::Device, p.revoked_device_id)
                    }
                    Self::DeviceCertPublish(_) => EntityRef::new(EntityKind::Device, [0u8; 16]),
                    // The *successor*, not the predecessor: a ref names the thing the
                    // op brings about, and after this op the account is `to`.
                    Self::IdentityTransition(p) => {
                        EntityRef::new(EntityKind::Identity, p.to_identity_id)
                    }
                    Self::Patch(p) => p.target,
                    // The stream it describes is the envelope's, which the
                    // payload does not repeat; as for a cert, a zero ref is the
                    // least misleading answer.
                    Self::StreamDigest(_) => EntityRef::new(EntityKind::Stream, [0u8; 16]),
                    // The vault-meta stream: the required set belongs to the
                    // vault, and that stream is the vault's own log.
                    Self::VaultRequires(_) => {
                        EntityRef::new(EntityKind::Stream, crate::engine::META_STREAM)
                    }
                    // The sender, which the payload does not repeat; the
                    // zero id for `DeviceCertPublish`'s reason.
                    Self::DeviceFeatures(_) => EntityRef::new(EntityKind::Device, [0u8; 16]),
                    // The Person shared with: the Stream is inside the sealed
                    // grant, and the op is the account's record of whom.
                    Self::ShareGrant(p) => p.person,
                    // The Stream whose share ended: the recipient is an
                    // identity, which no entity ref names.
                    Self::ShareRevoke(p) => EntityRef::new(EntityKind::Stream, p.stream_id),
                    Self::ShareDecline(p) => EntityRef::new(EntityKind::Stream, p.stream_id),
                    Self::ShareResealRequest(p) => {
                        EntityRef::new(EntityKind::Stream, p.stream_id)
                    }
                    // The device the cert names, so a log can be asked which
                    // devices' certs it holds; the zero id for one that does
                    // not decode, for `DeviceCertPublish`'s reason.
                    Self::StreamWriterCert(p) => EntityRef::new(
                        EntityKind::Device,
                        sunrise_crypto::DeviceCert::from_cbor(&p.cert)
                            .map_or([0u8; 16], |c| c.body.device_id),
                    ),
                    // The envelope's stream, which the payload names only
                    // inside the grant; the zero ref, as for a digest.
                    Self::StreamShareGrant(_) => EntityRef::new(EntityKind::Stream, [0u8; 16]),
                    // The device bounded, as a revocation names its target.
                    Self::DeviceReadBound(p) => EntityRef::new(EntityKind::Device, p.device_id),
                    // The sender, as for `DeviceFeatures`.
                    Self::DeviceKeyRequest(_) => EntityRef::new(EntityKind::Device, [0u8; 16]),
                    // The replacement, as its transition names it.
                    Self::IdentityFollow(p) => {
                        EntityRef::new(EntityKind::Identity, p.to_identity_id)
                    }
                }
            }

            /// This op's effect class.
            pub(crate) fn effect(&self) -> OpEffect {
                match self {
                    $($( Self::$op(_) => OpEffect::$class, )*)*
                    Self::KeyEnvelope(_)
                    | Self::DeviceRevoke(_)
                    | Self::DeviceRevokeByIdentity(_)
                    | Self::DeviceRevokeWithdraw(_)
                    | Self::DeviceRevokeWithdrawByIdentity(_)
                    | Self::DeviceCertPublish(_)
                    | Self::IdentityTransition(_)
                    | Self::StreamDigest(_)
                    | Self::VaultRequires(_)
                    | Self::DeviceFeatures(_)
                    | Self::ShareGrant(_)
                    | Self::ShareRevoke(_)
                    | Self::ShareDecline(_)
                    | Self::ShareResealRequest(_)
                    | Self::StreamWriterCert(_)
                    | Self::StreamShareGrant(_)
                    | Self::DeviceReadBound(_)
                    | Self::DeviceKeyRequest(_)
                    | Self::IdentityFollow(_) => OpEffect::Control,
                    Self::Patch(p) => p.effect(),
                }
            }

            /// The [`EntityKind`] this op targets.
            pub(crate) fn entity_kind(&self) -> EntityKind {
                match self {
                    $($( Self::$op(_) => EntityKind::$kind, )*)*
                    Self::KeyEnvelope(_) | Self::VaultRequires(_) => EntityKind::Stream,
                    Self::DeviceRevoke(_)
                    | Self::DeviceRevokeByIdentity(_)
                    | Self::DeviceRevokeWithdraw(_)
                    | Self::DeviceRevokeWithdrawByIdentity(_)
                    | Self::DeviceCertPublish(_)
                    | Self::DeviceFeatures(_)
                    | Self::StreamWriterCert(_)
                    | Self::DeviceReadBound(_)
                    | Self::DeviceKeyRequest(_) => EntityKind::Device,
                    Self::IdentityTransition(_) | Self::IdentityFollow(_) => EntityKind::Identity,
                    Self::Patch(p) => p.target.kind(),
                    Self::StreamDigest(_)
                    | Self::ShareGrant(_)
                    | Self::ShareRevoke(_)
                    | Self::ShareDecline(_)
                    | Self::ShareResealRequest(_)
                    | Self::StreamShareGrant(_) => EntityKind::Stream,
                }
            }

            /// Whether this op carries key material or trust rather than user data.
            ///
            /// Checked before materialization rather than inferred from the kind
            /// string, so adding a family cannot forget it.
            pub(crate) const fn is_control(&self) -> bool {
                matches!(
                    self,
                    Self::KeyEnvelope(_)
                        | Self::DeviceRevoke(_)
                        | Self::DeviceRevokeByIdentity(_)
                        | Self::DeviceRevokeWithdraw(_)
                        | Self::DeviceRevokeWithdrawByIdentity(_)
                        | Self::DeviceCertPublish(_)
                        | Self::IdentityTransition(_)
                        | Self::StreamDigest(_)
                        | Self::VaultRequires(_)
                        | Self::DeviceFeatures(_)
                        | Self::ShareGrant(_)
                        | Self::ShareRevoke(_)
                        | Self::ShareDecline(_)
                        | Self::ShareResealRequest(_)
                        | Self::StreamWriterCert(_)
                        | Self::StreamShareGrant(_)
                        | Self::DeviceReadBound(_)
                        | Self::DeviceKeyRequest(_)
                        | Self::IdentityFollow(_)
                )
            }
        }
    };
}

sunrise_id::for_each_entity!(define_inner_op);

/// The op's effect class, used to pick the materialization path and the emitted
/// [`crate::events::DomainEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpEffect {
    /// Entity created.
    Create,
    /// Entity mutated.
    Update,
    /// Entity tombstoned.
    Delete,
    /// Not an entity at all: a control op carrying key material or trust.
    ///
    /// This variant exists so a control op is told apart from an entity op by
    /// type rather than by its kind string: `materialize_remote` routes every
    /// entity op by its registry entry, and a control op's `entity_kind` names
    /// the kind it is *about* (a Stream, a Device), not a row it writes.
    Control,
}

/// The payload of [`InnerOp::Patch`]: some fields of one entity (ADR-0044 §1).
///
/// ```cddl
/// patch = {
///   "ref":     entity-ref,          ; the entity; its kind comes from the id prefix
///   ? "create": true,               ; this op creates the entity
///   ? "origin": "generated",        ; written by generation; absent = user
///   ? "parents": [* op-ref],        ; the entity's heads the writer had applied (ADR-0065 §2)
///   ? "group":   group,             ; an atomic multi-entity commit (ADR-0065 §6)
///   "fields":  { + field-name => field-op },
///   unknown-fields
/// }
/// op-ref = [bstr .size 16, bstr .size 16, uint]   ; [stream_id, device_id, seq]
/// group  = { "id": bstr .size 16, "size": uint .ge 2, unknown-fields }
/// ```
///
/// The field ops are kept as CBOR here and read by the merge, which knows
/// each field's CRDT type. A field op is one of `{"set": v}`,
/// `{"add": [..], "remove": [[v, [op-ref, ..]], ..]}`, `{"inc": n}` and
/// `{"map": {k: {"set": v}, ..}}`, so a build can merge a field it has never
/// heard of (§8).
///
/// `parents` orders the entity's versions (`engine::merge::versions`), and
/// `group` holds the op until every member of its commit has arrived
/// (`engine::groups`). No `parents` key and `"parents": []` are different
/// statements (a version that names no heads, and one whose writer had
/// applied none), so both survive a round trip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PatchPayload {
    /// The entity written.
    #[serde(rename = "ref")]
    pub(crate) target: EntityRef,
    /// This op creates the entity (§4). Absent on the wire when false.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub(crate) create: bool,
    /// `"generated"` for a write the system made on the user's behalf;
    /// absent for a user's own command (§3). Any other spelling reads as a
    /// user write and is kept as it came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) origin: Option<String>,
    /// The entity's heads as the writer had applied them (ADR-0065 §2).
    /// `None` when the key is absent, as on every op written before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) parents: Option<Vec<OpRefWire>>,
    /// The atomic commit this op is one member of (ADR-0065 §6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) group: Option<GroupWire>,
    /// Field name to field op, as CBOR.
    pub(crate) fields: Unknowns,
    /// Top-level keys a newer build added, kept (ADR-0045 §Unknown maps).
    #[serde(flatten)]
    pub(crate) unknown: Unknowns,
}

/// One op-ref on the wire: `[stream_id, device_id, seq]`, the version id of
/// ADR-0065 §1 and the OR-set tag of ADR-0044 §3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct OpRefWire(
    #[serde(with = "serde_bytes")] pub(crate) [u8; 16],
    #[serde(with = "serde_bytes")] pub(crate) [u8; 16],
    pub(crate) u64,
);

/// A `Patch`'s group: the commit's id and how many members it has
/// (ADR-0065 §6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GroupWire {
    /// The commit's id, shared by every member.
    #[serde(with = "serde_bytes")]
    pub(crate) id: [u8; 16],
    /// How many members the commit has, at least two.
    pub(crate) size: u64,
    /// Keys a newer build added, kept (ADR-0045 §Unknown maps).
    #[serde(flatten)]
    pub(crate) unknown: Unknowns,
}

impl PatchPayload {
    /// The spelling of a generated write's `origin`.
    pub(crate) const GENERATED: &'static str = "generated";

    /// Whether this op was made by the system rather than by a user command.
    pub(crate) fn is_generated(&self) -> bool {
        self.origin.as_deref() == Some(Self::GENERATED)
    }

    /// The op's effect class: a create, a tombstone (`deleted` set to true),
    /// or an update.
    pub(crate) fn effect(&self) -> OpEffect {
        if self.create {
            return OpEffect::Create;
        }
        let deletes = self
            .fields
            .get("deleted")
            .and_then(|op| op.get().as_map())
            .is_some_and(|entries| {
                entries.iter().any(|(k, v)| {
                    k.as_text() == Some("set") && *v == ciborium::value::Value::Bool(true)
                })
            });
        if deletes {
            OpEffect::Delete
        } else {
            OpEffect::Update
        }
    }
}

/// The top-level key that marks a full-state entity op as one member of a
/// group (ADR-0065 §6, clarification D13):
///
/// ```cddl
/// op-group = { "id": bstr .size 16, "size": uint .ge 2, "op": op-ref }
/// ```
///
/// `op` is the member's own op-ref, so a copy of the mark that an older
/// build kept on the entity and wrote back in a later op of its own names
/// another op, and marks nothing. The fold never reads the key as a field.
pub(crate) const FULL_STATE_GROUP_KEY: &str = "op_group";

impl InnerOp {
    /// The top-level keys a full-state entity op carries beyond what its
    /// record declares (ADR-0045 §Unknown maps), or `None` for an op that is
    /// not a full-state entity write.
    ///
    /// A local group of full-state ops marks its members here
    /// (`engine::groups`, ADR-0065 clarification D13).
    pub(crate) fn full_state_unknowns(&self) -> Option<&Unknowns> {
        Some(match self {
            Self::TaskCreate(t) | Self::TaskUpdate(t) | Self::TaskDelete(t) => &t.unknown,
            Self::StreamCreate(s) | Self::StreamUpdate(s) | Self::StreamDelete(s) => &s.unknown,
            Self::ContextCreate(c) | Self::ContextUpdate(c) | Self::ContextDelete(c) => &c.unknown,
            Self::RoutineCreate(r) | Self::RoutineUpdate(r) | Self::RoutineDelete(r) => &r.unknown,
            Self::BlockCreate(b) | Self::BlockUpdate(b) | Self::BlockDelete(b) => &b.unknown,
            Self::AttachmentCreate(a) | Self::AttachmentDelete(a) => &a.unknown,
            _ => return None,
        })
    }

    /// [`Self::full_state_unknowns`], to write. Test only: no command writes a
    /// full-state op.
    #[cfg(test)]
    pub(crate) fn full_state_unknowns_mut(&mut self) -> Option<&mut Unknowns> {
        Some(match self {
            Self::TaskCreate(t) | Self::TaskUpdate(t) | Self::TaskDelete(t) => &mut t.unknown,
            Self::StreamCreate(s) | Self::StreamUpdate(s) | Self::StreamDelete(s) => &mut s.unknown,
            Self::ContextCreate(c) | Self::ContextUpdate(c) | Self::ContextDelete(c) => {
                &mut c.unknown
            }
            Self::RoutineCreate(r) | Self::RoutineUpdate(r) | Self::RoutineDelete(r) => {
                &mut r.unknown
            }
            Self::BlockCreate(b) | Self::BlockUpdate(b) | Self::BlockDelete(b) => &mut b.unknown,
            Self::AttachmentCreate(a) | Self::AttachmentDelete(a) => &mut a.unknown,
            _ => return None,
        })
    }
}

/// The payload of [`InnerOp::StreamDigest`] (ADR-0043 §5).
///
/// ```cddl
/// stream-digest = {
///   "frontier": [* [bstr .size 16, uint, bstr .size 32]],  ; [device_id, n_d, root(d, n_d)]
///   "digest":   bstr .size 32,
///   unknown-fields
/// }
/// ```
///
/// The stream it describes is the one its envelope is routed and sealed in.
/// The frontier lists each device whose contiguous prefix in that stream is
/// non-empty on the writer's replica, sorted by device id. `digest` is
/// `sunrise_crypto::stream_digest` over it, so a receiver can tell a damaged
/// payload from a disagreeing one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StreamDigestPayload {
    /// `[device_id, n_d, root(d, n_d)]` per device, sorted by device id.
    pub(crate) frontier: Vec<FrontierWire>,
    /// The stream digest at that frontier.
    #[serde(with = "serde_bytes")]
    pub(crate) digest: [u8; 32],
    /// Top-level keys a newer build added, kept (ADR-0045 §Unknown maps).
    #[serde(flatten)]
    pub(crate) unknown: Unknowns,
}

/// One frontier entry on the wire: `[device_id, n_d, root(d, n_d)]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FrontierWire(
    #[serde(with = "serde_bytes")] pub(crate) [u8; 16],
    pub(crate) u64,
    #[serde(with = "serde_bytes")] pub(crate) [u8; 32],
);

/// Inner-op CBOR codec errors.
#[derive(Debug, Error)]
pub enum InnerOpError {
    /// CBOR encode/decode failure for an inner-op blob.
    #[error("inner-op cbor: {0}")]
    Cbor(String),
    /// The blob is a well-formed externally tagged op whose variant name this
    /// build does not know: a family added by a newer build, not damage.
    ///
    /// Carries the name. The receive path parks the op rather than refusing
    /// it (ADR-0045 §4).
    #[error("inner-op kind `{0}` is not one this build knows")]
    UnknownKind(String),
    /// The blob nests more than [`sunrise_cbor::MAX_DOC_DEPTH`] arrays, maps
    /// and tags deep, so this build did not read past the bound.
    ///
    /// Carries the variant name the blob is tagged with, empty when it is not
    /// an externally tagged op, for the parked row's diagnostics. Nothing this
    /// build writes comes near the bound, but a newer build's fields may, so
    /// the receive path parks the op rather than refusing it (ADR-0045 §4):
    /// it verified and opened, and a build with a larger bound can read it.
    #[error("inner op nests deeper than this build reads")]
    TooDeep(String),
}

/// Encode an [`InnerOp`] to its canonical CBOR blob (the envelope payload).
pub(crate) fn encode_inner_op(op: &InnerOp) -> Result<Vec<u8>, InnerOpError> {
    let mut buf = Vec::new();
    ciborium::ser::into_writer(op, &mut buf).map_err(|e| InnerOpError::Cbor(e.to_string()))?;
    Ok(buf)
}

/// Decode an inner-op CBOR blob back into an [`InnerOp`].
///
/// Nesting is bounded at [`sunrise_cbor::MAX_DOC_DEPTH`], whose docs give the
/// deepest shape the format defines (eight levels) and why the bound leaves
/// a newer build's fields room past it.
///
/// # Errors
/// [`InnerOpError::UnknownKind`] if the bytes are an externally tagged op —
/// a single-entry map keyed by a text variant name, or a bare text name — and
/// that name is not one [`InnerOp`] declares. The payload under an unknown
/// name is not inspected: this build has no shape to check it against.
///
/// [`InnerOpError::TooDeep`] if the blob nests past the bound and its name is
/// one this build knows, or it has none.
///
/// [`InnerOpError::Cbor`] for anything else that does not decode: bytes that
/// are not CBOR, a shape that is not an externally tagged op, or a known
/// variant whose payload is malformed. A known name with a bad payload is
/// never `UnknownKind`, so a damaged op of a family this build reads is still
/// reported as damage.
pub(crate) fn decode_inner_op(bytes: &[u8]) -> Result<InnerOp, InnerOpError> {
    use sunrise_cbor::{decode_bounded, ValueDecodeError, MAX_DOC_DEPTH};
    #[cfg(test)]
    if let Some(name) = older_build::forgotten(bytes) {
        return Err(InnerOpError::UnknownKind(name));
    }
    decode_bounded(&mut &bytes[..], MAX_DOC_DEPTH).map_err(|e| {
        if let Some(name) = unknown_kind(bytes) {
            return InnerOpError::UnknownKind(name);
        }
        match e {
            ValueDecodeError::TooDeep => {
                InnerOpError::TooDeep(tagged_name(bytes).unwrap_or_default())
            }
            ValueDecodeError::Malformed(m) => InnerOpError::Cbor(m),
        }
    })
}

/// Reading ops as a build from before one of their kinds, so a test can hand
/// the same bytes to that build and then to the one that updates it.
#[cfg(test)]
pub(crate) mod older_build {
    use std::cell::Cell;

    thread_local! {
        static FORGOTTEN: Cell<Option<&'static str>> = const { Cell::new(None) };
    }

    /// While it lives, this thread's builds do not know the kind.
    pub(crate) struct Older(());

    impl Drop for Older {
        fn drop(&mut self) {
            FORGOTTEN.set(None);
        }
    }

    /// Read ops as a build that does not know `kind`, until the guard drops.
    pub(crate) fn without(kind: &'static str) -> Older {
        FORGOTTEN.set(Some(kind));
        Older(())
    }

    /// The name of the op `bytes` hold, where it is the kind not known.
    pub(super) fn forgotten(bytes: &[u8]) -> Option<String> {
        let kind = FORGOTTEN.get()?;
        super::tagged_name(bytes).filter(|name| name == kind)
    }
}

/// The variant name of an externally tagged op whose name [`InnerOp`] does
/// not declare, or `None` when the bytes are not that shape or the name is
/// known.
fn unknown_kind(bytes: &[u8]) -> Option<String> {
    tagged_name(bytes).filter(|name| !known_kinds().contains(&name.as_str()))
}

/// The variant name an inner op's bytes are tagged with, known to this build
/// or not, or `None` when the bytes are not an externally tagged op: a
/// one-entry map with a text key, `{"Name": payload}`, which every variant
/// this build declares is, or bare text, `"Name"`, serde's tagging of a unit
/// variant, which a later family is free to be.
///
/// The whole item is read under [`sunrise_cbor::MAX_DOC_DEPTH`], so bytes that
/// are not CBOR have no name. An item nested past the bound is not read in
/// full: its name is the first key of its outer map, read without descending
/// into the payload.
pub(crate) fn tagged_name(bytes: &[u8]) -> Option<String> {
    use ciborium::value::Value;
    use sunrise_cbor::{decode_bounded, ValueDecodeError, MAX_DOC_DEPTH};
    match decode_bounded::<Value>(&mut &bytes[..], MAX_DOC_DEPTH) {
        Ok(Value::Map(mut entries)) if entries.len() == 1 => match entries.pop()?.0 {
            Value::Text(name) => Some(name),
            _ => None,
        },
        Ok(Value::Text(name)) => Some(name),
        Ok(_) | Err(ValueDecodeError::Malformed(_)) => None,
        Err(ValueDecodeError::TooDeep) => head_name(bytes),
    }
}

/// The first key of `bytes`' outer map, when it is text and the map has one
/// entry or an indefinite length, read without reading the payload under it.
/// Only [`tagged_name`] calls this, for an item too deep to read whole.
fn head_name(bytes: &[u8]) -> Option<String> {
    use serde::de::{Deserializer, MapAccess, Visitor};

    struct Head(Option<String>);
    struct HeadVisitor;

    impl<'de> Visitor<'de> for HeadVisitor {
        type Value = Head;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an externally tagged op")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Head, A::Error> {
            if map.size_hint().is_some_and(|n| n != 1) {
                return Ok(Head(None));
            }
            // A non-text key is no name; the payload is never read.
            Ok(Head(map.next_key::<String>().ok().flatten()))
        }
    }

    impl<'de> Deserialize<'de> for Head {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            d.deserialize_map(HeadVisitor)
        }
    }

    // One level: the outer map. Its key is text and reads at no depth.
    sunrise_cbor::decode_bounded::<Head>(&mut &bytes[..], 1)
        .ok()
        .and_then(|h| h.0)
}

/// Every variant name [`InnerOp`]'s derived `Deserialize` accepts.
///
/// Read out of the derive itself, not kept as a second list: serde passes the
/// enum's variant names to `Deserializer::deserialize_enum`, and a probe
/// deserializer that records them and stops is the only way to get the list
/// the decoder actually uses. A hand-kept list would drift the first time a
/// family was added without it, and the op of that family would then be
/// parked by the very build that knows how to apply it.
///
/// The canonical document schema (`crate::doc_schema`) reads it for the same
/// reason.
pub(crate) fn known_kinds() -> &'static [&'static str] {
    use serde::de::{self, Deserializer, Visitor};
    use std::sync::OnceLock;

    struct Probe<'a>(&'a mut &'static [&'static str]);

    impl<'de> Deserializer<'de> for Probe<'_> {
        type Error = de::value::Error;

        fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
            Err(de::Error::custom("probe"))
        }

        fn deserialize_enum<V: Visitor<'de>>(
            self,
            _name: &'static str,
            variants: &'static [&'static str],
            _: V,
        ) -> Result<V::Value, Self::Error> {
            *self.0 = variants;
            Err(de::Error::custom("probe"))
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
            bytes byte_buf option unit unit_struct newtype_struct seq tuple
            tuple_struct map struct identifier ignored_any
        }
    }

    static KINDS: OnceLock<&'static [&'static str]> = OnceLock::new();
    KINDS.get_or_init(|| {
        let mut kinds: &'static [&'static str] = &[];
        let _ = InnerOp::deserialize(Probe(&mut kinds));
        kinds
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control_op::{KeyShare, RosterEntry};
    use proptest::strategy::Strategy;
    use serde_bytes::ByteBuf;

    fn transition() -> InnerOp {
        InnerOp::IdentityTransition(Box::new(IdentityTransitionPayload {
            from_identity_id: [7u8; 16],
            to_identity_id: [8u8; 16],
            to_id_s_pub: [9u8; 32],
            to_id_d_pub: [10u8; 32],
            roster: vec![RosterEntry {
                cert: vec![11u8; 200],
            }],
            device_shares: vec![KeyShare {
                device_id: [12u8; 16],
                hpke_ciphertext: vec![13u8; 80],
            }],
            identity_share: Some(ByteBuf::from(vec![14u8; 112])),
            prev_sig: [15u8; 64],
            next_sig: [16u8; 64],
        }))
    }

    #[test]
    fn an_identity_transition_round_trips_through_the_op_codec() {
        let op = transition();
        let back = decode_inner_op(&encode_inner_op(&op).expect("encode")).expect("decode");
        let (InnerOp::IdentityTransition(a), InnerOp::IdentityTransition(b)) = (&op, &back) else {
            panic!("the variant must survive the round trip");
        };
        assert_eq!(a, b);
    }

    /// The wire encoding is externally tagged, exactly as the module docs say.
    /// Pinned here for the reason `control_op`'s `Recipient` test pins its
    /// shape: a serde attribute added upstream must not silently re-shape a
    /// signed op, and this one carries the account's whole trust root.
    #[test]
    fn identity_transition_encodes_as_a_single_entry_map() {
        let bytes = encode_inner_op(&transition()).expect("encode");
        let value: ciborium::value::Value = ciborium::de::from_reader(bytes.as_slice()).unwrap();
        let ciborium::value::Value::Map(map) = value else {
            panic!("an InnerOp must encode as a map");
        };
        assert_eq!(map.len(), 1);
        assert_eq!(
            map[0].0,
            ciborium::value::Value::Text("IdentityTransition".into())
        );
        // Boxing must not show on the wire: `Box<T>` is transparent to serde,
        // so the entry is the payload map and not a wrapper around it.
        assert!(matches!(map[0].1, ciborium::value::Value::Map(_)));
    }

    fn cbor(value: &ciborium::value::Value) -> Vec<u8> {
        let mut buf = Vec::new();
        ciborium::ser::into_writer(value, &mut buf).unwrap();
        buf
    }

    /// The probe reads the derive's own list. Were it to come back empty,
    /// every op would read as unknown and park, including a damaged op of a
    /// family this build applies, so the list is pinned from both ends.
    #[test]
    fn known_kinds_is_the_derives_variant_list() {
        let kinds = known_kinds();
        assert_eq!(kinds.first(), Some(&"TaskCreate"));
        assert_eq!(kinds.last(), Some(&"IdentityFollow"));
        for name in [
            "BlockCreate",
            "AttachmentDelete",
            "FocusInterrupt",
            "KeyEnvelope",
            "IdentityTransition",
        ] {
            assert!(kinds.contains(&name), "{name} is declared");
        }
        let bytes = encode_inner_op(&transition()).unwrap();
        assert!(unknown_kind(&bytes).is_none(), "a known op is not unknown");
    }

    /// `InnerOp` is the registry's ops, in registry order, then the four
    /// control families, then `Patch`, then `StreamDigest`, then the two
    /// feature control families, then the identity-signed revocation, then the
    /// withdrawal, then the identity-signed withdrawal, then the share grant,
    /// revocation and decline, then the re-seal request, then the shared
    /// Stream's writer cert and grant copy, then the read-bound claim, then the key request, then the followed replacement — read
    /// out of the derive, so it is the list the decoder actually accepts.
    #[test]
    fn the_derive_declares_the_registry_ops_then_the_control_families() {
        let mut expected: Vec<&str> = sunrise_id::registry::ENTITIES
            .iter()
            .flat_map(|e| e.ops.iter().map(|o| o.variant))
            .collect();
        expected.extend([
            "KeyEnvelope",
            "DeviceRevoke",
            "DeviceCertPublish",
            "IdentityTransition",
            "Patch",
            "StreamDigest",
            "VaultRequires",
            "DeviceFeatures",
            "DeviceRevokeByIdentity",
            "DeviceRevokeWithdraw",
            "DeviceRevokeWithdrawByIdentity",
            "ShareGrant",
            "ShareRevoke",
            "ShareDecline",
            "ShareResealRequest",
            "StreamWriterCert",
            "StreamShareGrant",
            "DeviceReadBound",
            "DeviceKeyRequest",
            "IdentityFollow",
        ]);
        assert_eq!(known_kinds(), expected.as_slice());
    }

    /// ADR-0043 §5's shape: a single-entry map keyed `StreamDigest`, holding
    /// `frontier` as an array of `[device_id, n, root]` triples and `digest`
    /// as a byte string, with an unknown key kept through a round trip.
    #[test]
    fn a_stream_digest_encodes_as_the_adr_shape_and_is_a_control_op() {
        use ciborium::value::Value;
        let mut unknown = Unknowns::new();
        unknown.insert(
            "x_later".into(),
            sunrise_cbor::CborValue(Value::Integer(7.into())),
        );
        let op = InnerOp::StreamDigest(StreamDigestPayload {
            frontier: vec![FrontierWire([1; 16], 3, [2; 32])],
            digest: [9; 32],
            unknown,
        });
        let bytes = encode_inner_op(&op).unwrap();
        let value: Value = ciborium::de::from_reader(bytes.as_slice()).unwrap();
        let Value::Map(outer) = value else {
            panic!("not a map")
        };
        assert_eq!(outer[0].0, Value::Text("StreamDigest".into()));
        let Value::Map(fields) = &outer[0].1 else {
            panic!("payload not a map")
        };
        let get = |k: &str| {
            fields
                .iter()
                .find(|(key, _)| *key == Value::Text(k.into()))
                .map(|(_, v)| v)
        };
        assert_eq!(
            get("frontier"),
            Some(&Value::Array(vec![Value::Array(vec![
                Value::Bytes(vec![1; 16]),
                Value::Integer(3.into()),
                Value::Bytes(vec![2; 32]),
            ])]))
        );
        assert_eq!(get("digest"), Some(&Value::Bytes(vec![9; 32])));
        assert_eq!(get("x_later"), Some(&Value::Integer(7.into())));

        let back = decode_inner_op(&bytes).unwrap();
        let (InnerOp::StreamDigest(a), InnerOp::StreamDigest(b)) = (&op, &back) else {
            panic!("decoded to another variant");
        };
        assert_eq!(a, b);
        assert_eq!(back.inner_kind(), "stream.digest");
        assert_eq!(back.target_kind(), "stream");
        assert_eq!(back.effect(), OpEffect::Control);
        assert_eq!(back.entity_kind(), EntityKind::Stream);
        assert!(back.is_control());
    }

    /// The op-log strings every stored op already carries. Generating the
    /// routing from the registry must not move one, and a registry edit that
    /// would is caught here rather than in a vault.
    #[test]
    fn entity_op_log_tags_are_pinned() {
        let tags: Vec<(&str, &str, &str)> = sunrise_id::registry::ENTITIES
            .iter()
            .flat_map(|e| e.ops.iter().map(move |o| (o.variant, o.inner_kind, e.tag)))
            .collect();
        assert_eq!(
            tags,
            [
                ("TaskCreate", "task.create", "task"),
                ("TaskUpdate", "task.update", "task"),
                ("TaskDelete", "task.delete", "task"),
                ("StreamCreate", "stream.create", "stream"),
                ("StreamUpdate", "stream.update", "stream"),
                ("StreamDelete", "stream.delete", "stream"),
                ("ContextCreate", "context.create", "context"),
                ("ContextUpdate", "context.update", "context"),
                ("ContextDelete", "context.delete", "context"),
                ("RoutineCreate", "routine.create", "routine"),
                ("RoutineUpdate", "routine.update", "routine"),
                ("RoutineDelete", "routine.delete", "routine"),
                ("BlockCreate", "block.create", "block"),
                ("BlockUpdate", "block.update", "block"),
                ("BlockDelete", "block.delete", "block"),
                ("AttachmentCreate", "attachment.create", "attachment"),
                ("AttachmentDelete", "attachment.delete", "attachment"),
                ("FocusStart", "focus.start", "focus_session"),
                ("FocusEnd", "focus.end", "focus_session"),
                ("FocusInterrupt", "focus.interrupt", "focus_session"),
                ("ReviewSnapshotCreate", "review.snapshot", "review_snapshot"),
            ]
        );
    }

    #[test]
    fn a_variant_this_build_does_not_declare_is_an_unknown_kind() {
        use ciborium::value::Value;
        let newtype = cbor(&Value::Map(vec![(
            Value::Text("FutureKind".into()),
            Value::Map(vec![(Value::Text("x".into()), Value::Integer(1.into()))]),
        )]));
        assert!(matches!(
            decode_inner_op(&newtype),
            Err(InnerOpError::UnknownKind(k)) if k == "FutureKind"
        ));
        let unit = cbor(&Value::Text("FutureUnit".into()));
        assert!(matches!(
            decode_inner_op(&unit),
            Err(InnerOpError::UnknownKind(k)) if k == "FutureUnit"
        ));
    }

    /// Only the variant name decides. A family this build reads, with a
    /// payload that does not decode, is damage and not a newer build's op,
    /// and so is anything that is not an externally tagged op at all.
    #[test]
    fn damage_is_never_an_unknown_kind() {
        use ciborium::value::Value;
        let cases = [
            cbor(&Value::Map(vec![(
                Value::Text("TaskCreate".into()),
                Value::Integer(7.into()),
            )])),
            cbor(&Value::Map(vec![
                (Value::Text("FutureA".into()), Value::Null),
                (Value::Text("FutureB".into()), Value::Null),
            ])),
            cbor(&Value::Map(vec![(Value::Integer(1.into()), Value::Null)])),
            cbor(&Value::Integer(3.into())),
            vec![0xff, 0x00, 0x13],
        ];
        for bytes in cases {
            assert!(
                matches!(decode_inner_op(&bytes), Err(InnerOpError::Cbor(_))),
                "{bytes:02x?} must stay damage"
            );
        }
    }

    /// `n` one-element arrays around the integer 1.
    fn nest(n: usize) -> ciborium::value::Value {
        use ciborium::value::Value;
        let mut v = Value::Integer(1.into());
        for _ in 0..n {
            v = Value::Array(vec![v]);
        }
        v
    }

    /// Arrays, maps and tags enclosing one another in `v`, `v` included.
    fn depth(v: &ciborium::value::Value) -> usize {
        use ciborium::value::Value;
        match v {
            Value::Array(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
            Value::Map(entries) => {
                1 + entries
                    .iter()
                    .map(|(k, v)| depth(k).max(depth(v)))
                    .max()
                    .unwrap_or(0)
            }
            Value::Tag(_, inner) => 1 + depth(inner),
            _ => 0,
        }
    }

    /// `{"TaskCreate": task}` for a minimal task carrying one field no build
    /// knows, `"zz_newer"`, nested `levels` arrays deep.
    fn task_create_with_unknown(levels: usize) -> ciborium::value::Value {
        use ciborium::value::Value;
        let text = |s: &str| Value::Text(s.into());
        let eref = |kind, b| Value::serialized(&EntityRef::new(kind, [b; 16])).unwrap();
        let task = Value::Map(vec![
            (text("id"), eref(EntityKind::Task, 1)),
            (text("created_at"), text("2026-01-01T00:00:00Z")),
            (text("updated_at"), text("2026-01-01T00:00:00Z")),
            (text("stream_id"), eref(EntityKind::Stream, 2)),
            (text("title"), text("t")),
            (text("state"), text("todo")),
            (text("zz_newer"), nest(levels)),
        ]);
        Value::Map(vec![(text("TaskCreate"), task)])
    }

    /// The deepest inner op the format defines is eight levels, an OR-set
    /// remove in a `Patch`, and the deepest this build writes is seven, a
    /// preference `Patch` of a `{day, at}` value. Both decode, which pins
    /// `sunrise_cbor::MAX_DOC_DEPTH`'s stated floor from the format side.
    #[test]
    fn the_deepest_shapes_the_format_defines_decode() {
        use ciborium::value::Value;
        let text = |s: &str| Value::Text(s.into());
        let tag = Value::Array(vec![
            Value::Bytes(vec![1; 16]),
            Value::Bytes(vec![2; 16]),
            Value::Integer(3.into()),
        ]);
        let remove = Value::Map(vec![(
            text("Patch"),
            Value::Map(vec![
                (
                    text("ref"),
                    Value::serialized(&EntityRef::new(EntityKind::Task, [1; 16])).unwrap(),
                ),
                (
                    text("fields"),
                    Value::Map(vec![(
                        text("contexts"),
                        Value::Map(vec![(
                            text("remove"),
                            Value::Array(vec![Value::Array(vec![
                                text("ctx_x"),
                                Value::Array(vec![tag]),
                            ])]),
                        )]),
                    )]),
                ),
            ]),
        )]);
        assert_eq!(depth(&remove), 8);
        assert!(matches!(
            decode_inner_op(&cbor(&remove)),
            Ok(InnerOp::Patch(_))
        ));

        let preference = Value::Map(vec![(
            text("Patch"),
            Value::Map(vec![
                (
                    text("ref"),
                    Value::serialized(&EntityRef::new(EntityKind::Preferences, [1; 16])).unwrap(),
                ),
                (
                    text("fields"),
                    Value::Map(vec![(
                        text("values"),
                        Value::Map(vec![(
                            text("map"),
                            Value::Map(vec![(
                                text("review.cadence"),
                                Value::Map(vec![(
                                    text("set"),
                                    Value::Map(vec![
                                        (text("day"), text("FR")),
                                        (text("at"), text("16:00:00")),
                                    ]),
                                )]),
                            )]),
                        )]),
                    )]),
                ),
            ]),
        )]);
        assert_eq!(depth(&preference), 7);
        assert!(matches!(
            decode_inner_op(&cbor(&preference)),
            Ok(InnerOp::Patch(_))
        ));
    }

    /// A newer build's field may nest until the whole op is
    /// `MAX_DOC_DEPTH` deep, and is kept. One level more is `TooDeep`, named
    /// by the op's variant so the parked row says what it was, and never
    /// `Cbor`: the receive path parks it rather than refusing it.
    #[test]
    fn an_op_is_read_to_the_document_depth_and_too_deep_past_it() {
        use ciborium::value::Value;
        use sunrise_cbor::MAX_DOC_DEPTH;
        // The op's map and the task's map are two of the levels.
        let at = task_create_with_unknown(MAX_DOC_DEPTH - 2);
        assert_eq!(depth(&at), MAX_DOC_DEPTH);
        let Ok(InnerOp::TaskCreate(task)) = decode_inner_op(&cbor(&at)) else {
            panic!("an op at the bound decodes");
        };
        assert_eq!(
            task.unknown.get("zz_newer").map(|v| v.0.clone()),
            Some(nest(MAX_DOC_DEPTH - 2)),
            "the deep field is kept, not dropped"
        );

        let over = cbor(&task_create_with_unknown(MAX_DOC_DEPTH - 1));
        assert!(matches!(
            decode_inner_op(&over),
            Err(InnerOpError::TooDeep(k)) if k == "TaskCreate"
        ));
        assert_eq!(tagged_name(&over).as_deref(), Some("TaskCreate"));

        // A family this build does not know is unknown first, however deep.
        let Value::Map(mut entries) = task_create_with_unknown(MAX_DOC_DEPTH) else {
            unreachable!()
        };
        entries[0].0 = Value::Text("FutureKind".into());
        assert!(matches!(
            decode_inner_op(&cbor(&Value::Map(entries))),
            Err(InnerOpError::UnknownKind(k)) if k == "FutureKind"
        ));

        // A deep nest that is not an externally tagged op at all is damage,
        // refused at its first header without descending, however deep it
        // goes and whether or not the bytes could hold its body.
        assert!(matches!(
            decode_inner_op(&cbor(&nest(MAX_DOC_DEPTH + 1))),
            Err(InnerOpError::Cbor(_))
        ));
        assert!(matches!(
            decode_inner_op(&[0x81; 4096]),
            Err(InnerOpError::Cbor(_))
        ));
        assert_eq!(tagged_name(&[0x81; 4096]), None);

        // A known variant over a deep, truncated nest is too deep, not
        // truncated: the bound is met before the end of the bytes is.
        let mut truncated = vec![0xa1, 0x6a];
        truncated.extend_from_slice(b"TaskCreate");
        truncated.extend([0xa1, 0x68]);
        truncated.extend_from_slice(b"zz_newer");
        truncated.extend([0x81; 4096]);
        assert!(matches!(
            decode_inner_op(&truncated),
            Err(InnerOpError::TooDeep(k)) if k == "TaskCreate"
        ));
    }

    /// The six tables every new variant has to be added to, asserted together
    /// so that a family added with five of them cannot pass on the strength of
    /// the one that happened to be exercised elsewhere.
    #[test]
    fn an_identity_transition_is_classed_as_a_control_op_everywhere() {
        let op = transition();
        assert_eq!(op.inner_kind(), "identity.transition");
        assert_eq!(op.target_kind(), "identity");
        assert_eq!(
            op.target_ref(),
            EntityRef::new(EntityKind::Identity, [8u8; 16]),
            "the ref names the successor, which is what the op brings about"
        );
        assert_eq!(op.effect(), OpEffect::Control);
        assert_eq!(op.entity_kind(), EntityKind::Identity);
        assert!(op.is_control());
    }

    /// Any CBOR value a peer could send as a payload: scalars, and arrays and
    /// maps of them a few levels deep.
    fn any_value() -> impl proptest::strategy::Strategy<Value = ciborium::value::Value> {
        use ciborium::value::Value;
        use proptest::prelude::*;
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::Bool),
            any::<i64>().prop_map(|n| Value::Integer(n.into())),
            "[a-z_]{0,12}".prop_map(Value::Text),
            proptest::collection::vec(any::<u8>(), 0..24).prop_map(Value::Bytes),
        ];
        leaf.prop_recursive(4, 32, 4, |inner| {
            prop_oneof![
                proptest::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
                proptest::collection::vec((inner.clone(), inner), 0..4).prop_map(Value::Map),
            ]
        })
    }

    /// An `UnknownKind` names a family this build does not declare, and only
    /// that: the class a receiver parks rather than refuses.
    fn unknown_kind_is_unknown(r: &Result<InnerOp, InnerOpError>) -> bool {
        match r {
            Err(InnerOpError::UnknownKind(name)) => !known_kinds().contains(&name.as_str()),
            _ => true,
        }
    }

    proptest::proptest! {
        /// Bytes off the wire never panic the decoder, and whatever error it
        /// returns is in its documented classes.
        #[test]
        fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..512)) {
            let r = decode_inner_op(&bytes);
            proptest::prop_assert!(unknown_kind_is_unknown(&r));
        }

        /// A valid op with any byte replaced, or cut short, still decodes to
        /// a documented outcome without panicking.
        #[test]
        fn a_mutated_op_never_panics(
            at in proptest::prelude::any::<proptest::sample::Index>(),
            byte in proptest::prelude::any::<u8>(),
            cut in proptest::prelude::any::<bool>(),
        ) {
            let mut bytes = encode_inner_op(&transition()).unwrap();
            let i = at.index(bytes.len());
            if cut {
                bytes.truncate(i);
            } else {
                bytes[i] = byte;
            }
            let r = decode_inner_op(&bytes);
            proptest::prop_assert!(unknown_kind_is_unknown(&r));
        }

        /// A known family's name never reads as `UnknownKind`, whatever
        /// payload it carries: a damaged op of a family this build reads is
        /// reported as damage.
        #[test]
        fn a_known_name_is_never_an_unknown_kind(
            kind in proptest::sample::select(known_kinds()),
            payload in any_value(),
        ) {
            use ciborium::value::Value;
            let bytes = cbor(&Value::Map(vec![(Value::Text(kind.to_owned()), payload)]));
            proptest::prop_assert!(!matches!(decode_inner_op(&bytes), Err(InnerOpError::UnknownKind(_))));
        }

        /// A name this build does not declare is `UnknownKind` carrying that
        /// name, whatever payload sits under it.
        #[test]
        fn an_undeclared_name_is_an_unknown_kind(
            kind in "[A-Z][A-Za-z]{0,16}".prop_filter("undeclared", |k| !known_kinds().contains(&k.as_str())),
            payload in any_value(),
        ) {
            use ciborium::value::Value;
            let bytes = cbor(&Value::Map(vec![(Value::Text(kind.clone()), payload)]));
            proptest::prop_assert!(matches!(
                decode_inner_op(&bytes),
                Err(InnerOpError::UnknownKind(k)) if k == kind
            ));
        }
    }
}
