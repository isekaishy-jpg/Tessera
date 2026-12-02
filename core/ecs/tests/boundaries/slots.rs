//! Exercise packed and full-width locations at the encoding boundaries.

use super::*;

#[test]
fn outliers_preserve_full_generation_and_table_domain_during_relocation() {
    let mut slots = Slots::default();
    let mut e = Entity {
        world: WorldId::new(),
        index: 12,
        generation: 0,
    };
    for (generation, table) in [
        (0, 1),
        (PACKED_GENERATIONS - 1, TABLE_MASK),
        (PACKED_GENERATIONS, 7),
        (u32::MAX, u32::MAX - 1),
        (2, TABLE_MASK + 1),
        (2, 1),
    ] {
        e.generation = generation;
        slots.set(
            e,
            Location {
                table,
                row: u32::MAX,
            },
        );
        let found = slots.get(e.index).unwrap();
        assert_eq!(found.generation, generation);
        assert_eq!(found.location.table, table);
        assert_eq!(found.location.row, u32::MAX);
        assert!(slots.get(e.index - 1).is_none());
    }
    slots.remove(e.index);
    assert!(slots.get(e.index).is_none());
    assert!(slots.extended.is_empty());
}
