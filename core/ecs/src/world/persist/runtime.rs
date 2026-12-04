//! Runtime record declarations and rows, installed from a fully validated file.
//!
//! Each declaration is its name, its JSON layout and its rows. A row is its directory ordinal,
//! its fixed bytes, then each string slot as a `u32` length and UTF-8 bytes, then each entity
//! slot as a `u64` stable identity, 0 for none. A file written before slot leaves existed has
//! no slots in any row, so it reads through the same code.

use super::Pending;
use super::frame::{Cursor, blob, count, schema};
use crate::reflect::{Record, RecordLayout, Result, RuntimeSchema, error};
use crate::{ComponentId, Entity, Storage, Uid, World};
use rustc_hash::FxHashSet;
use serde::{Deserialize, Serialize};
use std::any::Any;
use std::sync::Arc;

/// Existing dense files omit the optional policy flag.
#[derive(Deserialize, Serialize)]
struct RecordSpec<S> {
    /// Portable declared layout.
    #[serde(flatten)]
    spec: S,
    /// Independent sparse membership when present.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    sparse: bool,
}

/// One declaration plus records held outside the destination until publication.
struct RuntimeColumn {
    /// Cross-world registration name.
    name: String,
    /// The file's declaration, installed when the destination has none.
    layout: Arc<RecordLayout>,
    /// Dense or sparse membership, as the file declared it.
    storage: Storage,
    /// Sorted directory ordinals and records, converted to the destination's declaration.
    rows: Vec<(usize, Record)>,
}

impl Pending for RuntimeColumn {
    fn shapes(&mut self, w: &mut World, shapes: &mut [u32]) {
        // World files carry no annotations; a later declaration supplies them.
        let id = w
            .install_dynamic(
                &self.name,
                self.layout.clone(),
                self.storage,
                Arc::default(),
            )
            .index as usize;
        if self.storage == Storage::Dense {
            for &(i, _) in &self.rows {
                shapes[i] = w.tables.edge(shapes[i], id, w.change_tick);
            }
        }
    }

    fn publish(
        self: Box<Self>,
        w: &mut World,
        owners: &[Entity],
        shapes: &[u32],
    ) -> Option<Box<dyn Any + Send + Sync>> {
        let id = w.reflected_component(&self.name).unwrap().index as usize;
        for (i, record) in self.rows {
            w.push_record(owners[i], shapes[i], id, record);
        }
        None
    }
}

impl World {
    /// Emit runtime declarations in stable-name order, including registered empty columns.
    /// Entity slots save through `ids`, as entity fields of component sections do.
    pub(super) fn save_runtime(
        &self,
        rows: &[(Uid, Entity)],
        out: &mut Vec<u8>,
        ids: &dyn Fn(Entity) -> Option<u64>,
    ) -> Result<()> {
        let mut layouts: Vec<_> = self
            .reflection
            .components
            .iter()
            .filter_map(|(&index, d)| {
                let id = ComponentId {
                    world: self.id,
                    index: index as u32,
                };
                Some((&d.name, id, self.record_layout(id)?))
            })
            .collect();
        layouts.sort_unstable_by_key(|item| item.0);
        count(out, layouts.len())?;
        for (name, id, (layout, storage)) in layouts {
            blob(out, name.as_bytes())?;
            schema(
                out,
                &RecordSpec {
                    spec: layout.spec(),
                    sparse: storage == Storage::Sparse,
                },
            )?;
            let header = out.len();
            count(out, 0)?;
            let mut num = 0u32;
            for (i, &(_, e)) in rows.iter().enumerate() {
                let Some(record) = self.record_at(e, id.index as usize) else {
                    continue;
                };
                count(out, i)?;
                let start = out.len();
                out.resize(start + record.bytes().len(), 0);
                layout.canonical(record.bytes(), &mut out[start..])?;
                for text in record.strings() {
                    blob(out, text.as_bytes())?;
                }
                for slot in record.entities() {
                    let uid = match slot {
                        None => 0,
                        Some(e) => ids(*e).ok_or_else(|| error("unresolved entity reference"))?,
                    };
                    out.extend_from_slice(&uid.to_le_bytes());
                }
                num += 1;
            }
            out[header..header + 4].copy_from_slice(&num.to_le_bytes());
        }
        Ok(())
    }

    /// Check names, layouts and records without mutating any live descriptor. A declaration the
    /// destination holds with another layout converts its rows; a lossy change refuses, and so
    /// does one dropping values unless `drops` allows it. Entity slots resolve through
    /// `resolve`.
    pub(super) fn stage_runtime(
        &self,
        file: &mut Cursor<'_>,
        n: usize,
        columns: &mut Vec<Box<dyn Pending>>,
        resolve: &dyn Fn(u64) -> Option<Entity>,
        drops: bool,
    ) -> Result<()> {
        let mut names = FxHashSet::default();
        for _ in 0..file.count()? {
            let name = file.text()?;
            if !names.insert(name) {
                return Err(error("duplicate runtime declaration"));
            }
            let record: RecordSpec<RuntimeSchema> = file.schema()?;
            let storage = if record.sparse {
                Storage::Sparse
            } else {
                Storage::Dense
            };
            let layout = Arc::new(RecordLayout::new(record.spec)?);
            let plan = self.record_plan(name, &layout, storage, drops)?;
            let size = layout.spec().size;
            let smallest = 4 + size + 4 * layout.string_slots() + 8 * layout.entity_slots();
            let records = file.count()?;
            if records > n || records > file.0.len() / smallest {
                return Err(error("invalid runtime column count"));
            }
            let mut rows = Vec::with_capacity(records);
            for _ in 0..records {
                let row = file.count()?;
                if row >= n || rows.last().is_some_and(|(i, _)| *i >= row) {
                    return Err(error("invalid runtime owner"));
                }
                let record = read_record(file, &layout, resolve)?;
                layout.check(record.view())?;
                let record = match &plan {
                    Some(plan) => plan.apply(record.view()),
                    None => record,
                };
                rows.push((row, record));
            }
            columns.push(Box::new(RuntimeColumn {
                name: name.to_owned(),
                layout,
                storage,
                rows,
            }));
        }
        Ok(())
    }
}

/// Read one saved record of `layout`: its fixed bytes, strings and entity identities.
fn read_record(
    file: &mut Cursor<'_>,
    layout: &RecordLayout,
    resolve: &dyn Fn(u64) -> Option<Entity>,
) -> Result<Record> {
    let bytes = file.take(layout.spec().size)?;
    let strings = (0..layout.string_slots())
        .map(|_| {
            let text = std::str::from_utf8(file.blob()?)
                .map_err(|_| error("invalid UTF-8 in a record string"))?;
            Ok(Box::from(text))
        })
        .collect::<Result<Vec<_>>>()?;
    let entities = (0..layout.entity_slots())
        .map(|_| {
            let raw = u64::from_le_bytes(file.take(8)?.try_into().unwrap());
            match raw {
                0 => Ok(None),
                raw => resolve(raw)
                    .map(Some)
                    .ok_or_else(|| error("unresolved entity reference")),
            }
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Record::new(bytes, strings, entities))
}
