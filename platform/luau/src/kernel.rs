//! Persistent VM-owned buffers for selected fields and whole ECS query columns.
use std::io::Read;

use mlua::{Buffer, Error, Function, Result, Table};
use tessera_ecs::{World, WorldId};

use super::{Column, PackedField, Scene, Script, bulk::Layout};

/// Compiled module function and its reusable buffers for one world.
pub struct Kernel<'s> {
    /// Owning VM, including its per-invocation limits.
    script: &'s Script,
    /// Only this world's descriptors are accepted.
    world: WorldId,
    /// The module entry accepting (views, count).
    function: Function,
    /// Recent table shapes, ordered by last use.
    cache: Vec<Frame>,
    /// Stages the entire packed selection before refreshing VM-visible buffers.
    scratch: Vec<u8>,
}

/// One exact shape of VM grants. Smaller calls never see stale tail bytes.
struct Frame {
    /// Descriptor ordering and physical field positions.
    layouts: Vec<Layout>,
    /// Fixed row count.
    count: usize,
    /// Read-only sequence of read-only {data, stride, offset, width} tables.
    views: Table,
    /// Actual VM-owned buffers. Script writes can never resize these objects.
    buffers: Vec<Buffer>,
}

impl Script {
    /// Bind a named batch function to the world from which its inputs will be drawn.
    pub fn kernel(&self, name: &str, world: &World) -> Result<Kernel<'_>> {
        Ok(Kernel {
            function: self.entry(name)?,
            script: self,
            world: world.id(),
            cache: Vec::new(),
            scratch: Vec::new(),
        })
    }
}

impl Kernel<'_> {
    /// Validate row extents and acquire persistent buffers for this exact set of layouts.
    fn prepare(&mut self, layouts: Vec<Layout>, count: usize) -> Result<()> {
        if layouts.is_empty() || layouts.len() > 64 {
            return Err(Error::runtime("expected one to 64 kernel views"));
        }
        let total = layouts.iter().try_fold(0usize, |sum, l| {
            l.stride.checked_mul(count).and_then(|v| sum.checked_add(v))
        });
        if total.is_none_or(|n| n > self.script.limits.memory_bytes) {
            return Err(Error::runtime("kernel views exceed script memory limit"));
        }
        if let Some(i) = self
            .cache
            .iter()
            .position(|f| f.count == count && f.layouts == layouts)
        {
            let frame = self.cache.remove(i);
            self.cache.push(frame);
            return Ok(());
        }
        if self.cache.len() == 4 {
            self.cache.remove(0);
        }
        let lua = &self.script.lua;
        let views = lua.create_table_with_capacity(layouts.len(), 0)?;
        let mut buffers = Vec::with_capacity(layouts.len());
        for (i, l) in layouts.iter().enumerate() {
            let data = lua.create_buffer_with_capacity(l.stride * count)?;
            let view = lua.create_table_with_capacity(0, 4)?;
            view.raw_set("data", data.clone())?;
            view.raw_set("stride", l.stride)?;
            view.raw_set("offset", l.offset)?;
            view.raw_set("width", l.width)?;
            view.set_readonly(true);
            views.raw_set(i + 1, view)?;
            buffers.push(data);
        }
        views.set_readonly(true);
        self.cache.push(Frame {
            layouts,
            count,
            views,
            buffers,
        });
        Ok(())
    }

    /// Gather selected leaves, execute one Luau call and publish writable leaves on success.
    pub fn packed(
        &mut self,
        world: &mut World,
        scene: &Scene,
        fields: &[PackedField],
    ) -> Result<()> {
        scene.check(self.script, world)?;
        if world.id() != self.world || fields.iter().any(|f| f.world != self.world) {
            return Err(Error::runtime("foreign packed field"));
        }
        for (i, f) in fields
            .iter()
            .enumerate()
            .filter(|(_, f)| f.scatter.is_some())
        {
            if fields[..i].iter().any(|p| {
                p.scatter.is_some()
                    && p.layout.id == f.layout.id
                    && p.layout.offset < f.layout.offset + f.layout.width
                    && f.layout.offset < p.layout.offset + p.layout.width
            }) {
                return Err(Error::runtime("overlapping writable packed fields"));
            }
        }
        let layouts = fields
            .iter()
            .map(|f| Layout {
                stride: f.layout.width,
                offset: 0,
                ..f.layout
            })
            .collect();
        let rows = &scene.entities;
        self.prepare(layouts, rows.len())?;
        let frame = self.cache.last().unwrap();
        self.scratch
            .resize(frame.buffers.iter().map(Buffer::len).sum(), 0);
        let mut remaining = self.scratch.as_mut_slice();
        for (field, buffer) in fields.iter().zip(&frame.buffers) {
            let (bytes, tail) = remaining.split_at_mut(buffer.len());
            (field.gather)(world, rows, field.layout, bytes)?;
            remaining = tail;
        }
        let mut remaining = self.scratch.as_slice();
        for buffer in &frame.buffers {
            let (bytes, tail) = remaining.split_at(buffer.len());
            buffer.write_bytes(0, bytes);
            remaining = tail;
        }
        self.script.watchdog.run(self.script.limits.timeout, || {
            self.function.call::<()>((&frame.views, rows.len()))
        })?;
        for (field, buffer) in fields.iter().zip(&frame.buffers) {
            if let Some(scatter) = field.scatter {
                let bytes = &mut self.scratch[..buffer.len()];
                buffer
                    .clone()
                    .cursor()
                    .read_exact(bytes)
                    .expect("fixed buffer length");
                scatter(world, rows, field.layout, bytes);
            }
        }
        Ok(())
    }

    /// Execute one physical row group. Publish its writable columns together after success.
    pub fn columns(&mut self, columns: &mut [Column<'_>]) -> Result<()> {
        let count = columns
            .first()
            .ok_or_else(|| Error::runtime("missing column"))?
            .len;
        if columns
            .iter()
            .any(|c| c.world != self.world || c.len != count)
        {
            return Err(Error::runtime("foreign column or mismatched row counts"));
        }
        self.prepare(columns.iter().map(|c| c.layout).collect(), count)?;
        let frame = self.cache.last().unwrap();
        for (c, buffer) in columns.iter().zip(&frame.buffers) {
            buffer.write_bytes(0, c.data.bytes());
        }
        self.script.watchdog.run(self.script.limits.timeout, || {
            self.function.call::<()>((&frame.views, count))
        })?;
        for (c, buffer) in columns.iter_mut().zip(&frame.buffers) {
            c.data.publish(buffer);
        }
        Ok(())
    }
}
