//! Independent sparse sets and packed toggle tags.

use crate::column::{BufferPtr, Changes, Mut, Owned, Values};
use crate::{ChangeTick, Component, Entity, Storage};
use std::any::Any;

#[cfg(test)]
#[path = "../tests/boundaries/sparse.rs"]
mod tests;

/// Membership bits in one toggle word.
const WORD_BITS: usize = u64::BITS as usize;

/// Sparse component values and their reverse mapping.
pub(crate) struct Sparse {
    /// Dense row indexed by world slot. Vacant entries lie outside the live row range.
    indices: Vec<u32>,
    /// Slot at each dense index, used to repair swap-removal.
    slots: Vec<u32>,
    /// One typed value per dense index.
    values: Box<dyn Values>,
    /// Change tick data in dense order.
    changes: Changes,
}

impl Sparse {
    /// Resolve a row using the number of occupied slots. At a population of 2^32
    /// every possible slot is occupied, including the one at row u32::MAX.
    #[inline]
    fn position(indices: &[u32], len: usize, slot: usize) -> Option<usize> {
        let row = *indices.get(slot)? as usize;
        (row < len).then_some(row)
    }

    /// Associate a previously absent slot with the next packed row.
    fn push_slot(&mut self, slot: u32) {
        let index = slot as usize;
        if self.indices.len() <= index {
            self.indices.resize(index + 1, u32::MAX);
        }
        self.indices[index] = self.slots.len() as u32;
        self.slots.push(slot);
    }

    /// Apply the same swap removal to membership as to the value and stamp vectors.
    fn remove_slot(&mut self, row: usize) {
        let removed = self.slots.swap_remove(row);
        self.indices[removed as usize] = u32::MAX;
        if let Some(&moved) = self.slots.get(row) {
            self.indices[moved as usize] = row as u32;
        }
    }

    /// Disjoint owners, values and stamps in the same physical sparse order.
    fn write_rows<T: Component>(
        &mut self,
        now: ChangeTick,
    ) -> (&[u32], &mut [T], &mut [ChangeTick]) {
        self.changes.latest = now;
        let stamps = self.changes.written.rows_mut(self.slots.len());
        let values = (self.values.as_mut() as &mut dyn Any)
            .downcast_mut::<Vec<T>>()
            .unwrap();
        (&self.slots, values, stamps)
    }
}

/// Membership bits and a single representative of the zero-sized tag type.
pub(crate) struct Toggles {
    /// Number of set bits, maintained with each membership change.
    members: usize,
    /// Bit per world slot.
    bits: Vec<u64>,
    /// Representative owned value, kept even when all bits are clear.
    value: Box<dyn Values>,
    /// Stamps indexed by world slot.
    changes: Changes,
}

/// Storage independent of the dense archetype.
pub(crate) enum Auxiliary {
    /// Packed value set.
    Sparse(Sparse),
    /// Bit-backed tag set.
    Toggle(Toggles),
}

/// Immutable membership index retained for one batch with structural writes deferred.
#[derive(Clone, Copy)]
pub(crate) enum Membership<'w> {
    /// Dense row for each entity slot and the number of occupied rows.
    Sparse(&'w [u32], usize),
    /// Per-entity bits with one shared zero-sized representative.
    Toggle(&'w [u64]),
}

impl Membership<'_> {
    /// Return the value position and the independently tracked stamp position.
    pub(crate) fn positions(self, entity: Entity) -> Option<(usize, usize)> {
        let slot = entity.index() as usize;
        match self {
            Self::Sparse(indices, len) => {
                let row = Sparse::position(indices, len, slot)?;
                Some((row, row))
            }
            Self::Toggle(bits) => {
                (bits.get(slot / WORD_BITS)? & (1 << (slot % WORD_BITS)) != 0).then_some((0, slot))
            }
        }
    }
}

/// Three disjoint parts of an independent store for the duration of a batch.
#[derive(Clone, Copy)]
pub(crate) struct AuxBuffer<'w> {
    /// Stable mapping from entity to row.
    pub(crate) members: Membership<'w>,
    /// Real initialized component values.
    pub(crate) values: BufferPtr,
    /// Writable stamps only when a batch declares a write.
    pub(crate) stamps: Option<BufferPtr>,
}

impl Auxiliary {
    /// Number of members.
    pub(crate) fn population(&self) -> usize {
        match self {
            Self::Sparse(s) => s.slots.len(),
            Self::Toggle(t) => t.members,
        }
    }

