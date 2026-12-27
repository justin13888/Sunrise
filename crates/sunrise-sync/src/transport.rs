//! Transport trait — abstracts over the WS / HTTP/2 long-poll wire.
//!
//! Concrete implementations live elsewhere:
//! - `sunrise-server` uses tokio-tungstenite for the WS server side.
//! - The desktop / web / TUI clients each plug their own concrete WS client.
//! - In-process simulation transports are used for the multi-device tests.

use async_trait::async_trait;
use thiserror::Error;

/// Transport-level errors.
#[derive(Debug, Error)]
pub enum TransportError {
    /// Network unreachable / connection refused.
    #[error("transport unavailable: {0}")]
    Unavailable(String),
    /// Authoritative server-issued error frame.
    #[error("server error: {code} {message}")]
    Server {
        /// Stable wire-error code.
        code: &'static str,
        /// Human-readable summary.
        message: String,
        /// How long the relay asked the client to wait before trying again:
        /// the refusal's `Retry-After`, when it sent one in the delta-seconds
        /// form. The sync driver waits at least this long before its next
        /// reconnect instead of re-hitting a rate-limited relay on its own
        /// backoff schedule.
        retry_after: Option<std::time::Duration>,
    },
    /// Encode/decode error somewhere in the framing or CBOR layer.
    #[error("protocol error: {0}")]
    Protocol(String),
    /// Operation cancelled (e.g., shutdown).
    #[error("transport cancelled")]
    Cancelled,
    /// This transport has no account API behind it.
    ///
    /// The loopback and in-process transports carry the op stream and nothing
    /// else; asking one of them to change an account's device list is a
    /// category error rather than a failure, and the caller distinguishes the
    /// two — an unsupported transport leaves the request queued for a
    /// transport that does support it, where a failure counts as an attempt.
    #[error("transport has no account API")]
    Unsupported,
}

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
    /// The committed blob holding the record; [`Transport::blob_fetch`]
    /// reads it.
    pub blob_id: [u8; 16],
    /// The record's size in bytes.
    pub size_bytes: u64,
}

/// The highest `seq` of each device the relay ever stored of a stream, by
/// stream and device ([`Transport::relay_heads`]).
pub type RelayHeads = std::collections::HashMap<[u8; 16], std::collections::HashMap<[u8; 16], u64>>;

/// What [`Transport::snapshot_pin`] came to.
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
    /// The committed blob holding the bundle; [`Transport::blob_fetch`] reads
    /// it.
    pub blob_id: [u8; 16],
    /// The digest of the bundle's manifest its publisher sent. The relay
    /// cannot check it; a reader that needs the manifest fetches the bundle.
    pub manifest_digest: [u8; 32],
}

/// What [`Transport::key_bundle_pin`] came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyBundlePinned {
    /// The bundle is pinned.
    Pinned,
    /// The pin named as replaced is not the one in place: another device
    /// pinned since it was read. Nothing was written.
    Superseded,
}

/// What [`Transport::identity_chain_pin`] came to (ADR-0070).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityChainPinned {
    /// The chain is pinned.
    Pinned,
    /// The chain named as replaced is not the one in place: another device
    /// pinned since it was read. Nothing was written.
    Superseded,
}

/// Async wire transport. Both client and server sides implement this.
///
/// Each call sends or receives a complete *frame* — the framing layer in
/// `sunrise-wire-protocol::frame` is the unit of work.
///
/// # The four blob operations
///
/// They are on this trait and not on a client of their own for the reason
/// [`Transport::revoke_device`] is: the driver already holds exactly one
/// transport, already holds the device binding that signs every one of these
/// routes, and is already the only thing in the client that knows whether the
/// relay is reachable. A second HTTP client beside it would need its own copy
/// of the base URL, the bearer, the signer and the reachability state, and
/// would be a second thing to keep in step with all four.
///
/// They are *four* operations rather than one `upload_blob`, because the
/// sequencing is where the idempotency lives and that is a policy decision the
/// core takes and tests — see `sunrise_core::blob_sync`. A transport that ran
/// the whole two-phase commit itself would own the decision about what to do
/// with a half-finished upload, and would own it four times over once there is
/// a second transport.
#[async_trait]
pub trait Transport: Send + Sync {
    /// Send one already-encoded frame.
    async fn send_frame(&mut self, frame: Vec<u8>) -> Result<(), TransportError>;

    /// Await one decoded frame. Returns `None` on graceful close.
    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError>;

    /// Initiate graceful close.
    async fn close(&mut self) -> Result<(), TransportError>;

