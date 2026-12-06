//! What a block on the grid says to a reader that cannot see it (#1348): the
//! parts of its label and what its edge and glyphs mean. The client words
//! each part and formats the time range in the grid's zone.
//!
//! Ported from the Apple app's `BlockChip.swift`, with its tests.

/// What the solid or dashed edge and the glyphs on a block say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChipMark {
    /// A solid edge: the planner never moves it.
    Fixed,
    /// A dashed edge: the planner may move it.
    Flexible,
    /// The repeat glyph: one event of a repeating block.
    Repeats,
}

/// A block's label, as parts: its title, then when it runs, then the stream
/// it is filed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChipLabel {
    /// The title; `None` reads as the grid draws an untitled block, never as
    /// silence.
    pub title: Option<String>,
    /// The stream's name; `None` when it has not loaded, which is left out
    /// rather than read as an id or a blank.
    pub stream: Option<String>,
    /// The edge and glyphs, in the order they are read: the kind, then
    /// whether it repeats.
    pub marks: Vec<ChipMark>,
}

/// The label of a block titled `title` (an empty one is untitled), filed in
/// `stream` when its name is known, fixed or flexible, and repeating or not.
#[must_use]
pub fn chip_label(
    title: Option<&str>,
    stream: Option<&str>,
    is_fixed: bool,
    recurs: bool,
) -> ChipLabel {
    let kind = if is_fixed {
        ChipMark::Fixed
    } else {
        ChipMark::Flexible
    };
    let mut marks = vec![kind];
    if recurs {
        marks.push(ChipMark::Repeats);
    }
    ChipLabel {
        title: title.filter(|t| !t.is_empty()).map(str::to_owned),
        stream: stream.map(str::to_owned),
        marks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_label_reads_title_and_stream_and_an_empty_title_is_untitled() {
        let named = chip_label(Some("Studio hours"), Some("Work"), true, false);
        assert_eq!(named.title.as_deref(), Some("Studio hours"));
        assert_eq!(named.stream.as_deref(), Some("Work"));
        assert_eq!(chip_label(Some(""), None, true, false).title, None);
        assert_eq!(chip_label(None, None, true, false).title, None);
        assert_eq!(chip_label(None, None, true, false).stream, None);
    }

    #[test]
    fn the_marks_say_the_kind_then_whether_it_repeats() {
        assert_eq!(chip_label(None, None, true, false).marks, [ChipMark::Fixed]);
        assert_eq!(
            chip_label(None, None, false, true).marks,
            [ChipMark::Flexible, ChipMark::Repeats]
        );
    }
}
