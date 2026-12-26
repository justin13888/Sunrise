//! What issue #1492 added: a mistyped word finds what was meant, open and
//! recent items come first where the text matches equally, places and a
//! block's location and notes are indexed, and `place:`, `has:place`,
//! `is:fixed` and `is:flexible` match.

use super::*;
use crate::commands::ImportedFields;
use sunrise_domain::{ConstraintSeverity, PlaceDraft, PlacePatch, ScheduleConstraint, WeekdaySet};

fn place(e: &Engine, db: &mut Db, name: &str) -> EntityRef {
    e.apply(
        db,
        Command::CreatePlace(PlaceDraft {
            name: name.into(),
            lat_e7: 437_000_000,
            lon_e7: -794_000_000,
            radius_m: 150,
            address_label: Some("1 Front Street".into()),
        }),
    )
    .unwrap()
    .entity
}

fn task_at(e: &Engine, db: &mut Db, title: &str, at: &[EntityRef]) -> EntityRef {
    task_with(
        e,
        db,
        TaskDraft {
            title: title.into(),
            scheduling_constraints: vec![ScheduleConstraint {
                time_of_day: None,
                days_of_week: WeekdaySet::new(),
                date_range: None,
                at_place: at.to_vec(),
                severity: ConstraintSeverity::Soft,
                unknown: Unknowns::new(),
            }],
            ..Default::default()
        },
    )
}

/// An imported block: fixed, with the text only an import writes here.
fn imported(e: &Engine, db: &mut Db, title: &str, location: &str, notes: &str) -> EntityRef {
    e.apply(
        db,
        Command::ImportBlock {
            source: "ics".into(),
            uid: title.into(),
            draft: block_draft(9, 1, Some(title)),
            fields: ImportedFields {
                location: Some(location.into()),
                notes: Some(note(notes)),
                ..Default::default()
            },
        },
    )
    .unwrap()
    .entity
}