    /// Ask the relay to stop accepting `device_id`'s uploads and to end any
    /// session it is holding.
    ///
    /// `device_id` is the **vault-side** id — the one a `device_revoke` op
    /// names and the only one a revoking device holds. The relay's own id for
    /// a device is a ULID it mints at registration and never sends back
    /// through the op stream.
    ///
    /// This is out-of-band on purpose and is the only way it can be done. A
    /// `device_revoke` is an inner op sealed under the vault-meta Stream key,
    /// so the relay cannot read it; promoting the revoked id into the cleartext
    /// envelope header would tell the relay which of an account's devices had
    /// been revoked and when, for every account it serves, which is the
    /// metadata leak the blind-relay property exists to prevent.
    ///
    /// Defaulted to [`TransportError::Unsupported`] because the frame-only
    /// transports have no account API to call; `SseTransport` overrides it.
    async fn revoke_device(
        &mut self,
        _device_id: [u8; 16],
    ) -> Result<RevokeOutcome, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// Ask the relay to accept `device_id` again, on this device's word as the
    /// one that revoked it (ADR-0056 §5).
    ///
    /// The inverse of [`Transport::revoke_device`], addressed the same way by
    /// the **vault-side** id, and out-of-band for the same reason. The relay
    /// accepts it only from the device it recorded as the revoker, and only
    /// signed, so a transport with no device binding hears
    /// [`ReinstateOutcome::NotRevoker`].
    ///
    /// Defaulted to [`TransportError::Unsupported`] as `revoke_device` is.
    async fn reinstate_device(
        &mut self,
        _device_id: [u8; 16],
    ) -> Result<ReinstateOutcome, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `POST /api/v1/sync/heads`: how far the relay's log of each of `streams`
    /// reaches, per originating device, evicted ops included (ADR-0086). Every
    /// stream asked is in the answer; a device left out of one never had an op
    /// in it here.
    ///
    /// Read before anything is sent in a session. A head is a maximum, so a
    /// later op hides what the relay lost below it.
    ///
    /// [`TransportError::Unsupported`] from a relay older than the route.
    async fn relay_heads(&mut self, _streams: &[[u8; 16]]) -> Result<RelayHeads, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `POST /api/v1/blobs/init`: reserve an upload id for `chunk_count` chunks
    /// totalling `size_bytes` of ciphertext, under `stream_id`.
    ///
    /// The returned id is the **only** thing that keeps a retry from costing
    /// the relay a second pending directory, so a caller that stores it is
    /// expected to keep it and re-use it rather than calling this again.
    ///
    /// `size_bytes` is advisory — the relay checks the real total at finalize —
    /// but it is checked against the per-attachment ceiling here, so an
    /// oversized attachment is refused before a byte is uploaded.
    async fn blob_init(
        &mut self,
        _stream_id: &[u8; 16],
        _chunk_count: u32,
        _size_bytes: u64,
    ) -> Result<String, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `PUT /api/v1/blobs/{upload_id}/{chunk_idx}`: store one chunk of opaque
    /// ciphertext under a reserved upload.
    ///
    /// Idempotent at the relay: the chunk is written at a path derived from
    /// the upload id and the index, so re-sending one overwrites it in place.
    async fn blob_put_chunk(
        &mut self,
        _upload_id: &str,
        _chunk_idx: u32,
        _bytes: &[u8],
    ) -> Result<(), TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `POST /api/v1/blobs/finalize`: check every stored chunk and commit.
    ///
    /// `chunk_hashes` are BLAKE3 over each sealed chunk, in order;
    /// `ciphertext_hash` is BLAKE3 over their concatenation. The relay re-hashes
    /// what it actually holds and refuses the commit on any disagreement, so
    /// these are a claim being checked rather than a claim being trusted.
    async fn blob_finalize(
        &mut self,
        _upload_id: &str,
        _ciphertext_hash: &[u8; 32],
        _chunk_hashes: &[[u8; 32]],
    ) -> Result<BlobCommit, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `GET /api/v1/blobs/{blob_id}`: the committed chunks, concatenated.
    ///
    /// `Ok(None)` for a blob the relay does not hold — which covers "never
    /// uploaded", "uploaded by a device that has not finished yet" and "not
    /// this account's blob" alike, because the relay answers all three with one
    /// 404 so that the route cannot be used to probe for another account's
    /// ciphertext.
    ///
    /// The body carries no framing between chunks;
    /// `sunrise_crypto::split_sealed` recovers the boundaries.
    async fn blob_fetch(&mut self, _blob_id: &[u8; 16]) -> Result<Option<Vec<u8>>, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `GET /api/v1/blobs/{blob_id}?grant=`: [`Transport::blob_fetch`] of a
    /// blob in a Stream another account shared with this one, read through
    /// the viewer grant `grant` this account claimed for it (ADR-0074). The
    /// relay serves it from the account that registered the grant.
    ///
    /// `Ok(None)` as for [`Transport::blob_fetch`]. A grant not in force for
    /// this account is `RELAY_GRANT_REVOKED`.
    async fn blob_fetch_granted(
        &mut self,
        _blob_id: &[u8; 16],
        _grant: &[u8; 16],
    ) -> Result<Option<Vec<u8>>, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `GET /api/v1/snapshots/{stream_id}`: the stream's pinned snapshot
    /// record, or `Ok(None)` when the relay holds none.
    ///
    /// A record is a blob, not a frame, because a stream's snapshot outgrows
    /// the 4 MiB frame cap (ADR-0068); the pin names it and
    /// [`Transport::blob_fetch`] reads it.
    async fn snapshot_latest(
        &mut self,
        _stream_id: &[u8; 16],
    ) -> Result<Option<SnapshotPin>, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `GET /api/v1/snapshots/{stream_id}?grant=`: the snapshot record the
    /// owner of a Stream shared with this account pinned for it, read through
    /// the viewer grant `grant` this account claimed (ADR-0074 §6). The pin
    /// names a blob of the owner's, which [`Transport::blob_fetch_granted`]
    /// reads under the same grant.
    ///
    /// `Ok(None)` when the owner pins none. A grant not in force for this
    /// account and Stream is `RELAY_GRANT_REVOKED`.
    async fn snapshot_latest_granted(
        &mut self,
        _stream_id: &[u8; 16],
        _grant: &[u8; 16],
    ) -> Result<Option<SnapshotPin>, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `PUT /api/v1/snapshots/{stream_id}`: make the committed blob
    /// `blob_id` the stream's latest snapshot record, provided the pin in place
    /// is the one `replaces` names (`None`: no pin in place). The relay deletes
    /// the blob the previous pin named.
    ///
    /// A relay from before the condition ignores it and pins the record
    /// whatever is in place.
    async fn snapshot_pin(
        &mut self,
        _stream_id: &[u8; 16],
        _blob_id: &[u8; 16],
        _replaces: Option<&[u8; 16]>,
    ) -> Result<SnapshotPinned, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `GET /api/v1/accounts/me/key_bundle`: the account's pinned key bundle,
    /// or `Ok(None)` when the relay holds none (ADR-0069).
    async fn key_bundle_latest(&mut self) -> Result<Option<KeyBundlePin>, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `PUT /api/v1/accounts/me/key_bundle`: make the committed blob
    /// `blob_id` the account's key bundle, provided the pin in place is the
    /// one `replaces` names (`None`: no pin in place).
    async fn key_bundle_pin(
        &mut self,
        _blob_id: &[u8; 16],
        _manifest_digest: &[u8; 32],
        _replaces: Option<&[u8; 16]>,
    ) -> Result<KeyBundlePinned, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `GET /api/v1/accounts/me/identity_chain`: the account's pinned identity
    /// chain record, or `Ok(None)` when the relay holds none (ADR-0070).
    async fn identity_chain_latest(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `PUT /api/v1/accounts/me/identity_chain`: pin `chain`, provided the
    /// record in place is the one whose BLAKE3 digest `replaces` names
    /// (`None`: no record in place).
    async fn identity_chain_pin(
        &mut self,
        _chain: &[u8],
        _replaces: Option<&[u8; 32]>,
    ) -> Result<IdentityChainPinned, TransportError> {
        Err(TransportError::Unsupported)
    }

    /// `PUT /api/v1/accounts/me/recovery_blob`: replace the account's sealed
    /// recovery blob with `blob`. The relay keeps a few bytes of the one it
    /// replaces, so the code that opened it fails with a reason rather than
    /// as a mistyped code (ADR-0070).
    async fn recovery_blob_replace(&mut self, _blob: &[u8]) -> Result<(), TransportError> {
        Err(TransportError::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    /// In-process transport that pairs two endpoints via shared queues.
    /// Used for unit-test convergence scenarios.
    struct LoopbackEnd {
        outbound: Arc<Mutex<Vec<Vec<u8>>>>,
        inbound: Arc<Mutex<Vec<Vec<u8>>>>,
        closed: bool,
    }

    #[async_trait]
    impl Transport for LoopbackEnd {
        async fn send_frame(&mut self, frame: Vec<u8>) -> Result<(), TransportError> {
            if self.closed {
                return Err(TransportError::Cancelled);
            }
            self.outbound.lock().await.push(frame);
            Ok(())
        }

        async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
            if self.closed {
                return Ok(None);
            }
            let mut q = self.inbound.lock().await;
            Ok(q.pop())
        }

        async fn close(&mut self) -> Result<(), TransportError> {
            self.closed = true;
            Ok(())
        }
    }

    #[tokio::test]
    async fn loopback_send_recv() {
        let a_to_b = Arc::new(Mutex::new(Vec::new()));
        let b_to_a = Arc::new(Mutex::new(Vec::new()));
        let mut a = LoopbackEnd {
            outbound: a_to_b.clone(),
            inbound: b_to_a.clone(),
            closed: false,
        };
        let mut b = LoopbackEnd {
            outbound: b_to_a.clone(),
            inbound: a_to_b.clone(),
            closed: false,
        };
        a.send_frame(vec![1, 2, 3]).await.unwrap();
        let got = b.recv_frame().await.unwrap();
        assert_eq!(got, Some(vec![1, 2, 3]));
    }

    /// The frame-only defaults are a documented contract, not a placeholder.
    ///
    /// `LoopbackEnd` overrides `send_frame`, `recv_frame` and `close` and
    /// nothing else, which is exactly the shape the trait's defaults exist
    /// for. Each account-API method must answer [`TransportError::Unsupported`]
    /// so its caller can leave the request queued for a transport that has one
    /// — a default that silently returned `Ok` would erase the distinction
    /// between "this transport cannot" and "this attempt failed", which is the
    /// whole reason that variant is spelled out rather than folded into
    /// `Unavailable`.
    ///
    /// `revoke_device` and `blob_finalize` are here for completeness: their
    /// return types have no `Default`, so a mutant cannot rewrite them to `Ok`
    /// and the type system already holds those two. The other three are not
    /// held by anything else.
    #[tokio::test]
    async fn a_frame_only_transport_supports_no_account_api() {
        let mut t = LoopbackEnd {
            outbound: Arc::new(Mutex::new(Vec::new())),
            inbound: Arc::new(Mutex::new(Vec::new())),
            closed: false,
        };
        assert!(
            matches!(
                t.revoke_device([0u8; 16]).await,
                Err(TransportError::Unsupported)
            ),
            "a loopback has no account API to revoke against"
        );
        assert!(
            matches!(
                t.blob_init(&[0u8; 16], 1, 1).await,
                Err(TransportError::Unsupported)
            ),
            "an upload id a loopback minted would name a reservation no relay holds"
        );
        assert!(
            matches!(
                t.blob_put_chunk("upload", 0, &[0u8]).await,
                Err(TransportError::Unsupported)
            ),
            "a chunk a loopback accepted would be a chunk nothing stored"
        );
        assert!(
            matches!(
                t.blob_finalize("upload", &[0u8; 32], &[[0u8; 32]]).await,
                Err(TransportError::Unsupported)
            ),
            "a commit a loopback confirmed would be a commit no relay made"
        );
        assert!(
            matches!(
                t.blob_fetch(&[0u8; 16]).await,
                Err(TransportError::Unsupported)
            ),
            "`Ok(None)` here would read as 'the relay does not hold it' about a relay that was never asked"
        );
        assert!(
            matches!(
                t.blob_fetch_granted(&[0u8; 16], &[1u8; 16]).await,
                Err(TransportError::Unsupported)
            ),
            "a shared blob a loopback said was absent would be one no owner's relay was asked for"
        );
        assert!(
            matches!(
                t.snapshot_latest_granted(&[0u8; 16], &[1u8; 16]).await,
                Err(TransportError::Unsupported)
            ),
            "`Ok(None)` here would read as 'the owner pins no snapshot' about a relay that was never asked"
        );
        assert!(
            matches!(
                t.snapshot_latest(&[0u8; 16]).await,
                Err(TransportError::Unsupported)
            ),
            "`Ok(None)` here would read as 'no snapshot is pinned' about a relay that was never asked"
        );
        assert!(
            matches!(
                t.key_bundle_latest().await,
                Err(TransportError::Unsupported)
            ),
            "`Ok(None)` here would invite a first key bundle over one the relay already holds"
        );
        assert!(
            matches!(
                t.identity_chain_latest().await,
                Err(TransportError::Unsupported)
            ),
            "an identity chain a loopback answered with would be one no relay pinned"
        );
        assert!(
            matches!(
                t.recovery_blob_replace(&[0u8]).await,
                Err(TransportError::Unsupported)
            ),
            "a replacement a loopback confirmed would leave the old recovery code in force"
        );
    }
}
