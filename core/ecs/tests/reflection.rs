//! Public field operations and transactional file compatibility.
#[path = "boundaries/reflect_contracts.rs"]
mod contracts;
#[path = "boundaries/runtime_storage.rs"]
mod runtime_storage;
use std::collections::{BTreeMap, HashMap};
use tessera_ecs::{ChildOf, Component, Entity, On, Reflect, Value, World};

#[derive(Clone, Reflect, Debug, PartialEq)]
enum Action<T> {
    Idle,
    Follow { target: Entity, weight: T },
}
#[derive(Clone, Component, Reflect)]
#[component(reflect)]
#[reflect(name = "test.Actor")]
struct Actor {
    name: String,
    action: Action<f32>,
    route: Vec<Entity>,
    inventory: HashMap<String, [u32; 2]>,
}
#[derive(Clone, Component, Reflect)]
#[component(storage = "sparse", reflect)]
#[reflect(name = "test.Actor")]
struct Updated {
    inventory: BTreeMap<String, [u32; 3]>,
    action: NewAction,
    name: String,
    active: bool,
}
#[derive(Clone, Reflect)]
enum NewAction {
    Follow {
        weight: f32,
        target: Entity,
        extra: String,
    },
    Idle,
}
#[derive(Clone, Reflect)]
struct Selection(Entity);
#[derive(Clone, Component, Reflect)]
#[component(storage = "toggle", reflect)]
struct Selected;
#[test]
fn checked_paths_and_import_publish_final_handles() {
    let mut source = World::new();
    source.persist::<Actor>().unwrap();
    source.persist_resource::<Selection>().unwrap();
    source.persist::<Selected>().unwrap();
    let root = source.spawn_empty();
    let actor = source
        .spawn((
            Actor {
                name: "hero".into(),
                action: Action::Follow {
                    target: root,
                    weight: 2.,
                },
                route: vec![root],
                inventory: [("gem".to_owned(), [3, 5])].into(),
            },
            Selected,
        ))
        .unwrap();
    source.relate::<ChildOf>(actor, root).unwrap();
    source.set_name(root, "team").unwrap();
    source.set_name(actor, "hero").unwrap();
    source.insert_clone_resource(Selection(actor));
    let id = source.reflected_component("test.Actor").unwrap();
    let weight = source.path_handle(id, "action.Follow.weight").unwrap();
    assert_eq!(source.read(actor, &weight), Some(Value::F32(2.)));
    let stamp = source.changed_tick::<Actor>(actor);
    source.advance_tick();
    assert!(source.write(actor, &weight, Value::Bool(false)).is_err());
    assert_eq!(source.changed_tick::<Actor>(actor), stamp);
    source.write(actor, &weight, Value::F32(4.)).unwrap();
    assert_eq!(source.changed_tick::<Actor>(actor), Some(source.tick()));
    let slot = source.path_handle(id, "inventory[\"gem\"][1]").unwrap();
    assert_eq!(source.read(actor, &slot), Some(Value::U32(5)));
    let bytes = source.save().unwrap();
    assert_eq!(source.clone_world().unwrap().save().unwrap(), bytes);
    let mut restored = World::new();
    restored.persist::<Actor>().unwrap();
    restored.persist::<Selected>().unwrap();
    restored.persist_resource::<Selection>().unwrap();
    restored.observe::<Actor>(On::Add, |world, e| {
        assert_eq!(world.resource::<Selection>().unwrap().0, e);
        assert_eq!(world.lookup_path("team/hero"), Some(e));
        assert_eq!(
            world.target::<ChildOf>(e),
            Some(world.get::<Actor>(e).unwrap().route[0])
        );
    });
    restored.load(&bytes).unwrap();
    let new = restored.resolve(source.uid(actor).unwrap()).unwrap();
    assert_ne!(new, actor);
    assert_eq!(restored.read(new, &weight), None);
    assert!(restored.get::<Selected>(new).is_some());
    assert_eq!(restored.save().unwrap(), bytes);
    assert!(restored.load(&bytes).is_err());
}
#[test]
fn incompatible_storage_rejects_before_publication() {
    let mut source = World::new();
    source.persist::<Actor>().unwrap();
    source
        .spawn((Actor {
            name: String::new(),
            action: Action::Idle,
            route: vec![],
            inventory: HashMap::new(),
        },))
        .unwrap();
    let bytes = source.save().unwrap();
    let mut dest = World::new();
    dest.persist::<Updated>().unwrap();
    let old = dest.spawn_empty();
    let before = dest.counters();
    assert!(dest.load(&bytes).is_err());
    assert!(dest.contains(old));
    assert_eq!(before, dest.counters());
}

