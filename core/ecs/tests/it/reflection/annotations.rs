//! Annotations each world stores: typed and runtime declarations, catalogue access, world files
//! and script name clashes.

use std::any::type_name;
use tessera_ecs::reflect::{
    MemberInfo, NodeInfo, Record, RuntimeField, RuntimeSchema, RuntimeType, SchemaInfo, Scope,
};
use tessera_ecs::{
    Component, DynamicBundle, Entity, History, Reflect, Schema, Storage, Value, World,
};

/// A two-field runtime record: `hp` at 0, `speed` at 4.
fn layout() -> RuntimeSchema {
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
            field("speed", 4, RuntimeType::F32),
        ]),
    }
}

/// Runtime annotations documenting `hp` with `doc`.
fn notes(doc: &str) -> SchemaInfo {
    let mut hp = MemberInfo::default();
    hp.doc = doc.to_owned().into();
    hp.range = Some((0.0, 100.0));
    hp.scope = Scope::SERVER;
    hp.opaque = true;
    let mut root = NodeInfo::default();
    root.members = vec![hp, MemberInfo::default()].into();
    SchemaInfo { nodes: vec![root] }
}

/// Spawn one runtime row holding `hp`.
fn spawn(w: &mut World, name: &str, hp: u32) -> Entity {
    let id = w.reflected_component(name).unwrap();
    let mut row = [0u8; 8];
    row[..4].copy_from_slice(&hp.to_le_bytes());
    let mut bundle = DynamicBundle::new(w);
    bundle
        .push_record(w, id, Record::from(row.as_slice()))
        .unwrap();
    w.spawn_dynamic(bundle).unwrap()
}

/// A dense copyable component for frame sharing.
#[derive(Clone, Copy, Component)]
struct Position(f32);

/// A gauge without annotations.
#[derive(Clone, Component, Reflect)]
#[reflect(name = "test.Gauge")]
struct Plain {
    level: u32,
}

/// The same gauge, annotated.
#[derive(Clone, Component, Reflect)]
#[reflect(name = "test.Gauge", script_name = "Meter", tag(net = "owner"))]
struct Annotated {
    /// Fill level.
    #[reflect(read_only, min = 0, max = 10, scope = "editor")]
    level: u32,
}

#[test]
fn runtime_annotations_round_trip_and_name_an_unnamed_root() {
    let mut w = World::new();
    let id = w
        .reflect_dynamic_with("Health", layout(), Storage::Dense, notes("Hit points."))
        .unwrap();
    let info = w.annotations(id).unwrap();
    assert_eq!(info.node(0).name, "Health");
    let hp = info.node(0).member(0);
    assert_eq!(hp.doc, "Hit points.");
    assert_eq!(hp.range, Some((0.0, 100.0)));
    assert_eq!(hp.scope, Scope::SERVER);
    assert!(hp.opaque);
    let dotted = w
        .reflect_dynamic_with("test.Health", layout(), Storage::Sparse, notes("x"))
        .unwrap();
    assert_eq!(w.annotations(dotted).unwrap().node(0).name, "");
    let mut named = notes("y");
    named.nodes[0].name = "Vitals".into();
    let kept = w
        .reflect_dynamic_with("Stamina", layout(), Storage::Dense, named)
        .unwrap();
    assert_eq!(w.annotations(kept).unwrap().node(0).name, "Vitals");
    let bare = w
        .reflect_dynamic_with("Mana", layout(), Storage::Dense, SchemaInfo::default())
        .unwrap();
    assert_eq!(w.annotations(bare).unwrap().node(0).name, "Mana");
}

