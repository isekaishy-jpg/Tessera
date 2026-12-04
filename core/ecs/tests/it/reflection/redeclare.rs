//! Redeclaring, converting and retiring runtime records: stale handles and `rebind`, every copy
//! of the rows converted or none, imports across layouts, and retirement with revival.

use super::{RuntimeField, RuntimeSchema, RuntimeType};
use std::borrow::Cow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use tessera_ecs::reflect::{
    DynError, DynValue, MemberInfo, NodeInfo, RecordMut, RecordRef, SchemaInfo,
};
use tessera_ecs::{
    Component, ComponentId, DynamicBundle, Entity, LoadOptions, Reflect, Storage, StorageError,
    Value, World,
};

/// A field of `kind` named `name` at byte `offset`.
fn field(name: &str, offset: usize, kind: RuntimeType) -> RuntimeField {
    RuntimeField {
        name: name.into(),
        offset,
        kind,
    }
}

/// The first `Stats`: `hp` (u32), `speed` (f32) and `name` (string).
fn v1() -> RuntimeSchema {
    RuntimeSchema {
        size: 8,
        align: 4,
        root: RuntimeType::Struct(vec![
            field("hp", 0, RuntimeType::U32),
            field("speed", 4, RuntimeType::F32),
            field("name", 8, RuntimeType::String),
        ]),
    }
}

/// `Stats` widened: `hp` (u64), `speed` (f64), `name`, and an added `max` (u32).
fn v2() -> RuntimeSchema {
    RuntimeSchema {
        size: 24,
        align: 8,
        root: RuntimeType::Struct(vec![
            field("hp", 0, RuntimeType::U64),
            field("speed", 8, RuntimeType::F64),
            field("name", 16, RuntimeType::String),
            field("max", 16, RuntimeType::U32),
        ]),
    }
}

/// `Stats` without `speed`, `hp` widened.
fn v3() -> RuntimeSchema {
    RuntimeSchema {
        size: 8,
        align: 8,
        root: RuntimeType::Struct(vec![
            field("hp", 0, RuntimeType::U64),
            field("name", 8, RuntimeType::String),
        ]),
    }
}

/// `Stats` with `hp` retyped to `f32`, which loses integers.
fn lossy() -> RuntimeSchema {
    RuntimeSchema {
        size: 8,
        align: 4,
        root: RuntimeType::Struct(vec![
            field("hp", 0, RuntimeType::F32),
            field("speed", 4, RuntimeType::F32),
            field("name", 8, RuntimeType::String),
        ]),
    }
}

/// v2's annotations: `max` defaults to 100.
fn v2_info() -> SchemaInfo {
    let mut members = vec![MemberInfo::default(); 4];
    members[3].default_value = Some(DynValue::U32(100));
    let mut root = NodeInfo::default();
    root.members = Cow::Owned(members);
    SchemaInfo { nodes: vec![root] }
}

/// A world declaring v1 under `storage` with one row per `hp`.
fn world(storage: Storage, hps: &[u32]) -> (World, ComponentId, Vec<Entity>) {
    let mut w = World::new();
    let id = w.reflect_dynamic_in("Stats", v1(), storage).unwrap();
    let rows = hps
        .iter()
        .map(|&hp| {
            let e = w.spawn_empty();
            let value = DynValue::Struct(vec![
                ("hp".into(), DynValue::U32(hp)),
                ("speed".into(), DynValue::F32(1.5)),
                ("name".into(), DynValue::String(format!("unit {hp}"))),
            ]);
            w.insert_value(e, id, &value).unwrap();
            e
        })
        .collect();
    (w, id, rows)
}

/// The value at `path` of `e`'s `Stats`, through a freshly bound handle.
fn read(w: &World, e: Entity, path: &str) -> Option<DynValue> {
    let id = w.reflected_component("Stats")?;
    w.read_value(e, &w.path_handle(id, path).ok()?).ok()
}

/// A Rust component, whose handles never go stale.
#[derive(Clone, Component, Reflect)]
struct Score {
    n: u32,
}

