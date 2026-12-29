//! View index ↔ content index (task 2.3).
//!
//! `total` counts content. The parent entry, when present, occupies view
//! index 0 and shifts every content index by one.
#![allow(clippy::expect_used)]

use quickthorn_core::ViewShape;

fn parent() -> ViewShape {
    ViewShape { has_parent: true }
}

fn root() -> ViewShape {
    ViewShape { has_parent: false }
}

#[test]
fn parent_slot_maps_to_none_and_content_shifts_by_one() {
    let shape = parent();
    assert_eq!(shape.to_content(0), None);
    assert_eq!(shape.to_content(1), Some(0));
    assert_eq!(shape.to_content(4), Some(3));
    assert_eq!(shape.to_view(0), 1);
    assert_eq!(shape.to_view(3), 4);
    assert_eq!(shape.view_len(4), 5);
}

#[test]
fn root_view_is_identity() {
    let shape = root();
    assert_eq!(shape.to_content(0), Some(0));
    assert_eq!(shape.to_content(3), Some(3));
    assert_eq!(shape.to_view(0), 0);
    assert_eq!(shape.to_view(3), 3);
    assert_eq!(shape.view_len(4), 4);
}

#[test]
fn out_of_range_indexes_are_not_content() {
    let with_parent = parent();
    let nine = 9_u64;
    assert!(with_parent.in_view(0, nine));
    assert_eq!(with_parent.content_at(0, nine), None);
    assert_eq!(with_parent.content_at(1, nine), Some(0));
    assert_eq!(with_parent.content_at(nine, nine), Some(nine - 1));
    assert!(!with_parent.in_view(with_parent.view_len(nine), nine));
    assert_eq!(
        with_parent.content_at(with_parent.view_len(nine), nine),
        None
    );

    let at_root = root();
    assert!(!at_root.in_view(0, 0));
    assert_eq!(at_root.content_at(0, 0), None);
    assert_eq!(at_root.content_at(4, 4), None);
    assert_eq!(at_root.content_at(3, 4), Some(3));
}

#[test]
fn window_offset_is_a_view_index() {
    let shape = parent();
    assert_eq!(shape.content_window(0, 3), (0, 2, true));
    assert_eq!(shape.content_window(1, 2), (0, 2, false));
    assert_eq!(shape.content_window(0, 1), (0, 0, true));
    assert_eq!(shape.content_window(0, 0), (0, 0, false));
    assert_eq!(root().content_window(2, 5), (2, 5, false));
}
