//! What the relay says to each question a [`Transport`](super::Transport) puts to it, and what is
//! put to it where that is more than an id.

/// What the relay said about a revocation it was asked to make.
///
/// Two arms rather than `Ok(())`, because the two are different facts about
/// the user's security posture and only one of them is the outcome they asked
/// for. Collapsing them is the defect PR #86 withdrew: it read a `404` as
/// success and logged "the relay has been told to stop accepting a revoked
/// device" about a request that had named a device the relay had never heard
/// of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevokeOutcome {
    /// The relay revoked it. It will take no more uploads from that device and
    /// will tear down any stream it is holding.
    Revoked,
    /// The relay holds no active device row carrying that vault id.
    ///
    /// Terminal — retrying cannot make a row appear — but **not** success. It
    /// covers a device that was already revoked, and it covers a device that
    /// registered before it sent a `vault_device_id`, which the relay is still
    /// accepting under a row this vault cannot name.
    Unknown,
}

/// What the relay said about a reinstatement it was asked to make
/// (ADR-0056 §5).
///
/// Three arms, because each is a different thing to tell the user. Only the
/// first means the relay accepts the device again; the second is terminal and
/// is the case where the device must be paired again; the third is terminal
/// and says nothing about whether the relay accepts the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReinstateOutcome {
    /// The relay accepts the device again: it reinstated the rows this device
    /// revoked, or a row carrying the id was already active (a retry of a
    /// reinstatement that landed answers this too).
    Reinstated,
    /// Every row carrying the id is revoked and this device is not recorded as
    /// the revoker of any of them: another device revoked it, or the
    /// revocation was unsigned or predates the relay recording revokers. The
    /// relay keeps refusing the device; pairing it again is the remedy.
    NotRevoker,
    /// The relay holds no row carrying that vault id. Terminal, and not
    /// success: a device that registered before it sent a `vault_device_id`
    /// has a row this vault cannot name.
    Unknown,
}

/// What the relay committed a finalized blob as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobCommit {
    /// The relay's content address for the blob: the first sixteen bytes of
    /// BLAKE3 over its ciphertext. A client that already computed that hash
    /// knows this value before it asks, which is what lets another device fetch
    /// the blob without ever seeing a `finalize` response.
    pub blob_id: [u8; 16],
    /// Committed size in bytes.
    pub size_bytes: u64,
    /// Committed chunk count.
    pub chunk_count: u32,
}

/// A stream's latest snapshot record, as the relay pins it (ADR-0068).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotPin {
    /// The committed blob holding the record; [`Transport::blob_fetch_chunk`](super::Transport::blob_fetch_chunk)
    /// reads it.
    pub blob_id: [u8; 16],
    /// The record's size in bytes.
    pub size_bytes: u64,
}

/// The highest `seq` of each device the relay ever stored of a stream, by
/// stream and device ([`Transport::relay_heads`](super::Transport::relay_heads)).
pub type RelayHeads = std::collections::HashMap<[u8; 16], std::collections::HashMap<[u8; 16], u64>>;

/// What a relay does with a device
/// ([`Transport::device_standings`](super::Transport::device_standings)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceStanding {
    /// It serves the device.
    Active,
    /// It refuses the device: it was told of its revocation.
    Revoked,
    /// It knows no device with that id. One may still register.
    Unknown,
}

/// What a relay does with each device asked about.
pub type DeviceStandings = std::collections::HashMap<[u8; 16], DeviceStanding>;

/// A revocation told by a device that knows of it, for the one that made it
/// ([`Transport::tell_revocation`](super::Transport::tell_revocation)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToldRevocation {
    /// The revoked device.
    pub device_id: [u8; 16],
    /// The key it signs with, where the vault has it: it is kept out by that as
    /// well.
    pub device_key: Option<[u8; 32]>,
    /// The key the device that revoked it signs with. Only it can have this
    /// undone.
    pub revoked_by: [u8; 32],
    /// When it was revoked, milliseconds since the epoch.
    pub revoked_at_ms: u64,
    /// The stream the revocation is in.
    pub stream_id: [u8; 16],
    /// The device that made it.
    pub maker: [u8; 16],
    /// How far this vault has applied the ops of `maker` in `stream_id`, without a gap.
    pub seen_seq: u64,
}

/// What [`Transport::snapshot_pin`](super::Transport::snapshot_pin) came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotPinned {
    /// The record is pinned.
    Pinned,
    /// The pin named as replaced is not the one in place: another device
    /// pinned since it was read. Nothing was written.
    Superseded,
}

/// The account's pinned key bundle, as the relay states it (ADR-0069).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyBundlePin {
    /// The committed blob holding the bundle; [`Transport::blob_fetch_chunk`](super::Transport::blob_fetch_chunk) reads
    /// it.
    pub blob_id: [u8; 16],
    /// The digest of the bundle's manifest its publisher sent. The relay
    /// cannot check it; a reader that needs the manifest fetches the bundle.
    pub manifest_digest: [u8; 32],
}

/// What [`Transport::key_bundle_pin`](super::Transport::key_bundle_pin) came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyBundlePinned {
    /// The bundle is pinned.
    Pinned,
    /// The pin named as replaced is not the one in place: another device
    /// pinned since it was read. Nothing was written.
    Superseded,
}

/// What [`Transport::identity_chain_pin`](super::Transport::identity_chain_pin) came to (ADR-0070).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityChainPinned {
    /// The chain is pinned.
    Pinned,
    /// The chain named as replaced is not the one in place: another device
    /// pinned since it was read. Nothing was written.
    Superseded,
}

/// What a relay answered for one chunk of a blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlobChunk {
    /// The chunk's ciphertext.
    Bytes(Vec<u8>),
    /// The blob is there and has no chunk at this index: a reader that was
    /// never told the chunk count has read all of it.
    PastEnd,
    /// The relay holds no such blob for the reader.
    ///
    /// "Never uploaded", "uploaded by a device that has not finished yet",
    /// "collected" and "not this account's" are this one answer, because the
    /// relay gives all of them the same `404`, so that the route cannot be
    /// used to probe for another account's ciphertext.
    Absent,
}

/// The op that removed a blob's last attachment: the cleartext routing head the
/// relay already reads off every op, which is what it waits for every device to
/// acknowledge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemovingOp {
    /// The stream the op was published in.
    pub stream_id: [u8; 16],
    /// The vault id of the device that published it.
    pub device_id: [u8; 16],
    /// Its `seq` from that device.
    pub seq: u64,
}

/// A blob nothing names any more, as [`Transport::blob_delete`](super::Transport::blob_delete) tells the
/// relay of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemovedBlob {
    /// The op that removed it.
    pub removed_by: RemovingOp,
    /// How long ago that was, as far as this device can vouch for it.
    pub removed_for_ms: u64,
    /// Whether the retention period is over by this device's own clock.
    pub period_over: bool,
}

/// What the relay says of a removed blob. Durations and not times, so that no
/// clock is compared with another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobRemoval {
    /// How long until the retention period is over: 0 once it is.
    pub period_ends_in_ms: u64,
    /// Whether the relay holds the blob.
    pub held: bool,
    /// Whether it held it and has let it go.
    pub collected: bool,
}

/// What the relay says of a blob asked back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobRestored {
    /// Whether it holds the blob, which nothing will now collect.
    pub held: bool,
    /// Whether it held it and has let it go. When neither is so, the blob never
    /// arrived.
    pub erased: bool,
}
