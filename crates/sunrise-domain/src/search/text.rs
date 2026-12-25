//! Folding text for the trigram index, and highlighting matches in it.
//!
//! The trigram index holds text the core folded before writing it
//! (ADR-0052 §2): compatibility-decomposed (NFKD), combining marks dropped,
//! lowercased. A query term is folded the same way before it reaches the
//! index, so `cafe` finds `Café` and `ＡＢＣ` finds `abc`.
//!
//! Highlights are computed here too, by folding both sides and mapping each
//! folded match back to the original text, so ranges are Unicode-scalar
//! offsets into what the client shows and no client re-tokenizes.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::ops::RangeInclusive;
use unicode_normalization::char::{decompose_compatible, is_combining_mark};

/// Text with the ranges of it that matched.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Highlighted {
    /// The text, as shown.
    pub text: String,
    /// Matched ranges as Unicode-scalar offsets into `text`, half-open,
    /// sorted, and neither overlapping nor touching.
    pub ranges: Vec<(u32, u32)>,
}

/// The longest snippet [`snippet`] returns, in scalars.
pub const SNIPPET_LEN: usize = 160;

/// Fold `c` onto `out`: decomposed, marks dropped, lowercased.
fn fold_char(c: char, mut out: impl FnMut(char)) {
    for lower in c.to_lowercase() {
        decompose_compatible(lower, |d| {
            if !is_combining_mark(d) {
                for l in d.to_lowercase() {
                    out(l);
                }
            }
        });
    }
}

/// `text` folded as the trigram index holds it.
#[must_use]
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        fold_char(c, |d| out.push(d));
    }
    out
}

/// `text` folded, with the index of the original scalar each folded one came
/// from, and whether each original scalar folded to nothing (a combining
/// mark).
fn fold_mapped(text: &str) -> (Vec<char>, Vec<u32>, Vec<bool>) {
    let mut folded = Vec::with_capacity(text.len());
    let mut from = Vec::with_capacity(text.len());
    let mut vanished = Vec::with_capacity(text.len());
    for (i, c) in text.chars().enumerate() {
        let at = u32::try_from(i).unwrap_or(u32::MAX);
        let before = folded.len();
        fold_char(c, |d| {
            folded.push(d);
            from.push(at);
        });
        vanished.push(folded.len() == before);
    }
    (folded, from, vanished)
}

/// Every place one of `needles` occurs in `text`, matching folded text
/// against folded text, as sorted and merged scalar ranges into `text`.
/// Empty needles are skipped.
#[must_use]
pub fn match_ranges(text: &str, needles: &[&str]) -> Vec<(u32, u32)> {
    let (hay, from, vanished) = fold_mapped(text);
    // A match ends after the marks that follow its last letter, which fold
    // to nothing but are drawn on it. Counted rather than stepped, so no
    // change to the step can leave it spinning.
    let end_after = |last: u32| {
        let after = last as usize + 1;
        let marks = vanished[after..].iter().take_while(|&&v| v).count();
        u32::try_from(after + marks).unwrap_or(u32::MAX)
    };
    let mut ranges = Vec::new();
    for needle in needles {
        let n: Vec<char> = fold(needle).chars().collect();
        if n.is_empty() || n.len() > hay.len() {
            continue;
        }
        // A `for` over the start positions rather than a hand-advanced
        // index, so no change to the step can make the scan unbounded: a
        // match only moves where the next one may start.
        let mut next = 0;
        for i in 0..=hay.len() - n.len() {
            if i >= next && hay[i..i + n.len()] == n[..] {
                ranges.push((from[i], end_after(from[i + n.len() - 1])));
                next = i + n.len();
            }
        }
    }
    merge(ranges)
}