#[test]
fn handles_go_stale_on_redeclaration_and_rebind() {
    let (mut w, id, rows) = world(Storage::Dense, &[5]);
    let e = rows[0];
    let hp = w.path_handle(id, "hp").unwrap();
    let speed = w.path_handle(id, "speed").unwrap();
    let score = w.reflect::<Score>().unwrap();
    w.insert_value(e, score, &DynValue::Struct(Vec::new()))
        .unwrap();
    let n = w.path_handle(score, "n").unwrap();
    let report = w.redeclare_dynamic("Stats", v2(), v2_info(), None).unwrap();
    assert_eq!(report.widened, ["hp", "speed"]);
    assert_eq!(report.added, ["max"]);
    assert_eq!(w.read(e, &hp), None);
    let stale = |error| matches!(error, DynError::Stale { .. });
    assert!(stale(w.write(e, &hp, Value::U32(1)).unwrap_err()));
    assert!(stale(w.read_value(e, &hp).unwrap_err()));
    assert!(stale(
        w.assign_value(e, &hp, &DynValue::U32(1)).unwrap_err()
    ));
    let hp = w.rebind(&hp).unwrap();
    assert_eq!(w.read(e, &hp), Some(Value::U64(5)));
    assert_eq!(read(&w, e, "max"), Some(DynValue::U32(100)));
    w.redeclare_dynamic("Stats", v3(), SchemaInfo::default(), None)
        .unwrap();
    assert!(w.rebind(&speed).is_err(), "speed was dropped");
    assert_eq!(
        w.read(e, &n),
        Some(Value::U32(0)),
        "Rust handles never go stale"
    );
    assert_eq!(w.rebind(&n).unwrap().path(), n.path());
}

#[test]
fn redeclaration_converts_every_copy_of_the_rows() {
    for storage in [Storage::Dense, Storage::Sparse] {
        let (mut w, id, rows) = world(storage, &[1, 2]);
        let hp = w.path_handle(id, "hp").unwrap();
        w.begin_undo().unwrap();
        w.write(rows[0], &hp, Value::U32(10)).unwrap();
        w.end_undo().unwrap();
        w.redeclare_dynamic("Stats", v2(), v2_info(), None).unwrap();
        assert_eq!(read(&w, rows[0], "hp"), Some(DynValue::U64(10)));
        assert_eq!(read(&w, rows[1], "speed"), Some(DynValue::F64(1.5)));
        assert_eq!(read(&w, rows[1], "max"), Some(DynValue::U32(100)));
        assert!(w.undo().unwrap(), "undo images were converted");
        assert_eq!(read(&w, rows[0], "hp"), Some(DynValue::U64(1)));
        assert!(w.redo().unwrap());
        assert_eq!(read(&w, rows[0], "hp"), Some(DynValue::U64(10)));
        let mut copy = World::new();
        copy.load(&w.save().unwrap()).unwrap();
        let row = copy.resolve(w.uid(rows[1]).unwrap()).unwrap();
        assert_eq!(
            read(&copy, row, "name"),
            Some(DynValue::String("unit 2".into()))
        );
    }
}

#[test]
fn a_failed_redeclaration_changes_nothing() {
    let (mut w, id, rows) = world(Storage::Dense, &[7]);
    let hp = w.path_handle(id, "hp").unwrap();
    let error = w
        .redeclare_dynamic("Stats", lossy(), SchemaInfo::default(), None)
        .unwrap_err();
    assert!(error.0.contains("hp"), "{error}");
    let mut refuse = |_: RecordRef<'_>, _: &mut RecordMut<'_>| {
        Err(DynError::Invalid {
            path: "hp".into(),
            message: "refused".into(),
        })
    };
    let refused = w.redeclare_dynamic("Stats", lossy(), SchemaInfo::default(), Some(&mut refuse));
    assert!(refused.is_err());
    let panicked = catch_unwind(AssertUnwindSafe(|| {
        let mut panic = |_: RecordRef<'_>, _: &mut RecordMut<'_>| panic!("migration failure");
        w.redeclare_dynamic("Stats", lossy(), SchemaInfo::default(), Some(&mut panic))
    }));
    assert!(panicked.is_err());
    assert_eq!(
        w.read(rows[0], &hp),
        Some(Value::U32(7)),
        "the handle is not stale"
    );
    assert_eq!(w.runtime_schema(id), Some(&v1()));
    let mut keep = |old: RecordRef<'_>, new: &mut RecordMut<'_>| {
        let hp = u32::from_le_bytes(old.bytes()[..4].try_into().unwrap());
        new.bytes()[..4].copy_from_slice(&(hp as f32).to_le_bytes());
        Ok(())
    };
    w.redeclare_dynamic("Stats", lossy(), SchemaInfo::default(), Some(&mut keep))
        .unwrap();
    assert_eq!(read(&w, rows[0], "hp"), Some(DynValue::F32(7.0)));
}