/// The vocabulary, with how many entities hold each word.
fn terms(db: &Db) -> Vec<(String, i64)> {
    db.conn()
        .prepare("SELECT term, docs FROM search_terms ORDER BY term")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn one_wrong_letter_still_finds_the_item() {
    let (e, mut db) = (engine(), db());
    new_task(&e, &mut db, "Renew the passport");
    new_task(&e, &mut db, "Pay the bill");
    for typed in [
        "pasport",
        "passporrt",
        "passpirt",
        "passprot",
        "assport",
        "PASPORT",
        "pasport renew",
        "stream:Inbox pasport",
    ] {
        assert_eq!(hits(&e, &db, typed), ["task:Renew the passport"], "{typed}");
    }
    // Two mistakes, or a word too short to tell.
    assert!(hits(&e, &db, "paspot").is_empty());
    assert!(hits(&e, &db, "bilk").is_empty());
    // What was meant is what is marked.
    let r = grouped(&e, &db, "pasport");
    assert_eq!(
        group(&r, SearchKind::Task).unwrap().hits[0].title.ranges,
        vec![(10, 18)]
    );
}

/// The word index drops a diacritic only from a Latin letter, so a word of
/// another script is found by the spelling it was written in, whatever part of
/// a task holds it.
#[test]
fn one_wrong_letter_finds_a_word_with_a_precomposed_letter_of_any_script() {
    for (typed, word) in [
        ("Настрйка", "Настройка"),
        ("Елочне", "Ёлочные"),
        ("ёлочне", "ЁЛОЧНЫЕ"),
        ("λογαρασμού", "λογαριασμού"),
        ("λογαρασμου", "Λογαριασμού"),
        ("أسبوغ", "أسبوع"),
        ("اسبوغ", "أسبوع"),
        // Vowel signs, which the word index splits the word at.
        ("مدرشة", "مُدَرِّسَة"),
        ("resumw", "résumé"),
        // Written with a combining mark, as a file name from a Mac is.
        ("Настрйка", "Настро\u{438}\u{306}ка"),
    ] {
        let (e, mut db) = (engine(), db());
        let title = format!("a {word} b");
        new_task(&e, &mut db, &title);
        assert_eq!(hits(&e, &db, typed), [format!("task:{title}")], "{typed}");
        let r = grouped(&e, &db, typed);
        let marked = &group(&r, SearchKind::Task).unwrap().hits[0].title.ranges;
        let end = 2 + u32::try_from(word.chars().count()).unwrap();
        assert_eq!(*marked, vec![(2, end)], "{typed}");

        // Past what the trigram index holds of a body, and in a context name,
        // which it does not hold.
        let (e, mut db) = (engine(), self::db());
        let far = format!("{} {word}", "x ".repeat(4096));
        task_with(
            &e,
            &mut db,
            TaskDraft {
                title: "deep".into(),
                body: Some(note(&far)),
                ..Default::default()
            },
        );
        let home = e
            .apply(
                &mut db,
                Command::CreateContext(ContextDraft {
                    name: word.into(),
                    ..Default::default()
                }),
            )
            .unwrap()
            .entity;
        task_with(
            &e,
            &mut db,
            TaskDraft {
                title: "carried".into(),
                contexts: vec![home],
                ..Default::default()
            },
        );
        let mut found = hits(&e, &db, &format!("{typed} kind:task"));
        found.sort();
        assert_eq!(found, ["task:carried", "task:deep"], "{typed}");
    }
}

/// One word written in several ways is one correction, and finds every
/// entity that holds it in any of them.
#[test]
fn a_correction_finds_every_spelling_of_the_word() {
    let (e, mut db) = (engine(), db());
    for title in ["Настройка", "настройка", "НАСТРОЙКА", "настроика"]
    {
        new_task(&e, &mut db, title);
    }
    assert_eq!(hits(&e, &db, "настрйка").len(), 4);
}

/// The English index holds stems, and a mistake in a suffix changes the stem,
/// so the word is compared as it was written.
#[test]
fn a_mistake_in_a_suffix_finds_a_stemmed_word() {
    let (e, mut db) = (engine(), db());
    new_task(&e, &mut db, "Plan the quarterly meeting");
    for typed in ["meetign", "quartely", "meetin"] {
        assert_eq!(
            hits(&e, &db, typed),
            ["task:Plan the quarterly meeting"],
            "{typed}"
        );
    }
}

#[test]
fn what_matches_as_typed_ranks_above_a_corrected_word() {
    let clock = Arc::new(FakeClock(PLMutex::new(NOW as u64)));
    let e = engine_clocked(clock.clone());
    let mut db = db();
    // By every other measure the corrected hit would win: it is the shorter
    // title, and the newer.
    new_task(&e, &mut db, "the greenhouses past the horses' field");
    set_clock(&clock, NOW as u64 + 1_000);
    let done = new_task(&e, &mut db, "sweep the house before the guests come round");
    e.apply(&mut db, Command::CompleteTask(done)).unwrap();
    set_clock(&clock, NOW as u64 + 9_000);
    new_task(&e, &mut db, "mouse");
    assert_eq!(
        hits(&e, &db, "house"),
        [
            "task:sweep the house before the guests come round",
            // A substring is still what was typed.
            "task:the greenhouses past the horses' field",
            "task:mouse",
        ]
    );
    // A hit that matches one side of an OR as typed is not held to a typo on
    // the other.
    assert_eq!(
        hits(&e, &db, "mouse OR hause"),
        [
            "task:mouse",
            "task:sweep the house before the guests come round",
        ]
    );
}

/// A correction of one word does not make a hit a corrected one when it
/// matches as typed by another: it ranks by what was typed.
#[test]
fn a_hit_that_also_matches_as_typed_is_not_ranked_as_a_correction() {
    let (e, mut db) = (engine(), db());
    new_task(&e, &mut db, "Water bill");
    new_task(&e, &mut db, "Pay the passport bill");
    assert_eq!(
        hits(&e, &db, "pasport OR bill OR pay"),
        ["task:Pay the passport bill", "task:Water bill"]
    );
}

#[test]
fn a_typo_is_looked_past_only_in_a_bare_word_the_user_asked_for() {
    let (e, mut db) = (engine(), db());
    new_task(&e, &mut db, "mouse trap");
    new_task(&e, &mut db, "house keys");
    // A negation hides only what it names.
    assert_eq!(hits(&e, &db, "keys -mouse"), ["task:house keys"]);
    assert_eq!(hits(&e, &db, "keys -mause"), ["task:house keys"]);
    assert_eq!(hits(&e, &db, "trap -house"), ["task:mouse trap"]);
    // A quoted phrase is exact.
    assert!(hits(&e, &db, "\"hause\"").is_empty());
    assert!(hits(&e, &db, "\"hause keys\"").is_empty());
    // One digit off is another number.
    new_task(&e, &mut db, "invoice 48213");
    assert!(hits(&e, &db, "48214").is_empty());
}

/// A word of five letters with one left out is a word of four, which is
/// corrected only when it finds nothing as itself.
#[test]
fn a_four_letter_word_is_corrected_only_when_it_finds_nothing() {
    let (e, mut db) = (engine(), db());
    new_task(&e, &mut db, "plant the tulips");
    assert_eq!(hits(&e, &db, "plnt"), ["task:plant the tulips"]);
    assert_eq!(hits(&e, &db, "plat"), ["task:plant the tulips"]);
    new_task(&e, &mut db, "a plat du jour");
    assert_eq!(hits(&e, &db, "plat"), ["task:a plat du jour"]);
}

#[test]
fn the_vocabulary_counts_the_words_entities_hold_and_forgets_the_rest() {
    let (e, mut db) = (engine(), db());
    let a = new_task(&e, &mut db, "Passport photos, passport form");
    let b = new_task(&e, &mut db, "Collect the passport");
    let count = |n: &[(&str, i64)]| -> Vec<(String, i64)> {
        n.iter().map(|(t, d)| ((*t).to_owned(), *d)).collect()
    };
    assert_eq!(
        terms(&db),
        count(&[("collect", 1), ("passport", 2), ("photos", 1)])
    );
    e.apply(
        &mut db,
        Command::UpdateTask {
            id: a,
            patch: TaskPatch {
                title: Some("Print the photos".into()),
                ..Default::default()
            },
        },
    )
    .unwrap();
    let after = count(&[("collect", 1), ("passport", 1), ("photos", 1), ("print", 1)]);
    assert_eq!(terms(&db), after);
    // A write that leaves the text alone leaves the counts alone.
    e.apply(&mut db, Command::CompleteTask(b)).unwrap();
    assert_eq!(terms(&db), after);
    e.apply(&mut db, Command::DeleteTask(b)).unwrap();
    assert_eq!(terms(&db), count(&[("photos", 1), ("print", 1)]));
    assert!(hits(&e, &db, "pasport").is_empty());
}

#[test]
fn open_then_recent_items_come_first_where_the_text_matches_equally() {
    let clock = Arc::new(FakeClock(PLMutex::new(NOW as u64)));
    let e = engine_clocked(clock.clone());
    let mut db = db();
    let mut at = 0;
    let mut tick = || {
        at += 1_000;
        set_clock(&clock, NOW as u64 + at);
    };
    let old = new_task(&e, &mut db, "water plants on the balcony");
    tick();
    new_task(&e, &mut db, "water plants in the hall");
    tick();
    let done = new_task(&e, &mut db, "water plants");
    let dropped = new_task(&e, &mut db, "water the plants");
    tick();
    e.apply(&mut db, Command::CompleteTask(done)).unwrap();
    tick();
    e.apply(
        &mut db,
        Command::UpdateTask {
            id: dropped,
            patch: TaskPatch {
                state: Some(TaskState::Cancelled),
                ..Default::default()
            },
        },
    )
    .unwrap();
    tick();
    let closed = ["task:water the plants", "task:water plants"];
    let mut want = vec![
        "task:water plants in the hall",
        "task:water plants on the balcony",
    ];
    // The closed ones have the shorter titles and the later changes, and
    // still come after: a word or two of length is an equal match.
    want.extend(closed);
    assert_eq!(hits(&e, &db, "plants"), want);
    assert_eq!(hits(&e, &db, "stream:Inbox"), want, "and with no text");
    // Recent is last changed, not last made.
    e.apply(
        &mut db,
        Command::UpdateTask {
            id: old,
            patch: TaskPatch {
                priority: Some(Some(2)),
                ..Default::default()
            },
        },
    )
    .unwrap();
    want.swap(0, 1);
    assert_eq!(hits(&e, &db, "plants"), want);
    // A better match is not an equal one: a word in the title beats the same
    // word in a newer, open task's note.
    tick();
    task_with(
        &e,
        &mut db,
        TaskDraft {
            title: "Saturday".into(),
            body: Some(note("water the plants and sweep")),
            ..Default::default()
        },
    );
    want.push("task:Saturday");
    assert_eq!(hits(&e, &db, "plants"), want);
}

#[test]
fn a_place_is_found_by_name_and_follows_its_edits() {
    let (e, mut db) = (engine(), db());
    let gym = place(&e, &mut db, "Climbing gym");
    assert_eq!(hits(&e, &db, "climbing"), ["place:Climbing gym"]);
    assert_eq!(hits(&e, &db, "climbng"), ["place:Climbing gym"]);
    assert_eq!(hits(&e, &db, "kind:place"), ["place:Climbing gym"]);
    let r = grouped(&e, &db, "climbing");
    assert_eq!(group(&r, SearchKind::Place).unwrap().hits[0].opens, gym);
    // Its address is not searched.
    assert!(hits(&e, &db, "front").is_empty());
    e.apply(
        &mut db,
        Command::UpdatePlace {
            id: gym,
            patch: PlacePatch {
                name: Some("Bouldering hall".into()),
                ..Default::default()
            },
        },
    )
    .unwrap();
    assert!(hits(&e, &db, "climbing").is_empty());
    assert_eq!(hits(&e, &db, "bouldering"), ["place:Bouldering hall"]);
    e.apply(&mut db, Command::DeletePlace(gym)).unwrap();
    assert!(!indexed(&db, gym));
    assert!(hits(&e, &db, "bouldering").is_empty());
}

#[test]
fn place_operators_match_the_tasks_that_require_one() {
    let (e, mut db) = (engine(), db());
    let office = place(&e, &mut db, "Office");
    let shop = place(&e, &mut db, "Corner shop");
    task_at(&e, &mut db, "print the forms", &[office]);
    task_at(&e, &mut db, "post the parcel", &[shop, office]);
    task_at(&e, &mut db, "buy milk", &[shop]);
    new_task(&e, &mut db, "call the office");
    let sorted = |db: &Db, q: &str| {
        let mut h = task_titles(&e, db, q, false);
        h.sort();
        h
    };
    assert_eq!(
        sorted(&db, "place:office"),
        ["post the parcel", "print the forms"]
    );
    assert_eq!(sorted(&db, "place:off print"), ["print the forms"]);
    assert_eq!(
        sorted(&db, "place:office,\"corner shop\""),
        ["buy milk", "post the parcel", "print the forms"]
    );
    assert_eq!(sorted(&db, "-place:office has:place"), ["buy milk"]);
    assert_eq!(sorted(&db, "-has:place"), ["call the office"]);
    // A place's own reference names it, whatever else shares its name.
    let other = place(&e, &mut db, "Office");
    task_at(&e, &mut db, "water the ferns", &[other]);
    assert_eq!(sorted(&db, &format!("place:{other}")), ["water the ferns"]);
    assert_eq!(
        sorted(&db, &format!("place:{office}")),
        ["post the parcel", "print the forms"]
    );
    for q in ["place:office", "has:place", &format!("place:{shop}")] {
        assert!(grouped(&e, &db, q).notices.is_empty(), "{q}");
    }
    let r = grouped(&e, &db, "place:nowhere");
    assert!(r.groups.is_empty());
    assert_eq!(r.notices[0].kind, NoticeKind::UnknownName);
    // A deleted place names nothing; the requirement is still one.
    e.apply(&mut db, Command::DeletePlace(shop)).unwrap();
    let r = grouped(&e, &db, &format!("place:{shop}"));
    assert_eq!(r.notices[0].kind, NoticeKind::UnknownName);
    assert!(sorted(&db, "has:place").contains(&"buy milk".to_owned()));
}

#[test]
fn a_block_is_found_by_its_location_and_its_notes() {
    let (e, mut db) = (engine(), db());
    let block = imported(
        &e,
        &mut db,
        "Checkup",
        "Riverside clinic",
        "bring the referral",
    );
    for typed in ["riverside", "referral", "referal", "\"riverside clinic\""] {
        assert_eq!(hits(&e, &db, typed), ["block:Checkup"], "{typed}");
    }
    let shown = |q: &str| {
        let r = grouped(&e, &db, q);
        let hit = group(&r, SearchKind::Block).unwrap().hits[0].clone();
        assert_eq!(hit.entity, block);
        let s = hit.snippet.expect("says where it matched");
        (s.text, s.ranges)
    };
    assert_eq!(
        shown("clinic"),
        ("Riverside clinic".to_owned(), vec![(10, 16)])
    );
    assert_eq!(
        shown("referral"),
        ("bring the referral".to_owned(), vec![(10, 18)])
    );
    assert_eq!(hits(&e, &db, "has:note"), ["block:Checkup"]);
    // A location counts for more than a note.
    imported(&e, &mut db, "Lunch", "Canteen", "near the clinic");
    assert_eq!(
        hits(&e, &db, "clinic kind:block"),
        ["block:Checkup", "block:Lunch"]
    );
}

#[test]
fn fixed_and_flexible_split_the_blocks() {
    let (e, mut db) = (engine(), db());
    imported(&e, &mut db, "Dentist", "", "");
    e.apply(
        &mut db,
        Command::CreateBlock(block_draft(12, 1, Some("Deep work"))),
    )
    .unwrap();
    new_task(&e, &mut db, "a task is neither");
    assert_eq!(hits(&e, &db, "is:fixed"), ["block:Dentist"]);
    assert_eq!(hits(&e, &db, "is:flexible"), ["block:Deep work"]);
    assert_eq!(hits(&e, &db, "-is:fixed kind:block"), ["block:Deep work"]);
    assert_eq!(hits(&e, &db, "is:fixed,flexible").len(), 2);
    assert!(grouped(&e, &db, "is:fixed").notices.is_empty());
    assert!(hits(&e, &db, "is:late kind:block").is_empty());
}

/// A vault an older build indexed: no place, no block text and no
/// vocabulary, under layout 1. The open writes them all.
#[test]
fn a_vault_indexed_in_the_older_layout_is_indexed_again() {
    let (e, mut db) = (engine(), db());
    e.ensure_search_index(&mut db).unwrap();
    place(&e, &mut db, "Climbing gym");
    imported(
        &e,
        &mut db,
        "Checkup",
        "Riverside clinic",
        "bring the referral",
    );
    let now = search_dump(&db);
    db.conn()
        .execute_batch(
            "UPDATE search_meta SET index_v = 1;
             UPDATE search_words SET aux = '', body = '';
             DELETE FROM search_terms;",
        )
        .unwrap();
    assert_eq!(e.ensure_search_index(&mut db).unwrap(), Some(2));
    assert_eq!(search_dump(&db), now);
}
