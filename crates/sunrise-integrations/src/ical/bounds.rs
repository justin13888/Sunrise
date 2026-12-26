//! What keeps an import's memory and work in proportion to its file: how much
//! of the file's own text a notice repeats, and how many notices one event
//! gives.

use super::{ICalNotice, NoticeCode};

/// The most of a file's own text a notice repeats in one place, in bytes: a
/// zone name, a value, a `UID`. Outlook's `UID`s, long for real ones, are 112.
const MAX_QUOTED: usize = 120;

/// The most one notice says, in bytes, whatever another crate's error quotes.
const MAX_DETAIL: usize = 1_000;

/// How many different notices one event gives before the rest are counted
/// instead. A real event has a handful of kinds of thing Sunrise cannot hold.
const MAX_PER_EVENT: usize = 50;

/// `text` as a notice repeats it: cut short when it is long.
pub(crate) fn quoted(text: &str) -> String {
    cut(text, MAX_QUOTED)
}

/// `text`, or its first `max` bytes at most and an ellipsis, never cutting a
/// character in half.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

impl ICalNotice {
    /// Build a notice about the event `uid`, or about none when it is empty.
    pub(crate) fn new(code: NoticeCode, uid: &str, detail: &str) -> Self {
        count_work(detail.len());
        Self {
            code,
            uid: (!uid.is_empty()).then(|| quoted(uid)),
            detail: cut(detail, MAX_DETAIL),
        }
    }
}

/// The notices of a file, or of one event being mapped.
///
/// Inside an event the same thing is said once, however many values it is true
/// of, and only [`MAX_PER_EVENT`] things are: a short file can hold very many
/// values that each have something wrong with them.
#[derive(Default)]
pub(crate) struct Notices {
    all: Vec<ICalNotice>,
    /// Where the open event's notices start.
    event: Option<usize>,
    /// How many the open event has past the limit, and what the first was.
    unlisted: Option<(NoticeCode, usize)>,
}

impl Notices {
    /// Start an event. Until it is closed, every notice is about it.
    pub(crate) fn open_event(&mut self) {
        self.event = Some(self.all.len());
        self.unlisted = None;
    }

    /// End the event `uid`, saying how many of its notices are not listed.
    pub(crate) fn close_event(&mut self, uid: &str) {
        self.event = None;
        if let Some((code, more)) = self.unlisted.take() {
            self.push(
                code,
                uid,
                &format!("{more} more problems in this event are not listed"),
            );
        }
    }

    /// Report `detail`, about the event `uid` when it is not empty.
    pub(crate) fn push(&mut self, code: NoticeCode, uid: &str, detail: &str) {
        let notice = ICalNotice::new(code, uid, detail);
        if let Some(from) = self.event {
            let said = &self.all[from..];
            if said
                .iter()
                .any(|n| n.code == code && n.detail == notice.detail)
            {
                return;
            }
            if said.len() >= MAX_PER_EVENT {
                self.unlisted.get_or_insert((code, 0)).1 += 1;
                return;
            }
        }
        self.all.push(notice);
    }

    /// Everything reported, in the order it was.
    pub(crate) fn into_vec(self) -> Vec<ICalNotice> {
        self.all
    }
}

/// Count `steps` of work that is done again for each value or event, so that a
/// test can hold the total to the size of the file. Nothing outside tests.
#[cfg(not(test))]
pub(crate) const fn count_work(_steps: usize) {}

#[cfg(test)]
pub(crate) use tests::count_work;

#[cfg(test)]
mod tests;
