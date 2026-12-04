//! Whole values through field handles: reads, tracked replacements, composed handles and member
//! annotations, on Rust components and runtime records.

use super::{RuntimeField, RuntimeSchema, RuntimeType};
use std::collections::BTreeMap;
use tessera_ecs::reflect::{DynError, DynValue, MapKey, Record};
use tessera_ecs::{Component, ComponentId, Entity, Reflect, Value, World};

/// A stance with a payload field that declares its default.
#[derive(Clone, Debug, PartialEq, Reflect)]
enum Stance {
    Rest,
    Guard {
        facing: f32,
        #[reflect(default = wide)]
        arc: f32,
    },
}

/// The declared guard arc.
fn wide() -> f32 {
    90.0
}

/// One inventory slot.
#[derive(Clone, Debug, PartialEq, Reflect)]
struct Slot {
    item: u32,
    #[reflect(read_only)]
    count: u32,
}

/// A component with nested members, an enum, a list, a map and an optional entity.
#[derive(Clone, Debug, PartialEq, Component, Reflect)]
struct Sentry {
    name: String,
    stance: Stance,
    slots: Vec<Slot>,
    tags: BTreeMap<String, u32>,
    target: Option<Entity>,
}

/// A world with one reflected sentry aimed at another entity.
fn world() -> (World, ComponentId, Entity, Entity) {
    let mut w = World::new();
    let id = w.reflect::<Sentry>().unwrap();
    let other = w.spawn_empty();
    let sentry = w
        .spawn((Sentry {
            name: "north".into(),
            stance: Stance::Rest,
            slots: vec![Slot { item: 1, count: 2 }, Slot { item: 3, count: 4 }],
            tags: [("rank".to_owned(), 2)].into(),
            target: Some(other),
        },))
        .unwrap();
    (w, id, sentry, other)
}

/// A struct value from members.
fn record(members: &[(&str, DynValue)]) -> DynValue {
    DynValue::Struct(
        members
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect(),
    )
}

#[test]
fn assign_value_replaces_a_nested_member_in_one_tracked_write() {
    let (mut w, id, e, _) = world();
    let slot = w.path_handle(id, "slots[1]").unwrap();
    w.advance_change_tick();
    w.assign_value(e, &slot, &record(&[("count", DynValue::Number(5.0))]))
        .unwrap();
    assert_eq!(
        w.get::<Sentry>(e).unwrap().slots[1],
        Slot { item: 0, count: 5 }
    );
    assert_eq!(w.changed_tick::<Sentry>(e), Some(w.change_tick()));
    let stance = w.path_handle(id, "stance").unwrap();
    let guard = DynValue::Enum("Guard".into(), vec![("facing".into(), DynValue::F32(1.5))]);
    w.assign_value(e, &stance, &guard).unwrap();
    assert_eq!(
        w.get::<Sentry>(e).unwrap().stance,
        Stance::Guard {
            facing: 1.5,
            arc: 90.0
        }
    );
    let rank = w.path_handle(id, "tags[\"rank\"]").unwrap();
    w.assign_value(e, &rank, &DynValue::U32(7)).unwrap();
    assert_eq!(w.get::<Sentry>(e).unwrap().tags["rank"], 7);
    let target = w.path_handle(id, "target").unwrap();
    w.assign_value(e, &target, &DynValue::None).unwrap();
    assert_eq!(w.get::<Sentry>(e).unwrap().target, None);
}

#[test]
fn read_value_returns_the_selected_value_or_unavailable() {
    let (w, id, e, other) = world();
    let handle = |path| w.path_handle(id, path).unwrap();
    assert_eq!(
        w.read_value(e, &handle("slots[0]")).unwrap(),
        record(&[("item", DynValue::U32(1)), ("count", DynValue::U32(2))])
    );
    assert_eq!(
        w.read_value(e, &handle("target")).unwrap(),
        DynValue::Entity(other)
    );
    assert_eq!(
        w.read_value(e, &handle("stance")).unwrap(),
        DynValue::Enum("Rest".into(), Vec::new())
    );
    for (path, entity) in [
        ("stance.Guard.facing", e),
        ("slots[9].item", e),
        ("name", other),
    ] {
        assert_eq!(
            w.read_value(entity, &handle(path)).unwrap_err(),
            DynError::Unavailable {
                path: path.to_owned()
            }
        );
    }
}

