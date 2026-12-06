//! Ported from the Apple app's `PlaceEditorTests.swift`: the editor's writes
//! and the fixed point, without a vault.

use super::*;

fn gym(label: Option<&str>) -> PlaceFields {
    PlaceFields {
        name: "Gym".into(),
        lat_e7: 10,
        lon_e7: 20,
        radius_m: 150,
        address_label: label.map(str::to_owned),
    }
}

#[test]
fn a_new_place_needs_a_name_and_a_point_and_is_written_in_fixed_point() {
    let mut form = PlaceForm::new(None);
    assert!(!form.can_save());
    form.name = "  Office ".into();
    assert!(!form.can_save(), "no point picked yet");
    form.latitude = Some(43.6532);
    form.longitude = Some(-79.3832);
    assert_eq!(
        form.write(None),
        Some(PlaceWrite::Create(PlaceDraft {
            name: "Office".into(),
            lat_e7: 436_532_000,
            lon_e7: -793_832_000,
            radius_m: NEW_RADIUS_M,
            address_label: None,
        }))
    );
}

#[test]
fn an_edit_writes_only_what_changed_and_clears_the_label_when_emptied() {
    let original = gym(Some("Main St"));
    let mut form = PlaceForm::new(Some(&original));
    assert_eq!(form.write(Some(&original)), None, "nothing changed");

    form.address_label = String::new();
    form.radius_m = 300;
    assert_eq!(
        form.write(Some(&original)),
        Some(PlaceWrite::Update(PlacePatch {
            radius_m: Some(300),
            address_label: Some(None),
            ..PlacePatch::default()
        }))
    );
}

#[test]
fn an_edit_writes_a_new_name_point_and_label() {
    let original = gym(None);
    let mut form = PlaceForm::new(Some(&original));
    form.name = " Big Gym ".into();
    form.latitude = Some(1.0);
    form.address_label = " 1 Main St ".into();
    assert_eq!(
        form.write(Some(&original)),
        Some(PlaceWrite::Update(PlacePatch {
            name: Some("Big Gym".into()),
            lat_e7: Some(10_000_000),
            address_label: Some(Some("1 Main St".into())),
            ..PlacePatch::default()
        }))
    );
}

#[test]
fn a_search_result_brings_its_own_text_and_an_out_of_range_point_cannot_save() {
    let mut form = PlaceForm::new(None);
    form.choose(Some("Corner Gym"), Some("1 Main St"), 1.0, 2.0);
    assert_eq!(
        (form.name.as_str(), form.address_label.as_str()),
        ("Corner Gym", "1 Main St")
    );
    form.latitude = Some(91.0);
    assert!(!form.can_save());
    form.latitude = Some(1.0);
    form.radius_m = 10;
    assert!(!form.can_save(), "below the core's 50 m floor");
}

/// A result's name never replaces one the user typed, and blank text from a
/// result changes nothing.
#[test]
fn a_search_result_keeps_a_typed_name_and_ignores_blank_text() {
    let mut form = PlaceForm::new(None);
    form.name = "Mine".into();
    form.address_label = "Here".into();
    form.choose(Some("Theirs"), Some("  "), 1.0, 2.0);
    assert_eq!(
        (form.name.as_str(), form.address_label.as_str()),
        ("Mine", "Here")
    );
    let mut blank = PlaceForm::new(None);
    blank.choose(Some(" "), None, 1.0, 2.0);
    assert!(blank.name.is_empty());
    assert_eq!(blank.point(), Some((10_000_000, 20_000_000)));
}

#[test]
fn an_edit_opens_on_the_stored_fields() {
    let form = PlaceForm::new(Some(&gym(Some("Main St"))));
    assert_eq!(form.name, "Gym");
    assert_eq!(form.point(), Some((10, 20)));
    assert_eq!(form.radius_m, 150);
    assert_eq!(form.address_label, "Main St");
}

#[test]
fn fixed_point_rounds_to_the_nearest_ten_millionth() {
    assert_eq!(e7(0.000_000_06), 1);
    assert_eq!(e7(-180.0), -1_800_000_000);
    assert!((degrees(436_532_000) - 43.6532).abs() < f64::EPSILON);
    assert_eq!(e7(f64::NAN), 0);
    assert_eq!(e7(1e12), i32::MAX);
    assert_eq!(e7(-1e12), i32::MIN);
}

#[test]
fn a_point_is_valid_inside_the_globe_only() {
    assert!(is_valid_point(90.0, -180.0));
    assert!(!is_valid_point(90.1, 0.0));
    assert!(!is_valid_point(0.0, 180.1));
    assert!(!is_valid_point(f64::INFINITY, 0.0));
}

#[test]
fn the_radius_bounds_are_the_domains() {
    assert_eq!((*RADIUS_M.start(), *RADIUS_M.end()), (50, 5000));
    assert_eq!(NEW_RADIUS_M, 150);
}