#[derive(Clone, Component, Reflect)]
#[component(reflect)]
#[reflect(name = "test.Actor")]
struct Evolved {
    active: bool,
    action: NewAction,
    inventory: BTreeMap<String, [u32; 3]>,
    name: String,
}

#[test]
fn evolved_fields_variants_and_fixed_arrays_use_wire_names() {
    let mut w = World::new();
    w.persist::<Actor>().unwrap();
    let root = w.spawn_empty();
    let old = w
        .spawn((Actor {
            name: "Alice".into(),
            action: Action::Follow {
                target: root,
                weight: 1.25,
            },
            route: vec![root],
            inventory: [("coin".into(), [4, 8])].into(),
        },))
        .unwrap();
    let mut changed = World::new();
    changed.persist::<Evolved>().unwrap();
    changed.load(&w.save().unwrap()).unwrap();
    let e = changed.resolve(w.uid(old).unwrap()).unwrap();
    let v = changed.get::<Evolved>(e).unwrap();
    assert!(!v.active);
    assert_eq!(v.inventory["coin"], [4, 8, 0]);
    assert_eq!(v.name, "Alice");
    let NewAction::Follow {
        target,
        weight,
        extra,
    } = &v.action
    else {
        panic!("wrong variant")
    };
    assert_eq!(changed.uid(*target), w.uid(root));
    assert_eq!(*weight, 1.25);
    assert!(extra.is_empty());
}

#[test]
fn runtime_schema_is_checked_on_write_move_and_load() {
    use tessera_ecs::DynamicBundle;
    use tessera_ecs::reflect::{RuntimeField, RuntimeSchema, RuntimeType};
    let field = |name: &str, offset, kind| RuntimeField {
        name: name.into(),
        offset,
        kind,
    };
    let spec = RuntimeSchema {
        size: 16,
        align: 4,
        root: RuntimeType::Struct(vec![
            field("active", 0, RuntimeType::Bool),
            field(
                "levels",
                4,
                RuntimeType::Array(Box::new(RuntimeType::U32), 3),
            ),
        ]),
    };
    let mut w = World::new();
    let id = w.reflect_dynamic("ScriptStats", spec.clone()).unwrap();
    let mut b = DynamicBundle::new(&w);
    let mut data = [0xff; 16];
    assert!(b.push_bytes(&mut w, id, &data).is_err());
    data[0] = 1;
    b.push_bytes(&mut w, id, &data).unwrap();
    let e = w.spawn_dynamic(b).unwrap();
    let field = w.path_handle(id, "levels[2]").unwrap();
    w.write(e, &field, Value::U32(105)).unwrap();
    let bytes = w.save().unwrap();
    let mut loaded = World::new();
    let [new] = loaded.load(&bytes).unwrap()[..] else {
        panic!("one row")
    };
    let new_id = loaded.reflected_component("ScriptStats").unwrap();
    let field = loaded.path_handle(new_id, "levels[2]").unwrap();
    assert_eq!(loaded.read(new, &field), Some(Value::U32(105)));
    assert_eq!(loaded.get_bytes(new, new_id).unwrap()[1..4], [0; 3]);
    assert_eq!(bytes, loaded.save().unwrap());
    let mut moved = World::new();
    let moved_row = w.move_to(&mut moved, &[e]).unwrap()[0];
    let moved_id = moved.reflected_component("ScriptStats").unwrap();
    let field = moved.path_handle(moved_id, "levels[2]").unwrap();
    assert_eq!(moved.read(moved_row, &field), Some(Value::U32(105)));
    let mut rejected = World::new();
    assert!(rejected.load(&bytes[..bytes.len() - 1]).is_err());
    assert!(rejected.reflected_component("ScriptStats").is_none());
    let invalid = RuntimeSchema { size: 3, ..spec };
    assert!(rejected.reflect_dynamic("bad", invalid).is_err());
}

