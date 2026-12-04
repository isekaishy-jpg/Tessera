//! Value operations by component id beside their typed twins: insertion, update, removal,
//! owned copies, presence, bundles, the managed flag and the order of their errors.

use super::{RuntimeField, RuntimeSchema, RuntimeType};
use std::fmt::Debug;
use std::sync::{Arc, Mutex};
use tessera_ecs::reflect::{DynError, DynValue, PathStep, Record};
use tessera_ecs::{
    Component, ComponentId, DynamicBundle, Entity, On, Prefab, Reflect, Relation, Shared, Storage,
    StorageError, Targets, Value, World,
};

/// A dense counter.
#[derive(Clone, Debug, PartialEq, Component, Reflect)]
struct Dense {
    n: u32,
}

/// A sparse counter.
#[derive(Clone, Debug, PartialEq, Component, Reflect)]
#[component(storage = "sparse")]
struct Sparse {
    n: u32,
}

/// A toggle tag.
#[derive(Clone, Component, Reflect)]
#[component(storage = "toggle")]
struct Marked;

/// A reflected component only its owning API may change.
#[derive(Clone, Reflect)]
struct Ledger(u32);

impl Component for Ledger {
    const MANAGED: bool = true;
}

/// A component holding an entity.
#[derive(Clone, Debug, PartialEq, Component, Reflect)]
struct Aim {
    at: Entity,
}

/// A table-shared zone.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Zone(u32);

/// A many-target relation.
struct Likes;

impl Relation for Likes {}

/// A counter component of either storage.
trait Counter: Component + Reflect + PartialEq + Debug {
    /// The counter holding `n`.
    fn new(n: u32) -> Self;
    /// The count.
    fn n(&self) -> u32;
}

impl Counter for Dense {
    fn new(n: u32) -> Self {
        Self { n }
    }

    fn n(&self) -> u32 {
        self.n
    }
}

impl Counter for Sparse {
    fn new(n: u32) -> Self {
        Self { n }
    }

    fn n(&self) -> u32 {
        self.n
    }
}

/// Observer events, removal hook values and removal log entries, in order.
type Seen = Arc<Mutex<Vec<String>>>;

/// A world reflecting `T` that records everything observable about it.
fn watched<T: Counter>() -> (World, ComponentId, Seen) {
    let mut w = World::new();
    let id = w.reflect::<T>().unwrap();
    w.track_added::<T>().unwrap();
    w.track_removed::<T>();
    let seen = Seen::default();
    for kind in [On::Add, On::Set, On::Remove] {
        let seen = Arc::clone(&seen);
        w.observe::<T>(kind, move |_, e| {
            seen.lock().unwrap().push(format!("{kind:?} {}", e.index()));
        });
    }
    let hook = Arc::clone(&seen);
    w.on_remove::<T>(move |e, v| {
        hook.lock()
            .unwrap()
            .push(format!("hook {} {}", e.index(), v.n()))
    });
    (w, id, seen)
}

/// The logical value of a counter.
fn count(n: u32) -> DynValue {
    DynValue::Struct(vec![("n".to_owned(), DynValue::U32(n))])
}

/// Everything a world shows about `T` on `e`, entities by slot.
fn state<T: Counter>(w: &World, e: Entity, seen: &Seen) -> String {
    let removed: Vec<u32> = w.removed::<T>().iter().map(|e| e.index()).collect();
    format!(
        "{:?} {:?} {:?} {:?} {removed:?}",
        w.get::<T>(e),
        w.changed_tick::<T>(e),
        w.added_tick::<T>(e),
        seen.lock().unwrap(),
    )
}

