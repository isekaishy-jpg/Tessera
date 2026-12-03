# Tessera Luau

`tessera-luau` runs one sandboxed Luau VM per module. Building the vendored Luau runtime
requires a C++ compiler. The `native` feature, on by default, lets
`Execution::NativeIfAvailable` request native code generation on supported hosts. Use
`Execution::Interpreter` to run a module interpreted, or build with `--no-default-features` to
omit the native backend. Module table expressions and statement blocks both honor leading Luau
compiler directives.

The crate knows nothing of worlds. [`tessera-script-api`](../../scene/script-api/README.md)
builds scenes, field grants and kernels over Tessera worlds on top of it.

## Host interface

`Script::new(source, execution, limits)` compiles and evaluates a module that returns a table of
named functions. `entry(name)` looks one up, `vm()` lends the VM for creating host values and
keeping host state in its app data, and `limits()` returns the configured `ScriptLimits`.
`run(action)` performs one complete host invocation under the deadline.
`call_range(&function, first, count)` calls a function once per number of a range, in order,
stopping at the first error. Every number must be at most `MAX_EXACT_INTEGER`
(9,007,199,254,740,991), the largest range of integers a Luau number holds exactly.
`pub use mlua` gives hosts the matching `mlua` types.

## Module capabilities and limits

Modules receive scalar conversions, assertions, iteration, protected calls and the
math, string, table, bit32, utf8, vector and buffer libraries. The os table provides
only clock, date, difftime and time. Library tables are read-only. Module globals
are private. The host supplies all source text and every capability.

Source text is limited to the smaller of 1 MiB and the configured VM heap allowance.
The default heap allowance is 64 MiB and applies to Luau allocations. Compilation
uses additional host memory. Compilation and module evaluation share one deadline.
Each `Script` owns one VM and one sleeping watchdog thread, joined when the script drops.
An outer call starts a deadline, 250 ms by default. Nested calls inherit the earlier
of their own deadline and the active deadline. Expiration remains visible until the
outer call exits, including inside protected Lua calls. Ordinary errors support
`pcall` and `xpcall`.

The VM checks for expiration at cooperative interrupt points. Synchronous native work
can delay the return to the host.

## Verification

Run `cargo test -p tessera-luau` and `cargo test -p tessera-luau --no-default-features` for
the sandbox allowlist, source admission, deadlines, the heap limit and range calls. Both
configurations execute real Luau.