#[test]
fn recursive_containers_and_generic_tuple_structs_have_finite_schemas() {
    #[derive(Clone, Reflect)]
    struct Tree {
        label: String,
        branches: Vec<Tree>,
    }
    #[derive(Clone, Reflect, Component)]
    #[component(reflect)]
    struct Wrapper<T>(T)
    where
        T: Clone;
    let mut w = World::new();
    w.persist::<Wrapper<Tree>>().unwrap();
    let root = w
        .spawn((Wrapper(Tree {
            label: "root".into(),
            branches: vec![Tree {
                label: "leaf".into(),
                branches: vec![],
            }],
        }),))
        .unwrap();
    let id = w.registry().find::<Wrapper<Tree>>().unwrap();
    let path = w.path_handle(id, "0.branches[0].label").unwrap();
    assert_eq!(w.read(root, &path), Some(Value::String("leaf")));
    let mut dest = World::new();
    dest.persist::<Wrapper<Tree>>().unwrap();
    let imported = dest.load(&w.save().unwrap()).unwrap()[0];
    assert_eq!(
        dest.get::<Wrapper<Tree>>(imported).unwrap().0.branches[0].label,
        "leaf"
    );
}

#[derive(Clone, Reflect, Component)]
#[component(storage = "sparse", reflect)]
struct Settings {
    count: i32,
    serial: u64,
    distance: f64,
    orientation: tessera_ecs::Quat,
    position: tessera_ecs::Vec3,
    flags: BTreeMap<u32, bool>,
    mode: Action<u32>,
}

#[test]
fn sparse_fields_follow_rows_and_refuse_invalid_or_stale_writes() {
    let mut w = World::new();
    w.persist::<Settings>().unwrap();
    let e = w
        .spawn((Settings {
            count: -2,
            serial: u64::MAX,
            distance: 0.75,
            orientation: tessera_ecs::Quat::default(),
            position: tessera_ecs::Vec3([1., 2., 3.]),
            flags: [(2, true)].into(),
            mode: Action::Idle,
        },))
        .unwrap();
    let id = w.registry().find::<Settings>().unwrap();
    let expected = [
        ("count", Value::I32(-2)),
        ("serial", Value::U64(u64::MAX)),
        ("distance", Value::F64(0.75)),
        ("position", Value::Vec3([1., 2., 3.])),
        ("orientation", Value::Quat([0., 0., 0., 1.])),
        ("flags[2]", Value::Bool(true)),
        ("mode", Value::Enum("Idle")),
    ];
    let bytes = w.save().unwrap();
    let mut dest = World::new();
    dest.persist::<Settings>().unwrap();
    let row = dest.load(&bytes).unwrap()[0];
    for (path, value) in expected {
        let handle = w.path_handle(id, path).unwrap();
        assert_eq!(w.read(e, &handle), Some(value));
        w.write(e, &handle, value).unwrap();
        let dest_id = dest.registry().find::<Settings>().unwrap();
        assert_eq!(
            dest.read(row, &dest.path_handle(dest_id, path).unwrap()),
            Some(value)
        );
    }
    let absent = w.path_handle(id, "mode.Follow.target").unwrap();
    assert_eq!(w.read(e, &absent), None);
    let path = w.path_handle(id, "count").unwrap();
    w.insert(e, tessera_ecs::Disabled).unwrap();
    w.trim_tables(0);
    assert_eq!(w.read(e, &path), Some(Value::I32(-2)));
    assert!(w.despawn(e));
    assert!(w.read(e, &path).is_none());
    assert!(w.write(e, &path, Value::I32(1)).is_err());
}