fn merge(mut ranges: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    ranges.sort_unstable();
    let mut out: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
    for (s, e) in ranges {
        match out.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

/// `text` with every match of `needles` highlighted.
#[must_use]
pub fn highlight(text: &str, needles: &[&str]) -> Highlighted {
    Highlighted {
        text: text.to_owned(),
        ranges: match_ranges(text, needles),
    }
}

/// At most [`SNIPPET_LEN`] scalars of `body` around its first match, with
/// line breaks shown as spaces, or `None` when nothing in it matches.
#[must_use]
pub fn snippet(body: &str, needles: &[&str]) -> Option<Highlighted> {
    let ranges = match_ranges(body, needles);
    let first = ranges.first()?.0 as usize;
    let chars: Vec<char> = body.chars().collect();
    let len = chars.len();
    let mut start = first.saturating_sub(SNIPPET_LEN / 4);
    let end = (start + SNIPPET_LEN).min(len);
    if end - start < SNIPPET_LEN {
        start = end.saturating_sub(SNIPPET_LEN);
    }
    let text: String = chars[start..end]
        .iter()
        .map(|&c| if c.is_control() { ' ' } else { c })
        .collect();
    let (lo, hi) = (
        u32::try_from(start).unwrap_or(u32::MAX),
        u32::try_from(end).unwrap_or(u32::MAX),
    );
    let ranges = ranges
        .into_iter()
        .filter(|&(s, e)| e > lo && s < hi)
        .map(|(s, e)| (s.max(lo) - lo, e.min(hi) - lo))
        .collect();
    Some(Highlighted { text, ranges })
}

/// Whether `c` is written in a script `unicode61` does not split into words:
/// Han, Hiragana, Katakana, Hangul and their extensions.
#[must_use]
pub fn is_cjk(c: char) -> bool {
    matches!(u32::from(c),
        0x1100..=0x11FF
        | 0x2E80..=0x2FDF
        | 0x3040..=0x30FF
        | 0x3100..=0x312F
        | 0x3130..=0x318F
        | 0x31A0..=0x31FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA960..=0xA97F
        | 0xAC00..=0xD7FF
        | 0xF900..=0xFAFF
        | 0xFF66..=0xFF9F
        | 0x20000..=0x3FFFF)
}

/// The shortest word a typo in is looked past: one letter wrong in a shorter
/// word leaves too little of it to tell what was meant.
pub const TYPO_MIN_LETTERS: usize = 5;

/// The longest word the typo vocabulary holds. Past it a "word" is a key or
/// a pasted blob, which nobody mistypes by one letter.
pub const TYPO_MAX_LETTERS: usize = 32;

/// A word a typo is looked past in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TypoWord {
    /// The word folded: what a typed word is compared with.
    pub folded: String,
    /// The word as it was written, but for the case of ASCII letters: what
    /// finds it in the word index. That index drops a diacritic from a Latin
    /// letter only, so it holds no `настроика` where the text says
    /// `Настройка`.
    pub written: String,
}

/// The words of `text` a typo is looked past in: the runs of letters that
/// fold to [`TYPO_MIN_LETTERS`] to [`TYPO_MAX_LETTERS`] of them. A run that
/// holds a digit is left out, because one digit off is another number and not
/// a mistake, and so is one that holds CJK, which is not written in words.
#[must_use]
pub fn typo_words(text: &str) -> BTreeSet<TypoWord> {
    let mut words = BTreeSet::new();
    for run in text.split(|c: char| !c.is_alphanumeric() && !is_combining_mark(c)) {
        // Folding can part a run, as it does a ligature of several words.
        for folded in fold(run).split(|c: char| !c.is_alphanumeric()) {
            if of_letters(folded, TYPO_MIN_LETTERS..=TYPO_MAX_LETTERS) {
                words.insert(TypoWord {
                    folded: folded.to_owned(),
                    // ASCII only: how the index folds the case of any other
                    // letter is its own, and it does so to the query too.
                    written: run.to_ascii_lowercase(),
                });
            }
        }
    }
    words
}

/// Whether `word`, folded, may be a mistyped word of [`typo_words`]: made of
/// the same letters, and at most one letter shorter or longer than those are.
#[must_use]
pub fn may_be_typo(word: &str) -> bool {
    of_letters(word, TYPO_MIN_LETTERS - 1..=TYPO_MAX_LETTERS + 1)
}

fn of_letters(word: &str, long: RangeInclusive<usize>) -> bool {
    word.chars().all(|c| c.is_alphabetic() && !is_cjk(c)) && long.contains(&word.chars().count())
}

/// Whether `a` becomes `b` by one mistake: a letter left out, added or
/// swapped for another, or two neighbouring letters typed in the wrong
/// order. Equal words are no mistake apart.
#[must_use]
pub fn one_typo_apart(a: &str, b: &str) -> bool {
    // What is left between the longest start and the longest end the two
    // share. No allocation: a search asks this of every word in the vault.
    let same = |x: &mut std::str::Chars<'_>, y: &mut std::str::Chars<'_>, back: bool| loop {
        let (was_x, was_y) = (x.clone(), y.clone());
        let next = if back {
            (x.next_back(), y.next_back())
        } else {
            (x.next(), y.next())
        };
        if !matches!(next, (Some(p), Some(q)) if p == q) {
            (*x, *y) = (was_x, was_y);
            return;
        }
    };
    let (mut a, mut b) = (a.chars(), b.chars());
    same(&mut a, &mut b, false);
    same(&mut a, &mut b, true);
    let left = [a.next(), a.next(), a.next()];
    let right = [b.next(), b.next(), b.next()];
    if left[1].is_none() && right[1].is_none() {
        // At most a letter on each side: none at all is the same word.
        return left[0].is_some() || right[0].is_some();
    }
    left[2].is_none() && right[2].is_none() && left[0] == right[1] && left[1] == right[0]
}
