//! Places as a client edits, monitors and shows them (ADR-0051,
//! `docs/02-domain/places.md`).
//!
//! The core owns the entity, presence and the region selection; what is here
//! is everything between those and a screen or a location service that is
//! not any one client's:
//!
//! * [`requirement`] — the task editor's `at_place` requirement, its limits
//!   and its deleted-place rows.
//! * [`editor`] — the Place editor's form, its fixed point and the write it
//!   makes.
//! * [`regions`] — the region manager: monitoring state, the opt-in, what
//!   each OS event does to presence, and the regions to register and drop.
//! * [`here`] — "here now"'s task counts and the `place_arrival`
//!   notification.

pub mod editor;
pub mod here;
pub mod regions;
pub mod requirement;
