//! Sandboxed Luau modules operating on explicitly selected Tessera entities and columns.

use mlua::chunk::ChunkMode;
use mlua::{Function, Lua, LuaOptions, Table};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;
use tessera_ecs::{Entity, World};

mod access;
mod bulk;
mod deadline;
mod environment;
mod kernel;
mod records;
mod scene;
mod values;

pub use bulk::{Column, Detached, Field, PackedField};
pub use kernel::Kernel;
pub use mlua::{Error, Result};
pub use scene::Scene;

/// Longest module source, in bytes. A smaller heap limit lowers it to the heap limit.
pub const MAX_SOURCE_BYTES: usize = 1 << 20;

/// Default VM heap limit, in bytes.
const DEFAULT_MEMORY_BYTES: usize = 64 << 20;

/// Default deadline of a module evaluation or complete host invocation.
const DEFAULT_TIMEOUT: Duration = Duration::from_millis(250);

/// Execution strategy for a source module.
#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub enum Execution {
    /// Run all functions through the Luau interpreter.
    Interpreter,
    /// Permit native-annotated functions to use supported machine code.
    NativeIfAvailable,
}

impl Execution {
    /// Whether this build and host can execute native Luau machine code.
    pub fn native_available() -> bool {
        #[cfg(feature = "native")]
        {
            // SAFETY: Luau queries the host CPU and ABI without taking a VM or pointer.
            unsafe { mlua::ffi::luau_codegen_supported() != 0 }
        }
        #[cfg(not(feature = "native"))]
        {
            false
        }
    }
}

/// Limits applied to the VM heap and to each complete host invocation.
#[derive(Clone, Copy, Debug)]
pub struct ScriptLimits {
    /// Maximum memory used by the VM allocator.
    pub memory_bytes: usize,
    /// Wall-clock limit for a module evaluation or complete host invocation.
    pub timeout: Duration,
}

impl Default for ScriptLimits {
    fn default() -> Self {
        Self {
            memory_bytes: DEFAULT_MEMORY_BYTES,
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

/// One isolated module, with reusable state between its invocations.
pub struct Script {
    /// Private VM and its read-only standard library.
    lua: Lua,
    /// Named entry points returned by module evaluation.
    module: Table,
    /// Per-VM identity used to reject foreign scenes.
    identity: Rc<()>,
    /// First number still available to a newly created scene.
    next: Cell<u64>,
    /// Timer shared by the module and kernel invocation paths.
    watchdog: deadline::Watchdog,
    /// Budget restored on entry to the host API.
    limits: ScriptLimits,
    /// Optional exact kernel frames across all kernels using this VM.
    frames: RefCell<kernel::Frames>,
}

impl Script {
    /// Compile up to [`MAX_SOURCE_BYTES`] of text and evaluate a module returning a table of named
    /// functions.
    pub fn new(source: &str, execution: Execution, limits: ScriptLimits) -> Result<Self> {
        if limits.timeout.is_zero()
            || limits.memory_bytes == 0
            || source.len() > limits.memory_bytes.min(MAX_SOURCE_BYTES)
        {
            return Err(Error::runtime("invalid script limits or oversized source"));
        }
        let lua = Lua::new_with(environment::libraries(), LuaOptions::default())?;
        lua.set_memory_limit(limits.memory_bytes)?;
        let watchdog = deadline::Watchdog::new(&lua)?;
        let compiler = environment::configure(&lua, &watchdog)?;
        #[cfg(feature = "native")]
        lua.enable_jit(execution == Execution::NativeIfAvailable);
        #[cfg(not(feature = "native"))]
        let _ = execution;
        let module = watchdog.run(limits.timeout, || {
            // Module text accepts both a table-valued expression and a statement block.
            let bytecode = match compiler.compile(environment::expression(source)) {
                Err(Error::SyntaxError { .. }) => {
                    watchdog.check()?;
                    compiler.compile(source)?
                }
                compiled => compiled?,
            };
            watchdog.check()?;
            let entry = lua
                .load(&bytecode)
                .set_name("scene module")
                .set_mode(ChunkMode::Binary)
                .into_function()?;
            watchdog.check()?;
            entry.call(())
        })?;
        Ok(Self {
            lua,
            module,
            identity: Rc::new(()),
            next: Cell::new(1),
            watchdog,
            limits,
            frames: RefCell::default(),
        })
    }

    /// Grant a fixed, ordered selection of live owners in one world.
    pub fn scene(&self, world: &World, entities: &[Entity]) -> Result<Scene> {
        Scene::new(self, world, entities)
    }

    /// Call a module's factory with the scoped API and pass the entire row list to its callback.
    pub fn call(&self, name: &str, world: &mut World, scene: &mut Scene) -> Result<()> {
        self.watchdog.run(self.limits.timeout, || {
            scene.invoke(self, name, world, false)
        })
    }

    /// Prepare a callback once and invoke it for every granted row in order.
    pub fn each(&self, name: &str, world: &mut World, scene: &mut Scene) -> Result<()> {
        self.watchdog.run(self.limits.timeout, || {
            scene.invoke(self, name, world, true)
        })
    }

    /// Look up a module entry without invoking a metamethod.
    fn entry(&self, name: &str) -> Result<Function> {
        self.module.raw_get(name)
    }
}
