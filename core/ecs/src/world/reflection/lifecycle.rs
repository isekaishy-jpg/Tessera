//! Redeclaring and retiring runtime records: every copy of a record's rows converts at once, or
//! nothing changes.

use super::{Access, Descriptor, runtime_info};
use crate::auxiliary::Auxiliary;
use crate::record::RecordColumn;
use crate::reflect::{
    ConvertPlan, ConvertReport, DynError, Record, RecordLayout, RecordMut, RecordRef, Result,
    RuntimeSchema, SchemaInfo, error,
};
use crate::world::observe::Batch;
use crate::world::{On, World};
use crate::{ComponentId, Entity, Storage};
use std::alloc::Layout;
use std::any::Any;
use std::sync::Arc;

/// A caller's conversion of one row: the old record and the new one, already converted by
/// name, to finish.
type Migrate<'a> =
    &'a mut dyn FnMut(RecordRef<'_>, &mut RecordMut<'_>) -> std::result::Result<(), DynError>;

/// Every converted copy of one record's rows, built before any is published.
struct Converted {
    /// Dense columns by table index.
    columns: Vec<(usize, RecordColumn)>,
    /// The sparse store's records, in its order.
    sparse: Option<Vec<Record>>,
    /// Undo and redo image records, in the order of `World::image_records`.
    images: Vec<Record>,
}

