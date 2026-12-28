//! The objects of `JSON_OBJECTS` that `sunrise plan` prints.

use super::{JsonObject, FIRST, PLAIN, SECOND, TASK};

pub(super) const OBJECTS: &[JsonObject] = &[
    (
        &["plan"],
        "",
        "{date, placed: [{id, title, why, places, starts_at, ends_at}], unplaced: [{id, title, \
             reason, waits_on}], paused, undated, applied}",
        PLAIN,
    ),
    (
        &["plan"],
        "/unplaced/0",
        "{id, title, reason, waits_on}",
        PLAIN,
    ),
    (&["plan"], "/undated/0", TASK, PLAIN),
    (
        &["plan", "--skip", FIRST, SECOND],
        "/placed/0",
        "{id, title, why, places, starts_at, ends_at}",
        PLAIN,
    ),
];