    /// Population and bytes occupied by values, reverse indices and packed membership.
    pub(crate) fn population_bytes(&self, size: usize) -> (usize, usize) {
        let bytes = match self {
            Self::Sparse(s) => {
                s.slots.len() * (size + size_of::<u32>()) + s.indices.len() * size_of::<u32>()
            }
            Self::Toggle(t) => t.bits.len() * size_of::<u64>(),
        };
        (self.population(), bytes)
    }

    /// Borrow membership separately from values and row stamps.
    pub(crate) fn membership(&self) -> Membership<'_> {
        match self {
            Self::Sparse(s) => Membership::Sparse(&s.indices, s.slots.len()),
            Self::Toggle(t) => Membership::Toggle(&t.bits),
        }
    }

    /// Project immutable storage without an exclusive world borrow.
    pub(crate) fn read_buffer(&self) -> AuxBuffer<'_> {
        let (members, values) = match self {
            Self::Sparse(s) => (
                Membership::Sparse(&s.indices, s.slots.len()),
                s.values.read_buffer(),
            ),
            Self::Toggle(t) => (Membership::Toggle(&t.bits), t.value.read_buffer()),
        };
        AuxBuffer {
            members,
            values,
            stamps: None,
        }
    }

    /// Pin underlying values and independent row stamps before lending any writer a row.
    pub(crate) fn write_buffer(&mut self, now: ChangeTick) -> AuxBuffer<'_> {
        let (members, values, changes, len) = match self {
            Self::Sparse(s) => (
                Membership::Sparse(&s.indices, s.slots.len()),
                s.values.write_buffer(),
                &mut s.changes,
                s.slots.len(),
            ),
            Self::Toggle(t) => (
                Membership::Toggle(&t.bits),
                t.value.write_buffer(),
                &mut t.changes,
                t.bits.len() * WORD_BITS,
            ),
        };
        changes.latest = now;
        let stamps = Some(BufferPtr::write(changes.written.rows_mut(len)));
        AuxBuffer {
            members,
            values,
            stamps,
        }
    }

    /// Lend disjoint sparse values and stamps in table row order to parallel workers.
    pub(crate) fn sparse_writes<T: Component>(
        &mut self,
        entities: &[Entity],
        candidates: impl Iterator<Item = usize>,
        now: ChangeTick,
    ) -> Vec<(usize, &mut T, &mut ChangeTick)> {
        let Self::Sparse(store) = self else {
            unreachable!("requires sparse storage")
        };
        let mut positions: Vec<_> = candidates
            .filter_map(|row| {
                let slot = entities[row].index() as usize;
                Some((
                    Sparse::position(&store.indices, store.slots.len(), slot)?,
                    row,
                ))
            })
            .collect();
        positions.sort_unstable();
        let mut ordered = Vec::with_capacity(positions.len());
        let (_, mut values, mut stamps) = store.write_rows(now);
        let mut start = 0;
        for (at, row) in positions {
            let offset = at - start;
            let (_, value_tail) = values.split_at_mut(offset);
            let (_, stamp_tail) = stamps.split_at_mut(offset);
            let (value, rest) = value_tail.split_first_mut().unwrap();
            let (stamp, remainder) = stamp_tail.split_first_mut().unwrap();
            ordered.push((row, value, stamp));
            values = rest;
            stamps = remainder;
            start = at + 1;
        }
        ordered.sort_unstable_by_key(|entry| entry.0);
        ordered
    }

    /// Bind a whole table by scattering disjoint sparse values into their current table rows.
    pub(crate) fn sparse_table<T: Component>(
        &mut self,
        len: usize,
        now: ChangeTick,
        locate: impl Fn(u32) -> Option<usize>,
    ) -> Vec<Option<(&mut T, &mut ChangeTick)>> {
        let Self::Sparse(store) = self else {
            unreachable!("requires sparse storage")
        };
        let (slots, values, stamps) = store.write_rows(now);
        let mut rows = Vec::with_capacity(len);
        rows.resize_with(len, || None);
        for ((&slot, value), stamp) in slots.iter().zip(values).zip(stamps) {
            if let Some(row) = locate(slot) {
                rows[row] = Some((value, stamp));
            }
        }
        rows
    }

    /// Dense member indices of a sparse set, suitable for driving a required sparse term.
    pub(crate) fn sparse_slots(&self) -> Option<&[u32]> {
        match self {
            Self::Sparse(s) => Some(&s.slots),
            Self::Toggle(_) => None,
        }
    }

    /// The world slot of every member: a sparse set's owners in packed order, or the set toggle
    /// bits in slot order.
    pub(crate) fn member_slots(&self) -> impl Iterator<Item = u32> + '_ {
        let (owners, bits): (&[u32], &[u64]) = match self {
            Self::Sparse(s) => (&s.slots, &[]),
            Self::Toggle(t) => (&[], &t.bits),
        };
        let set = bits.iter().enumerate().flat_map(|(word, &bits)| {
            let mut pending = bits;
            std::iter::from_fn(move || {
                if pending == 0 {
                    return None;
                }
                let bit = pending.trailing_zeros();
                pending &= pending - 1;
                Some((word * WORD_BITS) as u32 + bit)
            })
        });
        owners.iter().copied().chain(set)
    }

    /// Whether this store has any live membership.
    pub(crate) fn occupied(&self) -> bool {
        match self {
            Self::Sparse(s) => !s.slots.is_empty(),
            Self::Toggle(t) => t.members != 0,
        }
    }

    /// Take a value of its stored type, a Rust component or a runtime record, without boxing it.
    pub(crate) fn remove<T: Clone + Send + Sync + 'static>(&mut self, entity: Entity) -> Option<T> {
        let row = self.row(entity)?;
        match self {
            Self::Sparse(s) => {
                s.remove_slot(row);
                s.changes.take(row);
                Some(
                    (s.values.as_mut() as &mut dyn Any)
                        .downcast_mut::<Vec<T>>()
                        .unwrap()
                        .swap_remove(row),
                )
            }
            Self::Toggle(t) => {
                let val = (t.value.as_ref() as &dyn Any)
                    .downcast_ref::<Vec<T>>()
                    .unwrap()[0]
                    .clone();
                t.bits[row / WORD_BITS] &= !(1 << (row % WORD_BITS));
                t.members -= 1;
                Some(val)
            }
        }
    }

    /// Concrete value position, independent of a toggle's bit or tracking position.
    pub(crate) fn value_row(&self, entity: Entity) -> Option<usize> {
        self.row(entity).map(|row| {
            if matches!(self, Self::Toggle(_)) {
                0
            } else {
                row
            }
        })
    }

    /// Prepare a destination of the same kind. Toggle representatives are cloned before any move.
    pub(crate) fn empty(&self) -> Self {
        match self {
            Self::Sparse(s) => Self::Sparse(Sparse {
                indices: Vec::new(),
                slots: Vec::new(),
                values: s.values.empty(),
                changes: Changes::default(),
            }),
            Self::Toggle(t) => Self::Toggle(Toggles {
                members: 0,
                bits: Vec::new(),
                value: t.value.copy(),
                changes: Changes::default(),
            }),
        }
    }

    /// Ensure that a destination toggle store has a representative for incoming set bits.
    pub(crate) fn prepare_transfer(&self, target: &mut Self) {
        if let (Self::Toggle(src), Self::Toggle(dst)) = (self, target)
            && dst.bits.is_empty()
        {
            dst.value = src.value.copy();
        }
    }

    /// Transfer membership and values between independently registered auxiliary stores.
    /// `convert` changes each moved sparse value on the way, such as a runtime record the
    /// target declares with another layout.
    pub(crate) fn transfer(
        &mut self,
        old: Entity,
        target: &mut Self,
        new: Entity,
        now: ChangeTick,
        convert: Option<&dyn Fn(Owned) -> Owned>,
    ) {
        let Some(row) = self.row(old) else { return };
        let index = new.index() as usize;
        match (self, target) {
            (Self::Sparse(src), Self::Sparse(dst)) => {
                let len = dst.slots.len();
                match convert {
                    Some(convert) => dst.values.push_owned(convert(src.values.take(row))),
                    None => src.values.transfer(row, dst.values.as_mut()),
                }
                src.changes.take(row);
                src.remove_slot(row);
                dst.push_slot(new.index());
                dst.changes.push(len, now, now, now);
            }
            (Self::Toggle(src), Self::Toggle(dst)) => {
                if dst.bits.len() <= index / WORD_BITS {
                    dst.bits.resize(index / WORD_BITS + 1, 0);
                }
                dst.bits[index / WORD_BITS] |= 1 << (index % WORD_BITS);
                src.bits[row / WORD_BITS] &= !(1 << (row % WORD_BITS));
                dst.members += 1;
                src.members -= 1;
                dst.changes.latest = now;
                dst.changes
                    .written
                    .set(index, dst.bits.len() * WORD_BITS, now);
                if let Some(s) = &mut dst.changes.added {
                    s.set(index, dst.bits.len() * WORD_BITS, now);
                }
            }
            _ => unreachable!("a registered component has one storage policy"),
        }
    }

    /// Borrow the typed vector, for example to stage a remapped clone of one row.
    pub(crate) fn values(&self) -> &dyn Values {
        match self {
            Self::Sparse(s) => s.values.as_ref(),
            Self::Toggle(t) => t.value.as_ref(),
        }
    }

    /// Access the typed vector to remap or exchange values in place.
    pub(crate) fn values_mut(&mut self) -> &mut dyn Values {
        match self {
            Self::Sparse(s) => s.values.as_mut(),
            Self::Toggle(t) => t.value.as_mut(),
        }
    }

    /// Clone values and tracking without sharing row ownership.
    pub(crate) fn snapshot(&self) -> Self {
        match self {
            Self::Sparse(s) => Self::Sparse(Sparse {
                indices: s.indices.clone(),
                slots: s.slots.clone(),
                values: s.values.copy(),
                changes: s.changes.clone(),
            }),
            Self::Toggle(t) => Self::Toggle(Toggles {
                members: t.members,
                bits: t.bits.clone(),
                value: t.value.copy(),
                changes: t.changes.clone(),
            }),
        }
    }

    /// Construct packed sparse storage for either a native type or an owned runtime record.
    pub(crate) fn sparse<T: Clone + Send + Sync + 'static>() -> Self {
        Self::Sparse(Sparse {
            indices: Vec::new(),
            slots: Vec::new(),
            values: Box::new(Vec::<T>::new()),
            changes: Changes::default(),
        })
    }

    /// Construct a component-specific store.
    pub(crate) fn new<T: Component>() -> Self {
        match T::STORAGE {
            Storage::Dense => unreachable!(),
            Storage::Sparse => Self::sparse::<T>(),
            Storage::Toggle => Self::Toggle(Toggles {
                members: 0,
                bits: Vec::new(),
                value: Box::new(Vec::<T>::new()),
                changes: Changes::default(),
            }),
        }
    }

    /// Find the tracking row if this live entity has a value.
    pub(crate) fn row(&self, entity: Entity) -> Option<usize> {
        let index = entity.index() as usize;
        match self {
            Self::Sparse(s) => Sparse::position(&s.indices, s.slots.len(), index),
            Self::Toggle(t) => {
                (t.bits.get(index / WORD_BITS)? & (1 << (index % WORD_BITS)) != 0).then_some(index)
            }
        }
    }

    /// Existing row stamps.
    pub(crate) fn changes(&self) -> &Changes {
        match self {
            Self::Sparse(s) => &s.changes,
            Self::Toggle(t) => &t.changes,
        }
    }

    /// Modify this store's tracking state.
    pub(crate) fn changes_mut(&mut self) -> &mut Changes {
        match self {
            Self::Sparse(s) => &mut s.changes,
            Self::Toggle(t) => &mut t.changes,
        }
    }

    /// Fetch a previously resolved typed value.
    pub(crate) fn get<T: 'static>(&self, entity: Entity) -> Option<&T> {
        let row = self.row(entity)?;
        let (values, pos) = match self {
            Self::Sparse(s) => (&s.values, row),
            Self::Toggle(t) => (&t.value, 0),
        };
        (values.as_ref() as &dyn Any)
            .downcast_ref::<Vec<T>>()?
            .get(pos)
    }

    /// Fetch a typed tracked mutable borrow.
    pub(crate) fn get_mut<T: 'static>(
        &mut self,
        entity: Entity,
        now: ChangeTick,
    ) -> Option<Mut<'_, T>> {
        let row = self.row(entity)?;
        let (values, pos, changes, len) = match self {
            Self::Sparse(s) => (&mut s.values, row, &mut s.changes, s.slots.len()),
            Self::Toggle(t) => (&mut t.value, 0, &mut t.changes, t.bits.len() * WORD_BITS),
        };
        let value = (values.as_mut() as &mut dyn Any)
            .downcast_mut::<Vec<T>>()?
            .get_mut(pos)?;
        Some(Mut::new(value, changes, row, len, now))
    }

    /// Add or replace, returning the old value after indices are consistent.
    pub(crate) fn insert<T: 'static>(
        &mut self,
        entity: Entity,
        value: T,
        now: ChangeTick,
    ) -> Option<T> {
        let index = entity.index() as usize;
        match self {
            Self::Sparse(s) => {
                let len = s.slots.len();
                let values = (s.values.as_mut() as &mut dyn Any)
                    .downcast_mut::<Vec<T>>()
                    .unwrap();
                if let Some(row) = Sparse::position(&s.indices, len, index) {
                    s.changes.latest = now;
                    s.changes.written.set(row, len, now);
                    return Some(std::mem::replace(&mut values[row], value));
                }
                values.push(value);
                s.changes.push(len, now, now, now);
                s.push_slot(entity.index());
            }
            Self::Toggle(t) => {
                if t.bits.len() <= index / WORD_BITS {
                    t.bits.resize(index / WORD_BITS + 1, 0);
                }
                let values = (t.value.as_mut() as &mut dyn Any)
                    .downcast_mut::<Vec<T>>()
                    .unwrap();
                let word = index / WORD_BITS;
                let mask = 1 << (index % WORD_BITS);
                t.changes.latest = now;
                t.changes.written.set(index, t.bits.len() * WORD_BITS, now);
                if t.bits[word] & mask != 0 {
                    return Some(std::mem::replace(&mut values[0], value));
                }
                if values.is_empty() {
                    values.push(value);
                }
                t.bits[word] |= mask;
                t.members += 1;
                if let Some(s) = &mut t.changes.added {
                    s.set(index, t.bits.len() * WORD_BITS, now);
                }
            }
        }
        None
    }

    /// Capture one auxiliary value using its installed typed storage.
    pub(crate) fn capture(&self, entity: Entity) -> Option<Owned> {
        let row = self.value_row(entity)?;
        Some(match self {
            Self::Sparse(s) => s.values.clone_at(row),
            Self::Toggle(t) => t.value.clone_at(0),
        })
    }

    /// Restore one captured auxiliary value onto a known-absent membership.
    pub(crate) fn restore(
        &mut self,
        entity: Entity,
        value: Owned,
        now: ChangeTick,
        added: ChangeTick,
    ) {
        let index = entity.index() as usize;
        match self {
            Self::Sparse(s) => {
                let len = s.slots.len();
                s.values.push_owned(value);
                s.changes.push(len, now, added, now);
                s.push_slot(entity.index());
            }
            Self::Toggle(t) => {
                if t.bits.len() <= index / WORD_BITS {
                    t.bits.resize(index / WORD_BITS + 1, 0);
                }
                // A captured toggle already has an installed representative.
                drop(value);
                t.bits[index / WORD_BITS] |= 1 << (index % WORD_BITS);
                t.members += 1;
                t.changes.latest = now;
                t.changes.written.set(index, t.bits.len() * WORD_BITS, now);
                if let Some(s) = &mut t.changes.added {
                    s.set(index, t.bits.len() * WORD_BITS, added);
                }
            }
        }
    }

    /// Prepare a toggle's owned removal value before changing any membership.
    pub(crate) fn clone_toggle(&self, entity: Entity) -> Option<Owned> {
        let Self::Toggle(t) = self else { return None };
        self.row(entity)?;
        Some(t.value.clone_at(0))
    }

    /// Remove a sparse member, or clear a toggle whose entry `toggle_removals` already recorded.
    /// `None` means nothing to record: no membership, or a toggle. A sparse value is kept for
    /// its removal hook (`keep`) or its destructor, and is otherwise dropped in place.
    pub(crate) fn detach(&mut self, entity: Entity, keep: bool) -> Option<Option<Owned>> {
        let row = self.row(entity)?;
        match self {
            Self::Sparse(s) => {
                s.remove_slot(row);
                s.changes.take(row);
                if keep || s.values.needs_drop() {
                    Some(Some(s.values.take(row)))
                } else {
                    s.values.discard(row);
                    Some(None)
                }
            }
            Self::Toggle(t) => {
                t.bits[row / WORD_BITS] &= !(1 << (row % WORD_BITS));
                t.members -= 1;
                None
            }
        }
    }
}
