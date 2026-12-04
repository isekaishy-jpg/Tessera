//! Collection edits through field handles: borrowed nodes, tracked updates, list and map
//! insertion, their refusals, and entity-keyed maps.

use super::{RuntimeField, RuntimeSchema, RuntimeType};
use std::collections::HashMap;
use tessera_ecs::reflect::{DynError, DynValue, EntityMapper, MapKey, ReflectError};
use tessera_ecs::{Component, ComponentId, Entity, Reflect, StorageError, Value, World};

/// A component with lists, a map, a fixed array, an entity-keyed map and two options.
#[derive(Clone, Debug, PartialEq, Component, Reflect)]
struct Pack {
    items: Vec<u32>,
    counts: HashMap<String, u32>,
    slots: [u32; 2],
    threat: HashMap<Entity, u32>,
    route: Vec<Entity>,
    spare: Option<Vec<u32>>,
    tally: Option<HashMap<String, u32>>,
}

/// A world with one pack, the world's first entity.
fn world() -> (World, ComponentId, Entity) {
    let mut w = World::new();
    let id = w.reflect::<Pack>().unwrap();
    let e = w
        .spawn((Pack {
            items: vec![1, 2],
            counts: [("coin".to_owned(), 5)].into(),
            slots: [7, 8],
            threat: HashMap::new(),
            route: Vec::new(),
            spare: None,
            tally: None,
        },))
        .unwrap();
    (w, id, e)
}

#[test]
fn node_edits_stamp_the_row_and_undo() {
    let (mut w, id, e) = world();
    let handle = |w: &World, path| w.path_handle(id, path).unwrap();
    let (items, counts) = (handle(&w, "items"), handle(&w, "counts"));
    assert_eq!(w.read_at(e, &items).and_then(Reflect::count), Some(2));
    assert_eq!(
        w.read_at(e, &counts).and_then(Reflect::keys),
        Some(vec![MapKey::String("coin".to_owned())])
    );
    let before = w.get::<Pack>(e).unwrap().clone();
    w.begin_undo().unwrap();
    w.advance_change_tick();
    w.list_insert(e, &items, 1, &DynValue::Number(9.0)).unwrap();
    assert_eq!(w.get::<Pack>(e).unwrap().items, [1, 9, 2]);
    assert_eq!(w.changed_tick::<Pack>(e), Some(w.change_tick()));
    w.list_insert(e, &items, 3, &DynValue::U32(4)).unwrap();
    let gem = MapKey::String("gem".to_owned());
    w.map_insert(e, &counts, &gem, &DynValue::U32(3)).unwrap();
    w.map_insert(e, &counts, &gem, &DynValue::U32(6)).unwrap();
    assert_eq!(w.get::<Pack>(e).unwrap().counts["gem"], 6);
    w.advance_change_tick();
    assert_eq!(w.update_at(e, &items, |v| v.list_remove(0)), Ok(true));
    assert_eq!(w.update_at(e, &counts, |v| v.map_remove(&gem)), Ok(true));
    assert_eq!(w.changed_tick::<Pack>(e), Some(w.change_tick()));
    assert_eq!(w.get::<Pack>(e).unwrap().items, [9, 2, 4]);
    assert_eq!(w.update_at(e, &counts, Reflect::clear), Ok(true));
    assert_eq!(w.end_undo(), Ok(1));
    w.undo().unwrap();
    assert_eq!(w.get::<Pack>(e), Some(&before));
}

#[test]
fn refused_edits_change_neither_value_nor_tick() {
    let (mut w, id, e) = world();
    let handle = |w: &World, path| w.path_handle(id, path).unwrap();
    let (items, counts, slots) = (
        handle(&w, "items"),
        handle(&w, "counts"),
        handle(&w, "slots"),
    );
    let before = w.get::<Pack>(e).unwrap().clone();
    w.advance_change_tick();
    let stamp = w.changed_tick::<Pack>(e);
    let value = |result: Result<(), StorageError>| match result {
        Err(StorageError::Value(error)) => error,
        other => panic!("expected a value error, got {other:?}"),
    };
    assert!(matches!(
        value(w.list_insert(e, &items, 0, &DynValue::Bool(true))),
        DynError::WrongType { .. }
    ));
    assert_eq!(
        value(w.list_insert(e, &items, 3, &DynValue::U32(1))),
        DynError::OutOfRange {
            path: "items[3]".to_owned()
        }
    );
    assert!(matches!(
        value(w.list_insert(e, &slots, 0, &DynValue::U32(1))),
        DynError::Length { expected: 2, .. }
    ));
    assert!(matches!(
        value(w.map_insert(e, &counts, &MapKey::U32(1), &DynValue::U32(1))),
        DynError::WrongType { .. }
    ));
    assert_eq!(w.update_at(e, &items, |_| false), Ok(false));
    let inner = handle(&w, "spare").index(0).unwrap();
    let unavailable = |path: &str| {
        StorageError::Value(DynError::Unavailable {
            path: path.to_owned(),
        })
    };
    assert_eq!(
        w.update_at(e, &inner, |_| true),
        Err(unavailable("spare[0]")),
        "a path through an empty option selects nothing"
    );
    assert_eq!(
        w.list_insert(e, &handle(&w, "spare"), 0, &DynValue::U32(1)),
        Err(unavailable("spare"))
    );
    let gem = MapKey::String("gem".to_owned());
    assert_eq!(
        w.map_insert(e, &handle(&w, "tally"), &gem, &DynValue::U32(1)),
        Err(unavailable("tally")),
        "an empty optional map is refused, not built"
    );
    assert_eq!(w.changed_tick::<Pack>(e), stamp);
    assert_eq!(w.get::<Pack>(e), Some(&before));
    let bare = w.spawn_empty();
    assert_eq!(
        w.update_at(bare, &items, |_| true),
        Err(StorageError::MissingComponent(bare, id))
    );
}