#[test]
fn graph_policies_prefab_inheritance_and_custom_edges_round_trip_after_transfer() {
    use tessera_ecs::{InstanceOf, Prefab, Relation};
    struct Friends;
    impl Relation for Friends {
        const SYMMETRIC: bool = true;
    }
    #[derive(Clone, Component, Reflect)]
    struct Armor(u32);
    let mut w = World::new();
    w.persist_relation::<Friends>().unwrap();
    w.persist::<Armor>().unwrap();
    let base = w.spawn_prefab((Armor(27),)).unwrap();
    let instance = w.instantiate(base).unwrap();
    let peer = w.spawn_empty();
    w.relate::<Friends>(instance, peer).unwrap();
    let mut moved = World::new();
    let m = w.move_to(&mut moved, &[base, instance, peer]).unwrap();
    let mut dest = World::new();
    dest.persist::<Armor>().unwrap();
    dest.persist_relation::<Friends>().unwrap();
    dest.load(&moved.save().unwrap()).unwrap();
    let [base, instance, peer] =
        [m[0], m[1], m[2]].map(|e| dest.resolve(moved.uid(e).unwrap()).unwrap());
    assert!(dest.get::<Prefab>(base).is_some());
    assert_eq!(dest.target::<InstanceOf>(instance), Some(base));
    assert_eq!(dest.get_inherited::<Armor>(instance).unwrap().0, 27);
    assert_eq!(dest.target::<Friends>(instance), Some(peer));
    assert_eq!(dest.target::<Friends>(peer), Some(instance));
}

#[test]
fn a_destinations_reflection_enrollment_invalidates_cached_moves() {
    #[derive(Clone, Component, Reflect)]
    struct SelfLink(Vec<Entity>);
    let mut source = World::new();
    let mut dest = World::new();
    let mut transfer = |dest: &mut World| {
        let row = source.spawn_empty();
        source.insert(row, SelfLink(vec![row])).unwrap();
        source.move_to(dest, &[row]).unwrap()[0]
    };
    transfer(&mut dest);
    dest.reflect::<SelfLink>().unwrap();
    for _ in 0..3 {
        let moved = transfer(&mut dest);
        assert_eq!(dest.get::<SelfLink>(moved).unwrap().0, [moved]);
    }
}

#[test]
fn zero_width_sequence_elements_round_trip_and_invalid_keys_fail_at_binding() {
    #[derive(Clone, Reflect)]
    struct Marker;
    #[derive(Clone, Component, Reflect)]
    struct Board {
        tokens: Vec<Marker>,
        names: BTreeMap<i32, String>,
    }
    let mut w = World::new();
    w.persist::<Board>().unwrap();
    let n = if cfg!(miri) { 20 } else { 80_000 };
    let root = w
        .spawn((Board {
            tokens: vec![Marker; n],
            names: [(-1, "before".into())].into(),
        },))
        .unwrap();
    let id = w.registry().find::<Board>().unwrap();
    assert!(w.path_handle(id, "names[invalid]").is_err());
    let path = w.path_handle(id, "names[-1]").unwrap();
    w.write(root, &path, Value::String("after")).unwrap();
    let mut dest = World::new();
    dest.persist::<Board>().unwrap();
    let row = dest.load(&w.save().unwrap()).unwrap()[0];
    let board = dest.get::<Board>(row).unwrap();
    assert_eq!(board.tokens.len(), n);
    assert_eq!(board.names[&-1], "after");
}

#[test]
#[cfg(not(miri))] // The exact frame boundary is also checked directly under both Miri models.
fn runtime_schema_headers_use_the_same_limit_on_save_and_load() {
    use tessera_ecs::reflect::{RuntimeField, RuntimeSchema, RuntimeType};
    let mut world = World::new();
    let schema = RuntimeSchema {
        size: 1,
        align: 1,
        root: RuntimeType::Struct(vec![RuntimeField {
            name: "x".repeat(1 << 20),
            offset: 0,
            kind: RuntimeType::Bool,
        }]),
    };
    world.reflect_dynamic("large", schema).unwrap();
    assert!(world.save().is_err());
}