impl World {
    /// Give runtime record `name` a new declaration under the same id, converting every copy of
    /// its rows: dense columns, the sparse store and undo and redo images. Leaves keep, widen,
    /// add and drop by member name (`ConvertPlan`); a change of kind that loses values is
    /// refused unless `migrate` is given, in which case such leaves take their absent value and
    /// `migrate` runs on every converted row after the conversion by name. A `migrate` error or
    /// panic, or a migrated record the new layout refuses (`RecordLayout::check`), leaves the
    /// world as it was. Converted rows are stamped at the current change tick; no observer
    /// runs. Handles compiled before become stale (`World::rebind`), and so do staged bundles
    /// and cloned values of the record. The storage policy stays. The same layout replaces the
    /// annotations only. Refused while an edit is open and for an unknown or opaque name.
    pub fn redeclare_dynamic(
        &mut self,
        name: &str,
        schema: RuntimeSchema,
        info: SchemaInfo,
        mut migrate: Option<Migrate<'_>>,
    ) -> Result<ConvertReport> {
        let (id, old, storage) = self.declared_record(name)?;
        let index = id.index as usize;
        let layout = Arc::new(RecordLayout::new(schema)?);
        let info = runtime_info(name, &layout, info)?;
        if old.spec() == layout.spec() {
            let plan = ConvertPlan::new(&old, &layout, &info)?;
            self.descriptor_mut(index).info = info;
            return Ok(plan.report());
        }
        let plan = if migrate.is_some() {
            ConvertPlan::migrating(&old, &layout, &info)?
        } else {
            ConvertPlan::new(&old, &layout, &info)?
        };
        let mut convert = |row: RecordRef<'_>| -> Result<Record> {
            let mut record = plan.apply(row);
            if let Some(migrate) = migrate.as_mut() {
                migrate(row, &mut record.view_mut())?;
                layout.check(record.view())?;
            }
            Ok(record)
        };
        let converted = self.convert_rows(index, &mut convert)?;
        self.publish_converted(index, converted);
        let native = Layout::from_size_align(layout.spec().size, layout.spec().align).unwrap();
        self.registry.set_layout(index, native);
        self.bind_record_remapper(index, &layout);
        let descriptor = self.descriptor_mut(index);
        descriptor.schema = Arc::new(layout.schema().clone());
        descriptor.info = info;
        descriptor.access = Access::Record(layout, storage);
        self.single_transfer = None;
        self.table_revision = self.table_revision.wrapping_add(1);
        Ok(plan.report())
    }

    /// Retire runtime record `name`: remove every value, forget it in every undo and redo image,
    /// and drop its declaration, so its handles become stale and its name is neither listed,
    /// resolved nor saved. Only then is one `On::Remove` published per removed value; an
    /// observer finds the record retired. A later `reflect_dynamic*` of the name revives the
    /// same id with any layout under the same storage policy. Returns the number of values
    /// removed. Refused while an edit is open and for an unknown or opaque name.
    pub fn retire_dynamic(&mut self, name: &str) -> Result<usize> {
        let (id, _, _) = self.declared_record(name)?;
        let index = id.index as usize;
        let owners: Vec<Entity> = match self.auxiliary.get(&index) {
            Some(store) => store
                .member_slots()
                .filter_map(|slot| {
                    let live = self.slots.get(slot)?;
                    Some(Entity::new(self.id, slot, live.generation))
                })
                .collect(),
            None => self
                .tables
                .list
                .iter()
                .filter(|table| table.position(index).is_some())
                .flat_map(|table| table.entities.iter().copied())
                .collect(),
        };
        let mut taken = Vec::with_capacity(owners.len());
        for &e in &owners {
            if let Some(record) = self.take_stored::<Record>(e, index) {
                taken.push((e, record));
            }
        }
        self.forget_in_images(index);
        self.reflection.components.remove(&index);
        self.reflection.names.remove(name);
        self.remappers.remove(&index);
        self.registry.retire(index);
        self.single_transfer = None;
        self.table_revision = self.table_revision.wrapping_add(1);
        let mut batch = Batch::new();
        for &(e, _) in &taken {
            if let Some(log) = self.removed.get_mut(&index) {
                log.push(e);
            }
            self.observers.stage(&mut batch, index, On::Remove, e);
        }
        let count = taken.len();
        drop(taken);
        self.dispatch(batch);
        Ok(count)
    }

    /// The id, layout and storage of a declared runtime record, refusing while an edit is open.
    fn declared_record(&self, name: &str) -> Result<(ComponentId, Arc<RecordLayout>, Storage)> {
        if self.editing() {
            return Err(error("an edit is open"));
        }
        let id = self
            .reflected_component(name)
            .ok_or_else(|| error(format!("unknown runtime record {name}")))?;
        let (layout, storage) = self
            .record_layout(id)
            .ok_or_else(|| error(format!("{name} is not a runtime record")))?;
        Ok((id, Arc::clone(layout), storage))
    }

    /// The descriptor of an installed index.
    fn descriptor_mut(&mut self, index: usize) -> &mut Descriptor {
        self.reflection
            .components
            .get_mut(&index)
            .expect("an installed descriptor")
    }

    /// Convert every copy of descriptor `index`'s rows privately.
    fn convert_rows(
        &self,
        index: usize,
        convert: &mut dyn FnMut(RecordRef<'_>) -> Result<Record>,
    ) -> Result<Converted> {
        let mut columns = Vec::new();
        if let Some(family) = self.tables.values.records(index) {
            for (table, column) in family.tables().iter().enumerate() {
                if column.len() != 0 {
                    columns.push((table, column.converted(&mut *convert)?));
                }
            }
        }
        let sparse = match self.auxiliary.get(&index) {
            Some(store) => Some(
                sparse_records(store)
                    .iter()
                    .map(|record| convert(record.view()))
                    .collect::<Result<_>>()?,
            ),
            None => None,
        };
        let images = self
            .image_records(index)
            .into_iter()
            .map(|record| convert(record.view()))
            .collect::<Result<_>>()?;
        Ok(Converted {
            columns,
            sparse,
            images,
        })
    }

    /// Swap in every converted copy and stamp the converted rows. Nothing here fails.
    fn publish_converted(&mut self, index: usize, converted: Converted) {
        let now = self.change_tick;
        for (table, mut column) in converted.columns {
            std::mem::swap(self.tables.values.records_mut(index, table), &mut column);
            let owner = &mut self.tables.list[table];
            owner.uniform_spawn = None;
            if let Some(pos) = owner.position(index) {
                let changes = &mut owner.columns[pos].changes;
                changes.latest = now;
                changes.written.fill(now);
            }
        }
        if let (Some(mut records), Some(store)) = (converted.sparse, self.auxiliary.get_mut(&index))
        {
            std::mem::swap(sparse_records_mut(store), &mut records);
            let changes = store.changes_mut();
            changes.latest = now;
            changes.written.fill(now);
        }
        self.replace_image_records(index, converted.images);
    }
}

/// The records of a sparse store.
fn sparse_records(store: &Auxiliary) -> &[Record] {
    (store.values() as &dyn Any)
        .downcast_ref::<Vec<Record>>()
        .expect("sparse records")
}

/// The records of a sparse store, exclusively.
fn sparse_records_mut(store: &mut Auxiliary) -> &mut Vec<Record> {
    (store.values_mut() as &mut dyn Any)
        .downcast_mut::<Vec<Record>>()
        .expect("sparse records")
}
