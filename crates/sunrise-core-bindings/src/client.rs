//! Client-side logic that is not any one client's, across the seam.
//!
//! Undo/redo, saved views, the bootstrap preferences and the edit gate are
//! `sunrise-client-core`'s; this module is their `UniFFI` mirror and nothing
//! else. Every body here converts a record and delegates, so the CLI and any
//! later client run the same implementation the Apple clients do.
//!
//! # Undo is a new write
//!
//! [`sunrise_client_core::undo`] builds *inverse commands*, and
//! [`sunrise_client_core::history`] records and replays them against the
//! vault. That is not a rollback, and the difference is visible to the user:
//!
//! * Undoing a completion is a re-open op. It converges like any other write,
//!   and a device undoing what another has since changed loses the LWW tie
//!   exactly as a manual edit would.
//! * **Undoing a create deletes what it made**, and that step is recorded
//!   *after* the write rather than before it — the id to delete is the one the
//!   core just minted, and it does not exist a moment earlier. Redoing it
//!   restores that entity, so the steps after it still name it; only an
//!   attachment is made again, under a fresh id
//!   ([`sunrise_client_core::undo::redo_of_create`]).
//! * **Undoing a delete restores the entity** (`CoreCommand::Restore`,
//!   ADR-0065 §3), and a stream with the items its deletion moved out, but for
//!   those moved or deleted since. [`UndoRefusal::Deleted`] is kept for the Swift code that
//!   matches on it, and is no longer produced: a step that cannot be inverted
//!   is [`UndoRefusal::Unsupported`].
//! * **A defer's counter does not come back down.** `deferred_count` is a
//!   PN-counter; undo restores the date and the count keeps its history. A
//!   review that said "deferred three times" should not change its mind
//!   because one of them was undone.

use std::path::PathBuf;
use std::sync::Arc;

use sunrise_client_core::history::UndoLabels;
use sunrise_client_core::undo::NotUndoable;
use sunrise_client_core::views;
use sunrise_client_core::views::View;
use sunrise_core::CommandResult;

use crate::dto::{EditGate, PreferenceItem};
use crate::{BindingError, SunriseCore};

// ---------------------------------------------------------------------------
// Undo / redo
// ---------------------------------------------------------------------------

/// Why a command left nothing to undo.
///
/// Exported rather than collapsed into a `bool` because the two cases mean
/// different things on screen: a delete is worth a confirmation *before* it
/// happens, and an unsupported command is simply not something the undo stack
/// tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UndoRefusal {
    /// A tombstone was written. The core has no restore op, so there is
    /// nothing to invert into.
    ///
    /// That held before `CoreCommand::Restore`. Undo of a delete is now a
    /// restore (ADR-0065 §3), and this case is no longer produced; it stays
    /// so that a `switch` over it keeps compiling.
    Deleted,
    /// Nothing about the command is reversible.
    Unsupported,
}

impl From<NotUndoable> for UndoRefusal {
    fn from(n: NotUndoable) -> Self {
        match n {
            NotUndoable::Deleted => Self::Deleted,
            NotUndoable::Unsupported => Self::Unsupported,
        }
    }
}

impl From<UndoRefusal> for NotUndoable {
    fn from(r: UndoRefusal) -> Self {
        match r {
            UndoRefusal::Deleted => Self::Deleted,
            UndoRefusal::Unsupported => Self::Unsupported,
        }
    }
}

/// What to tell the user when a step could not be recorded.
///
/// Exported rather than left to each client's `switch`; the wording is
/// [`NotUndoable::explanation`]'s, so the sentence lives beside the refusal
/// it explains rather than in the seam.
#[uniffi::export]
#[must_use]
pub fn undo_refusal_explanation(refusal: UndoRefusal) -> String {
    NotUndoable::from(refusal).explanation().into()
}

#[cfg(test)]
mod undo_refusal_tests {
    use super::*;

    /// The seam's sentence is client-core's, for every refusal, and the two
    /// enums map onto each other one to one in both directions.
    #[test]
    fn the_seam_says_what_client_core_says() {
        for n in [NotUndoable::Deleted, NotUndoable::Unsupported] {
            let r = UndoRefusal::from(n);
            assert_eq!(NotUndoable::from(r), n);
            assert_eq!(undo_refusal_explanation(r), n.explanation());
        }
    }
}

