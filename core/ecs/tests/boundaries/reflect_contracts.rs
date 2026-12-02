//! Generic payloads, wire selectors and selective entity traversal.
// Exercise legal generic names that previously captured generated names.
#![allow(non_upper_case_globals)]
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, DefaultHasher};
use tessera_ecs::reflect::{Decoder, Encoder, EntityMapper, Kind, SchemaBuilder};
use tessera_ecs::{
    Assets, CloneError, Component, Entity, EntityRemapper, Handle, Reflect, ReflectError, Schema,
    Value, World,
};

#[derive(Reflect)]
struct Index<K> {
    selected: K,
    entries: HashMap<K, u32>,
}
#[derive(Reflect)]
struct AssetList<A> {
    meshes: Vec<Handle<A>>,
}
#[derive(Clone, Reflect)]
struct Branch<T> {
    payload: T,
    children: Vec<Twig<T>>,
}
#[derive(Clone, Reflect)]
struct Twig<T> {
    parents: Vec<Branch<T>>,
}

#[test]
fn nested_maps_and_recursive_keys_supply_independent_bounds() {
    use std::collections::BTreeMap;
    use std::hash::BuildHasherDefault;

    #[derive(Reflect)]
    struct Nested<K> {
        selected: K,
        entries: Vec<HashMap<K, Vec<u32>>>,
    }
    #[derive(Reflect)]
    struct Trie<K> {
        children: BTreeMap<K, Self>,
    }
    #[derive(Reflect)]
    struct Hashed<K, S> {
        children: Vec<HashMap<K, Self, S>>,
    }
    #[derive(Reflect)]
    struct Tree<T> {
        datum: T,
        links: Vec<BTreeMap<u32, Link<T>>>,
    }
    #[derive(Reflect)]
    struct Link<T> {
        parents: Vec<Tree<T>>,
    }
    type Edges<K, V> = BTreeMap<K, V>;
    #[derive(Reflect)]
    #[reflect(bound = "K: Reflect + Ord")]
    struct Aliased<K> {
        children: Edges<K, Self>,
    }
    for schema in [
        Schema::of::<Nested<u32>>(),
        Schema::of::<Trie<String>>(),
        Schema::of::<Hashed<u32, BuildHasherDefault<DefaultHasher>>>(),
        Schema::of::<Tree<u32>>(),
        Schema::of::<Aliased<u32>>(),
    ] {
        schema.validate().unwrap();
    }
}

