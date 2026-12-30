-- 0072: which removals the person was shown when they chose between replacements of the
-- account identity (issue #1652, ADR-0089).
--
-- One row for each removal by a device on the list of `to_identity_id` that did not count
-- here, where it was on the screen. A removal that has no row is asked about. It cannot be
-- read from `device_revoke_ops`, which keeps the latest of the same removal alone. It is
-- this device's own and does not sync.
--
-- The value 4 of `identity_transitions.answered` (0071) said that there was one, and is
-- read by nothing now. So a person who chose before this is asked once more. Its value 8 says
-- that they were asked again while the maker of that list counted as removed here, which is
-- done once.
CREATE TABLE identity_removals_shown (
    to_identity_id BLOB NOT NULL,
    removed_by     BLOB NOT NULL,
    device_id      BLOB NOT NULL,
    PRIMARY KEY (to_identity_id, removed_by, device_id)
) WITHOUT ROWID;
