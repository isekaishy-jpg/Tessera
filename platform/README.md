# platform

FFI and safe single-API wrappers over the OS, the GPU driver and native libraries, one crate per
API, such as `vk`, `window`, `input`, `fs`, `audio-device`, `box3d-sys` and `luau`.

- **Depends on:** `core/`.
- **`unsafe`:** allowed (FFI); every `unsafe` block has a `// SAFETY:` comment.
- **Not here:** engine services built on these APIs (`servers/`).
- **Crates:**
  - [`vk`](vk/README.md) (`tessera-vk`): the Vulkan bindings.
  - [`luau`](luau/README.md) (`tessera-luau`): sandboxed Luau modules under heap and deadline
    limits.
  - [`entropy`](entropy/README.md) (`tessera-entropy`): root seeds from the OS random source,
    the owner of `getrandom` (no other Tessera crate names it).
