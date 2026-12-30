//! A relay that evicts, pins and fails as a test tells it to.

use super::*;

/// A relay that has evicted ops of the Inbox, and pins what a test tells it
/// to. As the SSE transport does, a `Subscribe` drops what was still to be
/// read of the replay before it.
#[derive(Default)]
pub(super) struct EvictingRelay {
    pub(super) inbound: VecDeque<Vec<u8>>,
    /// The device and `seq` through which the Inbox's ops are gone.
    pub(super) evicted: Option<([u8; 16], u64)>,
    pub(super) pinned: Option<Vec<u8>>,
    /// The stream `pinned` is of, where it is not the Inbox.
    pub(super) pins: Option<[u8; 16]>,
    /// Never finish an Inbox replay.
    pub(super) hold_inbox: bool,
    /// Do not report the Inbox's gap: it is still on its way.
    pub(super) silent_gap: bool,
    /// A record another device pins while an upload is under way, and one it
    /// pins just before the pin that follows.
    pub(super) raced: [Option<Vec<u8>>; 2],
    /// The chunks of each upload, whose id is its index here.
    pub(super) uploads: Vec<Vec<u8>>,
    pub(super) connects: u32,
    pub(super) fetches: u32,
    /// How often a pin was read, and how many of `uploads` a test has counted.
    pub(super) asks: u32,
    pub(super) counted: usize,
    /// How many calls of the snapshot and blob routes are still answered, where
    /// they are to fail after that, and whether every upload is refused once it
    /// is whole.
    pub(super) fails_after: Option<u32>,
    pub(super) refuses: bool,
    /// How far its log reaches: `None` where it is too old to be asked, and an
    /// error where it does not answer.
    pub(super) heads: Option<Result<sunrise_sync::RelayHeads, ()>>,
    /// Whether that request is among the calls `fails_after` counts.
    pub(super) counts: Counts,
    /// How often it was asked that.
    pub(super) head_asks: u32,
    /// When it ends the connection.
    pub(super) drops: Option<Drops>,
    /// The envelopes it was sent.
    pub(super) sent: Vec<Vec<u8>>,
    /// Refuse the next chunks sent, one for each of these, for a rate limit that
    /// is over that much later.
    pub(super) limited: Vec<Duration>,
    /// Refuse every op batch for a rate limit that is over this much later, and
    /// how often it did.
    pub(super) op_limit: Option<Duration>,
    pub(super) op_refusals: u32,
}

fn rate_limited(wait: Duration) -> TransportError {
    TransportError::Server {
        code: ErrorCode::RateLimited.as_str(),
        message: "the device's budget is spent".into(),
        retry_after: Some(wait),
    }
}

/// What [`EvictingRelay::fails_after`] counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Counts {
    /// The calls of the snapshot and blob routes.
    #[default]
    Records,
    /// Those, and the requests for its heads.
    Everything,
}

/// When [`EvictingRelay`] ends the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Drops {
    /// On every op batch, which it does not take.
    EveryBatch,
    /// On the next read, and not again.
    Once,
}

impl EvictingRelay {
    fn pins(&self, stream: &[u8; 16]) -> bool {
        *stream == self.pins.unwrap_or(sunrise_domain::INBOX_STREAM_BYTES)
    }

    /// One call of the snapshot and blob routes.
    fn reached(&mut self) -> Result<(), TransportError> {
        match &mut self.fails_after {
            Some(0) => Err(TransportError::Unavailable("down".into())),
            Some(left) => {
                *left -= 1;
                Ok(())
            }
            None => Ok(()),
        }
    }
}

pub(super) struct EvictingTransport(pub(super) Arc<parking_lot::Mutex<EvictingRelay>>);

