//! `DynValue`: reading any reflected value, building one back through `ValuePlan` or into a
//! `RecordLayout` record, the number rules and the named errors.

use super::codec::{NoContext, entity};
use std::any::type_name;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tessera_math::{DVec3, Quat, Vec3, WorldTransform};
use tessera_reflect::{
    DynError, DynValue, Entity, FieldPath, Kind, MAX_EXACT_INTEGER, Record, RecordLayout, Reflect,
    ReflectError, RuntimeField, RuntimeSchema, RuntimeType, Schema, SchemaInfo, Value, ValuePlan,
};

/// What a unit is doing.
#[derive(Reflect, Clone, Debug, PartialEq)]
enum Order {
    Idle,
    Move { to: Vec3, speed: f32 },
    Follow(Entity),
}

/// A part of a scene, built partially in lists.
#[derive(Reflect, Clone, Debug, PartialEq)]
struct Part {
    id: u32,
    weight: f64,
    #[reflect(default = default_tint)]
    tint: [f32; 3],
}

/// The declared tint.
fn default_tint() -> [f32; 3] {
    [1.0, 0.5, 0.25]
}

/// A value with every kind of member.
#[derive(Reflect, Clone, Debug, PartialEq)]
struct Scene {
    name: String,
    flag: bool,
    small: i32,
    big: u64,
    order: Order,
    parts: Vec<Part>,
    table: BTreeMap<String, u32>,
    maybe: Option<f32>,
    far: DVec3,
    spin: Quat,
    pose: WorldTransform,
    owner: Entity,
}

/// A full scene.
fn scene() -> Scene {
    Scene {
        name: "dock".to_owned(),
        flag: true,
        small: -4,
        big: u64::MAX,
        order: Order::Move {
            to: Vec3::new(1.0, 2.0, 3.0),
            speed: 4.5,
        },
        parts: vec![
            Part {
                id: 1,
                weight: 2.0,
                tint: [0.0; 3],
            },
            Part {
                id: 2,
                weight: 0.5,
                tint: [1.0; 3],
            },
        ],
        table: BTreeMap::from([("a".to_owned(), 1), ("b".to_owned(), 2)]),
        maybe: Some(0.25),
        far: DVec3::new(1e15, 0.0, -1.0),
        spin: Quat::IDENTITY,
        pose: WorldTransform::IDENTITY,
        owner: entity(5),
    }
}

