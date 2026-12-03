# Tessera assets

`tessera-asset` gives worlds typed asset handles that save by path. It lives in `scene/`
because asset references are world content, not part of the ECS: the ECS stores them as
ordinary components and knows nothing of registries or payloads.

Insert a clone of the same `Assets<A>` resource into every world that uses `Handle<A>` or
`WeakHandle<A>`. `assets.get(path)` acquires a strong handle and `handle.replace(value)`
installs a payload; `handle.value()` borrows the current revision. `handle.downgrade()` and
`assets.weak(path)` keep only the path, and `upgrade()` finds a live or reloaded slot.

Both handles are components and implement `Reflect`. Enroll them with
`world.persist::<Handle<A>>()` or use them as fields of a reflected type. Saving writes the
path; loading finds the slot in the destination world's `Assets<A>` resource, so a load fails
without one. The asset type itself needs no reflected schema.

Run `cargo test -p tessera-asset` for handle lifetimes, world-file round trips through a worker
merge and handle fields in reflected types.
