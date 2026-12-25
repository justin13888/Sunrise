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
-- text, folded as `search_tri` is (`term`), in each way it is written
-- (`written`), and how many entities hold it so. A typed word is compared with
-- `term` and the word index is asked for `written`: it drops a diacritic from
-- a Latin letter only, so it does not hold the folded `настроика` where the
-- text says `Настройка`. A word goes
-- when the last entity holding it does, so no word of a deleted task stays
-- behind. It is a projection, like the indexes. It starts empty: the next
-- open finds the indexes built in an older layout (`search_meta.index_v`) and
-- writes all three from the entity rows.

CREATE TABLE search_terms (
    term     TEXT NOT NULL,
    written  TEXT NOT NULL,
    docs     INTEGER NOT NULL,
    PRIMARY KEY (term, written)
) WITHOUT ROWID;
