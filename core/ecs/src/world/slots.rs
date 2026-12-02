//! Compact entity directory. Uncommon table IDs and long-lived recycled slots keep full width.

use super::Live;
use crate::entity::WorldId;
use crate::identity::Identities;
use crate::table::Location;
use crate::{Entity, Uid};
use rustc_hash::FxHashMap;

#[cfg(test)]
#[path = "../../tests/boundaries/slots.rs"]
mod tests;

/// Low bits reserved for the common table index.
const TABLE_BITS: u32 = 20;

/// Mask for extracting the table from a packed tag.
const TABLE_MASK: u32 = (1 << TABLE_BITS) - 1;

/// First generation that needs the full-width entry: the packed tag's high bits hold only lower
/// generations, and the all-ones values are the sentinels below.
const PACKED_GENERATIONS: u32 = u32::MAX >> TABLE_BITS;

/// This slot uses its full-width secondary entry.
const EXTENDED: u32 = u32::MAX - 1;

/// No live entity owns this slot.
const VACANT: u32 = u32::MAX;

/// Shared identity directories which stay pinned while values in distinct families are lent.
#[derive(Clone, Copy)]
pub(in crate::world) struct IdView<'w> {
    /// Live physical locations.
    pub(in crate::world) slots: &'w Slots,
    /// Origin of all local runtime handles.
    pub(in crate::world) id: WorldId,
    /// Candidate slot for a stable identity.
    pub(in crate::world) identities: &'w Identities,
    /// Exact stable identity currently occupying each slot.
    pub(in crate::world) uids: &'w [Option<Uid>],
}

/// Build an [`IdView`] from a world's identity fields only, so callers may lend its other
/// fields mutably at the same time.
macro_rules! id_view {
    ($world:expr) => {
        $crate::world::slots::IdView {
            slots: &$world.slots,
            id: $world.id,
            identities: &$world.identities,
            uids: &$world.uids,
        }
    };
}

pub(in crate::world) use id_view;

impl IdView<'_> {
    /// Resolve stable identity against the current occupant and its physical row.
    #[inline]
    pub(in crate::world) fn resolve(self, uid: Uid) -> Option<(Entity, Location)> {
        let index = self.identities.resolve(uid, self.uids)?;
        let live = self.slots.get(index)?;
        Some((
            Entity {
                world: self.id,
                index,
                generation: live.generation,
            },
            live.location,
        ))
    }
}

/// Packed directory entry addressed directly by entity index.
#[derive(Clone, Copy)]
struct Slot {
    /// Combined generation and table, or one of the two sentinels.
    tag: u32,
    /// Full-width index into the table.
    row: u32,
}

/// Most lookups read one eight-byte slot. Extended entries preserve both u32 domains.
#[derive(Clone, Default)]
pub(super) struct Slots {
    /// Contiguous lookup path shared by all component types.
    entries: Vec<Slot>,
    /// Outliers that require full-width generation or table identifiers.
    extended: FxHashMap<u32, Live>,
}

impl Slots {
    /// Reserve slot directory capacity when a group of rows is expected.
    pub(super) fn reserve(&mut self, additional: usize) {
        self.entries.reserve(additional);
    }

    /// Look up the slot, retaining the generation for validation or reverse UID resolution.
    #[inline]
    pub(super) fn get(&self, index: u32) -> Option<Live> {
        let slot = self.entries.get(index as usize)?;
        if slot.tag >= EXTENDED {
            return (slot.tag == EXTENDED).then(|| self.extended[&index]);
        }
        Some(Live {
            generation: slot.tag >> TABLE_BITS,
            location: Location {
                table: slot.tag & TABLE_MASK,
                row: slot.row,
            },
        })
    }

    /// Publish, relocate or reuse an entity slot. Skipped reservations remain vacant.
    #[inline]
    pub(super) fn set(&mut self, entity: Entity, location: Location) {
        let compact = entity.generation < PACKED_GENERATIONS && location.table <= TABLE_MASK;
        let tag = if compact {
            (entity.generation << TABLE_BITS) | location.table
        } else {
            self.extended.insert(
                entity.index,
                Live {
                    generation: entity.generation,
                    location,
                },
            );
            EXTENDED
        };
        let slot = Slot {
            tag,
            row: location.row,
        };
        let index = entity.index as usize;
        if index == self.entries.len() {
            self.entries.push(slot);
        } else if let Some(old) = self.entries.get_mut(index) {
            if old.tag == EXTENDED && compact {
                self.extended.remove(&entity.index);
            }
            *old = slot;
        } else {
            self.entries.resize(
                index,
                Slot {
                    tag: VACANT,
                    row: 0,
                },
            );
            self.entries.push(slot);
        }
    }

    /// Remove the location before a slot is recycled.
    #[inline]
    pub(super) fn remove(&mut self, index: u32) {
        let entry = &mut self.entries[index as usize];
        if entry.tag == EXTENDED {
            self.extended.remove(&index);
        }
        entry.tag = VACANT;
    }
}
