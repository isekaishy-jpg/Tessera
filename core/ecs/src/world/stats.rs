//! On-demand logical storage and population reports for editor and runtime inspection.

use super::{World, WorldCounters};
use crate::{ComponentId, Entity, Partition, Shared};
use rustc_hash::FxHashSet;

/// Occupancy of one registered component in one world.
#[derive(Debug)]
pub struct ComponentStats {
    /// Descriptor for lookups in the originating registry.
    pub component: ComponentId,
    /// Number of live owners, including disabled entities and prefab definitions.
    pub rows: usize,
    /// Number of populated physical tables containing at least one owner.
    pub tables: usize,
    /// Occupied payload bytes, including sparse indices or toggle bits where applicable, and a
    /// runtime record's string and entity slots. Counts a shared value once per live key.
    /// Excludes spare capacity, tracking, allocator overhead and heap data reachable from Rust
    /// values such as String or from a record's string slots.
    pub bytes: usize,
}

/// One physical table in the same order as the world's current table directory.
#[derive(Debug)]
pub struct TableStats {
    /// Number of live rows.
    pub rows: usize,
    /// Dense descriptors in table order.
    pub columns: Vec<ComponentId>,
    /// Section on the first live row, when this table has one.
    pub partition: Option<Partition>,
}

/// Owned report collected on demand, with no counters on ordinary query reads.
#[derive(Debug)]
pub struct WorldStats {
    /// Live entity count.
    pub entities: usize,
    /// Physical tables, including empty retained tables.
    pub tables: Vec<TableStats>,
    /// Distinct partition values on populated tables.
    pub partitions: usize,
    /// Registered descriptors, in registration order.
    pub components: Vec<ComponentStats>,
    /// Lifetime structural activity for this world.
    pub counters: WorldCounters,
}

impl World {
    /// Inspect component occupancy, table populations, partition count and structural activity.
    pub fn stats(&self) -> WorldStats {
        let mut components: Vec<_> = self
            .registry
            .entries()
            .map(|(component, _)| ComponentStats {
                component,
                rows: 0,
                tables: 0,
                bytes: 0,
            })
            .collect();
        let mut tables = Vec::with_capacity(self.tables.list.len());
        let mut sections = FxHashSet::default();
        let mut keys = FxHashSet::default();
        for table in &self.tables.list {
            let rows = table.entities.len();
            let partition = table
                .entities
                .first()
                .and_then(|&e| self.shared::<Partition>(e))
                .map(|&Shared(p)| p);
            if let Some(p) = partition {
                sections.insert(p);
            }
            let columns = table
                .shape
                .dense
                .iter()
                .map(|&key| {
                    let c = &mut components[key];
                    c.rows += rows;
                    c.tables += usize::from(rows > 0);
                    c.bytes += rows * self.value_bytes(key);
                    c.component
                })
                .collect();
            if rows > 0 {
                for &(key, value) in &table.shape.shared {
                    let c = &mut components[key];
                    c.rows += rows;
                    c.tables += 1;
                    if keys.insert((key, value)) {
                        c.bytes += self.registry.entry(key).layout().size();
                    }
                }
            }
            tables.push(TableStats {
                rows,
                columns,
                partition,
            });
        }
        // Each store counts its tables from its own members, never by scanning table rows.
        let mut reached = vec![false; self.tables.list.len()];
        for (&key, store) in &self.auxiliary {
            reached.fill(false);
            for slot in store.member_slots() {
                if let Some(live) = self.slots.get(slot) {
                    reached[live.location.table as usize] = true;
                }
            }
            let (rows, bytes) = store.population_bytes(self.value_bytes(key));
            let c = &mut components[key];
            c.rows = rows;
            c.tables = reached.iter().filter(|&&table| table).count();
            c.bytes = bytes;
        }
        WorldStats {
            entities: self.len(),
            tables,
            partitions: sections.len(),
            components,
            counters: self.counters(),
        }
    }

    /// Bytes one value of descriptor `key` occupies: its layout's size, and for a runtime
    /// record also its string and entity slots.
    fn value_bytes(&self, key: usize) -> usize {
        let size = self.registry.entry(key).layout().size();
        let id = ComponentId {
            world: self.id,
            index: key as u32,
        };
        self.record_layout(id).map_or(size, |(layout, _)| {
            size + layout.string_slots() * size_of::<Box<str>>()
                + layout.entity_slots() * size_of::<Option<Entity>>()
        })
    }
}
