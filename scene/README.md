# scene

The world: placement, partitioning and streaming, terrain, foliage, prefabs, assets and the script
API, such as `world`, `world-partition`, `world-streaming`, `terrain`, `foliage`, `prefab`, `asset`
and `script-api`.

- **Depends on:** `servers/`, `platform/`, `core/`.
- **`unsafe`:** forbidden (`#![forbid(unsafe_code)]`).
- **Not here:** features built on the world (`modules/`).
- **Crates:**
  - [`asset`](asset/README.md) (`tessera-asset`): typed asset handles shared between worlds
    and saved by path.
  - [`world-streaming`](world-streaming/README.md) (`tessera-world-streaming`): simulation
    tiers for streamed content and the scene streaming benchmark.
  - [`script-api`](script-api/README.md) (`tessera-script-api`): Luau access to selected
    entities, fields, records and columns of a world.
