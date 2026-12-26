//! Drags committed over generated clock changes: what is stored is what was
//! previewed, and no block comes back shorter (#1541).

use super::*;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use proptest::prelude::*;
use sunrise_domain::planner::Edge;

/// Zones that turn their clocks back every year from 2026 on.
const ZONES: [&str; 8] = [
    "America/New_York",
    "America/Havana",
    "America/Santiago",
    "America/St_Johns",
    "Antarctica/Troll",
    "Africa/Cairo",
    "Australia/Lord_Howe",
    "Europe/Berlin",
];

/// Readers whose days start at every whole hour of UTC, so that a change
/// falls on one's midnight.
const READERS: [&str; 24] = [
    "Etc/GMT",
    "Etc/GMT+1",
    "Etc/GMT+2",
    "Etc/GMT+3",
    "Etc/GMT+4",
    "Etc/GMT+5",
    "Etc/GMT+6",
    "Etc/GMT+7",
    "Etc/GMT+8",
    "Etc/GMT+9",
    "Etc/GMT+10",
    "Etc/GMT+11",
    "Etc/GMT+12",
    "Etc/GMT-11",
    "Etc/GMT-10",
    "Etc/GMT-9",
    "Etc/GMT-8",
    "Etc/GMT-7",
    "Etc/GMT-6",
    "Etc/GMT-5",
    "Etc/GMT-4",
    "Etc/GMT-3",
    "Etc/GMT-2",
    "Etc/GMT-1",
];

const QUARTER: i64 = 900;

/// The first instant `zone`'s clock goes back at or after 2026.
fn fall(zone: &TimeZone) -> i64 {
    zone.following("2026-01-01T00:00:00Z".parse().unwrap())
        .find(|c| {
            let before = Timestamp::from_second(c.timestamp().as_second() - 1).unwrap();
            zone.to_offset(before) > c.offset()
        })
        .unwrap()
        .timestamp()
        .as_second()
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: sunrise_test_seed::proptest_cases(64),
        rng_seed: sunrise_test_seed::proptest_rng_seed(),
        ..ProptestConfig::default()
    })]

    /// `midnight` puts the reader's midnight that many hours from the change;
    /// `None` puts the reader in the zone that changes.
    #[test]
    fn a_commit_stores_the_preview_and_shortens_nothing(
        zone in prop::sample::select(&ZONES[..]),
        midnight in prop::option::of(-1i64..=1),
        blocks in prop::collection::vec((-12i64..8, 1i64..9, any::<bool>()), 2..5),
        to in -12i64..8,
        resize in any::<bool>(),
    ) {
        let clock = TimeZone::get(zone).unwrap();
        let fall = fall(&clock);
        let reader = midnight.map_or(zone, |h| {
            let hour = (fall.div_euclid(3600) + h).rem_euclid(24);
            READERS[usize::try_from(hour).unwrap()]
        });
        let tz = TimeZone::get(reader).unwrap();
        let keychain = Arc::new(Keychain::for_test(VaultRootKey::from_bytes([0xab; 32])));
        let e = Engine::from_clock(Arc::new(ZonedClock(NOW_MS, reader)), seeded_rng(), keychain);
        let mut db = db();
        let zoned = |s: i64| {
            let civil = Timestamp::from_second(s).unwrap().to_zoned(clock.clone()).datetime();
            SunriseTime::zoned(civil, zone)
        };
        let read = |t: &SunriseTime| t.resolve_in(&tz).unwrap().as_second();
        // The block dragged starts a day before, and lasts an hour.
        let to = fall + to * QUARTER;
        let dragged = block_of_kind(&e, &mut db, zoned(to - 90_000), zoned(to - 86_400), None, None);
        let mut ids = vec![dragged];
        for (start, long, flexible) in blocks {
            let (s, end) = (zoned(fall + start * QUARTER), zoned(fall + (start + long) * QUARTER));
            if read(&s) < read(&end) {
                let kind = flexible.then_some(BlockKind::Flexible);
                ids.push(block_of_kind(&e, &mut db, s, end, kind, None));
            }
        }
        let bounds = |db: &Db, id| {
            let b = read_block_row(db, id);
            (b.starts_at, b.ends_at)
        };
        let before: Vec<_> = ids.iter().map(|id| bounds(&db, *id)).collect();
        let intent = if resize {
            PlanIntent::ResizeBlock {
                block: dragged,
                occurrence: None,
                edge: Edge::End,
                to: SunriseTime::instant(Timestamp::from_second(to).unwrap()),
            }
        } else {
            PlanIntent::MoveBlock { block: dragged, occurrence: None, to_start: zoned(to) }
        };
        let diff = e.plan_preview(&db, &intent, NOW_MS).unwrap();
        prop_assert!(diff.committable, "{:#?}", diff);
        e.plan_apply(&mut db, &diff, NOW_MS).unwrap();
        for (id, was) in ids.into_iter().zip(before) {
            let now = bounds(&db, id);
            let length = |(s, end): &(SunriseTime, SunriseTime)| read(end) - read(s);
            prop_assert!(length(&was) > 0 && length(&now) >= length(&was), "{was:?} became {now:?}");
            if let Some(m) = diff.moves.iter().find(|m| m.item == id) {
                let (start, end) = now.clone();
                prop_assert_eq!(&m.after, &PlanPosition::Slot { start, end });
            } else {
                prop_assert_eq!(&now, &was);
            }
            if resize && id == dragged {
                prop_assert!(read(&now.1) >= to);
            }
        }
        prop_assert!(e.plan_preview(&db, &intent, NOW_MS).unwrap().is_empty());
    }
}
