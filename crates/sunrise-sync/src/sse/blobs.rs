//! The blob surface: attachment upload and fetch, and the snapshot pin that
//! names one. `session` holds the trait methods these back.
//!
//! Each route goes through the generated relay client (`rest`), under the
//! bounds `rest` states for it. A committed blob's size and chunk count, and a
//! snapshot pin's size, are the description's required fields: a reply
//! missing one does not decode, where the hand-written reader took it as zero.

use super::rest::{bind, settle, Settled, BLOB_FETCH, CHUNK_UPLOAD, DOCUMENT_CALL};
use super::SseTransport;
use crate::transport::{BlobCommit, SnapshotPin, SnapshotPinned, TransportError};
use sunrise_relay_client::api::{self, types};

impl SseTransport {
    pub(super) async fn init_blob(
        &self,
        stream_id: &[u8; 16],
        chunk_count: u32,
        size_bytes: u64,
    ) -> Result<String, TransportError> {
        let body = types::InitRequest {
            stream_id: hex::encode(stream_id),
            chunk_count: chunk_count.into(),
            size_bytes: wire_int(size_bytes)?,
        };
        let binding = self.sign_json("POST", "/api/v1/blobs/init", Some(&body))?;
        let exchange = self.exchange(DOCUMENT_CALL)?;
        let result = exchange
            .client()
            .init_blob_upload(bind!(api::InitBlobUploadParams::default(), binding), &body)
            .await;
        match settle(&exchange, result)? {
            Settled::Value(init) => Ok(init.upload_id),
            Settled::Refused(reply) => Err(self.refuse(&reply)),
        }
    }

    pub(super) async fn put_blob_chunk(
        &self,
        upload_id: &str,
        chunk_idx: u32,
        bytes: &[u8],
    ) -> Result<(), TransportError> {
        let path = format!("/api/v1/blobs/{upload_id}/{chunk_idx}");
        let binding = self.sign_bytes("PUT", &path, bytes);
        // The head waits on the chunk arriving at the relay, so it gets the
        // upload's own patience; the reply is an ack, read as a document.
        let exchange = self.exchange(CHUNK_UPLOAD)?;
        let result = exchange
            .client()
            .put_blob_chunk(
                upload_id,
                chunk_idx.into(),
                bind!(api::PutBlobChunkParams::default(), binding),
                &hyper::body::Bytes::copy_from_slice(bytes),
            )
            .await;
        match settle(&exchange, result)? {
            Settled::Value(()) => Ok(()),
            Settled::Refused(reply) => Err(self.refuse(&reply)),
        }
    }

    pub(super) async fn finalize_blob(
        &self,
        upload_id: &str,
        ciphertext_hash: &[u8; 32],
        chunk_hashes: &[[u8; 32]],
    ) -> Result<BlobCommit, TransportError> {
        let body = types::FinalizeRequest {
            upload_id: upload_id.to_owned(),
            content_hash: hex::encode(ciphertext_hash),
            chunk_hashes: chunk_hashes.iter().map(hex::encode).collect(),
        };
        let binding = self.sign_json("POST", "/api/v1/blobs/finalize", Some(&body))?;
        let exchange = self.exchange(DOCUMENT_CALL)?;
        let result = exchange
            .client()
            .finalize_blob_upload(
                bind!(api::FinalizeBlobUploadParams::default(), binding),
                &body,
            )
            .await;
        let commit = match settle(&exchange, result)? {
            Settled::Value(commit) => commit,
            Settled::Refused(reply) => return Err(self.refuse(&reply)),
        };
        Ok(BlobCommit {
            blob_id: blob_id_of(&commit.blob_id).ok_or_else(|| {
                TransportError::Protocol("blobs/finalize returned no blob id".to_owned())
            })?,
            size_bytes: reply_int(commit.size_bytes, "blobs/finalize size_bytes")?,
            chunk_count: reply_int(commit.chunk_count, "blobs/finalize chunk_count")?,
        })
    }

    /// `GET /api/v1/blobs/{blob_id}`, through the viewer grant `grant` where
    /// one is given (ADR-0074). The query is signed with the path.
    pub(super) async fn fetch_blob(
        &self,
        blob_id: &[u8; 16],
        grant: Option<&[u8; 16]>,
    ) -> Result<Option<Vec<u8>>, TransportError> {
        let id = format!("blb_{}", hex::encode(blob_id));
        let grant = grant.map(hex::encode);
        let binding = self.sign_bytes(
            "GET",
            &granted(&format!("/api/v1/blobs/{id}"), grant.as_deref()),
            &[],
        );
        let exchange = self.exchange(BLOB_FETCH)?;
        let mut params = bind!(api::FetchBlobParams::default(), binding);
        if let Some(grant) = grant {
            params = params.grant(grant);
        }
        let result = exchange.client().fetch_blob(id, params).await;
        let reply = match settle(&exchange, result)? {
            // `Vec::from` takes the buffer over when this `Bytes` is its sole
            // owner, which a freshly fetched body is; `to_vec` would copy the
            // whole attachment while the original was still alive.
            Settled::Value(bytes) => return Ok(Some(Vec::from(bytes))),
            Settled::Refused(reply) => reply,
        };
        // The relay answers "no such blob", "not yours" and "not finished yet"
        // with one 404, deliberately — a distinguishable response would make
        // this route an oracle for whether another account holds a given
        // ciphertext. All three mean the same thing to a fetching device: the
        // bytes are not here, try later.
        if reply.status.as_u16() == 404 {
            return Ok(None);
        }
        Err(self.refuse(&reply))
    }