/// Run the same edits typed in one world and by id in another; both must show the same.
fn twin<T: Counter>() {
    let (mut typed, _, typed_seen) = watched::<T>();
    let (mut by_id, id, by_id_seen) = watched::<T>();
    let a = typed.spawn_empty();
    let b = by_id.spawn_empty();
    let same = |typed: &World, by_id: &World| {
        assert_eq!(
            state::<T>(typed, a, &typed_seen),
            state::<T>(by_id, b, &by_id_seen)
        );
    };
    typed.insert(a, T::new(1)).unwrap();
    by_id.insert_value(b, id, &count(1)).unwrap();
    same(&typed, &by_id);
    typed.begin_undo().unwrap();
    by_id.begin_undo().unwrap();
    for w in [&mut typed, &mut by_id] {
        w.advance_change_tick();
    }
    typed.insert(a, T::new(2)).unwrap();
    by_id.insert_value(b, id, &count(2)).unwrap();
    same(&typed, &by_id);
    for w in [&mut typed, &mut by_id] {
        w.advance_change_tick();
    }
    *typed.get_mut::<T>(a).unwrap() = T::new(3);
    let set = |v: &mut dyn Reflect| {
        v.child_mut(&PathStep::Field(0))
            .is_some_and(|n| n.assign(Value::U32(3)))
    };
    assert_eq!(by_id.update_id(b, id, set), Ok(true));
    same(&typed, &by_id);
    for w in [&mut typed, &mut by_id] {
        w.advance_change_tick();
    }
    assert_eq!(by_id.update_id(b, id, |_| false), Ok(false));
    same(&typed, &by_id);
    assert_eq!(
        by_id
            .get_id(b, id)
            .and_then(|v| v.child(&PathStep::Field(0))?.leaf()),
        Some(Value::U32(3))
    );
    typed.remove::<T>(a).unwrap();
    assert!(by_id.remove_id(b, id));
    assert!(!by_id.remove_id(b, id));
    same(&typed, &by_id);
    assert_eq!(typed.end_undo(), by_id.end_undo());
    typed.undo().unwrap();
    by_id.undo().unwrap();
    assert_eq!(by_id.get::<T>(b), Some(&T::new(1)));
    assert_eq!(typed.get::<T>(a), by_id.get::<T>(b));
}

#[test]
fn rust_components_by_id_equal_their_typed_twins() {
    twin::<Dense>();
    twin::<Sparse>();
}

/// A world declaring a two-member runtime record of `storage`.
fn records(storage: Storage) -> (World, ComponentId) {
    let mut w = World::new();
    let field = |name: &str, offset| RuntimeField {
        name: name.into(),
        offset,
        kind: RuntimeType::U32,
    };
    let schema = RuntimeSchema {
        size: 8,
        align: 4,
        root: RuntimeType::Struct(vec![field("hp", 0), field("max", 4)]),
    };
    let id = w.reflect_dynamic_in("Score", schema, storage).unwrap();
    (w, id)
}

#[test]
fn runtime_records_insert_and_remove_by_id_with_undo() {
    for storage in [Storage::Dense, Storage::Sparse] {
        let (mut w, id) = records(storage);
        let e = w.spawn_empty();
        let hp = DynValue::Struct(vec![("hp".to_owned(), DynValue::Number(7.0))]);
        w.insert_value(e, id, &hp).unwrap();
        let bytes = |w: &World| w.get_record(e, id).map(|r| r.bytes().to_vec());
        assert_eq!(bytes(&w), Some(vec![7, 0, 0, 0, 0, 0, 0, 0]));
        assert!(w.has_id(e, id));
        assert!(
            w.get_id(e, id).is_none(),
            "a record has no Rust value to borrow"
        );
        assert_eq!(
            w.update_id(e, id, |_| true),
            Err(StorageError::InvalidComponent(id))
        );
        w.begin_undo().unwrap();
        assert!(w.remove_id(e, id));
        assert!(!w.has_id(e, id) && bytes(&w).is_none());
        assert_eq!(w.end_undo(), Ok(1));
        w.undo().unwrap();
        assert_eq!(bytes(&w), Some(vec![7, 0, 0, 0, 0, 0, 0, 0]));
    }
}

