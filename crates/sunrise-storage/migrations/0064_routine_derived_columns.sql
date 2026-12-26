-- 0064: a routine row holds what a routine is (issue #1465,
-- docs/02-domain/routines-and-recurrence.md).
--
-- Why
-- ---
--
-- A routine's streak is a function of the occurrences completed on time, and
-- is derived from them on every read. Its stored counter could only disagree.
-- Skips are kept by occurrence key alone, and a routine is no longer split.
--
-- What this drops
-- ---------------
--
-- `routines.streak_counter`, the four `last_completed_at` columns,
-- `skip_dates` and `split_from`. Nothing is lost: the routines are a
-- projection, and the next open folds the log again (`FOLD_V` 12), which
-- keeps what an older build wrote in these fields in `extra`.

ALTER TABLE routines DROP COLUMN streak_counter;
ALTER TABLE routines DROP COLUMN last_completed_at_ms;
ALTER TABLE routines DROP COLUMN last_completed_at_kind;
ALTER TABLE routines DROP COLUMN last_completed_at_tz;
ALTER TABLE routines DROP COLUMN last_completed_at_civil;
ALTER TABLE routines DROP COLUMN skip_dates;
ALTER TABLE routines DROP COLUMN split_from;
