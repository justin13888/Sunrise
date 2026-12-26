//! Devices of one vault that are offline at random, run random routine
//! commands and task edits, and then sync (#1465).
//!
//! `tests::routine_merge` names the cases. This looks for the ones nobody
//! named: whatever the devices did, once they have heard each other and
//! generated they hold the same tasks; what a person touched is there; and the
//! open occurrences ahead are the merged routine's, each once.

use super::prune::missing_envs;
use super::*;
use proptest::prelude::*;
use std::collections::BTreeMap;
use sunrise_domain::rrule::CompletionUnit;
use sunrise_domain::{CivilOffset, OccurrenceKey, RoutineScope};

const HOUR_MS: u64 = 3_600_000;
const ZONES: [&str; 3] = ["UTC", "Asia/Tokyo", "America/Los_Angeles"];

/// A clock in one zone that a test moves.
#[derive(Debug)]
struct Away(PLMutex<u64>, &'static str);

impl Clock for Away {
    fn now_ms(&self) -> u64 {
        *self.0.lock()
    }
    fn timezone(&self) -> String {
        self.1.to_owned()
    }
}

/// What a person does to the routine.
#[derive(Debug, Clone)]
enum Edit {
    Rule(usize),
    AfterCompletion(u32),
    Zone(usize),
    Anchor(i8),
    End(Option<i8>),
    Pause(bool),
    Archive(bool),
    Title(u8),
    Deadline(bool),
    Policy(usize),
    Delete,
    Restore,
    Skip(prop::sample::Index),
    Unskip(prop::sample::Index),
}

/// What a person does to one occurrence.
#[derive(Debug, Clone, Copy)]
enum Touch {
    Retitle,
    Note,
    Complete,
    Reopen,
    Attach,
    Block,
    Focus,
    Dependency,
    Delete,
}

#[derive(Debug, Clone)]
enum Step {
    /// One occurrence is made to wait on another, or on itself. Two devices
    /// that each do it the other way round make a cycle.
    WaitOn(usize, usize, usize),
    Edit(usize, Edit),
    Touch(usize, prop::sample::Index, Touch),
    /// Hours pass everywhere.
    Wait(u64),
    /// A device opens and generates before it syncs.
    Generate(usize),
    Sync(usize, usize),
}

const RULES: [&str; 4] = [
    "FREQ=DAILY",
    "FREQ=DAILY;INTERVAL=2",
    "FREQ=WEEKLY;BYDAY=MO,TH",
    "FREQ=WEEKLY;BYDAY=SA",
];

fn arb_edit() -> impl Strategy<Value = Edit> {
    prop_oneof![
        3 => (0..RULES.len()).prop_map(Edit::Rule),
        2 => (1..4u32).prop_map(Edit::AfterCompletion),
        1 => (0..ZONES.len()).prop_map(Edit::Zone),
        1 => (-3..4i8).prop_map(Edit::Anchor),
        1 => proptest::option::of(0..10i8).prop_map(Edit::End),
        2 => any::<bool>().prop_map(Edit::Pause),
        2 => any::<bool>().prop_map(Edit::Archive),
        1 => any::<u8>().prop_map(Edit::Title),
        1 => any::<bool>().prop_map(Edit::Deadline),
        1 => (0..3usize).prop_map(Edit::Policy),
        1 => Just(Edit::Delete),
        1 => Just(Edit::Restore),
        2 => any::<prop::sample::Index>().prop_map(Edit::Skip),
        1 => any::<prop::sample::Index>().prop_map(Edit::Unskip),
    ]
}

fn arb_touch() -> impl Strategy<Value = Touch> {
    prop_oneof![
        Just(Touch::Retitle),
        Just(Touch::Note),
        Just(Touch::Complete),
        Just(Touch::Complete),
        Just(Touch::Reopen),
        Just(Touch::Attach),
        Just(Touch::Block),
        Just(Touch::Focus),
        Just(Touch::Dependency),
        Just(Touch::Delete),
    ]
}

fn arb_step() -> impl Strategy<Value = Step> {
    prop_oneof![
        5 => (0..3usize, arb_edit()).prop_map(|(who, e)| Step::Edit(who, e)),
        4 => (0..3usize, any::<prop::sample::Index>(), arb_touch())
            .prop_map(|(who, which, t)| Step::Touch(who, which, t)),
        // Few of them, so that a cycle comes about.
        3 => (0..3usize, 0..3usize, 0..3usize).prop_map(|(who, a, b)| Step::WaitOn(who, a, b)),
        2 => (1..200u64).prop_map(Step::Wait),
        2 => (0..3usize).prop_map(Step::Generate),
        2 => (0..3usize, 0..3usize).prop_map(|(a, b)| Step::Sync(a, b)),
    ]
}

struct Fleet {
    engines: Vec<Engine>,
    clocks: Vec<Arc<Away>>,
    dbs: Vec<Db>,
    routine: EntityRef,
    /// The occurrences a person did something to, and the ones a person
    /// deleted, on any device.
    touched: BTreeSet<EntityRef>,
    deleted: BTreeSet<EntityRef>,
    /// Which occurrence was made to wait on which.
    waits: BTreeSet<(EntityRef, EntityRef)>,
    /// When an occurrence was last skipped, and last given back.
    skipped: BTreeMap<EntityRef, u64>,
    given: BTreeMap<EntityRef, u64>,
}

impl Fleet {
    fn new(n: usize) -> Self {
        let clocks: Vec<Arc<Away>> = (0..n)
            .map(|i| Arc::new(Away(PLMutex::new(T0), ZONES[i])))
            .collect();
        let engines: Vec<Engine> = clocks
            .iter()
            .zip(1u8..)
            .map(|(clock, seed)| {
                let root = VaultRootKey::from_bytes(ROOT);
                let kc = Arc::new(Keychain::for_test_seeded(root, [seed; 32]));
                Engine::from_clock(clock.clone(), seeded_rng(), kc)
            })
            .collect();
        let mut dbs: Vec<Db> = (0..n).map(|_| db_root(ROOT)).collect();
        for (i, e) in engines.iter().enumerate() {
            for (j, other) in engines.iter().enumerate() {
                if i != j {
                    trust(e, &mut dbs[i], other);
                }
            }
            e.advertise_features(&mut dbs[i]).unwrap();
        }
        let mut fleet = Self {
            engines,
            clocks,
            dbs,
            routine: stream_ref(0),
            touched: BTreeSet::new(),
            deleted: BTreeSet::new(),
            waits: BTreeSet::new(),
            skipped: BTreeMap::new(),
            given: BTreeMap::new(),
        };
        fleet.sync_all();
        let mut draft = routine_draft(
            stream_ref(5),
            RULES[0],
            0,
            RoutineCatchupPolicy::Skip,
            Vec::new(),
        );
        draft.starts_at = SunriseTime::floating(jiff::civil::date(2023, 11, 14).at(9, 0, 0, 0));
        let made = fleet.engines[0].apply(&mut fleet.dbs[0], Command::CreateRoutine(draft));
        fleet.routine = made.unwrap().entity;
        fleet.sync_all();
        fleet
    }

    /// Run a person's command. One the engine refuses does nothing: of an
    /// occurrence that is gone, of a routine that was deleted, or of one two
    /// devices together left with an end before its start.
    fn run(&mut self, who: usize, command: Command) -> bool {
        match self.engines[who].apply(&mut self.dbs[who], command) {
            Ok(_) => true,
            Err(
                EngineError::NotFound(_) | EngineError::Invalid(_) | EngineError::Validation(_),
            ) => false,
            Err(e) => panic!("{e:?}"),
        }
    }

    fn routine_on(&self, who: usize) -> sunrise_domain::RoutineView {
        routine_of(&self.engines[who], &self.dbs[who], self.routine)
    }

    fn generate(&mut self, who: usize) {
        let now_ms = self.clocks[who].now_ms();
        assert!(self.run(who, Command::MaterializeRoutines { now_ms }));
    }

    fn sync(&mut self, from: usize, to: usize) {
        for env in missing_envs(&self.dbs[from], &self.engines[to], &self.dbs[to]) {
            self.engines[to]
                .apply_remote_all(&mut self.dbs[to], &env)
                .unwrap();
        }
    }

    fn sync_all(&mut self) {
        // The first device is the hub: it hears from everyone, then tells.
        for other in 1..self.dbs.len() {
            self.sync(other, 0);
        }
        for other in 1..self.dbs.len() {
            self.sync(0, other);
        }
    }

    /// The occurrence tasks `who` holds, live or not.
    fn occurrences(&self, who: usize) -> Vec<Task> {
        let mut stmt = self.dbs[who]
            .conn()
            .prepare("SELECT id FROM tasks WHERE routine_id IS NOT NULL ORDER BY id")
            .unwrap();
        let ids: Vec<EntityRef> = stmt
            .query_map([], |r| r.get::<_, [u8; 16]>(0))
            .unwrap()
            .map(|id| EntityRef::new(EntityKind::Task, id.unwrap()))
            .collect();
        ids.into_iter()
            .map(|id| task_of(&self.engines[who], &self.dbs[who], id))
            .collect()
    }

    fn step(&mut self, step: &Step) {
        let n = self.dbs.len();
        match step {
            Step::Edit(who, edit) => self.edit(who % n, edit),
            Step::Touch(who, which, how) => self.touch(who % n, *which, *how),
            Step::WaitOn(who, a, b) => self.wait_on(who % n, *a, *b),
            Step::Wait(hours) => {
                for c in &self.clocks {
                    *c.0.lock() += hours * HOUR_MS;
                }
            }
            Step::Generate(who) => self.generate(who % n),
            Step::Sync(a, b) => {
                let (a, b) = (a % n, b % n);
                if a != b {
                    self.sync(a, b);
                    self.sync(b, a);
                }
            }
        }
        // No two devices write in the same millisecond.
        for (c, tick) in self.clocks.iter().zip(1..) {
            *c.0.lock() += tick;
        }
    }

    fn edit(&mut self, who: usize, edit: &Edit) {
        let id = self.routine;
        let view = self.routine_on(who);
        let mut patch = RoutinePatch::default();
        match edit {
            Edit::Rule(n) => patch.rrule = Some(RRule::parse(RULES[*n]).unwrap()),
            Edit::AfterCompletion(n) => {
                patch.rrule = Some(RRule::after_completion(*n, CompletionUnit::Day));
            }
            Edit::Zone(n) => patch.timezone = Some(ZONES[*n].into()),
            Edit::Anchor(days) => {
                let civil = view.routine.anchor_civil().unwrap();
                let moved = civil.checked_add(jiff::Span::new().days(i64::from(*days)));
                patch.starts_at = Some(SunriseTime::floating(moved.unwrap()));
            }
            Edit::End(days) => {
                patch.ends_at = Some(days.map(|days| {
                    let now = ms_to_ts(self.clocks[who].now_ms().cast_signed());
                    let today = now.to_zoned(jiff::tz::TimeZone::UTC).date();
                    let end = today.checked_add(jiff::Span::new().days(i64::from(days)));
                    SunriseTime::all_day(end.unwrap())
                }));
            }
            Edit::Pause(on) => patch.paused = Some(*on),
            Edit::Archive(on) => patch.archived = Some(*on),
            Edit::Title(n) => {
                let mut t = view.routine.template.clone();
                t.title = format!("Water {n}");
                patch.template = Some(t);
            }
            Edit::Deadline(on) => {
                let mut t = view.routine.template.clone();
                t.hard_due_offset = on.then(|| CivilOffset::parse("1").unwrap());
                patch.template = Some(t);
            }
            Edit::Policy(n) => {
                let policies = [
                    RoutineCatchupPolicy::Skip,
                    RoutineCatchupPolicy::Merge,
                    RoutineCatchupPolicy::Queue,
                ];
                patch.catchup_policy = Some(policies[*n].clone());
            }
            Edit::Delete => {
                self.run(who, Command::DeleteRoutine(id));
                return;
            }
            Edit::Restore => {
                self.run(who, Command::Restore(id));
                return;
            }
            Edit::Skip(which) => {
                let keys: Vec<OccurrenceKey> = self
                    .occurrences(who)
                    .iter()
                    .filter(|t| t.is_open())
                    .filter_map(|t| {
                        let place = view.routine.places(&[t.id]).into_keys().next();
                        place.map(OccurrenceKey::of_place).or_else(|| {
                            view.routine.occurrence_key_of(&t.id, t.routine_occurrence?)
                        })
                    })
                    .collect();
                if !keys.is_empty() {
                    let occurrence_key = which.get(&keys).clone();
                    let task = view.routine.occurrence_task_id(&occurrence_key);
                    if self.run(who, Command::SkipRoutineOccurrence { id, occurrence_key }) {
                        self.skipped.insert(task, self.clocks[who].now_ms());
                    }
                }
                return;
            }
            Edit::Unskip(which) => {
                let keys = &view.routine.skipped_keys;
                if !keys.is_empty() {
                    let occurrence_key = which.get(keys).clone();
                    let task = view.routine.occurrence_task_id(&occurrence_key);
                    // Asking for it back undoes a deletion too.
                    if self.run(who, Command::UnskipRoutineOccurrence { id, occurrence_key }) {
                        self.deleted.insert(task);
                        self.given.insert(task, self.clocks[who].now_ms());
                    }
                }
                return;
            }
        }
        if view.routine.deleted {
            return;
        }
        let scope = RoutineScope::All;
        self.run(who, Command::UpdateRoutine { id, scope, patch });
    }

    /// Make the `a`th open occurrence `who` holds wait on the `b`th too. A
    /// device refuses to close a cycle it can see.
    fn wait_on(&mut self, who: usize, a: usize, b: usize) {
        let mut held = self.occurrences(who);
        held.retain(|t| !t.deleted && t.is_open());
        let (Some(waiter), Some(on)) = (held.get(a), held.get(b)) else {
            return;
        };
        let (id, on) = (waiter.id, on.id);
        let blocked_by = waiter.blocked_by.iter().copied().chain([on]).collect();
        let patch = TaskPatch {
            blocked_by: Some(blocked_by),
            ..Default::default()
        };
        if self.run(who, Command::UpdateTask { id, patch }) {
            self.touched.insert(id);
            self.waits.insert((id, on));
        }
    }

    fn touch(&mut self, who: usize, which: prop::sample::Index, how: Touch) {
        let held: Vec<Task> = self
            .occurrences(who)
            .into_iter()
            .filter(|t| !t.deleted && t.is_open() != matches!(how, Touch::Reopen))
            .collect();
        if held.is_empty() {
            return;
        }
        let id = which.get(&held).id;
        let patch = |patch| Command::UpdateTask { id, patch };
        let command = match how {
            Touch::Retitle => patch(TaskPatch {
                title: Some("Mine".into()),
                ..Default::default()
            }),
            Touch::Note => patch(TaskPatch {
                body: Some(Some(NoteBody(b"note".to_vec()))),
                ..Default::default()
            }),
            Touch::Reopen => patch(TaskPatch {
                state: Some(TaskState::Todo),
                ..Default::default()
            }),
            Touch::Complete => Command::CompleteTask(id),
            Touch::Attach => Command::AttachFile(attachment_draft(id)),
            Touch::Block => {
                let mut draft = block_draft(9, 1, None);
                draft.tasks = vec![id];
                Command::CreateBlock(draft)
            }
            Touch::Focus => {
                let done = self.engines[who].apply(
                    &mut self.dbs[who],
                    Command::StartFocus(FocusStartDraft {
                        task_id: id,
                        kind: FocusKind::Work,
                        length: SessionLength::OnePomodoro,
                        energy: None,
                    }),
                );
                if done.is_ok() {
                    self.touched.insert(id);
                }
                return;
            }
            Touch::Dependency => {
                let draft = TaskDraft {
                    title: "waits".into(),
                    ..Default::default()
                };
                let waits = self.engines[who]
                    .apply(&mut self.dbs[who], Command::CreateTask(draft))
                    .unwrap()
                    .entity;
                Command::UpdateTask {
                    id: waits,
                    patch: TaskPatch {
                        blocked_by: Some(vec![id]),
                        ..Default::default()
                    },
                }
            }
            Touch::Delete => Command::DeleteTask(id),
        };
        if self.run(who, command) {
            if matches!(how, Touch::Delete) {
                self.deleted.insert(id);
            } else {
                self.touched.insert(id);
            }
        }
    }

    /// Everyone comes online: sync and generate until nobody has more to say.
    fn settle(&mut self) {
        let latest = self.clocks.iter().map(|c| c.now_ms()).max().unwrap();
        for c in &self.clocks {
            *c.0.lock() = latest;
        }
        for round in 0.. {
            self.sync_all();
            let before: Vec<i64> = self.dbs.iter().map(op_count).collect();
            for who in 0..self.dbs.len() {
                self.generate(who);
            }
            let after: Vec<i64> = self.dbs.iter().map(op_count).collect();
            if before == after {
                break;
            }
            assert!(round < 6, "the devices keep undoing each other");
        }
    }

    fn check(&self) {
        let now = ms_to_ts(self.clocks[0].now_ms().cast_signed());
        let held = self.occurrences(0);
        let merged = self.routine_on(0).routine;
        for who in 0..self.dbs.len() {
            assert_eq!(self.occurrences(who), held, "device {who} differs");
            assert_eq!(self.routine_on(who).routine, merged);
            self.engines[who].assert_rebuild_identity(&self.dbs[who]);
        }
        let find = |id: &EntityRef| held.iter().find(|t| t.id == *id);
        for id in self.touched.difference(&self.deleted) {
            let t = find(id).expect("a touched occurrence has a row");
            assert!(!t.deleted, "lost {} {:?}", t.title, t.planned_at);
        }
        // What a live one waits on is kept with it.
        let mut waited_on = BTreeSet::new();
        for (waiter, on) in &self.waits {
            if !find(waiter).expect("it has a row").deleted {
                waited_on.insert(*on);
                let t = find(on).expect("it has a row");
                assert!(!t.deleted || self.deleted.contains(on), "lost a blocker");
            }
        }
        // One skipped well after it was last given back is gone, unless a
        // person worked on it. A new series forgets the skips of the old.
        for (id, at) in &self.skipped {
            let since = self.given.get(id).is_none_or(|g| g + 1_000 < *at);
            let t = find(id).expect("it has a row");
            let skips = merged
                .occurrence_key_of(id, t.routine_occurrence.unwrap())
                .is_some_and(|k| merged.is_skipped(&k));
            if since && skips && !self.touched.contains(id) && !waited_on.contains(id) {
                assert!(t.deleted || !t.is_open(), "{:?} is skipped", t.planned_at);
            }
        }

        let stopped = merged.archived || merged.deleted;
        let after_completion = merged.repeats_after_completion();
        // Ahead for every reader of the fleet.
        let far = |t: &Task| {
            t.routine_occurrence.unwrap() > now
                && ZONES.iter().all(|z| {
                    let zone = jiff::tz::TimeZone::get(z).unwrap();
                    let plan = t.planned_at.as_ref().unwrap();
                    plan.resolve_in(&zone).unwrap() > now
                })
        };
        let mut places = 0;
        for t in &held {
            let asked = |ids: &BTreeSet<EntityRef>| ids.contains(&t.id);
            if !t.is_open() || asked(&self.touched) || asked(&self.deleted) || asked(&waited_on) {
                continue;
            }
            if !merged.places(&[t.id]).is_empty() {
                places += 1;
                assert!(after_completion && !stopped, "of a series that ended");
            } else if far(t) {
                let key = merged.occurrence_key_of(&t.id, t.routine_occurrence.unwrap());
                assert!(!stopped, "of a routine that stopped");
                assert!(
                    key.is_some_and(|k| merged.has_occurrence(&k)),
                    "{:?} is no occurrence of {:?}",
                    t.planned_at,
                    merged.rrule
                );
                assert_eq!(t.title, merged.template.title);
            }
        }
        assert!(places <= 1, "{places} open occurrences nobody touched");
        if stopped || merged.paused || after_completion {
            return;
        }
        // And it has every one of them.
        for zone in &ZONES[..self.dbs.len()] {
            let zone = jiff::tz::TimeZone::get(zone).unwrap();
            let window = (now, ms_to_ts(now.as_millisecond() + 13 * DAY_MS));
            for o in merged.occurrences_in(window, &zone).unwrap() {
                let id = merged.occurrence_task_id(&o.key);
                let t = find(&id).unwrap_or_else(|| panic!("no task for {}", o.key));
                assert!(!t.deleted || self.deleted.contains(&id), "gap at {}", o.key);
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: sunrise_test_seed::proptest_cases(48),
        rng_seed: sunrise_test_seed::proptest_rng_seed(),
        failure_persistence: Some(Box::new(
            proptest::test_runner::FileFailurePersistence::Direct(
                "proptest-regressions/tests/routine_fleet.txt",
            ),
        )),
        ..ProptestConfig::default()
    })]

    /// Two or three devices, in zones of their own, offline at random: after
    /// a sync and a generation they agree, nothing touched is lost, and the
    /// open occurrences ahead are the merged routine's and all of them.
    #[test]
    fn a_fleet_agrees_on_its_occurrences(
        devices in 2..4usize,
        steps in proptest::collection::vec(arb_step(), 1..24),
    ) {
        begin_case();
        let mut fleet = Fleet::new(devices);
        for step in &steps {
            fleet.step(step);
        }
        fleet.settle();
        fleet.check();
    }
}
