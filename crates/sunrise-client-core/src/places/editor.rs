//! The Place editor's form: a name, a point, a radius and a label, and the
//! write it makes (`docs/02-domain/places.md` §Commands, §Validation).
//!
//! A point is set only by an explicit act: a pick on the map, a search result
//! chosen, or "use my current location" tapped once. Nothing here
//! reverse-geocodes: the label is what the user typed or the search result's
//! own text, because turning a point into an address would send the point to
//! a geocoding service.
//!
//! Ported from the Apple app's `PlaceEditorModel.swift` and the fixed-point
//! half of `RegionMonitor.swift`'s `PlaceGeometry`, with their tests.

use sunrise_domain::place::{DEFAULT_RADIUS_M, MAX_RADIUS_M, MIN_RADIUS_M};
use sunrise_domain::{PlaceDraft, PlacePatch};

/// The core's bounds on a radius, and what a new Place gets.
pub const RADIUS_M: std::ops::RangeInclusive<u32> = MIN_RADIUS_M..=MAX_RADIUS_M;

/// What a new Place's radius starts at, as the core's draft does.
pub const NEW_RADIUS_M: u32 = DEFAULT_RADIUS_M;

/// Degrees × 10⁷, rounded to the nearest and clamped into `i32`; a value
/// that is not finite is 0.
#[must_use]
#[allow(clippy::cast_possible_truncation)] // Clamped into `i32` first.
pub fn e7(degrees: f64) -> i32 {
    if !degrees.is_finite() {
        return 0;
    }
    let scaled = (degrees * 10_000_000.0).round();
    scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Degrees of a fixed-point value.
#[must_use]
pub fn degrees(e7: i32) -> f64 {
    f64::from(e7) / 10_000_000.0
}

/// Whether a coordinate, in degrees, is one the core accepts.
#[must_use]
pub fn is_valid_point(latitude: f64, longitude: f64) -> bool {
    latitude.is_finite()
        && longitude.is_finite()
        && (-90.0..=90.0).contains(&latitude)
        && (-180.0..=180.0).contains(&longitude)
}

/// A stored Place's editable fields: what the editor opens on and diffs
/// against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceFields {
    /// Display name.
    pub name: String,
    /// Latitude × 10⁷.
    pub lat_e7: i32,
    /// Longitude × 10⁷.
    pub lon_e7: i32,
    /// Region radius in metres.
    pub radius_m: u32,
    /// Display text only.
    pub address_label: Option<String>,
}

/// The editor as the user has filled it in.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaceForm {
    /// The name as typed.
    pub name: String,
    /// Degrees; `None` until a point is chosen.
    pub latitude: Option<f64>,
    /// Degrees; `None` until a point is chosen.
    pub longitude: Option<f64>,
    /// Region radius in metres.
    pub radius_m: u32,
    /// Display text only, as typed.
    pub address_label: String,
}

/// What saving the editor writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceWrite {
    /// A new Place.
    Create(PlaceDraft),
    /// The fields of the edited Place that changed, and only those.
    Update(PlacePatch),
}

impl PlaceForm {
    /// The form for a new Place (`None`), or for editing `original`.
    #[must_use]
    pub fn new(original: Option<&PlaceFields>) -> Self {
        original.map_or_else(
            || Self {
                name: String::new(),
                latitude: None,
                longitude: None,
                radius_m: NEW_RADIUS_M,
                address_label: String::new(),
            },
            |p| Self {
                name: p.name.clone(),
                latitude: Some(degrees(p.lat_e7)),
                longitude: Some(degrees(p.lon_e7)),
                radius_m: p.radius_m,
                address_label: p.address_label.clone().unwrap_or_default(),
            },
        )
    }

    /// The point in fixed point, when one is chosen and valid.
    #[must_use]
    pub fn point(&self) -> Option<(i32, i32)> {
        let (lat, lon) = (self.latitude?, self.longitude?);
        is_valid_point(lat, lon).then(|| (e7(lat), e7(lon)))
    }

    /// Whether the core would accept what is entered: a name after trim, a
    /// valid point, and a radius in [`RADIUS_M`].
    #[must_use]
    pub fn can_save(&self) -> bool {
        !self.name.trim().is_empty() && self.point().is_some() && RADIUS_M.contains(&self.radius_m)
    }

    /// Take a search result: its point, its name where the place has none
    /// yet, and its own address text as the label. The text came with the
    /// result; nothing is looked up from the point.
    pub fn choose(
        &mut self,
        name: Option<&str>,
        address: Option<&str>,
        latitude: f64,
        longitude: f64,
    ) {
        self.latitude = Some(latitude);
        self.longitude = Some(longitude);
        if self.name.trim().is_empty() {
            if let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) {
                name.clone_into(&mut self.name);
            }
        }
        if let Some(address) = address.map(str::trim).filter(|a| !a.is_empty()) {
            address.clone_into(&mut self.address_label);
        }
    }

    /// The write this form makes against `original`: a create when there is
    /// none, an edit of the fields that changed, or `None` when it cannot
    /// save or nothing changed. An emptied label clears the stored one.
    #[must_use]
    pub fn write(&self, original: Option<&PlaceFields>) -> Option<PlaceWrite> {
        if !self.can_save() {
            return None;
        }
        let (lat_e7, lon_e7) = self.point()?;
        let name = self.name.trim();
        let label = self.address_label.trim();
        let Some(original) = original else {
            return Some(PlaceWrite::Create(PlaceDraft {
                name: name.to_owned(),
                lat_e7,
                lon_e7,
                radius_m: self.radius_m,
                address_label: (!label.is_empty()).then(|| label.to_owned()),
            }));
        };
        let patch = PlacePatch {
            name: (name != original.name).then(|| name.to_owned()),
            lat_e7: (lat_e7 != original.lat_e7).then_some(lat_e7),
            lon_e7: (lon_e7 != original.lon_e7).then_some(lon_e7),
            radius_m: (self.radius_m != original.radius_m).then_some(self.radius_m),
            address_label: (label != original.address_label.as_deref().unwrap_or(""))
                .then(|| (!label.is_empty()).then(|| label.to_owned())),
        };
        (!patch.is_empty()).then_some(PlaceWrite::Update(patch))
    }
}

#[cfg(test)]
mod tests;
