# core

Foundations with no OS or GPU dependency, such as `ecs`, `reflect`, `math`, `containers`, `jobs`,
`log` and `serial`.

- **Depends on:** other `core/` crates and third-party crates. A crate depends on the lowest
  crate that supplies what it needs; `ecs` and `reflect` use their macro crates at compile time.
- **`unsafe`:** allowed (ECS storage, containers); every `unsafe` block has a `// SAFETY:` comment.
- **Not here:** anything that calls the OS, a driver or a native library (`platform/`).
- **Floats:** `clippy.toml` here denies the `std` float methods whose results vary by platform
  (`sin`, `powf`, `mul_add` and the rest). Call `tessera_math::libm` instead (see
  [`math`](math/README.md), Determinism).
- **Crates:**
  - [`ids`](ids/README.md) (`tessera-ids`): `Entity`, `WorldId` and `Uid`, the identities every
    crate that names an entity shares.
  - [`math`](math/README.md) (`tessera-math`): deterministic scalar vectors, quaternions,
    matrices, transforms, geometry, curves, quantization and colour, and the workspace's
    `bytemuck` and `libm` re-exports.
  - [`random`](random/README.md) (`tessera-random`): keyed, counter-based randomness: Philox
    streams, key derivation, unbiased ranges, weighted picks, keyed bags, versioned seeds and
    the Slang mirror of its core functions.
  - [`reflect`](reflect/README.md) (`tessera-reflect`): schemas, annotations (docs, script names,
    member flags and tags), checked field paths and portable codecs for reflected values, and
    runtime record layouts with string, entity and enum leaves and their conversion by name.
    [`reflect-macros`](reflect-macros/README.md) supplies its `Reflect` derive.
  - [`ecs`](ecs/README.md) (`tessera-ecs`): entities, resources, component storage, change
    tracking and world transfers. It runs typed systems, deferred commands and frame events,
    and owns relationship indices, named hierarchies, prefab inheritance, component reflection
    with its catalogue of schemas and annotations, value operations by component id, runtime
    records with their redeclaration and retirement, reflected resources and event channels,
    and world files. It streams scene sections, records simulation frames, supports entity-level
    editor undo and reports storage usage.
    [`ecs-macros`](ecs-macros/README.md) supplies its `Component` derive.
  - [`bench`](bench/README.md) (`tessera-bench`): release benchmark reporting, the medians and
    `qualify|` records every bench target prints. Bench targets use it as a dev-dependency.