#[test]
fn a_same_layout_redeclaration_swaps_annotations_without_a_structural_change() {
    let mut w = World::new();
    let id = w
        .reflect_dynamic_with("Health", layout(), Storage::Dense, notes("first"))
        .unwrap();
    let row = spawn(&mut w, "Health", 7);
    let mover = w.spawn((Position(1.0),)).unwrap();
    let hp = w.path_handle(id, "hp").unwrap();
    let mut frames = History::new(4).unwrap();
    frames.track::<Position>(&mut w).unwrap();
    frames.record(&w, 1).unwrap();
    let shared = frames.bytes();
    let again = w
        .reflect_dynamic_with("Health", layout(), Storage::Dense, notes("second"))
        .unwrap();
    assert_eq!(again, id);
    frames.record(&w, 2).unwrap();
    assert_eq!(
        frames.bytes(),
        shared,
        "a frame after the swap shares the columns"
    );
    assert_eq!(w.annotations(id).unwrap().node(0).member(0).doc, "second");
    w.reflect_dynamic_in("Health", layout(), Storage::Dense)
        .unwrap();
    w.reflect_dynamic("Health", layout()).unwrap();
    assert_eq!(w.annotations(id).unwrap().node(0).member(0).doc, "second");
    assert_eq!(w.read(row, &hp), Some(Value::U32(7)), "handles stay valid");
    assert_eq!(w.get::<Position>(mover).unwrap().0, 1.0);
    w.reflect_dynamic("Mana", layout()).unwrap();
    frames.record(&w, 3).unwrap();
    assert!(
        frames.bytes() > shared,
        "a new declaration starts fresh columns"
    );
    let mut other = layout();
    other.size = 12;
    assert!(
        w.reflect_dynamic_with("Health", other, Storage::Dense, notes("third"))
            .is_err()
    );
    assert_eq!(w.annotations(id).unwrap().node(0).member(0).doc, "second");
}

#[test]
fn loaded_runtime_components_have_empty_annotations_until_declared() {
    let mut w = World::new();
    w.reflect_dynamic_with("Health", layout(), Storage::Dense, notes("saved"))
        .unwrap();
    spawn(&mut w, "Health", 3);
    let bytes = w.save().unwrap();
    let mut loaded = World::new();
    loaded.load(&bytes).unwrap();
    let id = loaded.reflected_component("Health").unwrap();
    assert_eq!(**loaded.annotations(id).unwrap(), SchemaInfo::default());
    loaded
        .reflect_dynamic_with("Health", layout(), Storage::Dense, notes("declared"))
        .unwrap();
    assert_eq!(
        loaded.annotations(id).unwrap().node(0).member(0).doc,
        "declared"
    );
    assert_eq!(loaded.save().unwrap(), bytes);
}

#[test]
fn annotations_never_reach_world_files() {
    let mut plain = World::new();
    plain.persist::<Plain>().unwrap();
    plain.spawn((Plain { level: 4 },)).unwrap();
    let bytes = plain.save().unwrap();
    let mut annotated = World::new();
    annotated.persist::<Annotated>().unwrap();
    annotated.load(&bytes).unwrap();
    assert_eq!(annotated.save().unwrap(), bytes);
    let id = annotated.reflected_component("test.Gauge").unwrap();
    let info = annotated.annotations(id).unwrap();
    assert_eq!(info.node(0).name, "Meter");
    assert!(info.node(0).member(0).read_only);
}

#[test]
fn runtime_annotations_cannot_name_a_rust_type() {
    let mut w = World::new();
    let mut info = notes("x");
    info.nodes[0].rust = "game::Health".into();
    let refused = w
        .reflect_dynamic_with("Health", layout(), Storage::Dense, info)
        .unwrap_err();
    assert!(refused.to_string().contains("Rust type"));
    assert!(w.reflected_component("Health").is_none());
    let mut bad = notes("x");
    bad.nodes[0].members.to_mut().pop();
    assert!(
        w.reflect_dynamic_with("Health", layout(), Storage::Dense, bad)
            .is_err()
    );
    assert!(w.reflected_component("Health").is_none());
}

