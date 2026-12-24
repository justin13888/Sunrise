//! The panic hook the init functions install.
//!
//! A release build of every Sunrise binary is `panic = "abort"` with its
//! symbols stripped, so a panic used to end the process with nothing in the
//! log and a backtrace of addresses. The hook closes the first half of that:
//! before the previously installed hook runs (the standard one prints the
//! message to stderr, and an abort follows it), it writes one `core.panic`
//! record naming where the panic happened and which build it happened in, and
//! flushes the file the record went to.
//!
//! # What the record carries
//!
//! * `loc` — `file:line:column` of the panic, as the compiler recorded it. A
//!   source path, never data.
//! * `build` — the build string the binary passed to [`crate::init()`], its
//!   commit and `-dirty` flag, so the location can be read against the right
//!   source.
//! * `cause` — the panic payload, when it is a string, cut at
//!   [`MAX_CAUSE_CHARS`]. A payload is a developer-written format string, so it
//!   is held to the same rule as every `cause` (logging.md §6): it must not
//!   interpolate user content, and the `.expose()` gate is what keeps
//!   `Plain` values out of it.
//!
//! # Why it does not deadlock on itself
//!
//! The record goes through the installed subscriber, which writes to the same
//! [`RollingFile`] the hook then flushes. The file's lock is held only across
//! one `File::write` and its roll, which do not panic, so a panic never
//! reaches the hook with that lock held by its own thread. The flush after
//! the record takes the lock only if it is free, so a writer on another
//! thread can delay nothing but the flush, and the record itself is already
//! in the kernel's hands: the file is unbuffered.

use std::any::Any;
use std::panic::PanicHookInfo;
use std::sync::{Once, OnceLock};

use crate::writer::RollingFile;

/// The longest panic payload a record keeps, in characters. Matches the
/// `cause` limit in `schemas/log-record.v1.json` with room to spare.
pub const MAX_CAUSE_CHARS: usize = 400;

/// What the hook writes beside each panic, fixed at the first install.
struct HookState {
    build: String,
    sink: Option<RollingFile>,
}

static STATE: OnceLock<HookState> = OnceLock::new();
static INSTALL: Once = Once::new();

/// Install the hook, once per process.
///
/// `build` is the commit string the binary was stamped with; `sink` is the
/// file the installed subscriber writes, flushed after the record. A second
/// call changes nothing: the first build string and sink stay in force, as
/// the first installed subscriber does.
pub(crate) fn install(build: &str, sink: Option<RollingFile>) {
    let _ = STATE.set(HookState {
        build: build.to_owned(),
        sink,
    });
    INSTALL.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            record(info);
            previous(info);
        }));
    });
}

/// Write the `core.panic` record for `info` and flush the file it went to.
fn record(info: &PanicHookInfo<'_>) {
    let Some(state) = STATE.get() else {
        return;
    };
    let loc = info.location().map_or_else(
        || "unknown".to_owned(),
        |l| format!("{}:{}:{}", l.file(), l.line(), l.column()),
    );
    let cause = payload_text(info.payload());
    tracing::error!(
        ev = "core.panic",
        loc = %loc,
        build = %state.build,
        cause = %cause,
        "the process panicked"
    );
    if let Some(sink) = &state.sink {
        sink.try_flush();
    }
}

/// The panic payload as text, cut at [`MAX_CAUSE_CHARS`].
///
/// `panic!("literal")` carries a `&str` and a formatted panic a `String`;
/// anything else (`std::panic::panic_any`) has no text to give.
fn payload_text(payload: &(dyn Any + Send)) -> String {
    let text = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("non-string panic payload");
    truncate_chars(text, MAX_CAUSE_CHARS)
}

fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_string_payload_is_kept_and_anything_else_is_named() {
        let s: Box<dyn Any + Send> = Box::new("boom");
        assert_eq!(payload_text(s.as_ref()), "boom");
        let owned: Box<dyn Any + Send> = Box::new(String::from("formatted 7"));
        assert_eq!(payload_text(owned.as_ref()), "formatted 7");
        let other: Box<dyn Any + Send> = Box::new(42u8);
        assert_eq!(payload_text(other.as_ref()), "non-string panic payload");
    }

    #[test]
    fn a_long_payload_is_cut_on_a_character_boundary() {
        let long = "é".repeat(MAX_CAUSE_CHARS + 10);
        let cut = truncate_chars(&long, MAX_CAUSE_CHARS);
        assert_eq!(cut.chars().count(), MAX_CAUSE_CHARS + 1);
        assert!(cut.ends_with('…'));
        assert_eq!(truncate_chars("short", MAX_CAUSE_CHARS), "short");
    }
}
