//! Persistent VM-owned buffers for selected fields and whole ECS query columns.

use crate::bulk::{Grant, Layout};
use crate::{Column, Detached, PackedField, Scene, VmState};
use std::collections::VecDeque;
use std::io::Read;
use std::rc::Rc;
use tessera_ecs::World;
use tessera_ids::WorldId;
use tessera_luau::mlua::{Buffer, Function, Lua, Table};
use tessera_luau::{Error, Result, Script};

/// Optional grant frames a VM keeps across its kernels.
const CACHED_FRAMES: usize = 8;

/// Cached frames may hold at most `1 / CACHE_SHARE` of the heap. The rest stays for the module, VM
/// metadata and construction overlap.
const CACHE_SHARE: usize = 2;

/// Views one kernel invocation may receive.
const MAX_VIEWS: usize = 64;

/// Bytes copied per block when refreshing a VM buffer. Bounded copies keep large grants on the
/// cache-friendly copy path used for smaller columns on the reference host.
const REFRESH_BYTES: usize = 128 * 1024;

/// Compiled module function and its reusable buffers for one world.
pub struct Kernel<'s> {
    /// Owning VM, including its per-invocation limits.
    script: &'s Script,
    /// Only this world's descriptors are accepted.
    world: WorldId,
    /// The module entry accepting (views, count).
    function: Function,
    /// Distinguishes grants even between kernels for the same module and world.
    owner: Rc<()>,
    /// Stages the entire packed selection before refreshing VM-visible buffers.
    scratch: Vec<u8>,
}

/// One exact shape of VM grants. Smaller calls never see stale tail bytes.
struct Frame {
    /// Only this kernel may refresh data previously exposed to its script.
    owner: Rc<()>,
    /// Total buffer payload charged to the optional cache.
    bytes: usize,
    /// Descriptor ordering and physical field positions.
    layouts: Vec<Layout>,
    /// Fixed row count.
    count: usize,
    /// Read-only sequence of read-only {data, stride, offset, width} tables.
    views: Table,
    /// Actual VM-owned buffers. Script writes can never resize these objects.
    buffers: Vec<Buffer>,
}

/// VM-wide least-recently-used grant frames. Active invocations hold their own reference.
#[derive(Default)]
pub(super) struct Frames {
    /// Oldest optional frame first.
    recent: VecDeque<Rc<Frame>>,
}

impl Frames {
    /// Reuse only an exact row count and descriptor sequence from this kernel.
    fn find(&mut self, owner: &Rc<()>, layouts: &[Layout], count: usize) -> Option<Rc<Frame>> {
        let i = self.recent.iter().position(|f| {
            Rc::ptr_eq(&f.owner, owner) && f.count == count && f.layouts == layouts
        })?;
        let frame = self.recent.remove(i).unwrap();
        self.recent.push_back(frame.clone());
        Some(frame)
    }

    /// Bound cached payload separately from the VM allocator's total charge.
    fn reserve(&mut self, bytes: usize, budget: usize) {
        let mut retained: usize = self.recent.iter().map(|frame| frame.bytes).sum();
        while self.recent.len() >= CACHED_FRAMES || retained.saturating_add(bytes) > budget {
            let Some(old) = self.recent.pop_front() else {
                break;
            };
            retained -= old.bytes;
        }
    }
}

/// Relinquish optional roots before collecting. Script-held aliases remain live.
fn reclaim_frames(vm: &Lua) -> Result<()> {
    VmState::of(vm).frames.borrow_mut().recent.clear();
    vm.gc_collect()
}

impl Drop for Kernel<'_> {
    fn drop(&mut self) {
        if let Some(state) = VmState::get(self.script.vm()) {
            state
                .frames
                .borrow_mut()
                .recent
                .retain(|f| !Rc::ptr_eq(&f.owner, &self.owner));
        }
    }
}

impl<'s> Kernel<'s> {
    /// Bind module entry `name` to `world`. The VM state must already be installed.
    pub(crate) fn new(script: &'s Script, name: &str, world: &World) -> Result<Self> {
        Ok(Self {
            function: script.entry(name)?,
            script,
            world: world.id(),
            owner: Rc::new(()),
            scratch: Vec::new(),
        })
    }
}