#[test]
fn cloned_values_paste_again_and_stay_in_their_world() {
    let mut w = World::new();
    let dense = w.reflect::<Dense>().unwrap();
    let (mut rw, score) = records(Storage::Dense);
    let e = w.spawn((Dense { n: 4 },)).unwrap();
    let copy = w.clone_id(e, dense).unwrap();
    assert_eq!(copy.component(), dense);
    let leaf = copy
        .as_reflect()
        .unwrap()
        .child(&PathStep::Field(0))
        .unwrap();
    assert_eq!(leaf.leaf(), Some(Value::U32(4)));
    for _ in 0..2 {
        let f = w.spawn_empty();
        w.insert_id(f, copy.clone()).unwrap();
        assert_eq!(w.get::<Dense>(f), Some(&Dense { n: 4 }));
    }
    let r = rw.spawn_empty();
    let max = DynValue::Struct(vec![("max".to_owned(), DynValue::U32(9))]);
    rw.insert_value(r, score, &max).unwrap();
    let record = rw.clone_id(r, score).unwrap();
    assert!(record.as_reflect().is_none());
    let s = rw.spawn_empty();
    rw.insert_id(s, record.clone()).unwrap();
    assert_eq!(rw.get_record(s, score), rw.get_record(r, score));
    assert_eq!(
        record.as_record().map(Record::view),
        rw.get_record(r, score)
    );
    let mut play = w.clone_world().unwrap();
    let p = play.spawn_empty();
    assert_eq!(
        play.insert_id(p, copy),
        Err(StorageError::InvalidComponent(dense)),
        "a value of another world needs the remapping only moves and files own"
    );
}

#[test]
fn errors_follow_their_order() {
    let mut w = World::new();
    let dense = w.reflect::<Dense>().unwrap();
    let marked = w.reflect::<Marked>().unwrap();
    let ledger = w.reflect::<Ledger>().unwrap();
    let aim = w.reflect::<Aim>().unwrap();
    let mut other = World::new();
    let foreign = other.reflect::<Dense>().unwrap();
    let live = w.spawn_empty();
    let dead = w.spawn_empty();
    assert!(w.despawn(dead));
    let invalid = StorageError::InvalidComponent;
    assert_eq!(
        w.insert_value(dead, foreign, &count(1)),
        Err(invalid(foreign))
    );
    assert_eq!(
        w.insert_value(dead, marked, &DynValue::Struct(vec![])),
        Err(invalid(marked))
    );
    let prefab = w.register::<Prefab>();
    assert_eq!(
        w.insert_value(live, prefab, &count(1)),
        Err(invalid(prefab))
    );
    let managed = || StorageError::ManagedComponent(std::any::type_name::<Ledger>());
    assert_eq!(
        w.insert_value(dead, ledger, &DynValue::U32(1)),
        Err(managed())
    );
    assert_eq!(w.update_id(dead, ledger, |_| true), Err(managed()));
    assert_eq!(
        w.insert_value(dead, dense, &DynValue::Bool(true)),
        Err(StorageError::MissingEntity(dead))
    );
    assert_eq!(
        w.update_id(live, dense, |_| true),
        Err(StorageError::MissingComponent(live, dense))
    );
    assert!(matches!(
        w.insert_value(live, dense, &DynValue::Bool(true)),
        Err(StorageError::Value(DynError::WrongType { .. }))
    ));
    let at_dead = DynValue::Struct(vec![("at".to_owned(), DynValue::Entity(dead))]);
    assert!(matches!(
        w.insert_value(live, aim, &at_dead),
        Err(StorageError::Value(DynError::DeadEntity { .. }))
    ));
    assert!(!w.has_id(live, dense) && !w.has_id(live, aim));
    let mut bundle = DynamicBundle::new(&other);
    assert_eq!(
        bundle.push_value(&mut w, foreign, &DynValue::Bool(true)),
        Err(StorageError::ForeignBundle)
    );
    let mut bundle = DynamicBundle::new(&w);
    bundle.push_value(&mut w, dense, &count(1)).unwrap();
    assert_eq!(
        bundle.push_value(&mut w, dense, &DynValue::Bool(true)),
        Err(StorageError::DuplicateComponent(dense))
    );
}

