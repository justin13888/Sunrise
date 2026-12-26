//! Reading what an oversize request sends after its `413`.
//!
//! The limit is decided from the declared length, before a byte of the body has
//! been read, and the server closes the connection behind such an answer. A client still
//! writing then has unread bytes at this end, which TCP turns into a reset, and
//! a reset discards the answer with them. A Gateway in that position reports a
//! `503`, which a client retries, where the `413` it lost says never to.
//!
//! So the answer goes out at once, and the body is read and thrown away behind
//! it, within bounds.

use http_body_util::BodyExt as _;
use kynos::http::body::Body;
use kynos::http::{header, Request};
use kynos::middleware::{Continued, Interceptor, Next};
use std::time::Duration;

use crate::state::ServerState;

/// The most that is read of a refused body, eight times the default limit.
const MOST: u64 = 16 * 1024 * 1024;

/// How long a refused body is read for.
const LONGEST: Duration = Duration::from_secs(10);

/// Sits directly outside [`BodySize`], which refuses; this only empties.
///
/// [`BodySize`]: kynos::middleware::limits::body_size::BodySize
#[derive(Debug)]
pub struct DiscardRefused {
    /// The limit `BodySize` refuses above.
    pub limit: u64,
}

impl DiscardRefused {
    /// Whether `BodySize` will refuse `request` with its body unread.
    ///
    /// A client that sent `Expect: 100-continue` is waiting to be told to send,
    /// and the answer tells it not to: there is nothing to read.
    fn applies(&self, request: &Request) -> bool {
        let declared = request
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok()?.trim().parse::<u64>().ok());
        declared.is_some_and(|n| n > self.limit) && !request.headers().contains_key(header::EXPECT)
    }
}

impl Interceptor<ServerState> for DiscardRefused {
    type Reads = ();
    type Adds = ();
    type Short = std::convert::Infallible;

    async fn intercept(
        &self,
        request: Request,
        reads: (),
        _state: &ServerState,
        next: Next<'_, ServerState>,
    ) -> Result<Continued<()>, std::convert::Infallible> {
        let () = reads;
        if !self.applies(&request) {
            return Ok(next.run(request).await);
        }
        let (parts, body) = request.into_parts();
        // The declared length stays in the head, which is what is refused.
        let answer = next.run(Request::from_parts(parts, Body::empty())).await;
        tokio::spawn(tokio::time::timeout(LONGEST, discard(body)));
        Ok(answer)
    }
}

async fn discard(mut body: Body) {
    let mut left = MOST;
    while let Some(Ok(frame)) = body.frame().await {
        let read = frame.data_ref().map_or(0, |d| d.len() as u64);
        let Some(rest) = left.checked_sub(read) else {
            return;
        };
        left = rest;
    }
}
