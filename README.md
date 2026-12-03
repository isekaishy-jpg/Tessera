# Tessera

A 3D game engine and editor in one tool, written in Rust with Vulkan rendering.

## Status

Alpha. The first engine crate is `platform/vk` (`tessera-vk`): Vulkan bindings generated from the
pinned Vulkan SDK (see `platform/vk/README.md`).

The [ECS](core/ecs/README.md) supports scheduling, streamed scenes, prefabs, persistence and
editor undo, over the schemas and codecs of [reflection](core/reflect/README.md).
[Asset handles](scene/asset/README.md) and [streaming tiers](scene/world-streaming/README.md)
build on it. The [script API](scene/script-api/README.md) runs [Luau](platform/luau/README.md)
modules against selected entities. The [headless ECS smoke test](tests/ecs-smoke/README.md)
exercises them together.

`core/ecs` owns portable world data and its persistence format. `platform/luau` owns the VM,
and `scene/script-api` the host interface that grants access to selected world data.

## Layout

One Cargo workspace. Each layer folder holds crates one level deep (`<layer>/<crate>/`), except the
nested role crates (see Rules), and a `README.md` with its rules. A crate depends only on its own
layer and the layers below it in this table:

| Layer | Holds |
|---|---|
| `apps/` | the programs: player, Editor, Studio, launcher |
| `authoring/` | the tool framework the Editor and Studio share |
| `pipeline/` | asset database, import, cooking, shader compilation |
| `modules/` | engine features: UI, animation, particles, networking |
| `scene/` | the world: placement, streaming, terrain, foliage, prefabs, assets, script API |
| `servers/` | engine services: rendering, physics, audio, navigation, text |
| `platform/` | FFI and single-API wrappers: Vulkan, windowing, input, files, native libraries |
| `core/` | foundations with no OS or GPU: ECS, reflection, math, containers, jobs |

Outside the chain:
- `tests/`: cross-crate system tests and on-hardware checks. It may depend on any layer; nothing
  depends on it.
- `thirdparty/`: pinned third-party sources with their records; its own workspace, never a member.
- `tools/`: internal tools (`wg`, `vkgen`, `qualify`), not tracked.

Cargo dependencies follow the workspace lockfile. For example, `platform/luau` builds the
Luau source supplied by its pinned `mlua` dependency. Source imported directly into
`thirdparty/` carries its own version, license and local patch record.

Rules:
- A feature's editor and pipeline halves are nested role crates (`modules/<feature>/authoring`,
  `modules/<feature>/pipeline`) and count as `authoring/` and `pipeline/`.
- `apps/player` never reaches `authoring/`, `pipeline/` or a role crate. `apps/editor` and
  `apps/studio` never depend on each other.
- `unsafe` only in `core/`, `platform/` and in `tests/` crates that drive their unsafe APIs; crates
  in `servers/` and above use `#![forbid(unsafe_code)]`.
- wg checks these rules, ownership of third-party crates and workspace hygiene at the commit
  gate. The rules are data in `[workspace.metadata.tessera]` in `Cargo.toml`; change them there.

The workspace manifest sets the lint levels for local builds. wg runs Clippy with
`-D warnings` at the commit gate.

Adding a crate:
- Folder `<layer>/<name>/`, package `tessera-<name>`, library `tessera_<name>`. Folder names are
  unique across layers, except a role crate's: its folder is its role
  (`modules/<feature>/authoring`), its package `tessera-<feature>-<role>` and its library
  `tessera_<feature>_<role>`.
- Add the layer's `"<layer>/*"` glob to `members` in `Cargo.toml` with its first crate. A glob over
  a missing folder, or one matching a sub-folder without a `Cargo.toml`, breaks every Cargo command.
  Role crates get explicit globs (`"modules/*/authoring"`).
- List the crate once in `[workspace.dependencies]`; dependents write `<package>.workspace = true`.

## Version

See `VERSION`: `MAJOR.MINOR.SPRINT` plus a postfix (`a` alpha, `b` beta, `rc` release candidate, `s`
stable) and a build counter.