#[test]
fn removal_by_id_refuses_unreflected_toggle_and_managed_components() {
    let mut w = World::new();
    let ledger = w.reflect::<Ledger>().unwrap();
    let marked = w.reflect::<Marked>().unwrap();
    let base = w.spawn_prefab((Dense { n: 1 },)).unwrap();
    let prefab = w.registry().find::<Prefab>().unwrap();
    assert!(!w.remove_id(base, prefab), "Prefab is not reflected");
    assert!(w.has_id(base, prefab));
    let tagged = w.spawn((Marked,)).unwrap();
    assert!(!w.remove_id(tagged, marked));
    assert!(w.has_id(tagged, marked));
    assert!(!w.remove_id(tagged, ledger));
    assert!(w.is_managed(ledger) && !w.is_managed(marked));
}

#[test]
fn the_managed_flag_follows_relations_into_other_worlds() {
    let mut w = World::new();
    let (a, b) = (w.spawn_empty(), w.spawn_empty());
    w.relate::<Likes>(a, b).unwrap();
    let targets = w.registry().find::<Targets<Likes>>().unwrap();
    assert!(w.is_managed(targets));
    let plain = w.reflect::<Dense>().unwrap();
    assert!(!w.is_managed(plain));
    let mut dest = World::new();
    dest.track_removed::<Targets<Likes>>();
    let registered = dest.registry().find::<Targets<Likes>>().unwrap();
    assert!(
        !dest.is_managed(registered),
        "registration alone holds no values"
    );
    w.move_to(&mut dest, &[a, b]).unwrap();
    assert!(dest.is_managed(registered));
    assert!(!dest.is_managed(targets), "an id of another world");
}

#[test]
fn has_id_covers_every_storage() {
    let mut w = World::new();
    let dense = w.reflect::<Dense>().unwrap();
    let sparse = w.reflect::<Sparse>().unwrap();
    let marked = w.reflect::<Marked>().unwrap();
    let (mut records_world, _) = records(Storage::Sparse);
    let e = w.spawn((Dense { n: 1 }, Sparse { n: 2 }, Marked)).unwrap();
    w.set_shared(e, Shared(Zone(3))).unwrap();
    let zone = w.registry().find::<Shared<Zone>>().unwrap();
    for id in [dense, sparse, marked, zone] {
        assert!(w.has_id(e, id));
    }
    let bare = w.spawn_empty();
    for id in [dense, sparse, marked, zone] {
        assert!(!w.has_id(bare, id));
    }
    assert!(w.despawn(e));
    assert!(!w.has_id(e, dense));
    let r = records_world.spawn_empty();
    assert!(!records_world.has_id(r, dense), "an id of another world");
}

#[test]
fn bundles_spawn_rust_components_and_records_from_values() {
    let (mut w, score) = records(Storage::Sparse);
    let dense = w.reflect::<Dense>().unwrap();
    let sparse = w.reflect::<Sparse>().unwrap();
    let mut bundle = DynamicBundle::new(&w);
    bundle.push_value(&mut w, dense, &count(5)).unwrap();
    bundle.push_value(&mut w, sparse, &count(6)).unwrap();
    let max = DynValue::Struct(vec![("max".to_owned(), DynValue::U32(8))]);
    bundle.push_value(&mut w, score, &max).unwrap();
    let e = w.spawn_dynamic(bundle).unwrap();
    assert_eq!(w.get::<Dense>(e), Some(&Dense { n: 5 }));
    assert_eq!(w.get::<Sparse>(e), Some(&Sparse { n: 6 }));
    assert_eq!(
        w.get_record(e, score).map(|r| r.bytes()),
        Some(&[0, 0, 0, 0, 8, 0, 0, 0][..])
    );
}