/// Build a `T` from `value` with a fresh plan.
fn build<T: Reflect>(value: &DynValue) -> Result<T, DynError> {
    ValuePlan::new(&Schema::of::<T>())?.build(value, &NoContext)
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
fn a_read_value_builds_back_equal() {
    let scene = scene();
    let value = DynValue::of(&scene).unwrap();
    let DynValue::Struct(members) = &value else {
        panic!("not a struct: {value:?}");
    };
    assert_eq!(
        members[0],
        ("name".to_owned(), DynValue::String("dock".to_owned()))
    );
    assert_eq!(
        members[11],
        ("owner".to_owned(), DynValue::Entity(entity(5)))
    );
    assert_eq!(build::<Scene>(&value).unwrap(), scene);
    let follow = Order::Follow(entity(7));
    assert_eq!(
        build::<Order>(&DynValue::of(&follow).unwrap()).unwrap(),
        follow
    );
}

#[test]
fn omitted_members_take_declared_defaults_then_missing_values() {
    let parts = DynValue::List(vec![
        record(&[("id", DynValue::U32(1))]),
        record(&[
            ("weight", DynValue::Number(3.0)),
            (
                "tint",
                DynValue::List(vec![
                    DynValue::Number(0.0),
                    DynValue::Number(0.0),
                    DynValue::Number(1.0),
                ]),
            ),
        ]),
    ]);
    let built: Vec<Part> = build(&parts).unwrap();
    assert_eq!(
        built,
        [
            Part {
                id: 1,
                weight: 0.0,
                tint: default_tint(),
            },
            Part {
                id: 0,
                weight: 3.0,
                tint: [0.0, 0.0, 1.0],
            },
        ]
    );
    let order = DynValue::Enum("Move".to_owned(), Vec::new());
    assert_eq!(
        build::<Order>(&order).unwrap(),
        Order::Move {
            to: Vec3::ZERO,
            speed: 0.0
        }
    );
}

/// A list of members that cannot be left out.
#[derive(Reflect, Debug)]
struct Crew {
    #[allow(dead_code, reason = "read only through reflection")]
    members: Vec<Needs>,
}

/// An entity member without a missing value.
#[derive(Reflect, Debug)]
struct Needs {
    #[allow(dead_code, reason = "read only through reflection")]
    id: u32,
    #[allow(dead_code, reason = "read only through reflection")]
    owner: Entity,
}

#[test]
fn an_omitted_required_member_is_missing_at_its_path() {
    let crew = record(&[(
        "members",
        DynValue::List(vec![
            record(&[("owner", DynValue::Entity(entity(1)))]),
            record(&[("id", DynValue::U32(2))]),
        ]),
    )]);
    let error = build::<Crew>(&crew).unwrap_err();
    assert_eq!(
        error,
        DynError::Missing {
            path: "members[1].owner".to_owned(),
            ty: type_name::<Entity>(),
        }
    );
    assert!(
        error
            .to_string()
            .starts_with("members[1].owner: missing required member")
    );
    assert_eq!(ReflectError::from(error.clone()).0, error.to_string());
}

#[test]
fn unknown_names_and_wrong_shapes_are_named_with_their_paths() {
    let cases = [
        (
            record(&[("nope", DynValue::U32(1))]),
            DynError::UnknownMember {
                path: String::new(),
                name: "nope".to_owned(),
            },
        ),
        (
            record(&[("order", DynValue::Enum("Run".to_owned(), Vec::new()))]),
            DynError::UnknownVariant {
                path: "order".to_owned(),
                name: "Run".to_owned(),
            },
        ),
        (
            record(&[("flag", DynValue::U32(1))]),
            DynError::WrongType {
                path: "flag".to_owned(),
                expected: "bool",
            },
        ),
        (
            record(&[("small", DynValue::U64(1 << 40))]),
            DynError::OutOfRange {
                path: "small".to_owned(),
            },
        ),
        (
            record(&[("small", DynValue::Number(1.5))]),
            DynError::Inexact {
                path: "small".to_owned(),
            },
        ),
        (
            record(&[(
                "parts",
                DynValue::List(vec![record(&[(
                    "tint",
                    DynValue::List(vec![DynValue::F32(1.0)]),
                )])]),
            )]),
            DynError::Length {
                path: "parts[0].tint".to_owned(),
                expected: 3,
            },
        ),
        (
            record(&[(
                "order",
                DynValue::Enum(
                    "Move".to_owned(),
                    vec![("to".to_owned(), DynValue::F32(1.0))],
                ),
            )]),
            DynError::WrongType {
                path: "order.Move.to".to_owned(),
                expected: "vec3",
            },
        ),
        (
            record(&[(
                "table",
                DynValue::Map(vec![(
                    DynValue::String("k".to_owned()),
                    DynValue::String("v".to_owned()),
                )]),
            )]),
            DynError::WrongType {
                path: "table[\"k\"]".to_owned(),
                expected: "u32",
            },
        ),
    ];
    for (value, expected) in cases {
        assert_eq!(build::<Scene>(&value).unwrap_err(), expected);
    }
}

#[test]
fn members_and_map_keys_given_twice_are_invalid() {
    let twice = record(&[
        ("flag", DynValue::Bool(true)),
        ("flag", DynValue::Bool(false)),
    ]);
    assert!(matches!(
        build::<Scene>(&twice).unwrap_err(),
        DynError::Invalid { path, .. } if path == "flag"
    ));
    let twice = |key: DynValue| {
        DynValue::Map(vec![
            (key.clone(), DynValue::U32(1)),
            (key, DynValue::U32(2)),
        ])
    };
    let given_twice = |path: &str| DynError::Invalid {
        path: path.to_owned(),
        message: "map key given twice".to_owned(),
    };
    let text = twice(DynValue::String("k".to_owned()));
    assert_eq!(
        build::<BTreeMap<String, u32>>(&text).unwrap_err(),
        given_twice("[\"k\"]")
    );
    let owner = twice(DynValue::Entity(entity(3)));
    assert_eq!(
        build::<HashMap<Entity, u32>>(&owner).unwrap_err(),
        given_twice("[entity(3,0)]"),
        "one entity is one key wherever it appears"
    );
}

#[test]
fn map_entries_build_in_any_order() {
    let map = DynValue::Map(vec![
        (DynValue::U32(9), DynValue::String("z".to_owned())),
        (DynValue::U32(1), DynValue::String("a".to_owned())),
    ]);
    let built: BTreeMap<u32, String> = build(&map).unwrap();
    assert_eq!(
        built,
        BTreeMap::from([(1, "a".to_owned()), (9, "z".to_owned())])
    );
}

#[test]
fn numbers_convert_only_when_exact_and_in_range() {
    let exact = MAX_EXACT_INTEGER as f64;
    assert_eq!(
        build::<u64>(&DynValue::Number(exact)).unwrap(),
        MAX_EXACT_INTEGER
    );
    for (number, error) in [
        (
            exact + 1.0,
            DynError::Inexact {
                path: String::new(),
            },
        ),
        (
            0.5,
            DynError::Inexact {
                path: String::new(),
            },
        ),
        (
            f64::NAN,
            DynError::Inexact {
                path: String::new(),
            },
        ),
        (
            -1.0,
            DynError::OutOfRange {
                path: String::new(),
            },
        ),
    ] {
        assert_eq!(build::<u64>(&DynValue::Number(number)).unwrap_err(), error);
    }
    assert_eq!(build::<i32>(&DynValue::Number(-7.0)).unwrap(), -7);
    assert_eq!(build::<f32>(&DynValue::Number(0.1)).unwrap(), 0.1f64 as f32);
    assert_eq!(build::<Option<u32>>(&DynValue::None).unwrap(), None);
    assert_eq!(
        build::<Option<u32>>(&DynValue::Number(3.0)).unwrap(),
        Some(3)
    );
}

#[test]
fn as_f64_refuses_wide_integers_and_non_numbers() {
    let wide = MAX_EXACT_INTEGER + 1;
    assert_eq!(
        Value::U64(MAX_EXACT_INTEGER).as_f64().unwrap(),
        MAX_EXACT_INTEGER as f64
    );
    assert_eq!(
        Value::U64(wide).as_f64().unwrap_err(),
        DynError::Inexact {
            path: String::new()
        }
    );
    assert_eq!(
        DynValue::U64(wide).as_f64().unwrap_err(),
        DynError::Inexact {
            path: String::new()
        }
    );
    assert!(matches!(
        DynValue::String("1".to_owned()).as_f64().unwrap_err(),
        DynError::WrongType { .. }
    ));
    assert_eq!(DynValue::I32(-2).as_f64().unwrap(), -2.0);
    assert_eq!(DynValue::Number(0.5).as_f64().unwrap(), 0.5);
}

#[test]
fn leaves_convert_both_ways() {
    assert_eq!(DynValue::from(Value::None), DynValue::None);
    for (value, kind) in [
        (Value::U64(3), Kind::U64),
        (Value::Enum("Idle"), Kind::Enum(Vec::new())),
        (Value::DVec3([1.0; 3]), Kind::DVec3),
    ] {
        assert_eq!(DynValue::from(value).as_leaf(&kind, "").unwrap(), value);
    }
}

#[test]
fn at_mut_selects_the_part_a_path_names() {
    let schema = Arc::new(Schema::of::<Scene>());
    let path = |text| FieldPath::new(Arc::clone(&schema), text).unwrap();
    let mut value = DynValue::of(&scene()).unwrap();
    *value.at_mut(&path("parts[1].id")).unwrap() = DynValue::U32(9);
    *value.at_mut(&path("table[\"b\"]")).unwrap() = DynValue::U32(5);
    let built = build::<Scene>(&value).unwrap();
    assert_eq!((built.parts[1].id, built.table["b"]), (9, 5));
    for absent in ["parts[2].id", "table[\"z\"]", "order.Follow.0"] {
        assert!(value.at_mut(&path(absent)).is_none(), "{absent}");
    }
}

#[test]
fn at_mut_finds_members_of_a_hand_built_value_by_name() {
    let schema = Arc::new(Schema::of::<Scene>());
    let path = |text| FieldPath::new(Arc::clone(&schema), text).unwrap();
    let speed = ("speed".to_owned(), DynValue::F32(1.0));
    let mut built = record(&[
        ("small", DynValue::I32(1)),
        ("name", DynValue::String("x".to_owned())),
        ("order", DynValue::Enum("Move".to_owned(), vec![speed])),
    ]);
    assert_eq!(
        built.at_mut(&path("name")),
        Some(&mut DynValue::String("x".to_owned()))
    );
    assert_eq!(built.at_mut(&path("small")), Some(&mut DynValue::I32(1)));
    assert_eq!(
        built.at_mut(&path("order.Move.speed")),
        Some(&mut DynValue::F32(1.0))
    );
    for absent in ["flag", "order.Move.to"] {
        assert!(
            built.at_mut(&path(absent)).is_none(),
            "{absent} is left out"
        );
    }
    let counts = Arc::new(Schema::of::<BTreeMap<u32, u32>>());
    let three = FieldPath::new(counts, "[3]").unwrap();
    let mut map = DynValue::Map(vec![(DynValue::Number(3.0), DynValue::U32(7))]);
    assert_eq!(
        map.at_mut(&three),
        Some(&mut DynValue::U32(7)),
        "a number key selects as the integer key build reads"
    );
}

#[test]
fn record_layouts_read_and_write_whole_values() {
    let field = |name: &str, offset, kind| RuntimeField {
        name: name.into(),
        offset,
        kind,
    };
    let layout = RecordLayout::new(RuntimeSchema {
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
    })
    .unwrap();
    let schema = Arc::new(layout.schema().clone());
    let path = |text| FieldPath::new(Arc::clone(&schema), text).unwrap();
    let mut data = vec![0xff; 16];
    data[0] = 1;
    let mut data = Record::from(data);
    let none = SchemaInfo::default();
    let levels = DynValue::List([1.0, 2.0, 3.0].map(DynValue::Number).to_vec());
    layout
        .write_value(
            &mut data.view_mut(),
            &path(""),
            &record(&[("levels", levels)]),
            &none,
        )
        .unwrap();
    assert_eq!(
        layout.read_value(data.view(), &path("")).unwrap(),
        record(&[
            ("active", DynValue::Bool(false)),
            (
                "levels",
                DynValue::List([1, 2, 3].map(DynValue::U32).to_vec())
            ),
        ])
    );
    assert_eq!(
        layout
            .write_value(
                &mut data.view_mut(),
                &path("levels"),
                &DynValue::List(Vec::new()),
                &none
            )
            .unwrap_err(),
        DynError::Length {
            path: "levels".to_owned(),
            expected: 3,
        }
    );
}

#[test]
fn a_plan_reads_any_node_of_its_schema() {
    let scene = scene();
    let schema = Schema::of::<Scene>();
    let plan = ValuePlan::new(&schema).unwrap();
    let Kind::Struct(fields) = &schema.nodes[0] else {
        panic!("not a struct");
    };
    let read = plan.read(&scene.order, fields[4].node).unwrap();
    assert_eq!(read, DynValue::of(&scene.order).unwrap());
}
