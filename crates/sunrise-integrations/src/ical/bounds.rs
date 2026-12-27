//! What keeps an import's memory and work in proportion to its file: how much
//! of the file's own text a notice repeats, and which notices are kept.
//!
//! An event is everything the file says under one `UID`: a series and its
//! overrides are one. It says each thing once, and lists the first
//! [`MAX_LISTED`] different things of each kind ([`NoticeCode`]). The rest are
//! counted: one more notice of that kind says how many different ones there
//! were.
//!
//! The file has limits of its own, so that many small events hold no more than
//! one large one: of each kind it lists [`MAX_LISTED_IN_FILE`] different texts,
//! and as many that repeat one of those about something else, which no one text
//! uses up. The rest are counted for the file, by kind.

use super::{ICalNotice, NoticeCode};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

/// The most of a file's own text a notice repeats in one place, in bytes: a
/// zone name, a value, a `UID`. Outlook's `UID`s, long for real ones, are 112.
const MAX_QUOTED: usize = 120;

/// The most one notice says, in bytes, whatever another crate's error quotes.
const MAX_DETAIL: usize = 1_000;

/// How many different notices of one kind an event lists before the rest are
/// counted instead. A real event has a handful of things Sunrise cannot hold.
/// Each kind has its own, so that no number of small problems hides a loss.
const MAX_LISTED: usize = 50;

/// How many different texts of one kind a file lists, and how many repeats of
/// them. A large export says that attendees are not kept once for each
/// meeting; the repeats have their own limit so that they do not hide the one
/// rule that was dropped.
const MAX_LISTED_IN_FILE: usize = 500;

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

/// What a notice says, as what tells it from another of its kind.
fn hash_of(detail: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    detail.hash(&mut hasher);
    hasher.finish()
}

/// What an event has said, and how many different things of each kind.
#[derive(Default)]
struct Said {
    /// By hash: the text past the limit is not kept.
    things: HashSet<(NoticeCode, u64)>,
    different: Vec<(NoticeCode, usize)>,
}

/// What becomes of a thing an event says.
#[derive(PartialEq, Eq)]
enum Fate {
    Repeated,
    Listed,
    Counted,
}

impl Said {
    fn say(&mut self, code: NoticeCode, thing: u64) -> Fate {
        if !self.things.insert((code, thing)) {
            return Fate::Repeated;
        }
        let at = self.different.iter().position(|(c, _)| *c == code);
        let at = at.unwrap_or_else(|| {
            self.different.push((code, 0));
            self.different.len() - 1
        });
        let different = &mut self.different[at].1;
        *different += 1;
        if *different <= MAX_LISTED {
            Fate::Listed
        } else {
            Fate::Counted
        }
    }
}

/// The notices of one `VEVENT` being read, or of one event being mapped, until
/// [`Notices::of_event`] says whose they are: a file may give the `UID` last.
#[derive(Default)]
pub(crate) struct EventNotices {
    said: Said,
    listed: Vec<(u64, ICalNotice)>,
    counted: Vec<(NoticeCode, u64)>,
}

impl EventNotices {
    /// Report `detail`.
    pub(crate) fn push(&mut self, code: NoticeCode, detail: &str) {
        let notice = ICalNotice::new(code, "", detail);
        let thing = hash_of(&notice.detail);
        match self.said.say(code, thing) {
            Fate::Repeated => {}
            Fate::Listed => self.listed.push((thing, notice)),
            Fate::Counted => self.counted.push((code, thing)),
        }
    }
}

/// What a file has listed of one kind, and how many it did not.
#[derive(Default)]
struct Kind {
    /// The different texts listed, by hash, and how often each was repeated.
    texts: HashMap<u64, usize>,
    repeats: usize,
    unlisted: usize,
}

impl Kind {
    /// Whether the file lists another notice of this kind, one that says
    /// `thing`. A text is repeated while it has taken fewer of the repeats than
    /// are left, so no one text leaves none for those that come later.
    fn list(&mut self, thing: u64) -> bool {
        let full = self.texts.len() == MAX_LISTED_IN_FILE;
        if let Some(repeats) = self.texts.get_mut(&thing) {
            let room = *repeats < MAX_LISTED_IN_FILE - self.repeats;
            *repeats += usize::from(room);
            self.repeats += usize::from(room);
            return room;
        }
        !full && self.texts.insert(thing, 0).is_none()
    }
}