/// What [`crate::SunriseCore::submit_undoable`] did.
#[derive(Debug, Clone, uniffi::Record)]
pub struct UndoableOutcome {
    /// What the command itself did.
    pub outcome: crate::dto::CommandOutcome,
    /// Why the step could not go on the undo stack. Absent when it did, and
    /// when the command changed nothing, which is no refusal.
    pub not_undoable: Option<UndoRefusal>,
    /// Whether the undo stack took a step. A client that keeps its own order
    /// of steps counts this one only then.
    pub recorded: bool,
}

impl UndoableOutcome {
    /// What [`sunrise_client_core::history::UndoHistory::submit`] answered.
    pub(crate) fn new(res: &CommandResult, not_undoable: Option<NotUndoable>) -> Self {
        Self {
            outcome: crate::dto::CommandOutcome::from(res),
            recorded: not_undoable.is_none() && !res.logged_nothing(),
            not_undoable: not_undoable.map(UndoRefusal::from),
        }
    }
}

/// What can be undone or redone right now.
///
/// Labels rather than booleans: a menu item reading "Undo complete “Renew
/// passport”" is the difference between an undo the user trusts and one they
/// try in order to find out what it does.
#[derive(Debug, Clone, Default, uniffi::Record)]
pub struct UndoState {
    /// Label of the step `undo` would reverse, if there is one.
    pub undo_label: Option<String>,
    /// Label of the step `redo` would replay, if there is one.
    pub redo_label: Option<String>,
}

impl From<UndoLabels> for UndoState {
    fn from(l: UndoLabels) -> Self {
        Self {
            undo_label: l.undo,
            redo_label: l.redo,
        }
    }
}

/// What an undo or a redo did with one step.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ReplayedStep {
    /// The step's label.
    pub label: String,
    /// Whether anything was written. When nothing was, the step is spent, it
    /// left nothing to replay the other way, and a client must not say it was
    /// undone or redone.
    pub wrote: bool,
    /// How many rows were left as they are, in whole or in part, because the
    /// vault has changed since.
    pub left_out: u32,
}

/// `stream_alone` is not carried: it is only ever set by a step read back from
/// an undo file, and a session behind this seam keeps its history in memory.
impl From<sunrise_client_core::history::ReplayedStep> for ReplayedStep {
    fn from(step: sunrise_client_core::history::ReplayedStep) -> Self {
        Self {
            label: step.label,
            wrote: step.wrote,
            left_out: u32::try_from(step.left_out).unwrap_or(u32::MAX),
        }
    }
}

// ---------------------------------------------------------------------------
// Saved views
// ---------------------------------------------------------------------------

/// See [`sunrise_client_core::views::View`] — which primary view a saved view
/// names.
///
/// **Named `PrimaryView`, not `View`, on purpose.** This is the same hazard as
/// [`crate::dto::TaskItem`]: a generated Swift `View` shadows `SwiftUI.View`,
/// and every `struct SomeScreen: View` in the app then fails to compile
/// against an enum. Kotlin has no such collision, but the name has to be
/// chosen once for all targets.
///
/// Mirrored rather than declared with `#[uniffi::remote]`, which is what the
/// rename costs — remote requires the upstream name. The exhaustive `match`
/// in both directions below buys the drift-proofing back: adding a view
/// upstream fails this crate's build, exactly as a remote declaration would.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PrimaryView {
    /// Today: scheduled blocks, due-today tasks, manually-pulled tasks.
    Today,
    /// Inbox: unassigned tasks awaiting triage.
    Inbox,
    /// Browse one stream or context.
    Stream,
    /// Free-text search.
    Search,
    /// The calendar grid: day and week time-blocking.
    Calendar,
    /// Upcoming: the next days, day by day, then the undated tasks. The span
    /// is device-local and not part of the view.
    Upcoming,
    /// Unplanned: the open tasks with no plan and no deadline, newest first.
    Unplanned,
    /// Focus mode: one task, one session.
    Focus,
    /// Routines: recurring templates, with full CRUD.
    Routines,
    /// Review: weekly, daily, trends and snapshot history.
    Review,
    /// The morning summary: what today looks like before it starts.
    Morning,
    /// The end-of-day brief: what landed, what did not, what tomorrow holds.
    Evening,
}

impl From<View> for PrimaryView {
    fn from(v: View) -> Self {
        match v {
            View::Today => Self::Today,
            View::Inbox => Self::Inbox,
            View::Stream => Self::Stream,
            View::Search => Self::Search,
            View::Calendar => Self::Calendar,
            View::Upcoming => Self::Upcoming,
            View::Unplanned => Self::Unplanned,
            View::Focus => Self::Focus,
            View::Routines => Self::Routines,
            View::Review => Self::Review,
            View::Morning => Self::Morning,
            View::Evening => Self::Evening,
        }
    }
}

