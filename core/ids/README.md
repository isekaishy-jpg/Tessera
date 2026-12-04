# Tessera IDs

`tessera-ids` holds the identity types every crate that names an entity shares: `Entity` (one
incarnation of a slot in its world), `WorldId` (the world that issued it) and `Uid` (a stable
identity independent of world and slot). It has no dependencies, so reflection, scripting and
the ECS can name entities without depending on each other.

`Entity::new(world, index, generation)` builds a handle and `world()`, `index()` and
`generation()` read it. A forged handle is harmless: a world checks the world tag and
generation on every lookup. `WorldId::issue()` draws a new process-wide tag; tags order by
issue. `Uid::new(raw)` returns `None` for zero and `get()` returns the number.