    /// `GET /api/v1/snapshots/{stream_id}`, through the viewer grant `grant`
    /// where one is given (ADR-0074 §6). The query is signed with the path.
    pub(super) async fn latest_snapshot(
        &self,
        stream_id: &[u8; 16],
        grant: Option<&[u8; 16]>,
    ) -> Result<Option<SnapshotPin>, TransportError> {
        let stream = hex::encode(stream_id);
        let grant = grant.map(hex::encode);
        let path = granted(&format!("/api/v1/snapshots/{stream}"), grant.as_deref());
        let binding = self.sign_empty("GET", &path)?;
        let exchange = self.exchange(DOCUMENT_CALL)?;
        let mut params = bind!(api::FetchStreamSnapshotParams::default(), binding);
        if let Some(grant) = grant {
            params = params.grant(grant);
        }
        let result = exchange
            .client()
            .fetch_stream_snapshot(stream, params)
            .await;
        let reply = match settle(&exchange, result)? {
            Settled::Value(pin) => return snapshot_pin_of(&pin).map(Some),
            Settled::Refused(reply) => reply,
        };
        // No pin, and an account the relay does not know, are one 404.
        if reply.status.as_u16() == 404 {
            return Ok(None);
        }
        Err(self.refuse(&reply))
    }

    /// `PUT /api/v1/snapshots/{stream_id}?replaces=`, the pin in place as the
    /// caller last read it, `none` where it read none. The query is signed with
    /// the path.
    pub(super) async fn pin_snapshot(
        &self,
        stream_id: &[u8; 16],
        blob_id: &[u8; 16],
        replaces: Option<&[u8; 16]>,
    ) -> Result<SnapshotPinned, TransportError> {
        let stream = hex::encode(stream_id);
        let body = types::PinSnapshotRequest {
            blob_id: format!("blb_{}", hex::encode(blob_id)),
        };
        let replaces =
            replaces.map_or_else(|| "none".to_owned(), |r| format!("blb_{}", hex::encode(r)));
        let path = format!("/api/v1/snapshots/{stream}?replaces={replaces}");
        let binding = self.sign_json("PUT", &path, Some(&body))?;
        let exchange = self.exchange(DOCUMENT_CALL)?;
        let params = bind!(api::PinStreamSnapshotParams::default(), binding).replaces(replaces);
        let result = exchange
            .client()
            .pin_stream_snapshot(stream, params, &body)
            .await;
        let reply = match settle(&exchange, result)? {
            Settled::Value(_) => return Ok(SnapshotPinned::Pinned),
            Settled::Refused(reply) => reply,
        };
        // `409 SNAPSHOT_SUPERSEDED`: another device pinned since this one read.
        // Not a failure; the caller reads the pin again.
        if reply.status.as_u16() == 409 {
            return Ok(SnapshotPinned::Superseded);
        }
        Err(self.refuse(&reply))
    }
}

/// `path` with the `?grant=` query a read through a viewer grant carries, as
/// the relay verifies the signature over it: its `path_and_query`.
fn granted(path: &str, grant: Option<&str>) -> String {
    match grant {
        Some(grant) => format!("{path}?grant={grant}"),
        None => path.to_owned(),
    }
}

/// The sixteen bytes a `blb_` + 32-hex blob id names, or `None` for anything
/// else.
pub(super) fn blob_id_of(id: &str) -> Option<[u8; 16]> {
    let mut out = [0u8; 16];
    hex::decode_to_slice(id.strip_prefix("blb_")?, &mut out).ok()?;
    Some(out)
}

/// A `StreamSnapshot`'s blob id and size.
fn snapshot_pin_of(pin: &types::StreamSnapshot) -> Result<SnapshotPin, TransportError> {
    Ok(SnapshotPin {
        blob_id: blob_id_of(&pin.blob_id)
            .ok_or_else(|| TransportError::Protocol("a snapshot pin names no blob".to_owned()))?,
        size_bytes: reply_int(pin.size_bytes, "a snapshot pin's size_bytes")?,
    })
}

/// An unsigned count in the generated model's integer type.
///
/// spargen models every integer as `i64`, `format: uint64` included, so a
/// `u64` past `i64::MAX` has no wire form here. No blob is that large: the
/// relay refuses one past `MAX_BLOB_BYTES` at `init`.
fn wire_int(n: u64) -> Result<i64, TransportError> {
    i64::try_from(n).map_err(|_| TransportError::Protocol(format!("{n} does not fit the wire")))
}

/// A count the relay sent, in the type this side holds it in.
///
/// A negative or oversized value is a malformed reply rather than a number to
/// quietly default: the hand-written reader this replaced took a missing or
/// out-of-range count as zero, and a commit that claims zero bytes is a
/// different fact from one the relay did not state.
fn reply_int<T: TryFrom<i64>>(n: i64, what: &str) -> Result<T, TransportError> {
    T::try_from(n).map_err(|_| TransportError::Protocol(format!("{what} is out of range: {n}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The size and chunk count `blob_init` sends are the caller's own, and
    /// one the wire's `i64` cannot hold is refused rather than sent wrong.
    #[test]
    fn an_unsigned_count_goes_out_unchanged_or_not_at_all() {
        for n in [0, 1, 2, 4096] {
            assert_eq!(wire_int(n).ok(), i64::try_from(n).ok(), "{n}");
        }
        assert!(matches!(
            wire_int(u64::MAX),
            Err(TransportError::Protocol(_))
        ));
    }
}
