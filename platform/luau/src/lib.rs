//! Sandboxed Luau modules: one VM per module, a read-only standard library, a heap limit and a
//! wall-clock deadline on every host invocation. The host API over Tessera worlds is
//! `tessera-script-api`.

use mlua::chunk::ChunkMode;
use mlua::ffi;
use mlua::{Function, Lua, LuaOptions, Table};
use std::ffi::c_int;
use std::time::Duration;

mod deadline;
mod environment;

pub use mlua;
pub use mlua::{Error, Result};

/// Longest module source, in bytes. A smaller heap limit lowers it to the heap limit.
pub const MAX_SOURCE_BYTES: usize = 1 << 20;

/// Largest integer through which every integer is exact in a Luau number (an `f64`).
pub const MAX_EXACT_INTEGER: u64 = (1 << 53) - 1;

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

/// Invoke a function once per number of a validated range under the host's protected call.
///
/// # Safety
/// The private caller supplies a function, first number and count in argument slots 1–3.
/// Every number of the range fits exactly in a Luau number.
unsafe extern "C-unwind" fn call_numbers(state: *mut ffi::lua_State) -> c_int {
    // SAFETY: the VM owns this call frame. Each call consumes the two temporary slots.
    // Only numbers and the state pointer remain live if a guest or host callback raises.
    unsafe {
        let mut number = ffi::lua_tonumber(state, 2);
        let end = number + ffi::lua_tonumber(state, 3);
        while number < end {
            ffi::lua_pushvalue(state, 1);
            ffi::lua_pushnumber(state, number);
            ffi::lua_call(state, 1, 0);
            number += 1.0;
        }
    }
    0
}

/// One isolated module, with reusable state between its invocations.
pub struct Script {
    /// Private VM and its read-only standard library.
    lua: Lua,
    /// Named entry points returned by module evaluation.
    module: Table,
    /// Timer shared by every invocation path.
    watchdog: deadline::Watchdog,
    /// Budget restored on entry to the host API.
    limits: ScriptLimits,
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
                .set_name("module")
                .set_mode(ChunkMode::Binary)
                .into_function()?;
            watchdog.check()?;
            entry.call(())
        })?;
        Ok(Self {
            lua,
            module,
            watchdog,
            limits,
        })
    }

    /// The module's VM, for creating host values and reading its app data.
    pub fn vm(&self) -> &Lua {
        &self.lua
    }

    /// Look up a module entry without invoking a metamethod.
    pub fn entry(&self, name: &str) -> Result<Function> {
        self.module.raw_get(name)
    }

    /// The heap and deadline limits the module runs under.
    pub fn limits(&self) -> ScriptLimits {
        self.limits
    }

    /// Run one complete host invocation under the deadline. Nested runs keep the earlier one.
    pub fn run<T>(&self, action: impl FnOnce() -> Result<T>) -> Result<T> {
        self.watchdog.run(self.limits.timeout, action)
    }

    /// Call `function` with each number from `first` through `first + count - 1`, in order,
    /// stopping at the first error. Every number must be at most [`MAX_EXACT_INTEGER`]. The
    /// calls form one host invocation, or join the enclosing [`Script::run`].
    pub fn call_range(&self, function: &Function, first: u64, count: u64) -> Result<()> {
        if first
            .checked_add(count)
            .is_none_or(|end| end > MAX_EXACT_INTEGER + 1)
        {
            return Err(Error::runtime("call range exceeds exact Luau numbers"));
        }
        // SAFETY: this function stays host-private and receives only the validated range.
        let driver = unsafe { self.lua.create_c_function(call_numbers)? };
        self.run(|| driver.call((function, first as f64, count as f64)))
    }
}