#[test]
#[allow(non_camel_case_types)]
fn raw_variant_names_load_old_scenes_and_preserve_explicit_labels() {
    #[derive(Clone, Component, Reflect)]
    #[reflect(name = "test.raw")]
    enum Legacy {
        #[reflect(name = "r#type")]
        Old { r#match: u32 },
    }
    #[derive(Clone, Component, Reflect)]
    #[reflect(name = "test.raw")]
    enum Current {
        r#type {
            r#match: u32,
        },
        #[reflect(name = "r#kept")]
        Kept,
    }
    #[derive(Clone, Component, Reflect)]
    #[reflect(name = "test.raw")]
    enum Exact {
        r#type,
        #[reflect(name = "r#type")]
        Explicit {
            r#match: u32,
        },
    }
    let mut old = World::new();
    old.persist::<Legacy>().unwrap();
    let e = old.spawn((Legacy::Old { r#match: 37 },)).unwrap();
    let bytes = old.save_scene(&[e]).unwrap();

    let mut world = World::new();
    world.persist::<Current>().unwrap();
    let e = world.load(&bytes).unwrap()[0];
    let id = world.reflected_component("test.raw").unwrap();
    let field = world.path_handle(id, "type.match").unwrap();
    assert_eq!(world.read(e, &field), Some(Value::U32(37)));
    let variant = world.path_handle(id, "").unwrap();
    assert_eq!(world.read(e, &variant), Some(Value::Enum("type")));
    world.write(e, &variant, Value::Enum("r#kept")).unwrap();
    assert_eq!(world.read(e, &variant), Some(Value::Enum("r#kept")));

    let mut exact = World::new();
    exact.persist::<Exact>().unwrap();
    let e = exact.load(&bytes).unwrap()[0];
    assert!(matches!(
        exact.get::<Exact>(e),
        Some(Exact::Explicit { r#match: 37 })
    ));
}

#[test]
#[allow(clippy::builtin_type_shadow, non_camel_case_types)]
fn wrapper_fields_and_recursive_generic_payloads_determine_schema_bounds() {
    #[derive(Reflect)]
    #[reflect(name = "test.Primitives")]
    enum Names<usize, bool, str> {
        First(usize),
        Second(bool),
        Third(str),
    }
    Schema::of::<Names<u32, f32, String>>().validate().unwrap();
    trait Data {
        type Item;
    }
    impl Data for u32 {
        type Item = String;
    }
    #[derive(Reflect)]
    struct Projected<T: Data> {
        owner: T,
        values: Vec<T::Item>,
    }
    Schema::of::<Projected<u32>>().validate().unwrap();
    struct Mesh;
    let meshes = Assets::<Mesh>::default();
    let list = AssetList {
        meshes: vec![meshes.get("hero")],
    };
    assert_eq!(list.meshes[0].path(), "hero");
    Schema::of::<AssetList<Mesh>>().validate().unwrap();
    Schema::of::<Index<u32>>().validate().unwrap();
    Schema::of::<Branch<u32>>().validate().unwrap();
}

#[derive(Clone, Component, Reflect)]
#[component(reflect)]
#[reflect(name = "test.quoted.Config")]
struct Config<const rest: usize, const __tessera_field_0: usize> {
    #[reflect(name = "point.x")]
    value: [u32; rest],
    point: Point,
    state: State<__tessera_field_0>,
}
#[derive(Clone, Reflect)]
struct Point {
    x: u32,
}
#[derive(Clone, Reflect)]
enum State<const path: usize> {
    #[reflect(name = "active.λ")]
    Active {
        #[reflect(name = "x]\"\\")]
        value: [u32; path],
    },
    Idle,
}

#[test]
fn quoted_names_and_const_parameters_survive_access_and_persistence() {
    type Data = Config<2, 1>;
    let mut w = World::new();
    w.persist::<Data>().unwrap();
    let id = w.reflected_component("test.quoted.Config").unwrap();
    let row = w
        .spawn((Data {
            value: [3, 4],
            point: Point { x: 8 },
            state: State::Active { value: [5] },
        },))
        .unwrap();
    let root = w.path_handle(id, r#"["point.x"][1]"#).unwrap();
    let flat = w.path_handle(id, "point.x").unwrap();
    assert_eq!(w.read(row, &flat), Some(Value::U32(8)));
    let path = r#"state["active.λ"]["x]\"\\"][0]"#;
    let nested = w.path_handle(id, path).unwrap();
    assert_eq!(w.native_field::<Data>(&root).unwrap().size, 4);
    w.write(row, &root, Value::U32(13)).unwrap();
    w.write(row, &nested, Value::U32(15)).unwrap();
    for invalid in [r#"["state.value""#, r#"state.["active.λ"]"#, r#"["bad\q"]"#] {
        assert!(w.path_handle(id, invalid).is_err());
    }
    let mut dest = World::new();
    dest.persist::<Data>().unwrap();
    let id = dest.reflected_component("test.quoted.Config").unwrap();
    let row = dest.load(&w.save().unwrap()).unwrap()[0];
    assert_eq!(dest.get::<Data>(row).unwrap().value, [3, 13]);
    let nested = dest.path_handle(id, path).unwrap();
    assert_eq!(dest.read(row, &nested), Some(Value::U32(15)));
    let state = dest.path_handle(id, "state").unwrap();
    dest.write(row, &state, Value::Enum("Idle")).unwrap();
    assert_eq!(dest.read(row, &nested), None);
}

thread_local! { static HASHES: Cell<usize> = const { Cell::new(0) }; }
#[derive(Clone, Default)]
struct CountHashes;
impl BuildHasher for CountHashes {
    type Hasher = DefaultHasher;
    fn build_hasher(&self) -> DefaultHasher {
        HASHES.with(|calls| calls.set(calls.get() + 1));
        DefaultHasher::new()
    }
}
#[derive(Clone, Component, Reflect)]
#[component(reflect)]
struct Maps {
    numbers: HashMap<u32, u32, CountHashes>,
    targets: HashMap<u32, Entity, CountHashes>,
    owners: HashMap<Entity, Vec<Entity>>,
    recursive: Branch<Entity>,
}
#[test]
fn transfer_skips_scalar_maps_and_updates_values_without_hashing_scalar_keys() {
    let mut src = World::new();
    let mut dest = World::new();
    let owner = src.spawn_empty();
    let row = src
        .spawn((Maps {
            numbers: (0..64).map(|n| (n, n)).collect(),
            targets: [(7, owner)].into_iter().collect(),
            owners: [(owner, vec![owner])].into(),
            recursive: Branch {
                payload: owner,
                children: vec![Twig {
                    parents: vec![Branch {
                        payload: owner,
                        children: vec![],
                    }],
                }],
            },
        },))
        .unwrap();
    assert!(HASHES.with(|calls| calls.replace(0)) > 0);
    let moved = src.move_to(&mut dest, &[owner, row]).unwrap();
    assert_eq!(HASHES.with(Cell::get), 0);
    let maps = dest.get::<Maps>(moved[1]).unwrap();
    assert_eq!(maps.numbers[&63], 63);
    assert_eq!(maps.targets[&7], moved[0]);
    assert_eq!(maps.recursive.children[0].parents[0].payload, moved[0]);
    assert_eq!(maps.owners[&moved[0]], [moved[0]]);
}

#[test]
fn shared_keys_reuse_the_registration_plan_in_snapshots_and_transfers() {
    use tessera_ecs::Shared;
    use tessera_ecs::reflect::Result;
    thread_local! { static BUILDS: Cell<usize> = const { Cell::new(0) }; }
    #[derive(Clone, Hash, PartialEq, Eq)]
    struct Counted(Entity);
    impl Reflect for Counted {
        fn describe(_: &mut SchemaBuilder) -> Kind {
            BUILDS.with(|n| n.set(n.get() + 1));
            Kind::Entity
        }
        fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
            self.0.encode(out)
        }
        fn decode(input: &mut Decoder<'_, '_>, plan: usize) -> Result<Self> {
            Entity::decode(input, plan).map(Self)
        }
        fn remap(&mut self, map: &dyn Fn(Entity) -> Entity) -> Result<()> {
            self.0 = map(self.0);
            Ok(())
        }
    }
    #[derive(Clone, Hash, PartialEq, Eq, Reflect)]
    struct Key(Counted);
    let mut src = World::new();
    src.persist_shared::<Key>().unwrap();
    let row = src.spawn_empty();
    src.set_shared(row, Shared(Key(Counted(row)))).unwrap();
    let uid = src.uid(row).unwrap();
    let mut dest = World::new();
    let snapshot = src.clone_world().unwrap();
    let moved = src.move_to(&mut dest, &[row]).unwrap()[0];
    for (world, e) in [(&snapshot, snapshot.resolve(uid).unwrap()), (&dest, moved)] {
        let Shared(Key(Counted(target))) = world.shared::<Key>(e).unwrap();
        assert_eq!(*target, e);
    }
    assert_eq!(BUILDS.with(Cell::get), 1);
}

/// Error every remap collision reports.
fn collide() -> ReflectError {
    ReflectError("remapped map keys collide".into())
}

/// Entity-keyed hash map whose remapper sends every key to the first one.
#[derive(Clone, Reflect)]
struct HashKeys(HashMap<Entity, u32>);
impl Component for HashKeys {
    const REMAP: Option<EntityRemapper<Self>> = Some(|keys, map| {
        let anchor = *keys.0.keys().next().unwrap();
        EntityMapper::apply(&mut keys.0, &|_| map(anchor))
    });
}

/// An entity key with a total order, so it can key a `BTreeMap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Keyed(Entity);
impl Ord for Keyed {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        format!("{:?}", self.0).cmp(&format!("{:?}", other.0))
    }
}
impl PartialOrd for Keyed {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Reflect for Keyed {
    fn describe(_: &mut SchemaBuilder) -> Kind {
        Kind::Entity
    }
    fn encode(&self, out: &mut Encoder<'_>) -> tessera_ecs::reflect::Result<()> {
        self.0.encode(out)
    }
    fn decode(input: &mut Decoder<'_, '_>, plan: usize) -> tessera_ecs::reflect::Result<Self> {
        Entity::decode(input, plan).map(Self)
    }
    fn remap(&mut self, map: &dyn Fn(Entity) -> Entity) -> tessera_ecs::reflect::Result<()> {
        self.0 = map(self.0);
        Ok(())
    }
}

/// Ordered map counterpart of `HashKeys`.
#[derive(Clone, Reflect)]
struct TreeKeys(BTreeMap<Keyed, u32>);
impl Component for TreeKeys {
    const REMAP: Option<EntityRemapper<Self>> = Some(|keys, map| {
        let anchor = keys.0.keys().next().unwrap().0;
        EntityMapper::apply(&mut keys.0, &|_| map(anchor))
    });
}

#[test]
fn colliding_map_keys_fail_the_clone_and_keep_every_source_entry() {
    let mut hashed = World::new();
    let (a, b) = (hashed.spawn_empty(), hashed.spawn_empty());
    let row = hashed.spawn((HashKeys([(a, 1), (b, 2)].into()),)).unwrap();
    assert_eq!(
        hashed.clone_world().err(),
        Some(CloneError::Remap(collide()))
    );
    assert_eq!(
        hashed.get::<HashKeys>(row).unwrap().0,
        [(a, 1), (b, 2)].into()
    );

    let mut ordered = World::new();
    let (a, b) = (ordered.spawn_empty(), ordered.spawn_empty());
    let keys: BTreeMap<_, _> = [(Keyed(a), 1), (Keyed(b), 2)].into();
    let row = ordered.spawn((TreeKeys(keys.clone()),)).unwrap();
    assert_eq!(
        ordered.clone_world().err(),
        Some(CloneError::Remap(collide()))
    );
    assert_eq!(ordered.get::<TreeKeys>(row).unwrap().0, keys);
}

#[test]
fn derived_structs_and_enum_variants_propagate_a_key_collision() {
    #[derive(Reflect)]
    struct Holder {
        label: u32,
        keys: HashMap<Entity, u32>,
    }
    #[derive(Reflect)]
    enum Choice {
        Empty,
        Held(HashMap<Entity, u32>),
    }
    let mut world = World::new();
    let (a, b) = (world.spawn_empty(), world.spawn_empty());
    let mut holder = Holder {
        label: 7,
        keys: [(a, 1), (b, 2)].into(),
    };
    assert_eq!(EntityMapper::apply(&mut holder, &|_| a), Err(collide()));
    assert_eq!(holder.label, 7);
    let mut held = Choice::Held([(a, 1), (b, 2)].into());
    assert_eq!(EntityMapper::apply(&mut held, &|_| a), Err(collide()));
    let mut empty = Choice::Empty;
    assert_eq!(EntityMapper::apply(&mut empty, &|_| a), Ok(()));
    let mut distinct = Choice::Held([(a, 1), (b, 2)].into());
    assert_eq!(EntityMapper::apply(&mut distinct, &|e| e), Ok(()));
    let Choice::Held(keys) = distinct else {
        panic!("variant changed")
    };
    assert_eq!(keys, [(a, 1), (b, 2)].into());
}

#[test]
fn shared_values_that_remap_to_one_value_fail_the_clone() {
    use tessera_ecs::Shared;
    thread_local! { static ANCHOR: Cell<Option<Entity>> = const { Cell::new(None) }; }
    #[derive(Clone, Debug, Hash, PartialEq, Eq)]
    struct Pinned(Entity);
    impl Reflect for Pinned {
        fn describe(_: &mut SchemaBuilder) -> Kind {
            Kind::Entity
        }
        fn encode(&self, out: &mut Encoder<'_>) -> tessera_ecs::reflect::Result<()> {
            self.0.encode(out)
        }
        fn decode(input: &mut Decoder<'_, '_>, plan: usize) -> tessera_ecs::reflect::Result<Self> {
            Entity::decode(input, plan).map(Self)
        }
        fn remap(&mut self, map: &dyn Fn(Entity) -> Entity) -> tessera_ecs::reflect::Result<()> {
            self.0 = map(ANCHOR.get().unwrap());
            Ok(())
        }
    }
    let mut src = World::new();
    src.persist_shared::<Pinned>().unwrap();
    let (a, b) = (src.spawn_empty(), src.spawn_empty());
    ANCHOR.set(Some(a));
    src.set_shared(a, Shared(Pinned(a))).unwrap();
    src.set_shared(b, Shared(Pinned(b))).unwrap();
    assert_eq!(
        src.clone_world().err(),
        Some(CloneError::Remap(ReflectError(
            "remapped shared values collide".into()
        )))
    );
    assert_eq!(src.shared::<Pinned>(b), Some(&Shared(Pinned(b))));
}
