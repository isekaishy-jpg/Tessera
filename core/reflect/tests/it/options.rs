//! `Option<T>`: its wire form, evolution to and from `T`, paths, writes and remapping.

use super::codec::{entity, leaf, load, save, write};
use std::sync::Arc;
use tessera_math::{DVec3, Quat, Vec3, WorldTransform};
use tessera_reflect::{EntityMapper, FieldPath, Kind, Reflect, Schema, Value};

/// A point with an optional label.
#[derive(Reflect, Clone, Debug, PartialEq)]
struct Point {
    x: f32,
    label: Option<String>,
}

/// A body whose members later become options.
#[derive(Reflect, Debug, PartialEq)]
#[reflect(name = "Body")]
struct BodyV1 {
    mass: u32,
    at: Point,
}

/// `BodyV1` with optional members.
#[derive(Reflect, Debug, PartialEq)]
#[reflect(name = "Body")]
struct BodyV2 {
    mass: Option<u32>,
    at: Option<Point>,
}

/// `BodyV2` back to plain members, one with a declared default.
#[derive(Reflect, Debug, PartialEq)]
#[reflect(name = "Body")]
struct BodyV3 {
    #[reflect(default = heavy)]
    mass: u32,
    at: Point,
}

/// The declared mass.
fn heavy() -> u32 {
    90
}

#[test]
fn an_option_saves_a_presence_tag_then_its_payload() {
    let (_, some) = save(&Some(5u32));
    assert_eq!(some, [1, 5, 0, 0, 0]);
    let (_, none) = save(&None::<u32>);
    assert_eq!(none, [0]);
    let point = Point {
        x: 1.5,
        label: Some("a".to_owned()),
    };
    assert_eq!(load::<Point>(save(&point)).unwrap(), point);
    let empty = Point {
        x: 0.0,
        label: None,
    };
    assert_eq!(load::<Point>(save(&empty)).unwrap(), empty);
}

#[test]
fn a_value_loads_into_an_option_and_an_option_into_a_value() {
    let v1 = BodyV1 {
        mass: 7,
        at: Point {
            x: 2.0,
            label: None,
        },
    };
    let v2: BodyV2 = load(save(&v1)).unwrap();
    assert_eq!(v2.mass, Some(7));
    assert_eq!(v2.at, Some(v1.at.clone()));
    let back: BodyV1 = load(save(&v2)).unwrap();
    assert_eq!(back, v1);
}

#[test]
fn an_empty_option_loads_into_a_value_as_the_members_absent_value() {
    let empty = BodyV2 {
        mass: None,
        at: Some(Point {
            x: 3.0,
            label: None,
        }),
    };
    let defaulted: BodyV3 = load(save(&empty)).unwrap();
    assert_eq!(defaulted.mass, 90);
    let missing: BodyV1 = load(save(&empty)).unwrap();
    assert_eq!(missing.mass, 0);
    let no_point = BodyV2 {
        mass: Some(1),
        at: None,
    };
    let point: BodyV1 = load(save(&no_point)).unwrap();
    assert_eq!(
        point.at,
        Point {
            x: 0.0,
            label: None
        }
    );
}

#[test]
fn nested_saved_options_flatten_into_one_option() {
    let saved = save(&Some(None::<u32>));
    assert_eq!(load::<Option<u32>>(saved).unwrap(), None);
    assert_eq!(
        load::<Option<u32>>(save(&Some(Some(4u32)))).unwrap(),
        Some(4)
    );
}

/// A record with members a later version removes.
#[derive(Reflect)]
#[reflect(name = "Trimmed")]
struct Wide {
    keep: u32,
    gone: Option<String>,
    far: DVec3,
}

/// `Wide` without its option and `DVec3` members.
#[derive(Reflect, Debug, PartialEq)]
#[reflect(name = "Trimmed")]
struct Narrow {
    keep: u32,
}

#[test]
fn removed_option_and_dvec3_members_are_skipped() {
    for gone in [None, Some("x".to_owned())] {
        let wide = Wide {
            keep: 3,
            gone,
            far: DVec3::new(1.0, 2.0, 3.0),
        };
        assert_eq!(load::<Narrow>(save(&wide)).unwrap(), Narrow { keep: 3 });
    }
}

/// A placed object, before and after it gained a world transform.
#[derive(Reflect)]
#[reflect(name = "Placed")]
struct Unplaced {
    id: u32,
}