#[test]
fn assigning_what_read_value_returned_leaves_the_component_equal() {
    let (mut w, id, e, _) = world();
    let before = w.get::<Sentry>(e).unwrap().clone();
    for path in ["", "slots", "tags", "stance", "target"] {
        let handle = w.path_handle(id, path).unwrap();
        let value = w.read_value(e, &handle).unwrap();
        w.assign_value(e, &handle, &value).unwrap();
        assert_eq!(*w.get::<Sentry>(e).unwrap(), before, "{path}");
    }
}

#[test]
fn a_failed_assignment_changes_nothing() {
    let (mut w, id, e, _) = world();
    let before = w.get::<Sentry>(e).unwrap().clone();
    let gone = w.spawn_empty();
    assert!(w.despawn(gone));
    w.advance_change_tick();
    let stamp = w.changed_tick::<Sentry>(e);
    w.begin_undo().unwrap();
    let handle = |path| w.path_handle(id, path).unwrap();
    let failures = [
        (handle("name"), DynValue::U32(1)),
        (handle("slots[0]"), record(&[("weight", DynValue::U32(1))])),
        (
            handle("stance"),
            DynValue::Enum("Charge".into(), Vec::new()),
        ),
        (handle("target"), DynValue::Entity(gone)),
        (handle("slots[5]"), record(&[])),
    ];
    let errors: Vec<DynError> = failures
        .iter()
        .map(|(handle, value)| w.assign_value(e, handle, value).unwrap_err())
        .collect();
    assert!(matches!(errors[0], DynError::WrongType { ref path, .. } if path == "name"));
    assert!(matches!(errors[1], DynError::UnknownMember { .. }));
    assert!(matches!(errors[2], DynError::UnknownVariant { .. }));
    assert!(matches!(errors[3], DynError::DeadEntity { ref path } if path == "target"));
    assert!(matches!(errors[4], DynError::Unavailable { .. }));
    assert_eq!(w.end_undo().unwrap(), 0);
    assert_eq!(*w.get::<Sentry>(e).unwrap(), before);
    assert_eq!(w.changed_tick::<Sentry>(e), stamp);
}

#[test]
fn composed_handles_match_parsed_handles() {
    let (w, id, e, _) = world();
    let root = w.path_handle(id, "").unwrap();
    let count = root
        .field("slots")
        .unwrap()
        .index(1)
        .unwrap()
        .field("count")
        .unwrap();
    assert_eq!(
        count.path(),
        w.path_handle(id, "slots[1].count").unwrap().path()
    );
    assert_eq!(w.read(e, &count), Some(Value::U32(4)));
    let rank = root
        .field("tags")
        .unwrap()
        .key(MapKey::String("rank".into()))
        .unwrap();
    assert_eq!(w.read(e, &rank), Some(Value::U32(2)));
    let facing = root
        .field("stance")
        .unwrap()
        .variant_field("Guard", "facing")
        .unwrap();
    assert_eq!(facing.path().text(), "stance.Guard.facing");
    assert!(matches!(
        root.field("missing").unwrap_err(),
        DynError::UnknownMember { .. }
    ));
}

#[test]
fn field_info_names_the_nearest_member() {
    let (w, id, _, _) = world();
    let info = |path| w.field_info(&w.path_handle(id, path).unwrap()).cloned();
    assert!(info("slots[0].count").unwrap().read_only);
    assert!(!info("slots[0].item").unwrap().read_only);
    assert_eq!(info("slots[0]"), info("slots"));
    assert_eq!(
        info("stance.Guard.arc").unwrap().default_value,
        Some(DynValue::F32(90.0))
    );
    assert_eq!(info(""), None);
    let mut other = World::new();
    other.reflect::<Sentry>().unwrap();
    assert!(
        other
            .field_info(&w.path_handle(id, "name").unwrap())
            .is_none()
    );
}