#[test]
fn runtime_record_handles_are_refused_by_node_edits() {
    let mut w = World::new();
    let schema = RuntimeSchema {
        size: 8,
        align: 4,
        root: RuntimeType::Struct(vec![RuntimeField {
            name: "levels".into(),
            offset: 0,
            kind: RuntimeType::Array(Box::new(RuntimeType::U32), 2),
        }]),
    };
    let id = w.reflect_dynamic("Levels", schema).unwrap();
    let e = w.spawn_empty();
    w.insert_value(e, id, &DynValue::Struct(Vec::new()))
        .unwrap();
    let levels = w.path_handle(id, "levels").unwrap();
    assert!(w.read_at(e, &levels).is_none());
    assert_eq!(
        w.update_at(e, &levels, |_| true),
        Err(StorageError::InvalidComponent(id))
    );
    assert_eq!(
        w.list_insert(e, &levels, 0, &DynValue::U32(1)),
        Err(StorageError::InvalidComponent(id))
    );
}

#[test]
fn entity_keyed_maps_edit_and_read_through_composed_handles() {
    let (mut w, id, e) = world();
    let threat = w.path_handle(id, "threat").unwrap();
    let (a, b) = (w.spawn_empty(), w.spawn_empty());
    for (target, weight) in [(b, 2), (a, 1)] {
        w.map_insert(e, &threat, &MapKey::Entity(target), &DynValue::U32(weight))
            .unwrap();
    }
    let on_b = threat.key(MapKey::Entity(b)).unwrap();
    assert_eq!(w.read(e, &on_b), Some(Value::U32(2)));
    w.write(e, &on_b, Value::U32(5)).unwrap();
    assert_eq!(
        w.read_value(e, &threat).unwrap(),
        DynValue::Map(vec![
            (DynValue::Entity(a), DynValue::U32(1)),
            (DynValue::Entity(b), DynValue::U32(5)),
        ])
    );
    assert_eq!(
        w.read_at(e, &threat).and_then(Reflect::keys),
        Some(vec![MapKey::Entity(a), MapKey::Entity(b)])
    );
    let route = w.path_handle(id, "route").unwrap();
    w.list_insert(e, &route, 0, &DynValue::Entity(b)).unwrap();
    assert!(w.despawn(b));
    assert!(matches!(
        w.map_insert(e, &threat, &MapKey::Entity(b), &DynValue::U32(3)),
        Err(StorageError::Value(DynError::DeadEntity { .. }))
    ));
    assert!(matches!(
        w.list_insert(e, &route, 1, &DynValue::Entity(b)),
        Err(StorageError::Value(DynError::DeadEntity { .. }))
    ));
    // Entries and elements naming the despawned entity do not block adding live ones.
    let c = w.spawn_empty();
    w.map_insert(e, &threat, &MapKey::Entity(c), &DynValue::U32(4))
        .unwrap();
    w.list_insert(e, &route, 1, &DynValue::Entity(c)).unwrap();
    let pack = w.get::<Pack>(e).unwrap();
    assert_eq!((pack.threat[&b], pack.threat[&c]), (5, 4));
    assert_eq!(pack.route, [b, c]);
    let mut copy = pack.clone();
    assert_eq!(
        EntityMapper::apply(&mut copy, &|_| a),
        Err(ReflectError("remapped map keys collide".into())),
        "remapping still refuses two keys that become one"
    );
}

#[test]
fn entities_of_two_worlds_in_one_slot_read_and_edit() {
    let (mut w, id, e) = world();
    let stranger = World::new().spawn_empty();
    assert_eq!(
        (stranger.index(), stranger.generation()),
        (e.index(), e.generation())
    );
    w.get_mut::<Pack>(e)
        .unwrap()
        .threat
        .extend([(stranger, 2), (e, 1)]);
    let threat = w.path_handle(id, "threat").unwrap();
    assert_eq!(
        w.read_value(e, &threat).unwrap(),
        DynValue::Map(vec![
            (DynValue::Entity(e), DynValue::U32(1)),
            (DynValue::Entity(stranger), DynValue::U32(2)),
        ]),
        "one slot identity orders by world, the earlier world first"
    );
    assert_eq!(
        w.read_at(e, &threat).and_then(Reflect::keys),
        Some(vec![MapKey::Entity(e), MapKey::Entity(stranger)])
    );
    let other = w.spawn_empty();
    w.map_insert(e, &threat, &MapKey::Entity(other), &DynValue::U32(3))
        .unwrap();
    let items = w.path_handle(id, "items").unwrap();
    w.list_insert(e, &items, 0, &DynValue::U32(0)).unwrap();
    let pack = w.get::<Pack>(e).unwrap();
    assert_eq!(pack.threat.len(), 3);
    assert_eq!(pack.items, [0, 1, 2]);
}