#[test]
fn a_migrated_row_the_new_layout_refuses_changes_nothing() {
    let (mut w, id, rows) = world(Storage::Dense, &[7]);
    let mut flagged = v1();
    flagged.size = 12;
    let RuntimeType::Struct(fields) = &mut flagged.root else {
        unreachable!("v1 is a struct")
    };
    fields.push(field("alive", 8, RuntimeType::Bool));
    let mut corrupt = |_: RecordRef<'_>, new: &mut RecordMut<'_>| {
        new.bytes()[8] = 2;
        Ok(())
    };
    let error = w
        .redeclare_dynamic(
            "Stats",
            flagged.clone(),
            SchemaInfo::default(),
            Some(&mut corrupt),
        )
        .unwrap_err();
    assert!(error.0.contains("boolean"), "{error}");
    assert_eq!(w.runtime_schema(id), Some(&v1()));
    assert_eq!(read(&w, rows[0], "hp"), Some(DynValue::U32(7)));
    let mut set = |_: RecordRef<'_>, new: &mut RecordMut<'_>| {
        new.bytes()[8] = 1;
        Ok(())
    };
    w.redeclare_dynamic("Stats", flagged, SchemaInfo::default(), Some(&mut set))
        .unwrap();
    assert_eq!(read(&w, rows[0], "alive"), Some(DynValue::Bool(true)));
}

#[test]
fn staged_values_and_open_edits_are_refused_and_the_same_layout_keeps_handles() {
    let (mut w, id, rows) = world(Storage::Dense, &[3]);
    let hp = w.path_handle(id, "hp").unwrap();
    let mut info = SchemaInfo::default();
    info.nodes.push(NodeInfo::default());
    w.redeclare_dynamic("Stats", v1(), info, None).unwrap();
    assert_eq!(
        w.read(rows[0], &hp),
        Some(Value::U32(3)),
        "no new declaration"
    );
    let mut bundle = DynamicBundle::new(&w);
    let row = w.get_record(rows[0], id).unwrap().to_record();
    bundle.push_record(&mut w, id, row).unwrap();
    let copy = w.clone_id(rows[0], id).unwrap();
    w.begin_undo().unwrap();
    assert!(w.redeclare_dynamic("Stats", v2(), v2_info(), None).is_err());
    w.end_undo().unwrap();
    w.redeclare_dynamic("Stats", v2(), v2_info(), None).unwrap();
    assert!(w.spawn_dynamic(bundle).is_err());
    let e = w.spawn_empty();
    assert_eq!(
        w.insert_id(e, copy),
        Err(StorageError::InvalidComponent(id))
    );
}

#[test]
fn a_refused_load_names_the_first_eight_dropped_paths() {
    let members = |n: usize| RuntimeSchema {
        size: 4 * n,
        align: 4,
        root: RuntimeType::Struct(
            (0..n)
                .map(|i| field(&format!("m{i}"), 4 * i, RuntimeType::U32))
                .collect(),
        ),
    };
    let mut source = World::new();
    let id = source.reflect_dynamic("Wide", members(11)).unwrap();
    let e = source.spawn_empty();
    source
        .insert_value(e, id, &DynValue::Struct(Vec::new()))
        .unwrap();
    let mut narrow = World::new();
    narrow.reflect_dynamic("Wide", members(1)).unwrap();
    let error = narrow.load(&source.save().unwrap()).unwrap_err();
    let named = "would drop m1, m2, m3, m4, m5, m6, m7, m8, 2 more";
    assert!(error.0.contains(named), "{error}");
}

#[test]
fn loads_merges_and_moves_convert_lossless_differences() {
    let (mut source, _, rows) = world(Storage::Dense, &[4]);
    let uid = source.uid(rows[0]).unwrap();
    let file = source.save().unwrap();
    let declared = |schema: RuntimeSchema, info: SchemaInfo| {
        let mut w = World::new();
        w.reflect_dynamic_with("Stats", schema, Storage::Dense, info)
            .unwrap();
        w
    };
    let mut wide = declared(v2(), v2_info());
    wide.load(&file).unwrap();
    let row = wide.resolve(uid).unwrap();
    assert_eq!(read(&wide, row, "hp"), Some(DynValue::U64(4)));
    assert_eq!(read(&wide, row, "max"), Some(DynValue::U32(100)));
    let mut narrow = declared(v3(), SchemaInfo::default());
    let error = narrow.load(&file).unwrap_err();
    assert!(error.0.contains("speed"), "{error}");
    assert!(narrow.is_empty());
    let drop = LoadOptions {
        drop_fields: true,
        ..Default::default()
    };
    narrow.load_with(&file, drop).unwrap();
    assert_eq!(
        read(&narrow, narrow.resolve(uid).unwrap(), "hp"),
        Some(DynValue::U64(4))
    );
    let mut retyped = declared(lossy(), SchemaInfo::default());
    assert!(retyped.load_with(&file, drop).is_err());
    assert!(retyped.is_empty());
    let mut narrow = declared(v3(), SchemaInfo::default());
    assert!(source.move_to(&mut narrow, &rows).is_err());
    let mut wide = declared(v2(), v2_info());
    let moved = source.move_to(&mut wide, &rows).unwrap();
    assert_eq!(read(&wide, moved[0], "speed"), Some(DynValue::F64(1.5)));
    let (side, _, _) = world(Storage::Dense, &[6]);
    let mut wide = declared(v2(), v2_info());
    let merged = wide.merge(side).unwrap();
    assert_eq!(read(&wide, merged[0], "hp"), Some(DynValue::U64(6)));
}

