//! Exclusive publication after all fallible row, name and schema checks succeed.

use super::{BTreeSet, Entity, Merge, Phase, Result, World, error};
use crate::column::Owned;
use crate::world::relation::Notices;
use std::collections::hash_map::Entry;
use std::convert::Infallible;

impl Merge {
    /// Atomically publish a fully prepared transfer. An error cancels the owned reservations.
    pub fn finish(mut self, dest: &mut World) -> Result<Vec<Entity>> {
        self.check(dest)?;
        if self.phase != Phase::Ready {
            return Err(error("merge preparation is incomplete"));
        }
        let tables: BTreeSet<_> = self
            .source
            .tables
            .list
            .iter()
            .enumerate()
            .filter_map(|(i, t)| (!t.entities.is_empty()).then_some(i as u32))
            .collect();
        let keys = self.preflight(dest, &tables)?;
        let aux = self
            .source
            .auxiliary
            .iter()
            .filter_map(|(&id, s)| s.occupied().then_some(id))
            .collect();
        let map = |e| self.translation.checked(e);
        // Deferred symmetric links can add forward components to existing destination rows.
        let mut notices = Notices::for_residents(
            self.source
                .external
                .edges
                .values()
                .flatten()
                .filter(|edge| edge.codec.symmetric())
                .map(|edge| map(edge.target))
                .filter(|&target| dest.contains(target)),
        );
        let touches = dest.prepare_touches(
            self.source
                .external
                .edges
                .values()
                .flatten()
                .filter(|edge| edge.codec.symmetric())
                .map(|edge| map(edge.target)),
        );
        let plan = self
            .source
            .transfer_layouts(dest, tables, aux, &self.owners, self.partition, keys)
            .map_err(|e| error(e.to_string()))?;
        dest.commit_touches(touches);
        // Records the destination declares with another layout convert before they move.
        let source = &mut self.source.tables;
        for (&id, convert) in &plan.convert {
            for table in 0..source.list.len() {
                if source.list[table].position(id).is_some() {
                    let column = source.values.records_mut(id, table);
                    let Ok(converted) =
                        column.converted(|row| Ok::<_, Infallible>(convert.apply(row)));
                    *column = converted;
                }
            }
        }
        let mut tickets = self.tickets;
        let mut output = Vec::with_capacity(tickets.entities().len());
        // Aggregates the destination already holds. Their destructors are application code, so
        // they drop at the end, after the destination is consistent and published.
        let mut replaced = Vec::new();
        for (i, src) in self.source.tables.list.iter_mut().enumerate() {
            let count = src.entities.len();
            if count == 0 {
                continue;
            }
            let layout = &plan.tables[&(i as u32)];
            let to = layout.table as usize;
            let dst = &mut dest.tables.list[to];
            let previous = dst.entities.len();
            if previous == 0 {
                dst.uniform_spawn = Some(dest.change_tick);
            } else if dst.uniform_spawn != Some(dest.change_tick) {
                dst.uniform_spawn = None;
            }
            for (&id, &column) in src.shape.dense.iter().zip(&layout.columns) {
                let target_id = dst.shape.dense[column];
                self.source
                    .tables
                    .values
                    .get_mut(id)
                    .column_mut(i)
                    .append_to(dest.tables.values.get_mut(target_id).column_mut(to));
                dst.columns[column]
                    .changes
                    .append(previous, count, dest.change_tick);
            }
            for (kind, data) in src.data.drain() {
                match dst.data.entry(kind) {
                    Entry::Vacant(entry) => {
                        entry.insert(data);
                    }
                    Entry::Occupied(_) => replaced.push(data),
                }
            }
            dst.entities.reserve(count);
            for &old in &src.entities {
                // Rows publish in the order `step` reserved them.
                let new = tickets.entities()[output.len()];
                let uid = self.source.uids[old.index() as usize].unwrap();
                dest.activate_uid(new, layout.table, uid);
                tickets.commit();
                output.push(new);
            }
        }
        // Every member of a source store is a merged owner, so each store moves its own members.
        let mut members = Vec::new();
        for &(from, to) in &plan.auxiliary {
            let src = self.source.auxiliary.get_mut(&from).unwrap();
            let dst = dest.auxiliary.get_mut(&to).unwrap();
            members.clear();
            members.extend(src.member_slots());
            let convert = |value| plan.converted(from, value);
            let convert: Option<&dyn Fn(Owned) -> Owned> =
                plan.convert.contains_key(&from).then_some(&convert);
            for &slot in &members {
                let generation = self.source.slots.get(slot).expect("live member").generation;
                let old = Entity::new(self.source.id, slot, generation);
                src.transfer(old, dst, map(old), dest.change_tick, convert);
            }
        }
        self.source
            .publish_merge_graph(dest, &self.owners, &map, &mut notices);
        dest.tables.counters.spawns += output.len() as u64;
        dest.publish_import(&output, notices);
        drop(replaced);
        Ok(output)
    }
}