impl From<PrimaryView> for View {
    fn from(v: PrimaryView) -> Self {
        match v {
            PrimaryView::Today => Self::Today,
            PrimaryView::Inbox => Self::Inbox,
            PrimaryView::Stream => Self::Stream,
            PrimaryView::Search => Self::Search,
            PrimaryView::Calendar => Self::Calendar,
            PrimaryView::Upcoming => Self::Upcoming,
            PrimaryView::Unplanned => Self::Unplanned,
            PrimaryView::Focus => Self::Focus,
            PrimaryView::Routines => Self::Routines,
            PrimaryView::Review => Self::Review,
            PrimaryView::Morning => Self::Morning,
            PrimaryView::Evening => Self::Evening,
        }
    }
}

/// A named view: where to be, what to search for, what to narrow to.
///
/// See [`sunrise_client_core::views::SavedView`]. Contexts are carried by
/// **name**, not by id, and that is not a shortcut: an `EntityRef` is a
/// vault-local ULID, so a view saved on one machine and read on a paired one
/// would resolve to an empty set and look like an empty vault.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SavedView {
    /// The name it is recalled by.
    pub name: String,
    /// Which primary view.
    pub view: PrimaryView,
    /// Search text, for the Search view. Empty means none.
    pub query: String,
    /// Context names to narrow to. Empty means no filter.
    pub contexts: Vec<String>,
    /// The one-line summary the domain words, so a picker does not word it
    /// twice.
    pub summary: String,
}

impl From<&views::SavedView> for SavedView {
    fn from(v: &views::SavedView) -> Self {
        Self {
            name: v.name.clone(),
            view: v.view.into(),
            query: v.query.clone(),
            contexts: v.contexts.clone(),
            summary: v.describe(),
        }
    }
}

impl From<SavedView> for views::SavedView {
    fn from(v: SavedView) -> Self {
        Self {
            name: v.name,
            view: v.view.into(),
            query: v.query,
            contexts: v.contexts,
        }
    }
}

/// What one read of the views file found.
#[derive(Debug, Clone, uniffi::Record)]
pub struct SavedViewFile {
    /// The views that parsed.
    pub views: Vec<SavedView>,
    /// One message per line that did not.
    ///
    /// Warnings, not an error: a typo in a preference file costs that view and
    /// nothing else. Losing the whole set — or the app — to one bad line is
    /// the failure this shape exists to avoid.
    pub warnings: Vec<String>,
}

/// The saved-view file, read and written.
///
/// An object rather than free functions because the path is state: tests point
/// at a scratch file, and the app points at the same
/// `~/.config/sunrise/views.toml` `sunrise-cli` uses — so a view saved in one
/// is recalled in the other.
///
/// The methods are **sync**. The file is a few hundred bytes of TOML; a caller
/// that wants it off its main thread should hop threads itself rather than
/// have the seam pretend the work is asynchronous.
#[derive(Debug, uniffi::Object)]
pub struct SavedViews {
    store: views::SavedViewStore,
}

#[uniffi::export]
impl SavedViews {
    /// `$XDG_CONFIG_HOME/sunrise/views.toml`, else `~/.config/…`.
    ///
    /// Yields a store with no path when neither is resolvable, which reads as
    /// empty and refuses to save — rather than inventing a location.
    #[uniffi::constructor]
    #[must_use]
    pub fn at_default_path() -> Arc<Self> {
        Arc::new(Self {
            store: views::SavedViewStore::at(views::config_path()),
        })
    }

    /// [`Self::at_default_path`] under `app_dir` instead of `sunrise`:
    /// `$XDG_CONFIG_HOME/<app_dir>/views.toml`, else `~/.config/…`.
    ///
    /// A development build passes `sunrise-dev`, so the views it saves never
    /// reach the file a release build and the release CLI read.
    #[uniffi::constructor]
    #[must_use]
    pub fn at_default_path_for(app_dir: String) -> Arc<Self> {
        Arc::new(Self {
            store: views::SavedViewStore::at(views::config_path_for(&app_dir)),
        })
    }

    /// A store at an explicit path.
    #[uniffi::constructor]
    #[must_use]
    pub fn at_path(path: String) -> Arc<Self> {
        Arc::new(Self {
            store: views::SavedViewStore::at(Some(PathBuf::from(path))),
        })
    }

