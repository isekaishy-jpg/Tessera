//! Private remapped copies of moved values, exchanged into their rows just before they move.
//!
//! Every remapper runs here, on clones, before either world changes. A remapper that fails or
//! unwinds therefore leaves both worlds exactly as they were.

use crate::auxiliary::Auxiliary;
use crate::column::Values;
use crate::reflect::Result;
use crate::table::Location;
use crate::world::snapshot::Remapper;
use crate::{Entity, World};
use rustc_hash::FxHashMap;

/// Where a staged column's values live in the source world.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Home {
    /// A table column of the moved row.
    Dense,
    /// A packed sparse set.
    Sparse,
    /// A toggle store's single zero-sized representative. Nothing is exchanged.
    Toggle,
}

/// Remapped clones of one source descriptor in input order.
struct Column {
    /// Source descriptor index.
    id: usize,
    /// Storage that receives the exchanged values.
    home: Home,
    /// Remapper chosen for the descriptor.
    remap: Remapper,
    /// One value per owner.
    values: Box<dyn Values>,
    /// Input position of each value's owner, ascending.
    owners: Vec<usize>,
    /// First value not yet exchanged.
    next: usize,
}

/// Remapped values for one `move_to`, owned privately until each row moves.
#[derive(Default)]
pub(super) struct Staged {
    /// Columns in ascending descriptor order.
    columns: Vec<Column>,
}

impl Staged {
    /// Exchange every value staged for `input` into the source row it was cloned from.
    ///
    /// The displaced original stays here and drops with the staging after publication.
    pub(super) fn swap_in(&mut self, w: &mut World, input: usize, entity: Entity, at: Location) {
        for column in &mut self.columns {
            if column.owners.get(column.next) != Some(&input) {
                continue;
            }
            let staged = column.next;
            column.next += 1;
            match column.home {
                Home::Dense => w
                    .tables
                    .values
                    .get_mut(column.id)
                    .column_mut(at.table as usize)
                    .swap_with(at.row as usize, column.values.as_mut(), staged),
                Home::Sparse => {
                    let store = w.auxiliary.get_mut(&column.id).unwrap();
                    let row = store.value_row(entity).unwrap();
                    store
                        .values_mut()
                        .swap_with(row, column.values.as_mut(), staged);
                }
                Home::Toggle => unreachable!("toggle columns keep no values"),
            }
        }
    }
}

impl World {
    /// Clone and remap every moved value that has a remapper, without changing either world.
    ///
    /// The remapper is the source's, or else the destination's for the matching descriptor,
    /// the same union the transfer installs in the destination.
    pub(super) fn stage_remaps(
        &self,
        dest: &World,
        entities: &[Entity],
        map: &dyn Fn(Entity) -> Entity,
    ) -> Result<Staged> {
        let mut staged = Staged::default();
        if self.remappers.is_empty() && dest.remappers.is_empty() {
            return Ok(staged);
        }
        let remapper = |id: usize| {
            self.remappers.get(&id).cloned().or_else(|| {
                let other = dest.registry.matching(self.registry.entry(id))?;
                dest.remappers.get(&(other.index as usize)).cloned()
            })
        };
        // Descriptor to column position, or None when the descriptor has no remapper.
        let mut slots: FxHashMap<usize, Option<usize>> = FxHashMap::default();
        let mut slot = |columns: &mut Vec<Column>, id: usize, home: Home, values: &dyn Values| {
            *slots.entry(id).or_insert_with(|| {
                let remap = remapper(id)?;
                columns.push(Column {
                    id,
                    home,
                    remap,
                    values: values.empty(),
                    owners: Vec::new(),
                    next: 0,
                });
                Some(columns.len() - 1)
            })
        };
        for (input, &entity) in entities.iter().enumerate() {
            let at = self.live(entity).expect("validated input").location;
            for &id in &self.tables.list[at.table as usize].shape.dense {
                let source = self.tables.values.get(id).column(at.table as usize);
                if let Some(i) = slot(&mut staged.columns, id, Home::Dense, source) {
                    let column = &mut staged.columns[i];
                    source.clone_to(at.row as usize, column.values.as_mut());
                    column.owners.push(input);
                }
            }
            for (&id, store) in &self.auxiliary {
                let Some(row) = store.value_row(entity) else {
                    continue;
                };
                let home = match store {
                    Auxiliary::Sparse(_) => Home::Sparse,
                    Auxiliary::Toggle(_) => Home::Toggle,
                };
                let Some(i) = slot(&mut staged.columns, id, home, store.values()) else {
                    continue;
                };
                let column = &mut staged.columns[i];
                // One clone of a toggle's shared representative surfaces its remapper's result.
                if home == Home::Toggle && !column.owners.is_empty() {
                    continue;
                }
                store.values().clone_to(row, column.values.as_mut());
                column.owners.push(input);
            }
        }
        staged.columns.sort_unstable_by_key(|column| column.id);
        for column in &mut staged.columns {
            (column.remap)(column.values.as_mut(), 0..usize::MAX, map)?;
        }
        staged.columns.retain(|column| column.home != Home::Toggle);
        Ok(staged)
    }
}
