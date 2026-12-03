//! Representation boundaries for interleaved allocation and sparse imports.

use super::{Identities, SIZE, Uid};

/// A deterministic UID inside a synthetic page.
fn uid(page: u64, offset: u64) -> Uid {
    Uid::new(page * SIZE as u64 + offset).unwrap()
}

#[test]
fn small_gaps_bridge_existing_sparse_pages_without_losing_irregular_slots() {
    let mut ids = Identities::default();
    let mut owners = [None; 7];
    let live = [
        (uid(100, 0), 0),
        (uid(102, 0), 1),
        (uid(116, 0), 2),
        (uid(116, 1), 5),
        (uid(110, 0), 3),
        (uid(118, 0), 4),
        (Uid::new(u64::MAX).unwrap(), 6),
    ];
    for (id, slot) in live {
        ids.insert(id, slot);
        owners[slot as usize] = Some(id);
    }
    assert_eq!((ids.first, ids.pages.len(), ids.other.len()), (100, 19, 1));
    assert!(ids.pages[1].is_none());
    assert_eq!(ids.pages[16].as_ref().unwrap().count, 2);
    for (id, slot) in live {
        assert_eq!(ids.resolve(id, &owners), Some(slot));
    }
    let copy = ids.snapshot();
    for (id, slot) in [live[2], live[3]] {
        ids.remove(id);
        owners[slot as usize] = None;
        assert_eq!(ids.resolve(id, &owners), None);
    }
    assert!(ids.pages[16].is_none());
    let new = uid(116, 20);
    ids.insert(new, 5);
    owners[5] = Some(new);
    assert_eq!(ids.resolve(live[3].0, &owners), None);
    assert_eq!(ids.resolve(new, &owners), Some(5));
    assert_eq!(copy.slot(live[3].0), Some(5));
}

#[test]
fn new_local_range_grows_after_a_wide_gap_while_older_pages_stay_live() {
    let mut ids = Identities::default();
    for key in [20, 21, 22, 900] {
        ids.insert(uid(key, 7), key as u32);
    }
    assert_eq!((ids.first, ids.pages.len(), ids.other.len()), (20, 3, 1));
    ids.focus(400);
    for key in 400..405 {
        ids.insert(uid(key, 7), key as u32);
    }
    assert_eq!((ids.first, ids.pages.len(), ids.other.len()), (400, 5, 4));
    ids.trim();
    assert_eq!((ids.first, ids.pages.len(), ids.other.len()), (400, 5, 4));
    for key in [20, 21, 22, 400, 401, 402, 403, 404, 900] {
        assert_eq!(ids.slot(uid(key, 7)), Some(key as u32));
        ids.remove(uid(key, 7));
    }
    ids.trim();
    assert_eq!((ids.len, ids.pages.len(), ids.other.len()), (0, 0, 0));
}

#[test]
fn trim_selects_the_same_dense_range_for_different_import_orders() {
    let keys = [50, 52, 100, 101, 200, 201];
    for reverse in [false, true] {
        let mut ids = Identities::default();
        for i in 0..keys.len() {
            let key = keys[if reverse { keys.len() - 1 - i } else { i }];
            ids.insert(uid(key, 4), key as u32);
        }
        ids.trim();
        assert_eq!((ids.first, ids.pages.len(), ids.other.len()), (100, 2, 4));
        for key in keys {
            assert_eq!(ids.slot(uid(key, 4)), Some(key as u32));
            ids.insert(uid(key, 5), key as u32 + 1);
        }
        ids.remove_batch(
            [50, 100, 201, 52, 200, 101]
                .into_iter()
                .map(|key| uid(key, 4)),
        );
        assert_eq!(ids.len, keys.len());
        for key in keys {
            assert_eq!(ids.slot(uid(key, 5)), Some(key as u32 + 1));
        }
        ids.remove_batch(keys.into_iter().map(|key| uid(key, 5)));
        assert!(ids.other.is_empty() && ids.pages.iter().all(Option::is_none));
    }
}