#[test]
fn catalogue_accessors_answer_only_for_their_own_world() {
    let mut w = World::new();
    let typed = w.reflect::<Plain>().unwrap();
    let runtime = w.reflect_dynamic("Health", layout()).unwrap();
    w.spawn((Position(0.0),)).unwrap();
    let unreflected = w.registry().find::<Position>().unwrap();
    assert_eq!(**w.schema(typed).unwrap(), Schema::of::<Plain>());
    assert_eq!(w.runtime_schema(runtime), Some(&layout()));
    assert!(w.runtime_schema(typed).is_none());
    assert!(w.is_runtime(runtime) && !w.is_runtime(typed));
    assert_eq!(w.annotations(typed).unwrap().node(0).name, "Plain");
    assert_eq!(**w.annotations(runtime).unwrap(), SchemaInfo::default());
    assert!(w.schema(unreflected).is_none() && w.annotations(unreflected).is_none());
    let other = World::new();
    for id in [typed, runtime] {
        assert!(other.schema(id).is_none());
        assert!(other.annotations(id).is_none());
        assert!(other.runtime_schema(id).is_none());
        assert!(!other.is_runtime(id));
    }
}

#[test]
fn reflected_lists_names_in_order_whatever_the_registration_order() {
    let mut first = World::new();
    first.reflect_dynamic("Zeta", layout()).unwrap();
    first.reflect::<Plain>().unwrap();
    first.reflect_dynamic("Alpha", layout()).unwrap();
    let mut second = World::new();
    second.reflect_dynamic("Alpha", layout()).unwrap();
    second.reflect_dynamic("Zeta", layout()).unwrap();
    second.reflect::<Plain>().unwrap();
    let names = |w: &World| w.reflected().map(|(n, _)| n.to_owned()).collect::<Vec<_>>();
    assert_eq!(names(&first), ["Alpha", "Zeta", "test.Gauge"]);
    assert_eq!(names(&first), names(&second));
    for (name, id) in first.reflected() {
        assert_eq!(first.reflected_component(name), Some(id));
    }
}

/// One `State` type.
mod first {
    use tessera_ecs::Reflect;

    /// A state in the first module.
    #[derive(Clone, Reflect)]
    pub struct State {
        /// A count.
        pub count: u32,
    }
}

/// Another `State` type.
mod second {
    use tessera_ecs::Reflect;

    /// A state in the second module.
    #[derive(Clone, Reflect)]
    pub struct State {
        /// A rate.
        pub rate: f32,
    }
}

/// Holds the first `State`.
#[derive(Clone, Component, Reflect)]
struct Left {
    state: first::State,
}

/// A generic payload.
#[derive(Clone, Reflect)]
struct Payload<T>(T);

/// Two instantiations of one generic definition.
#[derive(Clone, Component, Reflect)]
struct Pair {
    floats: Payload<f32>,
    counts: Payload<u32>,
}

/// Holds the second `State`.
#[derive(Clone, Component, Reflect)]
struct Right {
    state: second::State,
}

#[test]
fn script_name_clashes_name_every_origin() {
    let mut w = World::new();
    w.reflect::<Left>().unwrap();
    w.check_script_names().unwrap();
    w.reflect_dynamic("Health", layout()).unwrap();
    w.reflect::<Pair>().unwrap();
    w.check_script_names().unwrap();
    w.reflect::<Right>().unwrap();
    let report = w.check_script_names().unwrap_err().to_string();
    let lines: Vec<&str> = report.lines().collect();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].starts_with("script name State is used by "));
    assert!(lines[0].contains(type_name::<first::State>()));
    assert!(lines[0].contains(type_name::<second::State>()));
    w.reflect_dynamic_with("Left", layout(), Storage::Dense, SchemaInfo::default())
        .unwrap();
    let report = w.check_script_names().unwrap_err().to_string();
    let lines: Vec<&str> = report.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with("script name Left is used by "));
    assert!(lines[0].contains(type_name::<Left>()));
    assert!(lines[0].contains("runtime component Left node 0"));
    assert!(lines[1].starts_with("script name State"));
}

#[test]
fn a_range_on_a_non_numeric_field_fails_registration_naming_the_field() {
    #[derive(Clone, Component, Reflect)]
    struct Badge {
        #[reflect(min = 0, max = 1)]
        label: String,
    }

    let mut w = World::new();
    let refused = w.reflect::<Badge>().unwrap_err().to_string();
    assert!(refused.contains("label"), "{refused}");
    assert!(w.registry().find::<Badge>().is_none());
    w.spawn((Badge {
        label: String::new(),
    },))
        .unwrap();
    let id = w.registry().find::<Badge>().unwrap();
    assert!(w.schema(id).is_none());
}
