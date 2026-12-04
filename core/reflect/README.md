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
    only), `scope = "server|client|editor|mods"` (default every context), `opaque` (integer
    fields only), `default` or `default = path` and `tag(..)`;
  - variant: `hidden`, `scope` and `tag(..)`.

  Each flag appears once per item; `tag(..)` may repeat with distinct keys. `Schema::planned`
  returns the schema with its reference plan, variant aliases and annotations, each node with its
  Rust type path. `SchemaInfo::validate` checks hand-built tables; `range` and `opaque` see
  through options. `SchemaInfo::member_at(&path)` gives the annotations of the nearest member on
  a path. The engine stores the flags; script layers enforce them.
- A member absent from saved or constructed data takes its declared default (`default` uses the
  type's `Default`, a bound the derive adds for a generic member; `default = path` calls
  `path()`), else its type's `Reflect::missing`. `MemberInfo::default_value` holds the declared
  default as a `DynValue`.
- `Option<T>` saves a presence byte (0 empty, 1 present), then the payload. A saved `T` loads
  into `Option<T>`; a saved `Option<T>` loads into `T`, an empty one taking the member's absent
  value. Paths pass through options without a step. An empty option reads as `Value::None`;
  writing `Value::None` empties it, and writing a leaf into an empty one fills it.
- `DVec3` is a leaf of three `f64`. `WorldTransform` is a struct of `translation`, `rotation` and
  `scale`; its absent members take the identity's values.
- `FieldPath::new(schema, "stats.hp")` checks a path once; `steps()`, `kind()` and
  `inner_kind()` (the kind behind options) drive reads and writes of a live value. `text()` is
  the canonical text, the same for a parsed and a composed path. `field`, `index`, `key` and
  `variant_field` add one checked step. `MapKey::Entity` keys an entity-keyed map; it renders
  as `[entity(index,generation)]`, which no path text parses, so only `key` composes it.
- Lists, arrays and maps answer `Reflect::count` (not `len`, which would hide an array's own);
  maps answer `keys`, and lists and maps `list_remove`, `map_remove` and `clear` (arrays refuse;
  other values answer `None` or `false`). An `Option` forwards them to its payload. `keys` sorts
  by the keys' encoded bytes, the order `encode` writes, in O(n log n): `u32` key 256 encodes as
  `00 01 00 00` and comes before 1. Entity keys order by the encoded bytes of their slot
  identity (`index << 32 | generation`), so two worlds with equal histories order them equally;
  entities of two worlds in one slot order by world tag, the earlier world first. A save loaded
  into a world that already holds entities gets other slots, and its entity keys may order
  differently there.
- `DynValue` carries any reflected value by member and variant names. `DynValue::of(&value)`
  reads one, entity-keyed map entries in canonical key order, and `at_mut(&path)` selects the
  part a path names. `DynValue::from(leaf)` and `as_leaf(&kind, path)` convert between a `Value`
  leaf and a `DynValue`; `DynValue::from(&key)` gives a map key's value.
  `ValuePlan::new(&schema)` builds a value of that schema from a `DynValue` with `build`,
  members it leaves out taking their absent values, and reads any node with `read`. These APIs
  return a `DynError` that names the canonical path; `Kind::name` names the expected kind.
- `DynValue::Number`, a script number, converts into an integer only when it is integral and at
  most `MAX_EXACT_INTEGER` (2^53 - 1). `Value::as_f64` and `DynValue::as_f64` refuse a larger
  `u64`.
- `Encoder::new(bytes, ids)` writes values; `ids` gives each `Entity` its stable number.
  `Decoder::new(bytes, plan, ids, context)` reads them under a `DecodePlan` that maps a saved
  schema onto the current one by name. `Decoder::item` reads a nested value; `Decoder::member`
  reads a struct member or variant field and takes the given absent value where the input
  holds an empty option. A `DecodeContext` lends resources to codecs such as asset handles.
- `RuntimeSchema` and `ByteLayout` declare and check fixed-layout byte records; `ByteField`
  reads and writes one leaf, and `ByteLayout::read_value` and `write_value` read and write the
  `DynValue` a path selects, members a written value leaves out taking zero bytes.
  `ByteLayout::schema()` numbers nodes in preorder of the declaration, the numbering runtime
  annotations use.
- `EntityMapper` and `References` rebind entity fields during clones and transfers, visiting
  only the types that can reach an entity.

The ECS re-exports this API from `tessera_ecs::reflect` and adds component enrollment and
world-bound `FieldHandle`s; see the [ECS guide](../ecs/README.md).