/// The notices a file lists.
#[derive(Default)]
struct Listed {
    all: Vec<ICalNotice>,
    kinds: Vec<(NoticeCode, Kind)>,
}

impl Listed {
    fn kind(&mut self, code: NoticeCode) -> &mut Kind {
        let at = self.kinds.iter().position(|(c, _)| *c == code);
        let at = at.unwrap_or_else(|| {
            self.kinds.push((code, Kind::default()));
            self.kinds.len() - 1
        });
        &mut self.kinds[at].1
    }

    /// List `notice`, which says `thing`, or count it where the file has no
    /// more room.
    fn push(&mut self, notice: ICalNotice, thing: u64) {
        let kind = self.kind(notice.code);
        if kind.list(thing) {
            self.all.push(notice);
        } else {
            kind.unlisted += 1;
        }
    }

    /// Say that the event `uid` did not list `more` of a kind. Once the file
    /// has not listed one either, which may be this event's, the file's count
    /// takes it in. An event counted before that keeps its own, which is exact.
    fn count(&mut self, code: NoticeCode, uid: Option<&str>, more: usize) {
        let detail = format!("{more} more of this kind in this event, not listed");
        let kind = self.kind(code);
        if kind.unlisted == 0 && kind.list(hash_of(&detail)) {
            let uid = uid.map(ToOwned::to_owned);
            self.all.push(ICalNotice { code, uid, detail });
        } else {
            kind.unlisted += more;
        }
    }
}

/// The notices of a file.
#[derive(Default)]
pub(crate) struct Notices {
    listed: Listed,
    /// What each event that said anything has said, and its `UID` as a notice
    /// repeats it.
    events: Vec<(Option<String>, Said)>,
    /// Where in `events` a `UID` is.
    by_uid: HashMap<String, usize>,
}

impl Notices {
    /// Report `detail` about the file, or about something in it that has no
    /// `UID`.
    pub(crate) fn push(&mut self, code: NoticeCode, detail: &str) {
        let notice = ICalNotice::new(code, "", detail);
        let thing = hash_of(&notice.detail);
        self.listed.push(notice, thing);
    }

    /// Report what was found in the event `uid`, beside what it has said
    /// already. An event with no `UID` is no other event.
    pub(crate) fn of_event(&mut self, uid: &str, own: EventNotices) {
        if own.listed.is_empty() {
            return;
        }
        let new = self.events.len();
        let at = if uid.is_empty() {
            new
        } else {
            *self.by_uid.entry(uid.to_owned()).or_insert(new)
        };
        if at == new {
            let uid = (!uid.is_empty()).then(|| quoted(uid));
            self.events.push((uid, Said::default()));
        }
        let (uid, said) = &mut self.events[at];
        for (thing, mut notice) in own.listed {
            if said.say(notice.code, thing) == Fate::Listed {
                notice.uid.clone_from(uid);
                self.listed.push(notice, thing);
            }
        }
        // One this event only counted has a full list before it here too.
        for (code, thing) in own.counted {
            said.say(code, thing);
        }
    }

    /// Everything listed, in the order it was reported, then how many each
    /// event did not list, and then how many the file did not. The counts and
    /// the notices listed add up to all that was reported.
    pub(crate) fn into_vec(self) -> Vec<ICalNotice> {
        let mut listed = self.listed;
        for (uid, said) in self.events {
            for (code, different) in said.different {
                if different > MAX_LISTED {
                    listed.count(code, uid.as_deref(), different - MAX_LISTED);
                }
            }
        }
        let Listed { mut all, kinds } = listed;
        for (code, kind) in kinds {
            if kind.unlisted > 0 {
                all.push(ICalNotice {
                    code,
                    uid: None,
                    detail: format!(
                        "{} more of this kind in this file, not listed",
                        kind.unlisted
                    ),
                });
            }
        }
        all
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
