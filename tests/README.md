# tests

Cross-crate system tests, benches and on-hardware checks.

- **Depends on:** anything. Nothing depends on `tests/`.
- **`unsafe`:** allowed where a test drives the unsafe APIs of `core/` or `platform/`; every
  `unsafe` block has a `// SAFETY:` comment.
- **Not here:** a crate's own tests (they stay in that crate's `tests/`).
- **Crates:**
  - [`vk-smoke`](vk-smoke/README.md) (`tessera-vk-smoke`): exercises the Vulkan driver under the
    validation layer.
  - [`ecs-smoke`](ecs-smoke/README.md) (`tessera-ecs-smoke`): exercises a streamed ECS prefab,
    scheduled updates, Luau edits, undo and file reload.
  - [`random-gpu`](random-gpu/README.md) (`tessera-random-gpu`): checks the `tessera-random`
    Slang mirror against the CPU crate on the GPU, word for word.
