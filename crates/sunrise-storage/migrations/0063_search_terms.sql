-- 0063: the words search corrects a typo to (issue #1492, ADR-0052,
-- docs/08-features/search.md §Typos).
--
-- Why
-- ---
--
-- A misspelt word matches neither full-text index. The word index cannot say
-- what it is close to either: with English content it holds stems, and one
-- wrong letter in a suffix changes the stem altogether. So the words as they
-- were written are kept beside it.
--
-- What this adds
-- --------------
--
-- `search_terms`: each distinct word of five letters or more in the indexed
-- text, folded as `search_tri` is, and how many entities hold it. A word goes
-- when the last entity holding it does, so no word of a deleted task stays
-- behind. It is a projection, like the indexes. It starts empty: the next
-- open finds the indexes built in an older layout (`search_meta.index_v`) and
-- writes all three from the entity rows.

CREATE TABLE search_terms (
    term  TEXT PRIMARY KEY,
    docs  INTEGER NOT NULL
) WITHOUT ROWID;