/// `Unplaced` with its transform.
#[derive(Reflect, Debug, PartialEq)]
#[reflect(name = "Placed")]
struct Placed {
    id: u32,
    pose: WorldTransform,
}

#[test]
fn dvec3_and_world_transform_save_load_and_take_identity_when_added() {
    let pose = WorldTransform {
        translation: DVec3::new(1e12, -2.0, 0.5),
        rotation: Quat::IDENTITY,
        scale: Vec3::new(1.0, 2.0, 3.0),
    };
    let placed = Placed { id: 4, pose };
    assert_eq!(load::<Placed>(save(&placed)).unwrap(), placed);
    let added: Placed = load(save(&Unplaced { id: 9 })).unwrap();
    assert_eq!(added.pose, WorldTransform::IDENTITY);
    assert_eq!(WorldTransform::missing().unwrap(), WorldTransform::IDENTITY);
    assert_eq!(
        Schema::planned::<Placed>().info.nodes[2].name,
        "WorldTransform"
    );
}

/// A carrier of an optional point.
#[derive(Reflect)]
struct Carrier {
    point: Option<Point>,
    target: Option<tessera_reflect::Entity>,
    count: Option<u32>,
}

#[test]
fn paths_pass_through_options_to_the_payload() {
    let schema = Arc::new(Schema::of::<Carrier>());
    let x = FieldPath::new(Arc::clone(&schema), "point.x").unwrap();
    assert_eq!(x.steps().len(), 2);
    assert_eq!(*x.kind(), Kind::F32);
    let point = FieldPath::new(Arc::clone(&schema), "point").unwrap();
    assert!(matches!(point.kind(), Kind::Option(_)));
    assert!(matches!(point.inner_kind(), Kind::Struct(_)));
    let mut carrier = Carrier {
        point: Some(Point {
            x: 2.5,
            label: None,
        }),
        target: None,
        count: None,
    };
    assert_eq!(leaf(&carrier, &x), Some(Value::F32(2.5)));
    carrier.point = None;
    assert_eq!(leaf(&carrier, &x), None);
    assert_eq!(leaf(&carrier, &point), Some(Value::None));
}

#[test]
fn writes_empty_and_fill_options() {
    let schema = Arc::new(Schema::of::<Carrier>());
    let path = |text| FieldPath::new(Arc::clone(&schema), text).unwrap();
    let mut carrier = Carrier {
        point: Some(Point {
            x: 1.0,
            label: None,
        }),
        target: None,
        count: Some(2),
    };
    assert!(write(&mut carrier, &path("count"), Value::None));
    assert_eq!(carrier.count, None);
    assert!(write(&mut carrier, &path("count"), Value::U32(6)));
    assert_eq!(carrier.count, Some(6));
    assert!(!write(&mut carrier, &path("count"), Value::F32(1.0)));
    assert_eq!(carrier.count, Some(6));
    assert!(write(
        &mut carrier,
        &path("target"),
        Value::Entity(entity(3))
    ));
    assert_eq!(carrier.target, Some(entity(3)));
    assert!(write(
        &mut carrier,
        &path("point.label"),
        Value::String("b")
    ));
    assert_eq!(carrier.point.as_ref().unwrap().label.as_deref(), Some("b"));
    assert!(write(&mut carrier, &path("point"), Value::None));
    assert_eq!(carrier.point, None);
    assert!(!write(&mut carrier, &path("point.x"), Value::F32(1.0)));
}

#[test]
fn option_entities_remap() {
    let mut carrier = Carrier {
        point: None,
        target: Some(entity(1)),
        count: None,
    };
    EntityMapper::apply(&mut carrier, &|_| entity(8)).unwrap();
    assert_eq!(carrier.target, Some(entity(8)));
    carrier.target = None;
    EntityMapper::apply(&mut carrier, &|_| entity(9)).unwrap();
    assert_eq!(carrier.target, None);
    let planned = Schema::planned::<Carrier>();
    assert!(
        planned
            .references
            .contains::<Option<tessera_reflect::Entity>>()
    );
    assert!(!planned.references.contains::<Option<Point>>());
}

#[test]
fn an_invalid_presence_tag_is_refused() {
    let (schema, mut bytes) = save(&Some(1u32));
    bytes[0] = 2;
    assert!(load::<Option<u32>>((schema, bytes)).is_err());
}
