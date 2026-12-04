//! Reflected resources: field handles, leaf and whole-value access, refusals, and the agreement
//! of reflection and persistence.

use tessera_ecs::reflect::{MapKey, Schema};
use tessera_ecs::{Entity, Reflect, Value, World};

/// One stage of a clock.
#[derive(Clone, Debug, PartialEq, Reflect)]
struct Stage {
    name: String,
    weight: u32,
}

/// A simulation clock.
#[derive(Clone, Debug, PartialEq, Reflect)]
#[reflect(name = "test.Clock")]
struct Clock {
    /// Frames since start.
    #[reflect(read_only)]
    frame: u64,
    scale: f32,
    focus: Option<Entity>,
    stages: Vec<Stage>,
}

/// Another type claiming the clock's name.
#[derive(Clone, Reflect)]
#[reflect(name = "test.Clock")]
struct Impostor(u32);

/// A clock with one stage.
fn clock() -> Clock {
    Clock {
        frame: 3,
        scale: 1.0,
        focus: None,
        stages: vec![Stage {
            name: "warm".to_owned(),
            weight: 2,
        }],
    }
}

#[test]
fn leaf_and_nested_fields_read_and_write() {
    let mut w = World::new();
    let id = w.reflect_resource::<Clock>().unwrap();
    w.insert_resource(clock());
    let scale = w.resource_handle(id, "scale").unwrap();
    assert_eq!(w.read_resource(&scale), Some(Value::F32(1.0)));
    w.write_resource(&scale, Value::F32(0.5)).unwrap();
    assert_eq!(w.resource::<Clock>().unwrap().scale, 0.5);
    let weight = w
        .resource_handle(id, "stages")
        .unwrap()
        .index(0)
        .unwrap()
        .field("weight")
        .unwrap();
    assert_eq!(weight.path().text(), "stages[0].weight");
    assert_eq!(weight.resource(), id);
    w.write_resource(&weight, Value::U32(9)).unwrap();
    assert_eq!(w.read_resource(&weight), Some(Value::U32(9)));
    assert!(w.write_resource(&weight, Value::Bool(true)).is_err());
    let root = w.get_resource(id).unwrap();
    assert_eq!(
        root.child(&weight.path().steps()[0])
            .and_then(Reflect::count),
        Some(1)
    );
    assert_eq!(
        w.update_resource(id, |v| v
            .child_mut(&scale.path().steps()[0])
            .is_some_and(|s| s.assign(Value::F32(2.0)))),
        Ok(true)
    );
    assert_eq!(w.update_resource(id, |_| false), Ok(false));
    assert_eq!(w.resource::<Clock>().unwrap().scale, 2.0);
    assert!(w.resource_handle(id, "stages[\"x\"]").is_err());
    assert!(
        w.resource_handle(id, "stages")
            .unwrap()
            .key(MapKey::U32(0))
            .is_err()
    );
}

#[test]
fn missing_and_foreign_resources_are_refused() {
    let mut w = World::new();
    let id = w.reflect_resource::<Clock>().unwrap();
    let scale = w.resource_handle(id, "scale").unwrap();
    assert_eq!(w.read_resource(&scale), None);
    assert!(w.get_resource(id).is_none());
    assert!(w.update_resource(id, |_| true).is_err());
    assert!(w.write_resource(&scale, Value::F32(1.0)).is_err());
    let mut other = World::new();
    let foreign = other.reflect_resource::<Clock>().unwrap();
    other.insert_resource(clock());
    assert!(w.resource_schema(foreign).is_none());
    assert!(w.resource_annotations(foreign).is_none());
    assert!(w.resource_handle(foreign, "scale").is_err());
    let theirs = other.resource_handle(foreign, "scale").unwrap();
    w.insert_resource(clock());
    assert_eq!(w.read_resource(&theirs), None);
    assert!(w.write_resource(&theirs, Value::F32(3.0)).is_err());
    assert!(w.resource_field_info(&theirs).is_none());
    assert!(w.reflect_resource::<Impostor>().is_err());
}

#[test]
fn entity_leaves_must_be_alive() {
    let mut w = World::new();
    let id = w.reflect_resource::<Clock>().unwrap();
    w.insert_resource(clock());
    let focus = w.resource_handle(id, "focus").unwrap();
    let (live, dead) = (w.spawn_empty(), w.spawn_empty());
    assert!(w.despawn(dead));
    assert!(w.write_resource(&focus, Value::Entity(dead)).is_err());
    w.write_resource(&focus, Value::Entity(live)).unwrap();
    assert_eq!(w.read_resource(&focus), Some(Value::Entity(live)));
}

#[test]
fn persistence_and_reflection_agree_and_annotations_are_visible() {
    let mut w = World::new();
    w.persist_resource::<Clock>().unwrap();
    let id = w.reflected_resource("test.Clock").unwrap();
    assert_eq!(w.reflect_resource::<Clock>(), Ok(id));
    assert_eq!(**w.resource_schema(id).unwrap(), Schema::of::<Clock>());
    assert_eq!(
        w.reflected_resources().collect::<Vec<_>>(),
        [("test.Clock", id)]
    );
    let frame = w.resource_handle(id, "frame").unwrap();
    let info = w.resource_field_info(&frame).unwrap();
    assert!(info.read_only);
    assert_eq!(info.doc, "Frames since start.");
    assert!(!w.resource_annotations(id).unwrap().nodes.is_empty());
    w.insert_clone_resource(clock());
    let mut restored = World::new();
    restored.persist_resource::<Clock>().unwrap();
    restored.load(&w.save().unwrap()).unwrap();
    assert_eq!(restored.resource::<Clock>(), Some(&clock()));
}
