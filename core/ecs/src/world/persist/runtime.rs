//! Portable byte-backed declarations can be installed from a fully validated file.

use super::Pending;
use super::frame::{Cursor, blob, count, schema};
use crate::reflect::{ByteLayout, Result, RuntimeSchema, error};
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

/// One declaration plus initialized bytes held outside the destination until publication.
struct RuntimeColumn {
    /// Cross-world registration name.
    name: String,
    /// Validated declaration.
    layout: Arc<ByteLayout>,
    /// Dense or sparse membership, as the file declared it.
    storage: Storage,
    /// Sorted directory ordinals and owned byte records.
    rows: Vec<(usize, Box<[u8]>)>,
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
        for (i, bytes) in self.rows {
            w.push_bytes(owners[i], shapes[i], id, bytes);
        }
        None
    }
}

impl World {
    /// Emit runtime declarations in stable-name order, including registered empty columns.
    pub(super) fn save_runtime(&self, rows: &[(Uid, Entity)], out: &mut Vec<u8>) -> Result<()> {
        let mut layouts: Vec<_> = self
            .reflection
            .components
            .iter()
            .filter_map(|(&index, d)| {
                let id = ComponentId {
                    world: self.id,
                    index: index as u32,
                };
                Some((&d.name, id, self.byte_layout(id)?))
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
                if let Some(value) = self.get_bytes(e, id) {
                    count(out, i)?;
                    let start = out.len();
                    out.resize(start + value.len(), 0);
                    layout.visit(value, Some(&mut out[start..]))?;
                    num += 1;
                }
            }
            out[header..header + 4].copy_from_slice(&num.to_le_bytes());
        }
        Ok(())
    }

    /// Check name/layout compatibility and byte values without mutating any live descriptor.
    pub(super) fn stage_runtime(
        &self,
        file: &mut Cursor<'_>,
        n: usize,
        columns: &mut Vec<Box<dyn Pending>>,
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
            let layout = Arc::new(ByteLayout::new(record.spec)?);
            self.check_dynamic(name, &layout, storage)?;
            let size = layout.spec().size;
            let mut rows = Vec::new();
            let records = file.count()?;
            if records > n || records > file.0.len() / (size + 4) {
                return Err(error("invalid runtime column count"));
            }
            for _ in 0..records {
                let row = file.count()?;
                if row >= n || rows.last().is_some_and(|(i, _)| *i >= row) {
                    return Err(error("invalid runtime owner"));
                }
                let bytes = file.take(size)?;
                layout.visit(bytes, None)?;
                rows.push((row, Box::from(bytes)));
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
