//! How far a "not now" pushes. Where each span lands is
//! `sunrise_client_core::schedule::snoozed_to`, which keeps the kind of the
//! plan it moves.

/// How far a "not now" pushes something out.
///
/// The three answers `docs/08-features/notifications.md` §Action buttons puts
/// on every reminder. They are an enum
/// rather than a number of milliseconds because two of them are **civil**
/// decisions, not durations: "tomorrow" is a date, and a client adding
/// 86,400,000 ms gets it wrong twice a year — an hour early or an hour late
/// across a DST boundary, on exactly the reminders someone was relying on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnoozeSpan {
    /// One hour from now. A real duration, and the only one of the three
    /// that is.
    OneHour,
    /// The same wall-clock time tomorrow.
    Tomorrow,
    /// The same wall-clock time next week.
    NextWeek,
}