    /// Where this store reads and writes, if anywhere.
    #[must_use]
    pub fn location(&self) -> Option<String> {
        self.store.path().map(|p| p.to_string_lossy().into_owned())
    }

    /// Read the file. An absent file is an empty set, not an error.
    #[must_use]
    pub fn load(&self) -> SavedViewFile {
        let (views, warnings) = self.store.load();
        SavedViewFile {
            views: views.iter().map(SavedView::from).collect(),
            warnings,
        }
    }

    /// Replace the file with `views`.
    ///
    /// Whole-file, because the file is the set: a partial write would leave
    /// the store disagreeing with what the picker just showed.
    ///
    /// # Errors
    ///
    /// [`BindingError::Core`] when the store has no path, when the file
    /// cannot be written, and when a view holds text the file cannot carry
    /// (a `;` in its query, a `=` or `"` in its name, and the other cases
    /// `SaveError::Unencodable` names). Then nothing is written.
    pub fn save(&self, views_to_write: Vec<SavedView>) -> Result<(), BindingError> {
        let rows: Vec<views::SavedView> = views_to_write.into_iter().map(Into::into).collect();
        self.store
            .save(&rows)
            .map_err(|e| BindingError::Core(e.to_string()))
    }
}

/// Read one `name = "view=…;query=…;contexts=…"` pair.
///
/// Exported so a client can validate a spec a user typed before writing it,
/// using the same reader that will parse it back.
///
/// # Errors
///
/// A message naming what could not be read. An unknown key inside the spec is
/// an error rather than being ignored: a typo'd `context=` that silently saved
/// no filter would recall the wrong thing forever.
#[uniffi::export]
pub fn parse_saved_view(name: String, spec: String) -> Result<SavedView, BindingError> {
    views::parse_view(&name, &spec)
        .map(|v| SavedView::from(&v))
        .map_err(BindingError::Core)
}

// ---------------------------------------------------------------------------
// Bootstrap preferences
// ---------------------------------------------------------------------------

/// The bootstrap preferences (`sync.relay_url`, `auth.oidc_issuer`,
/// `auth.oidc_client_id`) held in `dir`, resolved. Read without a vault: these
/// are what a device needs to find and unlock one.
///
/// `dir` is the directory the client keeps its vaults in; the file is
/// `preferences.bootstrap.json` there.
///
/// # Errors
/// The file exists and cannot be read.
#[uniffi::export]
pub fn bootstrap_preferences(dir: String) -> Result<Vec<PreferenceItem>, BindingError> {
    Ok(
        sunrise_client_core::preferences::bootstrap_preferences(std::path::Path::new(&dir))
            .map_err(|e| BindingError::Core(e.to_string()))?
            .into_iter()
            .map(PreferenceItem::from)
            .collect(),
    )
}

/// Set one bootstrap preference in `dir`, or remove it with `None`. The file
/// is written to a sibling, flushed to disk, and renamed over the old one, so
/// a crash leaves
/// one whole file or the other.
///
/// # Errors
/// A key that is not a bootstrap key, a value that does not fit it, or a
/// file that cannot be written.
#[uniffi::export]
pub fn set_bootstrap_preference(
    dir: String,
    key: String,
    value: Option<String>,
) -> Result<(), BindingError> {
    sunrise_client_core::preferences::set_bootstrap_preference(
        std::path::Path::new(&dir),
        &key,
        value.as_deref(),
    )
    .map_err(|e| BindingError::Core(e.to_string()))
}

#[cfg(test)]
mod bootstrap_tests {
    use super::*;
    use crate::dto::PreferenceValue;

    #[test]
    fn the_bootstrap_file_is_written_whole_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vaults");
        let at = path.to_string_lossy().into_owned();
        assert!(bootstrap_preferences(at.clone())
            .unwrap()
            .iter()
            .all(|p| p.value.is_none()));
        set_bootstrap_preference(
            at.clone(),
            "sync.relay_url".into(),
            Some("wss://relay.example/sync".into()),
        )
        .unwrap();
        let relay = bootstrap_preferences(at.clone())
            .unwrap()
            .into_iter()
            .find(|p| p.key == "sync.relay_url")
            .unwrap();
        assert_eq!(
            relay.value,
            Some(PreferenceValue::Text {
                value: "wss://relay.example/sync".into()
            })
        );
        assert!(path.join(sunrise_core::BOOTSTRAP_FILE).exists());
        let names: Vec<_> = std::fs::read_dir(&path)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [sunrise_core::BOOTSTRAP_FILE]);
        assert!(set_bootstrap_preference(at, "week_start".into(), Some("MO".into())).is_err());
    }
}

