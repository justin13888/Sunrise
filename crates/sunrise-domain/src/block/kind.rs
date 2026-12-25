//! What a Block is and where it came from, which together say whether the
//! planner may move it.

use crate::unknown::UnknownVariant;

/// Whether the planner may move a Block (`docs/02-domain/time-blocks.md`
/// §Fixed and flexible, ADR-0048).
///
/// An unrecognised kind reads as [`BlockKind::Fixed`], the safe answer, and
/// is written back verbatim: a kind this build does not know must not let
/// the planner move a block somebody committed to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    /// A commitment with other people or the world; only the user moves it.
    Fixed,
    /// Time the user reserved for themselves; the planner may move it.
    Flexible,
    /// A kind this build does not know, kept verbatim (ADR-0045 §6).
    Unknown(UnknownVariant),
}

crate::unknown::lossy_enum!(BlockKind, fallback = Fixed, {
    Fixed => "fixed",
    Flexible => "flexible",
});

impl BlockKind {
    /// The kind logic acts on for a stored `kind` and `source`:
    /// [`Block::effective_kind`](super::Block::effective_kind), for a reader that holds the two and not the
    /// whole block.
    #[must_use]
    pub fn acted_on(kind: Option<&Self>, source: Option<&BlockSource>) -> Self {
        match (kind, source) {
            (Some(kind), _) => kind.effective(),
            (None, None | Some(BlockSource::Sunrise)) => Self::Flexible,
            (None, Some(_)) => Self::Fixed,
        }
    }
}

/// Where a Block came from (`docs/02-domain/time-blocks.md` §Fields).
///
/// An unrecognised source is kept verbatim. It has no fallback: the only
/// thing a source decides is the kind an absent `kind` reads as, and
/// [`Block::effective_kind`](super::Block::effective_kind) reads every source but `sunrise` as fixed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockSource {
    /// Created in Sunrise.
    Sunrise,
    /// Imported from a one-shot `.ics` file.
    ImportIcs,
    /// A source this build does not know, kept verbatim (ADR-0045 §6).
    Unknown(UnknownVariant),
}

crate::unknown::lossy_enum!(BlockSource, {
    Sunrise => "sunrise",
    ImportIcs => "import:ics",
});
