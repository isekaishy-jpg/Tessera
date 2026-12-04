//! Runtime records with string, entity and enum leaves, dense and sparse: value operations,
//! field handles, clones, transfers, merges, files and undo.

use super::{RuntimeField, RuntimeSchema, RuntimeType};
use tessera_ecs::reflect::{DynError, DynValue, Record};
use tessera_ecs::{
    ComponentId, DynamicBundle, Entity, LoadOptions, Storage, StorageError, Value, World,
};

/// `Unit`: `hp` (u32 at 0), `mode` (enum at 4), `name` (string) and `target` (entity).
fn unit() -> RuntimeSchema {
    let field = |name: &str, offset, kind| RuntimeField {
        name: name.into(),
        offset,
        kind,
    };
    RuntimeSchema {
        size: 8,
        align: 4,
        root: RuntimeType::Struct(vec![
            field("hp", 0, RuntimeType::U32),
            field(
                "mode",
                4,
                RuntimeType::Enum(vec!["Idle".into(), "Run".into()]),
            ),
            field("name", 8, RuntimeType::String),
            field("target", 8, RuntimeType::Entity),
        ]),
    }
}

/// A world declaring `Unit` under `storage`.
fn world(storage: Storage) -> (World, ComponentId) {
    let mut w = World::new();
    let id = w.reflect_dynamic_in("Unit", unit(), storage).unwrap();
    (w, id)
}

/// A `Unit` value named `name` aimed at `target`.
fn unit_value(name: &str, target: Option<Entity>) -> DynValue {
    let mut members = vec![
        ("hp".to_owned(), DynValue::Number(3.0)),
        ("mode".to_owned(), DynValue::Enum("Run".into(), Vec::new())),
        ("name".to_owned(), DynValue::String(name.into())),
    ];
    if let Some(target) = target {
        members.push(("target".to_owned(), DynValue::Entity(target)));
    }
    DynValue::Struct(members)
}

/// The name and target `e`'s unit holds.
fn unit_of(w: &World, e: Entity) -> Option<(String, Option<Entity>)> {
    let id = w.reflected_component("Unit")?;
    let record = w.get_record(e, id)?;
    Some((record.strings()[0].to_string(), record.entities()[0]))
}

#[test]
fn every_leaf_kind_reads_writes_and_assigns() {
    for storage in [Storage::Dense, Storage::Sparse] {
        let (mut w, id) = world(storage);
        let (a, b) = (w.spawn_empty(), w.spawn_empty());
        w.insert_value(a, id, &unit_value("scout", Some(b)))
            .unwrap();
        let handle = |w: &World, path| w.path_handle(id, path).unwrap();
        let (name, mode, target) = (handle(&w, "name"), handle(&w, "mode"), handle(&w, "target"));
        assert_eq!(w.read(a, &handle(&w, "hp")), Some(Value::U32(3)));
        assert_eq!(w.read(a, &name), Some(Value::String("scout")));
        assert_eq!(w.read(a, &mode), Some(Value::Enum("Run")));
        assert_eq!(w.read(a, &target), Some(Value::Entity(b)));
        w.write(a, &name, Value::String("ranger")).unwrap();
        w.write(a, &mode, Value::Enum("Idle")).unwrap();
        assert!(w.write(a, &mode, Value::Enum("Fly")).is_err());
        w.write(a, &target, Value::None).unwrap();
        assert_eq!(unit_of(&w, a), Some(("ranger".into(), None)));
        let gone = w.spawn_empty();
        assert!(w.despawn(gone));
        assert!(matches!(
            w.write(a, &target, Value::Entity(gone)),
            Err(DynError::DeadEntity { .. })
        ));
        let root = handle(&w, "");
        w.assign_value(a, &root, &unit_value("guard", Some(a)))
            .unwrap();
        assert_eq!(
            w.read_value(a, &root).unwrap(),
            DynValue::Struct(vec![
                ("hp".into(), DynValue::U32(3)),
                ("mode".into(), DynValue::Enum("Run".into(), Vec::new())),
                ("name".into(), DynValue::String("guard".into())),
                ("target".into(), DynValue::Entity(a)),
            ])
        );
        let record = Record::new(vec![0; 8], ["direct".into()], [Some(a)]);
        w.insert_record(b, id, record).unwrap();
        assert_eq!(unit_of(&w, b), Some(("direct".into(), Some(a))));
        let short = Record::new(vec![0; 8], [], [None]);
        assert!(matches!(
            w.insert_record(b, id, short),
            Err(StorageError::Reflection(_))
        ));
    }
}

