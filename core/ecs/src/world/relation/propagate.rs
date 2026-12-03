//! Propagate from parent outputs to children, with no references across structural edits.

use super::{Relation, StorageError, World};
use crate::{Component, Storage};
use std::any::TypeId;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

impl World {
    /// Update each entity with both L and G in parent-first order. Missing parent G yields None.
    /// The callback sees the direct parent's latest G. The returned count includes only writes.
    pub fn propagate<R: Relation, L: Component, G: Component>(
        &mut self,
        mut combine: impl FnMut(Option<&G>, &L) -> G,
    ) -> Result<usize, StorageError> {
        if TypeId::of::<L>() == TypeId::of::<G>() {
            return Err(StorageError::AliasedPropagation);
        }
        let l = self.prepare::<L>()?;
        let g = self.prepare_writable::<G>()?;
        let k = self.refresh_order::<R>()?;
        let order = self.graph.kinds[k].order.as_ref().unwrap();
        if self.editing() || L::STORAGE != Storage::Dense || G::STORAGE != Storage::Dense {
            let rows: Vec<_> = order
                .levels
                .iter()
                .flat_map(|level| level.rows())
                .map(|loc| self.tables.list[loc.table as usize].entities[loc.row as usize])
                .collect();
            let mut count = 0;
            for e in rows {
                let Some(local) = self.get::<L>(e) else {
                    continue;
                };
                if self.get::<G>(e).is_none() {
                    continue;
                }
                let parent = self.target::<R>(e).and_then(|p| self.get::<G>(p));
                let value = combine(parent, local);
                *self.get_mut::<G>(e).unwrap() = value;
                count += 1;
            }
            return Ok(count);
        }
        let (locals, globals) = self.tables.values.pair_mut(l, g);
        let locals = locals.typed::<L>().unwrap();
        let globals = globals.typed_mut::<G>();
        let positions: Vec<_> = self
            .tables
            .list
            .iter()
            .map(|table| table.position(l).and_then(|_| table.position(g)))
            .collect();
        let mut count = 0;
        let result = catch_unwind(AssertUnwindSafe(|| {
            for level in &order.levels {
                for loc in level.rows() {
                    let t = loc.table as usize;
                    if positions[t].is_none() {
                        continue;
                    }
                    let r = loc.row as usize;
                    let parent = order.parents[t][r]
                        .and_then(|p| globals.get(p.table as usize)?.get(p.row as usize));
                    let value = combine(parent, &locals[t][r]);
                    let previous = std::mem::replace(&mut globals[t][r], value);
                    // Count the installed output before the old value's destructor can unwind,
                    // so the recovery below stamps this row too.
                    count += 1;
                    drop(previous);
                }
            }
        }));
        if let Err(panic) = result {
            // A partially completed callback sequence stamped only the already installed outputs.
            for loc in order
                .levels
                .iter()
                .flat_map(|level| level.rows())
                .filter(|loc| positions[loc.table as usize].is_some())
                .take(count)
            {
                let t = loc.table as usize;
                let table = &mut self.tables.list[t];
                table.uniform_spawn = None;
                let stamps = &mut table.columns[positions[t].unwrap()].changes;
                stamps
                    .written
                    .set(loc.row as usize, table.entities.len(), self.change_tick);
                stamps.latest = self.change_tick;
            }
            resume_unwind(panic);
        }
        // Every live entity belongs to one level. A full pass covers each eligible column.
        for (table, pos) in self.tables.list.iter_mut().zip(positions) {
            if let Some(pos) = pos
                && !table.entities.is_empty()
            {
                table.uniform_spawn = None;
                let stamps = &mut table.columns[pos].changes;
                stamps.written.fill(self.change_tick);
                stamps.latest = self.change_tick;
            }
        }
        Ok(count)
    }
}
