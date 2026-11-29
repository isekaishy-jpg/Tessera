//! Exclusive publication after all fallible row, name and schema checks succeed.
use super::{BTreeSet, Entity, Merge, Phase, Result, World, error};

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
        let mut notices = crate::world::relation::Notices::for_residents(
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
        let mut output = Vec::with_capacity(self.tickets.len());
        let mut tickets = self.tickets.into_iter();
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
                dst.uniform_spawn = Some(dest.tick);
            } else if dst.uniform_spawn != Some(dest.tick) {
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
                    .append(previous, count, dest.tick);
            }
            for (kind, data) in src.data.drain() {
                match dst.data.entry(kind) {
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(data);
                    }
                    std::collections::hash_map::Entry::Occupied(_) => replaced.push(data),
                }
            }
            dst.entities.reserve(count);
            for &old in &src.entities {
                let ticket = tickets.next().expect("every source row has a reservation");
                let new = ticket.entity();
                let uid = self.source.uids[old.index as usize].unwrap();
                dest.activate_uid(new, layout.table, uid);
                ticket.commit();
                output.push(new);
            }
        }
        for (from, to) in plan.auxiliary {
            let src = self.source.auxiliary.get_mut(&from).unwrap();
            let dst = dest.auxiliary.get_mut(&to).unwrap();
            for (&old, &new) in self.owners.iter().zip(&output) {
                src.transfer(old, dst, new, dest.tick);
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