// ---------------------------------------------------------------------------
// Feature gate
// ---------------------------------------------------------------------------

#[uniffi::export]
impl SunriseCore {
    /// What this build may edit in this vault (ADR-0045 §8).
    ///
    /// Re-read it on every change batch: the op that locks a scope arrives by
    /// sync and is reported as an update to the vault-meta stream. Sync and
    /// reads carry on whatever it says.
    pub fn edit_gate(&self) -> Result<EditGate, BindingError> {
        Ok(EditGate::from_missing(&self.inner.missing_features()?))
    }
}

/// Whether `gate` leaves edits to the entity tagged `tag` (`"task"`,
/// `"stream"`, …) open.
///
/// Exported so a client asks one question per action rather than re-deriving
/// the rule from the record's fields.
#[uniffi::export]
#[must_use]
pub fn edit_gate_allows(gate: EditGate, tag: String) -> bool {
    sunrise_client_core::gate::edit_allowed(gate.locks_all, &gate.locked_tags, &tag)
}

/// The largest attachment this device fetches without being asked,
/// [`sunrise_core::AUTO_FETCH_MAX_BYTES`].
///
/// Exported so a client's "this download is large and you are on cellular"
/// confirmation (ADR-0053 §6) reads the core's number rather than a copy.
#[uniffi::export]
#[must_use]
pub fn auto_fetch_max_bytes() -> u64 {
    sunrise_core::AUTO_FETCH_MAX_BYTES
}

#[cfg(test)]
mod feature_gate_tests {
    use super::*;
    use crate::dto::{FeatureLock, MissingFeatureItem};
    use sunrise_core::{FeatureScope, MissingFeature};
    use sunrise_id::EntityKind;

    fn missing(id: &str, scope: FeatureScope) -> MissingFeature {
        MissingFeature {
            id: id.into(),
            scope,
        }
    }

    /// A refused write crosses the seam as its own variant, not as a `Core`
    /// message a client would have to parse.
    #[test]
    fn a_feature_refusal_crosses_as_feature_missing() {
        let e = BindingError::from(sunrise_core::CoreError::Engine(
            sunrise_core::EngineError::FeatureMissing {
                feature: "task.x".into(),
            },
        ));
        assert!(matches!(e, BindingError::FeatureMissing { feature } if feature == "task.x"));
    }

    #[test]
    fn nothing_missing_is_an_open_vault() {
        let gate = EditGate::from_missing(&[]);
        assert_eq!(gate, EditGate::default());
        assert!(edit_gate_allows(gate, "task".into()));
    }

    #[test]
    fn an_entity_feature_locks_that_entity_only() {
        let gate =
            EditGate::from_missing(&[missing("task.x", FeatureScope::Entity(EntityKind::Task))]);
        assert!(gate.read_only);
        assert!(!gate.locks_all);
        assert_eq!(gate.locked_tags, vec!["task".to_owned()]);
        assert_eq!(
            gate.missing,
            vec![MissingFeatureItem {
                feature: "task.x".into(),
                lock: FeatureLock::Entity { tag: "task".into() },
            }]
        );
        assert!(!edit_gate_allows(gate.clone(), "task".into()));
        assert!(edit_gate_allows(gate, "stream".into()));
    }

    #[test]
    fn a_structural_feature_locks_everything() {
        let gate = EditGate::from_missing(&[
            missing("core.x", FeatureScope::Structural),
            missing("task.x", FeatureScope::Entity(EntityKind::Task)),
        ]);
        assert!(gate.locks_all);
        assert!(gate.locked_tags.is_empty());
        assert!(!edit_gate_allows(gate, "stream".into()));
    }

    /// A feature of an entity this build lacks locks nothing, and the banner
    /// still shows: the user is missing data this build cannot display.
    #[test]
    fn an_unknown_entitys_feature_shows_the_banner_and_locks_nothing() {
        let gate = EditGate::from_missing(&[missing(
            "place.entity",
            FeatureScope::UnknownEntity("place".into()),
        )]);
        assert!(gate.read_only);
        assert!(!gate.locks_all);
        assert!(gate.locked_tags.is_empty());
        assert!(edit_gate_allows(gate, "task".into()));
    }
}