#[test]
fn option_entities_remap_through_clone_merge_and_move() {
    let (w, _, e, other) = world();
    let clone = w.clone_world().unwrap();
    let copy = clone.resolve(w.uid(e).unwrap()).unwrap();
    let target = clone.get::<Sentry>(copy).unwrap().target.unwrap();
    assert!(clone.contains(target));
    assert_eq!(clone.uid(target), w.uid(other));
    let mut merged = World::new();
    merged.reflect::<Sentry>().unwrap();
    let rows = merged.merge(w.clone_world().unwrap()).unwrap();
    let sentry = rows
        .iter()
        .copied()
        .find(|&row| merged.get::<Sentry>(row).is_some())
        .unwrap();
    let target = merged.get::<Sentry>(sentry).unwrap().target.unwrap();
    assert!(rows.contains(&target));
    let (mut source, _, e, other) = world();
    let mut moved = World::new();
    let rows = source.move_to(&mut moved, &[e, other]).unwrap();
    assert_eq!(moved.get::<Sentry>(rows[0]).unwrap().target, Some(rows[1]));
}

/// A runtime record of a flag and three levels.
fn stats() -> RuntimeSchema {
    let field = |name: &str, offset, kind| RuntimeField {
        name: name.into(),
        offset,
        kind,
    };
    RuntimeSchema {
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
    }
}

#[test]
fn runtime_records_read_and_assign_whole_values() {
    let mut w = World::new();
    let id = w.reflect_dynamic("Stats", stats()).unwrap();
    let e = w.spawn_empty();
    let mut bytes = [0u8; 16];
    bytes[0] = 1;
    bytes[4] = 9;
    w.insert_record(e, id, Record::from(bytes.as_slice()))
        .unwrap();
    let root = w.path_handle(id, "").unwrap();
    let levels =
        |values: &[f64]| DynValue::List(values.iter().copied().map(DynValue::Number).collect());
    w.begin_undo().unwrap();
    w.assign_value(e, &root, &record(&[("levels", levels(&[1.0, 2.0, 3.0]))]))
        .unwrap();
    assert_eq!(w.end_undo().unwrap(), 1);
    assert_eq!(
        w.read_value(e, &root).unwrap(),
        record(&[
            ("active", DynValue::Bool(false)),
            (
                "levels",
                DynValue::List(vec![DynValue::U32(1), DynValue::U32(2), DynValue::U32(3)]),
            ),
        ])
    );
    let last = root.field("levels").unwrap().index(2).unwrap();
    assert_eq!(w.read(e, &last), Some(Value::U32(3)));
    w.assign_value(e, &last, &DynValue::Number(8.0)).unwrap();
    assert_eq!(w.read(e, &last), Some(Value::U32(8)));
    let before = w.get_record(e, id).unwrap().to_record();
    w.begin_undo().unwrap();
    let list = root.field("levels").unwrap();
    assert_eq!(
        w.assign_value(e, &list, &levels(&[1.0, 2.0])).unwrap_err(),
        DynError::Length {
            path: "levels".to_owned(),
            expected: 3
        }
    );
    assert!(matches!(
        w.assign_value(e, &last, &DynValue::Number(-1.0))
            .unwrap_err(),
        DynError::OutOfRange { .. }
    ));
    assert_eq!(w.end_undo().unwrap(), 0);
    assert_eq!(w.get_record(e, id), Some(before.view()));
    let missing = w.spawn_empty();
    assert!(matches!(
        w.read_value(missing, &root).unwrap_err(),
        DynError::Unavailable { .. }
    ));
}
