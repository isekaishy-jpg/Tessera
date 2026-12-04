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
- `RuntimeSchema` declares a runtime record: scalars at explicit byte offsets, `Enum` leaves
  (a `u32` variant index) and `String` and `Entity` leaves, which take no fixed bytes and own
  one string or entity slot each, flattened through arrays. `RuntimeType::leaf_layout` gives a
  leaf's natural size and alignment. `RecordLayout::new` compiles a declaration and refuses a
  struct member or array element that holds no byte and no slot (an empty struct, an array of
  no elements, or one built only of these; the root alone may hold nothing), more than
  `MAX_RUNTIME_SLOTS` slots, and more than 2^24 flattened nodes (each struct, array and leaf
  once per element of every array around it), so every walk over a record stays proportional to
  its bytes and slots; `string_slots` and `entity_slots` count the slots. A `Record` holds
  the fixed bytes and the slots; `RecordRef` and `RecordMut` borrow one, and `RecordMut::swap`
  exchanges two. `check` checks a record against the layout, `zeroed` and `template` give the record
  of absent values, without and with declared defaults. `leaf` compiles a `RecordLeaf`; `read_leaf`
  and `write_leaf` read and write any leaf, an enum by variant name and an entity slot as
  `Value::Entity` or `Value::None`. `read_value` and `write_value` read and write the `DynValue` a
  path selects; members a written value leaves out take their declared default, else zero, an empty
  string, no entity or the first variant. `RecordLayout::schema()` numbers nodes in preorder of the
  declaration, an entity leaf as an option node and its entity node; runtime annotations use this
  numbering.
- `ConvertPlan::new(from, to, defaults)` converts records between two layouts of one
  declaration by member name: the same kind copies, `f32`, `i32` and `u32` widen to `f64` and
  `u32` to `u64`, enum variants map by name, members and array elements only one side has are
  added (taking their declared default) or dropped, and any other change of kind is
  `DynError::Lossy`. `report()` lists the kept, widened, added and dropped paths over the
  declaration, once each: `[]` stands for every element two arrays share and `[a..b]` for
  the elements only one array has, so `items[].hp` and `items[3..4]`. A plan keeps these paths
  as steps over the declaration and renders them only in `report()` and `dropped()`, which
  renders each dropped path as it is taken. A plan holds one move per kept leaf of the
  declaration and repeats an array's moves at each shared element. `ConvertPlan::migrating`
  lists lossy leaves as dropped instead, for a caller that converts them itself.
- Members, variants and variant fields match by name through an index built with each
  `RecordLayout` and `ValuePlan`, so writing a value costs one lookup per given member.
- `EntityMapper` and `References` rebind entity fields during clones and transfers, visiting
  only the types that can reach an entity.

The ECS re-exports this API from `tessera_ecs::reflect` and adds component enrollment and
world-bound `FieldHandle`s; see the [ECS guide](../ecs/README.md).