#[test]
fn sparse_moves_convert_too() {
    let (mut source, _, rows) = world(Storage::Sparse, &[8]);
    let mut wide = World::new();
    wide.reflect_dynamic_with("Stats", v2(), Storage::Sparse, v2_info())
        .unwrap();
    let moved = source.move_to(&mut wide, &rows).unwrap();
    assert_eq!(read(&wide, moved[0], "hp"), Some(DynValue::U64(8)));
}

#[test]
fn retirement_removes_every_value_and_a_declaration_revives_the_id() {
    let (mut w, id, rows) = world(Storage::Dense, &[1, 2]);
    let hp = w.path_handle(id, "hp").unwrap();
    w.begin_undo().unwrap();
    w.write(rows[0], &hp, Value::U32(9)).unwrap();
    w.end_undo().unwrap();
    assert_eq!(w.retire_dynamic("Stats").unwrap(), 2);
    assert!(w.reflected_component("Stats").is_none());
    assert!(
        rows.iter()
            .all(|&e| !w.has_id(e, id) && w.get_record(e, id).is_none())
    );
    assert_eq!(w.read(rows[0], &hp), None);
    assert!(matches!(
        w.write(rows[0], &hp, Value::U32(1)),
        Err(DynError::Stale { .. })
    ));
    assert!(w.undo().unwrap(), "images forgot the record");
    assert!(!w.has_id(rows[0], id));
    let mut copy = World::new();
    copy.load(&w.save().unwrap()).unwrap();
    assert!(
        copy.reflected_component("Stats").is_none(),
        "retired names are not saved"
    );
    assert!(
        w.reflect_dynamic_in("Stats", v3(), Storage::Sparse)
            .is_err()
    );
    assert_eq!(w.reflect_dynamic("Stats", v3()).unwrap(), id);
    let value = DynValue::Struct(vec![("hp".into(), DynValue::U64(5))]);
    w.insert_value(rows[1], id, &value).unwrap();
    assert_eq!(read(&w, rows[1], "hp"), Some(DynValue::U64(5)));
}

#[test]
fn imports_revive_a_retired_name() {
    let (source, _, _) = world(Storage::Dense, &[3]);
    let file = source.save().unwrap();
    let (mut w, id, _) = world(Storage::Dense, &[]);
    w.retire_dynamic("Stats").unwrap();
    let row = w.load(&file).unwrap()[0];
    assert_eq!(w.reflected_component("Stats"), Some(id));
    assert_eq!(read(&w, row, "hp"), Some(DynValue::U32(3)));
    let (mut side, _, rows) = world(Storage::Dense, &[2]);
    let (mut dest, id, _) = world(Storage::Dense, &[]);
    dest.retire_dynamic("Stats").unwrap();
    let moved = side.move_to(&mut dest, &rows).unwrap();
    assert_eq!(dest.reflected_component("Stats"), Some(id));
    assert_eq!(read(&dest, moved[0], "hp"), Some(DynValue::U32(2)));
}

#[test]
fn an_entity_default_other_than_none_is_refused() {
    let mut w = World::new();
    let target = w.spawn_empty();
    let schema = RuntimeSchema {
        size: 0,
        align: 1,
        root: RuntimeType::Struct(vec![field("target", 0, RuntimeType::Entity)]),
    };
    let mut member = MemberInfo::default();
    member.default_value = Some(DynValue::Entity(target));
    let mut root = NodeInfo::default();
    root.members = Cow::Owned(vec![member]);
    let info = SchemaInfo { nodes: vec![root] };
    assert!(
        w.reflect_dynamic_with("Aim", schema, Storage::Dense, info)
            .is_err()
    );
    assert!(w.reflected_component("Aim").is_none());
}
