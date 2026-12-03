//! Typed proof of each native layout, erased only after binding its byte operations.

use std::io::Read;
use std::marker::PhantomData;
use tessera_ecs::{Component, ComponentId, FieldHandle, SliceMut, SliceOrigin, SliceRef, World};
use tessera_ids::{Entity, WorldId};
use tessera_luau::mlua::Buffer;
use tessera_luau::{Error, Result};
use tessera_math::bytemuck::{Pod, bytes_of, bytes_of_mut, cast_slice, cast_slice_mut};
use tessera_reflect::Reflect;

/// Fixed native field in a registered plain-data component.
#[derive(Clone, Copy)]
pub struct Field<T> {
    /// World that supplied the descriptor.
    world: WorldId,
    /// Provenance and byte range.
    layout: Layout,
    /// Type required from the query or lookup.
    marker: PhantomData<fn() -> T>,
}

/// Native positions used for validating and describing a buffer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Layout {
    /// Component identity used to check overlapping packed writes.
    pub(super) id: ComponentId,
    /// Bytes between starts of neighboring rows.
    pub(super) stride: usize,
    /// Bytes between the row and its selected field.
    pub(super) offset: usize,
    /// Fixed extent of the field.
    pub(super) width: usize,
}

impl<T: Component + Reflect + Pod> Field<T> {
    /// Bind the actual compiler-reported layout for a fixed leaf in this build.
    pub fn new(world: &World, handle: &FieldHandle) -> Result<Self> {
        if !cfg!(target_endian = "little") {
            return Err(Error::runtime(
                "native Luau buffers require little-endian component data",
            ));
        }
        let leaf = world
            .native_field::<T>(handle)
            .filter(|f| f.size != 0)
            .ok_or_else(|| Error::runtime("field has no compatible fixed native layout"))?;
        Ok(Self {
            world: world.id(),
            layout: Layout {
                id: handle.component(),
                stride: size_of::<T>(),
                offset: leaf.offset,
                width: leaf.size,
            },
            marker: PhantomData,
        })
    }

    /// Pack only this leaf for the selected entities, ignoring changes in the input buffer.
    pub fn input(&self) -> PackedField {
        PackedField::new(self, false)
    }

    /// Pack and write back only this leaf for the selected entities.
    pub fn output(&self) -> Result<PackedField> {
        if T::MANAGED {
            return Err(Error::runtime("component is managed by the world"));
        }
        Ok(PackedField::new(self, true))
    }

    /// Grant all plain bytes of an immutable query column to a VM-owned input buffer.
    pub fn column<'a>(&self, rows: SliceRef<'a, T>) -> Column<'a> {
        Column {
            component: rows.component(),
            origin: rows.origin(),
            grant: self.grant(rows.len(), Box::new(rows)),
        }
    }

    /// Grant all plain bytes of a mutable query column, tracking changes on successful writeback.
    pub fn column_mut<'a>(&self, rows: SliceMut<'a, T>) -> Column<'a> {
        Column {
            component: rows.component(),
            origin: rows.origin(),
            grant: self.grant(rows.len(), Box::new(rows)),
        }
    }

    /// Grant all plain bytes of caller-owned values as a VM-owned input buffer.
    pub fn detached<'a>(&self, rows: &'a [T]) -> Detached<'a> {
        Detached(self.grant(rows.len(), Box::new(cast_slice::<T, u8>(rows))))
    }

    /// Grant all plain bytes of caller-owned values, written back after a successful call.
    pub fn detached_mut<'a>(&self, rows: &'a mut [T]) -> Detached<'a> {
        Detached(self.grant(rows.len(), Box::new(cast_slice_mut::<T, u8>(rows))))
    }

    /// Bind byte access for `len` rows to this field's world and layout.
    fn grant<'a>(&self, len: usize, data: Box<dyn ColumnBytes + 'a>) -> Grant<'a> {
        Grant {
            world: self.world,
            layout: self.layout,
            len,
            data,
        }
    }
}