#[async_trait]
impl Transport for EvictingTransport {
    async fn send_frame(&mut self, bytes: Vec<u8>) -> Result<(), TransportError> {
        let (h, payload) = decode_frame(&bytes).unwrap();
        let frame = |kind, payload: &[u8]| encode_frame(kind, FrameFlags::EMPTY, payload).unwrap();
        let mut relay = self.0.lock();
        match h.msg_kind {
            MsgKind::Hello => {
                let ack = HelloAck {
                    server_app_v: "evicting".into(),
                    wire_proto: 1,
                    crypto_suite: 1,
                    doc_schema_floor: 1,
                    capabilities: 0,
                    server_time_ms: T0,
                };
                let mut buf = Vec::new();
                ciborium::ser::into_writer(&ack, &mut buf).unwrap();
                relay.inbound.push_back(frame(MsgKind::HelloAck, &buf));
            }
            MsgKind::Subscribe => {
                relay
                    .inbound
                    .retain(|f| decode_frame(f).unwrap().0.msg_kind == MsgKind::Ack);
                for entry in SubscribePayload::decode(&payload).unwrap().streams {
                    let inbox = entry.stream_id == sunrise_domain::INBOX_STREAM_BYTES;
                    let gapped = relay.evicted.is_some_and(|(device, through)| {
                        let held = entry.cursors.iter().find(|c| c.device_id == device);
                        inbox && held.map_or(0, |c| c.last_applied_seq) < through
                    });
                    if gapped && !relay.silent_gap {
                        let gap = ErrorPayload {
                            code: ErrorCode::SyncCursorGap,
                            reason: "evicted".into(),
                            stream_id: Some(entry.stream_id),
                        };
                        let gap = frame(MsgKind::Error, &gap.encode().unwrap());
                        relay.inbound.push_back(gap);
                    }
                    if inbox && relay.hold_inbox {
                        continue;
                    }
                    let stream_id = entry.stream_id;
                    let done = CaughtUpPayload { stream_id }.encode().unwrap();
                    relay.inbound.push_back(frame(MsgKind::StreamUpdate, &done));
                }
            }
            MsgKind::OpBatch if relay.drops == Some(Drops::EveryBatch) => {
                return Err(TransportError::Unavailable("dropped".into()));
            }
            MsgKind::OpBatch if relay.op_limit.is_some() => {
                relay.op_refusals += 1;
                return Err(rate_limited(relay.op_limit.unwrap()));
            }
            MsgKind::OpBatch => {
                let batch = OpBatchPayload::decode(&payload).unwrap();
                let ack = AckPayload {
                    batch_id: batch.batch_id,
                    stream_id: batch.stream_id,
                    server_first_seen_ms: T0,
                };
                let ack = frame(MsgKind::Ack, &ack.encode().unwrap());
                relay.inbound.push_back(ack);
                relay.sent.extend(batch.ops);
            }
            _ => {}
        }
        Ok(())
    }

    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        loop {
            {
                let mut relay = self.0.lock();
                if relay.drops == Some(Drops::Once) {
                    relay.drops = None;
                    return Err(TransportError::Unavailable("dropped".into()));
                }
                if let Some(f) = relay.inbound.pop_front() {
                    return Ok(Some(f));
                }
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    async fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }

    async fn relay_heads(
        &mut self,
        _: &[[u8; 16]],
    ) -> Result<sunrise_sync::RelayHeads, TransportError> {
        let mut relay = self.0.lock();
        relay.head_asks += 1;
        if relay.counts == Counts::Everything {
            relay.reached()?;
        }
        match relay.heads.clone() {
            None => Err(TransportError::Unsupported),
            Some(Err(())) => Err(TransportError::Unavailable("down".into())),
            Some(Ok(heads)) => Ok(heads),
        }
    }

    async fn snapshot_latest(
        &mut self,
        stream_id: &[u8; 16],
    ) -> Result<Option<sunrise_sync::SnapshotPin>, TransportError> {
        let mut relay = self.0.lock();
        relay.asks += 1;
        relay.reached()?;
        let record = relay.pinned.as_ref().filter(|_| relay.pins(stream_id));
        Ok(record.map(|r| sunrise_sync::SnapshotPin {
            blob_id: crate::snapshot_sync::blob_id_of(r),
            size_bytes: r.len() as u64,
        }))
    }

    async fn blob_fetch_chunk(
        &mut self,
        _: &[u8; 16],
        chunk_idx: u32,
        _: Option<&[u8; 16]>,
    ) -> Result<sunrise_sync::BlobChunk, TransportError> {
        let mut relay = self.0.lock();
        // One record, however many chunks it is read in.
        if chunk_idx == 0 {
            relay.fetches += 1;
            relay.reached()?;
        }
        Ok(match &relay.pinned {
            None => sunrise_sync::BlobChunk::Absent,
            Some(record) if chunk_idx == 0 => sunrise_sync::BlobChunk::Bytes(record.clone()),
            Some(_) => sunrise_sync::BlobChunk::PastEnd,
        })
    }

    async fn blob_init(&mut self, _: &[u8; 16], _: u32, _: u64) -> Result<String, TransportError> {
        let mut relay = self.0.lock();
        relay.reached()?;
        relay.uploads.push(Vec::new());
        Ok((relay.uploads.len() - 1).to_string())
    }

    async fn blob_put_chunk(
        &mut self,
        upload: &str,
        _: u32,
        bytes: &[u8],
    ) -> Result<(), TransportError> {
        let upload: usize = upload.parse().unwrap();
        let mut relay = self.0.lock();
        if let Some(wait) = relay.limited.pop() {
            return Err(rate_limited(wait));
        }
        relay.uploads[upload].extend_from_slice(bytes);
        Ok(())
    }

    async fn blob_finalize(
        &mut self,
        upload: &str,
        _: &[u8; 32],
        chunks: &[[u8; 32]],
    ) -> Result<sunrise_sync::BlobCommit, TransportError> {
        let upload: usize = upload.parse().unwrap();
        let mut relay = self.0.lock();
        relay.reached()?;
        if relay.refuses {
            return Err(TransportError::Unavailable("refused".into()));
        }
        if let Some(theirs) = relay.raced[0].take() {
            relay.pinned = Some(theirs);
        }
        let bytes = &relay.uploads[upload];
        Ok(sunrise_sync::BlobCommit {
            blob_id: crate::snapshot_sync::blob_id_of(bytes),
            size_bytes: bytes.len() as u64,
            chunk_count: u32::try_from(chunks.len()).unwrap(),
        })
    }

    async fn snapshot_pin(
        &mut self,
        stream_id: &[u8; 16],
        blob_id: &[u8; 16],
        replaces: Option<&[u8; 16]>,
    ) -> Result<sunrise_sync::SnapshotPinned, TransportError> {
        let mut relay = self.0.lock();
        relay.reached()?;
        let named = |b: &&Vec<u8>| crate::snapshot_sync::blob_id_of(b) == *blob_id;
        let bytes = relay.uploads.iter().find(named).unwrap().clone();
        if relay.pins(stream_id) {
            if let Some(theirs) = relay.raced[1].take() {
                relay.pinned = Some(theirs);
            }
            let before = relay
                .pinned
                .as_deref()
                .map(crate::snapshot_sync::blob_id_of);
            if before.as_ref() != replaces {
                return Ok(sunrise_sync::SnapshotPinned::Superseded);
            }
            relay.pinned = Some(bytes);
        }
        Ok(sunrise_sync::SnapshotPinned::Pinned)
    }
}