#[test]
fn entity_slots_remap_through_clones_moves_and_merges() {
    for storage in [Storage::Dense, Storage::Sparse] {
        let (mut w, id) = world(storage);
        let a = w.spawn_empty();
        let b = w.spawn_empty();
        w.insert_value(b, id, &unit_value("b", Some(a))).unwrap();
        let (ua, ub) = (w.uid(a).unwrap(), w.uid(b).unwrap());
        let mut copy = w.clone_world().unwrap();
        let (ca, cb) = (copy.resolve(ua).unwrap(), copy.resolve(ub).unwrap());
        assert_eq!(unit_of(&copy, cb), Some(("b".into(), Some(ca))));
        let copied = copy.reflected_component("Unit").unwrap();
        let name = copy.path_handle(copied, "name").unwrap();
        copy.write(cb, &name, Value::String("copy")).unwrap();
        assert_eq!(
            unit_of(&w, b),
            Some(("b".into(), Some(a))),
            "strings are deep"
        );
        let mut moved = World::new();
        let rows = w.move_to(&mut moved, &[b, a]).unwrap();
        assert_eq!(unit_of(&moved, rows[0]), Some(("b".into(), Some(rows[1]))));
        let mut play = World::new();
        play.merge(moved).unwrap();
        let (pa, pb) = (play.resolve(ua).unwrap(), play.resolve(ub).unwrap());
        assert_eq!(unit_of(&play, pb), Some(("b".into(), Some(pa))));
    }
}

#[test]
fn files_round_trip_records_and_resolve_their_entities() {
    for storage in [Storage::Dense, Storage::Sparse] {
        let (mut w, id) = world(storage);
        let a = w.spawn_empty();
        let b = w.spawn_empty();
        w.insert_value(b, id, &unit_value("b", Some(a))).unwrap();
        let (ua, ub) = (w.uid(a).unwrap(), w.uid(b).unwrap());
        let file = w.save().unwrap();
        let mut loaded = World::new();
        loaded.load(&file).unwrap();
        let (la, lb) = (loaded.resolve(ua).unwrap(), loaded.resolve(ub).unwrap());
        assert_eq!(unit_of(&loaded, lb), Some(("b".into(), Some(la))));
        assert_eq!(loaded.save().unwrap(), file);
        let fresh = LoadOptions {
            fresh_uids: true,
            ..Default::default()
        };
        let rows = loaded.load_with(&file, fresh).unwrap();
        let target = unit_of(&loaded, rows[1]).unwrap().1;
        assert_eq!(target, Some(rows[0]), "a fresh instance points at itself");
        let scene = w.save_scene(&[b]).unwrap();
        let worker_options = LoadOptions {
            keep_external: true,
            ..Default::default()
        };
        let mut worker = World::new();
        worker.load_with(&scene, worker_options).unwrap();
        assert!(w.despawn(b));
        w.merge(worker).unwrap();
        let merged = w.resolve(ub).unwrap();
        assert_eq!(unit_of(&w, merged), Some(("b".into(), Some(a))));
        assert!(w.despawn(merged));
        let row = w.load(&scene).unwrap()[0];
        assert_eq!(unit_of(&w, row), Some(("b".into(), Some(a))));
    }
}

#[test]
fn dead_entities_fail_saves_and_value_construction() {
    let (mut w, id) = world(Storage::Dense);
    let (a, gone) = (w.spawn_empty(), w.spawn_empty());
    w.insert_value(a, id, &unit_value("a", Some(gone))).unwrap();
    assert!(w.despawn(gone));
    let error = w.save().unwrap_err();
    assert!(error.0.contains("unresolved entity reference"), "{error}");
    assert!(matches!(
        w.insert_value(a, id, &unit_value("a", Some(gone))),
        Err(StorageError::Value(DynError::DeadEntity { .. }))
    ));
    let mut bundle = DynamicBundle::new(&w);
    assert!(matches!(
        bundle.push_value(&mut w, id, &unit_value("a", Some(gone))),
        Err(StorageError::Value(DynError::DeadEntity { .. }))
    ));
}

#[test]
fn stats_count_string_and_entity_slots() {
    let (mut w, id) = world(Storage::Dense);
    let (a, b) = (w.spawn_empty(), w.spawn_empty());
    for e in [a, b] {
        w.insert_value(e, id, &unit_value("unit", None)).unwrap();
    }
    let stats = w.stats();
    let unit = stats.components.iter().find(|c| c.component == id).unwrap();
    let row = 8 + size_of::<Box<str>>() + size_of::<Option<Entity>>();
    assert_eq!((unit.rows, unit.bytes), (2, 2 * row));
}

#[test]
fn undo_restores_a_string_edit() {
    for storage in [Storage::Dense, Storage::Sparse] {
        let (mut w, id) = world(storage);
        let a = w.spawn_empty();
        w.insert_value(a, id, &unit_value("before", None)).unwrap();
        let name = w.path_handle(id, "name").unwrap();
        w.begin_undo().unwrap();
        w.write(a, &name, Value::String("after")).unwrap();
        assert_eq!(w.end_undo().unwrap(), 1);
        assert!(w.undo().unwrap());
        assert_eq!(w.read(a, &name), Some(Value::String("before")));
        assert!(w.redo().unwrap());
        assert_eq!(w.read(a, &name), Some(Value::String("after")));
    }
}