/// One input or output in a selected-row kernel.
pub struct PackedField {
    /// World associated with the native descriptor.
    pub(super) world: WorldId,
    /// Host stride and field extent.
    pub(super) layout: Layout,
    /// Copy selected bytes from rows.
    pub(super) gather: fn(&World, &[Entity], Layout, &mut [u8]) -> Result<()>,
    /// Copy successful outputs back to live rows.
    pub(super) scatter: Option<Scatter>,
}

/// Typed publication for an already validated selection.
type Scatter = fn(&mut World, &[Entity], Layout, &[u8]);

impl PackedField {
    /// Select the typed byte copy operations before erasing the component type.
    fn new<T: Component + Reflect + Pod>(f: &Field<T>, write: bool) -> Self {
        Self {
            world: f.world,
            layout: f.layout,
            gather: gather::<T>,
            scatter: write.then_some(scatter::<T>),
        }
    }
}

/// Validate membership while gathering precisely the checked leaf span from each row.
fn gather<T: Component + Pod>(
    world: &World,
    rows: &[Entity],
    layout: Layout,
    out: &mut [u8],
) -> Result<()> {
    let values = world.lookup::<T>();
    for (&e, dest) in rows.iter().zip(out.chunks_exact_mut(layout.width)) {
        let value = values
            .get(e)
            .ok_or_else(|| Error::runtime("missing packed component"))?;
        let src = bytes_of(value);
        dest.copy_from_slice(&src[layout.offset..layout.offset + layout.width]);
    }
    Ok(())
}

/// Fields cannot disappear between validation and publication under the exclusive world loan.
fn scatter<T: Component + Pod>(world: &mut World, rows: &[Entity], layout: Layout, bytes: &[u8]) {
    for (&e, src) in rows.iter().zip(bytes.chunks_exact(layout.width)) {
        let mut value = world.get_mut::<T>(e).expect("gather validated row");
        let out = bytes_of_mut(&mut *value);
        out[layout.offset..layout.offset + layout.width].copy_from_slice(src);
    }
}

/// Bytes of one kernel view, borrowed until a kernel finishes.
pub(super) struct Grant<'a> {
    /// World of the field's descriptor.
    pub(super) world: WorldId,
    /// Actual reflected layout.
    pub(super) layout: Layout,
    /// Length in component rows.
    pub(super) len: usize,
    /// Shared or writable access.
    pub(super) data: Box<dyn ColumnBytes + 'a>,
}

/// Complete plain-data query column that names its component and table rows.
pub struct Column<'a> {
    /// Field binding and byte access.
    pub(super) grant: Grant<'a>,
    /// Component the query slice belongs to.
    pub(super) component: ComponentId,
    /// Table rows the query slice occupies.
    pub(super) origin: SliceOrigin,
}

/// Caller-owned values outside ECS storage. Writes never stamp ECS change ticks.
pub struct Detached<'a>(pub(super) Grant<'a>);

/// Erased byte operations that preserve a query column's change-tracking guard.
pub(super) trait ColumnBytes {
    /// Copy into the VM without marking rows.
    fn bytes(&self) -> &[u8];

    /// Publish bytes from a buffer whose size was validated before running Luau.
    fn publish(&mut self, buffer: &Buffer);
}

impl ColumnBytes for &[u8] {
    fn bytes(&self) -> &[u8] {
        self
    }

    fn publish(&mut self, _: &Buffer) {}
}

impl ColumnBytes for &mut [u8] {
    fn bytes(&self) -> &[u8] {
        self
    }

    fn publish(&mut self, buffer: &Buffer) {
        buffer
            .clone()
            .cursor()
            .read_exact(self)
            .expect("validated fixed buffer length");
    }
}

impl<T: Pod> ColumnBytes for SliceRef<'_, T> {
    fn bytes(&self) -> &[u8] {
        cast_slice(self)
    }

    fn publish(&mut self, _: &Buffer) {}
}

impl<T: Pod> ColumnBytes for SliceMut<'_, T> {
    fn bytes(&self) -> &[u8] {
        cast_slice(self)
    }

    fn publish(&mut self, buffer: &Buffer) {
        buffer
            .clone()
            .cursor()
            .read_exact(cast_slice_mut(self))
            .expect("validated fixed buffer length");
    }
}