impl Kernel<'_> {
    /// Validate row extents and acquire persistent buffers for this exact set of layouts.
    fn prepare(&self, layouts: Vec<Layout>, count: usize) -> Result<Rc<Frame>> {
        if layouts.is_empty() || layouts.len() > MAX_VIEWS {
            return Err(Error::runtime(format!(
                "expected one to {MAX_VIEWS} kernel views"
            )));
        }
        let total = layouts.iter().try_fold(0usize, |sum, l| {
            l.stride.checked_mul(count).and_then(|v| sum.checked_add(v))
        });
        let limit = self.script.limits().memory_bytes;
        let bytes = total
            .filter(|&n| n <= limit)
            .ok_or_else(|| Error::runtime("kernel views exceed script memory limit"))?;
        let lua = self.script.vm();
        let cached = VmState::of(lua)
            .frames
            .borrow_mut()
            .find(&self.owner, &layouts, count);
        if let Some(frame) = cached {
            return Ok(frame);
        }
        let budget = limit / CACHE_SHARE;
        VmState::of(lua).frames.borrow_mut().reserve(bytes, budget);
        if lua.used_memory().saturating_add(bytes) >= limit {
            reclaim_frames(lua)?;
        }
        let (views, buffers) = match Self::allocate(lua, &layouts, count) {
            Err(Error::MemoryError(_)) => {
                // The failed constructor has released every partial table and buffer.
                reclaim_frames(lua)?;
                Self::allocate(lua, &layouts, count)?
            }
            result => result?,
        };
        let frame = Rc::new(Frame {
            owner: self.owner.clone(),
            bytes,
            layouts,
            count,
            views,
            buffers,
        });
        if bytes <= budget {
            let state = VmState::of(lua);
            let mut cache = state.frames.borrow_mut();
            // Collection during allocation may have run a finalizer with other VM work.
            cache.reserve(bytes, budget);
            cache.recent.push_back(frame.clone());
        }
        Ok(frame)
    }

    /// Build one complete set of grants before publishing it in the cache or invoking Lua.
    fn allocate(lua: &Lua, layouts: &[Layout], count: usize) -> Result<(Table, Vec<Buffer>)> {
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
        Ok((views, buffers))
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
        let frame = self.prepare(layouts, rows.len())?;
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
        self.script
            .run(|| self.function.call::<()>((&frame.views, rows.len())))?;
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

    /// Execute one query group. Publish its writable columns together after success.
    pub fn columns(&mut self, columns: &mut [Column<'_>]) -> Result<()> {
        let first = columns
            .first()
            .ok_or_else(|| Error::runtime("missing column"))?;
        let (count, origin) = (first.grant.len, first.origin);
        for c in columns.iter() {
            if c.grant.world != self.world {
                return Err(Error::runtime("foreign column"));
            }
            if c.component != c.grant.layout.id {
                return Err(Error::runtime("column of another component than its field"));
            }
            if c.origin != origin {
                return Err(Error::runtime("columns from different query groups"));
            }
        }
        self.invoke(columns, count)
    }

    /// Execute over caller-owned buffers. Publish writable buffers together after success.
    pub fn buffers(&mut self, buffers: &mut [Detached<'_>]) -> Result<()> {
        let count = buffers
            .first()
            .ok_or_else(|| Error::runtime("missing buffer"))?
            .0
            .len;
        for b in buffers.iter() {
            if b.0.world != self.world {
                return Err(Error::runtime("foreign buffer"));
            }
        }
        self.invoke(buffers, count)
    }

    /// Check that every source spans `count` rows, refresh the frame, run the function and
    /// publish only on success.
    fn invoke<'a, S: Source<'a>>(&mut self, sources: &mut [S], count: usize) -> Result<()> {
        if sources.iter_mut().any(|s| s.grant().len != count) {
            return Err(Error::runtime("mismatched row counts"));
        }
        let layouts = sources.iter_mut().map(|s| s.grant().layout).collect();
        let frame = self.prepare(layouts, count)?;
        for (s, buffer) in sources.iter_mut().zip(&frame.buffers) {
            for (block, bytes) in s.grant().data.bytes().chunks(REFRESH_BYTES).enumerate() {
                buffer.write_bytes(block * REFRESH_BYTES, bytes);
            }
        }
        self.script
            .run(|| self.function.call::<()>((&frame.views, count)))?;
        for (s, buffer) in sources.iter_mut().zip(&frame.buffers) {
            s.grant().data.publish(buffer);
        }
        Ok(())
    }
}

/// A validated kernel input that lends its byte grant.
trait Source<'a> {
    /// Field binding and byte access.
    fn grant(&mut self) -> &mut Grant<'a>;
}

impl<'a> Source<'a> for Column<'a> {
    fn grant(&mut self) -> &mut Grant<'a> {
        &mut self.grant
    }
}

impl<'a> Source<'a> for Detached<'a> {
    fn grant(&mut self) -> &mut Grant<'a> {
        &mut self.0
    }
}
