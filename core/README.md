# core

Foundations with no OS or GPU dependency, such as `ecs`, `reflect`, `math`, `containers`, `jobs`,
`log` and `serial`.

- **Depends on:** other `core/` crates and third-party crates. `ecs` uses `ecs-derive` at compile
  time.
- **`unsafe`:** allowed (ECS storage, containers); every `unsafe` block has a `// SAFETY:` comment.
- **Not here:** anything that calls the OS, a driver or a native library (`platform/`).
- **Crates:** `ecs` (`tessera-ecs`) owns entities, resources, component storage, change tracking
  and world transfers. It runs typed systems, deferred commands and frame events, and owns
  relationship indices, named hierarchies, prefab inheritance, field reflection and world files.
  It streams scene sections, resolves typed asset paths and supplies simulation tier policies.
  It records simulation frames, supports entity-level editor undo and reports storage usage.
  Its companion `ecs-derive` supplies the `Component` and `Reflect` derives.
  See the [ECS guide](ecs/README.md) for API and benchmark entry points.
