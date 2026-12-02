# Tessera Luau

`tessera-luau` runs one sandboxed Luau VM per module. Building the vendored Luau runtime
requires a C++ compiler. The default `native` feature lets `Execution::NativeIfAvailable`
request native code generation on supported hosts. Use `Execution::Interpreter` to run
a module interpreted, or build with `--no-default-features` to omit the native backend.
Module table expressions and statement blocks both honor leading Luau compiler directives.

## Update a scene

Register the component with `world.reflect::<T>()?`. Create a script with
`Script::new(source, Execution::NativeIfAvailable, ScriptLimits::default())?`. Grant the
owners that a script may visit with `script.scene(&world, &entities)?`. Pass the scene to
`script.each("update", &mut world, &mut scene)?` for per-entity callbacks. This module adds
one point to a numeric field on each granted entity.

```luau
return {
    update = function(api)
        local score = api.field("Player", "score")
        local getScore, setScore = api.access(score)
        return function(row)
            setScore(row, getScore(row) + 1)
        end
    end
}
```

`Script::call` passes the entire read-only row array to the function returned by the factory.
Both entry points prepare the factory once per invocation. `api.get(row, field)` and
`api.set(row, field, value)` also work with a field chosen inside the loop. Keep a scene to
reuse its field IDs and full entity generations. Its row, component and field IDs belong to
one scene in one VM and world. All host callbacks expire when their invocation returns.

Use Luau vectors for `Vec3`, four ordered numbers for quaternions and strings for text or
enum names. Entity references must be inside the selection. Unsigned 64-bit values above
9,007,199,254,740,991 read as decimal strings. Decimal strings support the full `u64` range
on writes. Integer assignments check range and reject fractions.

## Declare a component

Initializer keys for `api.add` must be strings matching the declared field names.

```luau
local shield = api.component("Shield", {{"hp", "u32"}, {"active", "bool"}}, "sparse")
api.add(row, shield, {hp = 100, active = true})
```

A declaration takes ordered name/type pairs and a storage policy of `dense` or `sparse`.
Types are `bool`, `i32`, `u32`, `u64`, `f32`, `f64`, `vec3` and `quat`. Declarations and
their policies must agree with existing world definitions. Adding a record initializes
omitted fields to zero and checks all initializers before replacing the value. Subsequent
field writes use normal change tracking, persistence and editor undo. To access a literal
member named `hp.bonus[1]`, initialize it with `["hp.bonus[1]"] = 5` in the table and
bind it with `api.field("Health", '["hp.bonus[1]"]')`.

## Update buffers

Compile a field with `Field::<T>::new(&world, &handle)?` and a module function with
`script.kernel("move", &world)?`. A fixed native leaf and a little-endian `Pod` component
are required. Views expose a Lua-owned `data` buffer and byte `stride`, `offset` and `width`.
The function receives `(views, count)`. Luau arrays start at one and buffer offsets at zero.
Keep the kernel when a streamed section changes. Create a new scene on the same script and
world to update the newly selected owners with that kernel.

- `kernel.packed(&mut world, &scene, &[position.output()?, velocity.input()])?` copies each
  selected leaf in scene order. Source components must exist on all rows. Writable leaves
  must be disjoint. Neighbors of a selected field stay outside the buffer.
- In a typed query's `each_slices` callback, pass each physical group to
  `kernel.columns(&mut [position.column_mut(poses), velocity.column(speeds)])?`.
  Columns must come from one query group. Before refreshing any buffer, the kernel checks
  each field's registered world, that each slice holds its field's component, the row
  counts and that all slices name the same table rows. A whole-column grant exposes every
  byte of the component, including neighboring fields. A successful writable grant marks
  the participating rows as changed.
- For values outside ECS storage, pass `field.detached(&values)` or
  `field.detached_mut(&mut values)` to `kernel.buffers(&mut [...])?`. The kernel checks
  each field's registered world and the row counts. A successful call writes writable
  buffers back. Detached buffers never stamp change ticks.

Buffer writes reach ECS storage only after a successful kernel invocation. Input buffer edits
are discarded. Each physical group is a separate invocation. Ordinary scalar edits take
effect immediately. Buffers always have the exact granted length. A VM reuses up to eight
recent frames across its kernels, matching the kernel, field layout and row count. Optional
buffer payloads together use at most half the configured VM heap limit. Larger grants may
run without being cached. Under memory pressure the host releases optional frames and runs
the collector before retrying frame construction. Buffers retained by Luau code remain live
and count against the VM limit.

## Module capabilities and limits

Modules receive scalar conversions, assertions, iteration, protected calls and the
math, string, table, bit32, utf8, vector and buffer libraries. The os table provides
only clock, date, difftime and time. Library tables are read-only. Module globals
are private. The host supplies all source text and grants all ECS access.

Source text is limited to the smaller of 1 MiB and the configured VM heap allowance.
The default heap allowance is 64 MiB and applies to Luau allocations. Compilation
uses additional host memory. Compilation and module evaluation share one deadline.
Each `Script` owns one VM and one sleeping watchdog thread, joined when the script drops.
An outer call starts a deadline, 250 ms by default. Nested calls inherit the earlier
of their own deadline and the active deadline. Expiration remains visible until the
outer call exits, including inside protected Lua calls. Ordinary errors support
`pcall` and `xpcall`.

The VM checks for expiration at cooperative interrupt points. Synchronous native work
can delay the return to the host. Kernel calls time the script function. Preparing
views, gathering values and publishing the result are outside that interval.

## Verification

Run `cargo test -p tessera-luau` and `cargo test -p tessera-luau --no-default-features`.
Run `cargo bench -p tessera-luau --bench script` for checked movement on 100,000 entities.
The field and packed workloads visit every tenth owner. Whole-column updates cover all owners.
The benchmark validates all three axes, each untouched owner, each velocity and each pose's
rotation and scale after the complete sequence of updates.
