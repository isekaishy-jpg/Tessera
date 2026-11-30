//! Boundary cases for the compact sparse row index without allocating billions of rows.

use super::Sparse;

#[test]
fn vacant_row_only_becomes_valid_at_full_slot_population() {
    let index = [u32::MAX, 0];
    assert_eq!(Sparse::position(&index, 0, 1), None);
    assert_eq!(Sparse::position(&index, 1, 1), Some(0));
    assert_eq!(Sparse::position(&index, u32::MAX as usize, 0), None);
    #[cfg(target_pointer_width = "64")]
    assert_eq!(
        Sparse::position(&index, u32::MAX as usize + 1, 0),
        Some(u32::MAX as usize)
    );
}
