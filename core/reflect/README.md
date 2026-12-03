# Tessera reflect

`tessera-reflect` describes Rust values as logical schemas and moves them through a portable
codec, with no world or storage of its own. The ECS, asset handles and scripting share it, so a
type reflected once works in all of them, and a crate that only reads or writes reflected values
does not depend on the ECS.

- `Reflect` (trait and derive) describes a type as a `Schema` of named fields and variants,
  projects checked `FieldPath`s onto its values and encodes it in little-endian wire form.
  `#[reflect(name = "...")]` fixes a wire name; `#[reflect(bound = "...")]` replaces inferred
  generic bounds.
- Annotations sit beside the schema in a `SchemaInfo`, one `NodeInfo` per schema node, and never
  change `Schema` equality or save bytes. The derive collects `///` docs and these flags:
  - type: `script_name = "..."` (an ASCII identifier; the default is the type's ident, or no
    name when the ident is not ASCII) and `tag(key = "value", ...)`;
  - field: `read_only`, `hidden`, `min = ..` with `max = ..` (inclusive, finite, numeric fields
    only), `scope = "server|client|editor|mods"` (default every context), `opaque` and `tag(..)`;
  - variant: `hidden`, `scope` and `tag(..)`.

  Each flag appears once per item; `tag(..)` may repeat with distinct keys. `Schema::planned`
  returns the schema with its reference plan, variant aliases and annotations, each node with its
  Rust type path. `SchemaInfo::validate` checks hand-built tables. The engine stores the flags;
  script layers enforce them.
- `FieldPath::new(schema, "stats.hp")` checks a path once; `steps()` and `kind()` drive reads
  and writes of a live value.
- `Encoder::new(bytes, ids)` writes values; `ids` gives each `Entity` its stable number.
  `Decoder::new(bytes, plan, ids, context)` reads them under a `DecodePlan` that maps a saved
  schema onto the current one by name. A `DecodeContext` lends resources to codecs such as
  asset handles.
- `RuntimeSchema` and `ByteLayout` declare and check fixed-layout byte records; `ByteField`
  reads and writes one leaf. `ByteLayout::schema()` numbers nodes in preorder of the
  declaration, the numbering runtime annotations use.
- `EntityMapper` and `References` rebind entity fields during clones and transfers, visiting
  only the types that can reach an entity.

The ECS re-exports this API from `tessera_ecs::reflect` and adds component enrollment and
world-bound `FieldHandle`s; see the [ECS guide](../ecs/README.md).
