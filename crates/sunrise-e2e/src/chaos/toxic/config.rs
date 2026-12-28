//! [`ToxicConfig`], the faults a [`Toxic`](super::Toxic) wrapper starts with.

use std::time::Duration;

/// Static configuration for a [`Toxic`](super::Toxic) wrapper.
///
/// The same fault profile is applied independently to each direction (send and
/// receive). Probabilities are clamped to `[0.0, 1.0]`. The default is a
/// pass-through (no faults).
#[derive(Debug, Clone, Copy, Default)]
pub struct ToxicConfig {
    /// Probability in `[0.0, 1.0]` that a frame is silently dropped.
    pub drop_prob: f64,
    /// Probability in `[0.0, 1.0]` that a frame has one byte corrupted.
    pub corrupt_prob: f64,
    /// Inclusive `(min, max)` delay range applied to each forwarded frame.
    /// `None` forwards with no artificial delay.
    pub delay: Option<(Duration, Duration)>,
    /// Apply [`delay`](Self::delay) to sent frames only, and receive
    /// undelayed. `false`, the default, delays both directions.
    pub delay_send_only: bool,
}

impl ToxicConfig {
    /// A pass-through configuration: no drop, no corruption, no delay.
    #[must_use]
    pub const fn passthrough() -> Self {
        Self {
            drop_prob: 0.0,
            corrupt_prob: 0.0,
            delay: None,
            delay_send_only: false,
        }
    }

    /// A clean link to the relay whose round trip averages `rtt`, as the
    /// sync-latency harness injects it (#366): every *send* waits `rtt`,
    /// jittered uniformly by ±20 % from the seeded RNG, and receives are not
    /// delayed. No drop, no corruption.
    ///
    /// Charged to the send because of what a send is on the SSE transport: a
    /// `POST` whose reply is the ack, so a real sender is held for one round
    /// trip per send and has its ack the moment the send returns. And an op
    /// one device sends reaches another after half a round trip up to the
    /// relay and half a round trip down, one RTT in all, which is the same
    /// RTT spent before the relay sees it here. Delaying the receive side as
    /// well would count the reader's half twice and hold each ack a second
    /// time, and the receive hold is serial — one frame per delay — so under
    /// a steady stream the acks queue behind it until the driver's retransmit
    /// policy gives up on them.
    #[must_use]
    pub fn round_trip(rtt: Duration) -> Self {
        Self {
            delay: Some((rtt.mul_f64(0.8), rtt.mul_f64(1.2))),
            delay_send_only: true,
            ..Self::passthrough()
        }
    }
}
