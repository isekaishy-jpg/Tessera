# Tessera reflect

`tessera-reflect` describes Rust values as logical schemas and moves them through a portable
codec, with no world or storage of its own. The ECS, asset handles and scripting share it, so a
type reflected once works in all of them, and a crate that only reads or writes reflected values
does not depend on the ECS.

- `Reflect` (trait and derive) describes a type as a `Schema` of named fields and variants,
  projects checked `FieldPath`s onto its values and encodes it in little-endian wire form.
  `#[reflect(name = "...")]` fixes a wire name; `#[reflect(bound = "...")]` replaces inferred
  generic bounds.
- `FieldPath::new(schema, "stats.hp")` checks a path once; `steps()` and `kind()` drive reads
  and writes of a live value.
- `Encoder::new(bytes, ids)` writes values; `ids` gives each `Entity` its stable number.
  `Decoder::new(bytes, plan, ids, context)` reads them under a `DecodePlan` that maps a saved
  schema onto the current one by name. A `DecodeContext` lends resources to codecs such as
  asset handles.
- `RuntimeSchema` and `ByteLayout` declare and check fixed-layout byte records; `ByteField`
  reads and writes one leaf.
- `EntityMapper` and `References` rebind entity fields during clones and transfers, visiting
  only the types that can reach an entity.

The ECS re-exports this API from `tessera_ecs::reflect` and adds component enrollment and
world-bound `FieldHandle`s; see the [ECS guide](../ecs/README.md).
