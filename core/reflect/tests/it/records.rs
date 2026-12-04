//! Runtime records: slot and node numbering, slot strides, the slot and flattened node bounds,
//! the rule that every member and element holds a byte or a slot, record checks, leaf and value
//! reads and writes of every kind, declared defaults and layout conversion.

use super::codec::entity;
use std::borrow::Cow;
use std::sync::Arc;
use tessera_reflect::{
    ConvertPlan, DynError, DynValue, FieldPath, Kind, MAX_RUNTIME_SLOTS, MemberInfo, NodeInfo,
    Record, RecordLayout, RuntimeField, RuntimeSchema, RuntimeType, SchemaInfo, Value,
};

/// A field of `kind` named `name` at byte `offset`.
fn field(name: &str, offset: usize, kind: RuntimeType) -> RuntimeField {
    RuntimeField {
        name: name.into(),
        offset,
        kind,
    }
}

/// A record declaration of `size` bytes, alignment 8, over `fields`.
fn declare(size: usize, fields: Vec<RuntimeField>) -> RecordLayout {
    RecordLayout::new(RuntimeSchema {
        size,
        align: 8,
        root: RuntimeType::Struct(fields),
    })
    .unwrap()
}

/// `hp` (u32 at 0), `state` (enum at 4), `name` (string) and `owner` (entity).
fn unit() -> RecordLayout {
    let states = RuntimeType::Enum(vec!["Idle".into(), "Run".into()]);
    declare(
        8,
        vec![
            field("hp", 0, RuntimeType::U32),
            field("state", 4, states),
            field("name", 8, RuntimeType::String),
            field("owner", 8, RuntimeType::Entity),
        ],
    )
}

/// The path `text` over `layout`'s schema.
fn path(layout: &RecordLayout, text: &str) -> FieldPath {
    FieldPath::new(Arc::new(layout.schema().clone()), text).unwrap()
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

/// Annotations giving root member `member` of a struct of `count` members `default`.
fn default_of(count: usize, member: usize, default: DynValue) -> SchemaInfo {
    let mut members = vec![MemberInfo::default(); count];
    members[member].default_value = Some(default);
    let mut root = NodeInfo::default();
    root.members = Cow::Owned(members);
    SchemaInfo { nodes: vec![root] }
}

#[test]
fn slot_leaves_take_no_bytes_and_number_their_nodes_in_preorder() {
    let layout = unit();
    assert_eq!((layout.string_slots(), layout.entity_slots()), (1, 1));
    let kinds: Vec<&str> = layout.schema().nodes.iter().map(Kind::name).collect();
    assert_eq!(
        kinds,
        ["struct", "u32", "enum", "string", "option", "entity"],
        "an entity leaf is an option node followed by its entity node"
    );
    assert_eq!(
        layout.zeroed(),
        Record::new(vec![0; 8], [Box::default()], [None])
    );
}

#[test]
fn arrays_flatten_their_slots_with_per_element_strides() {
    let element = RuntimeType::Struct(vec![
        field("n", 0, RuntimeType::U32),
        field("tag", 4, RuntimeType::String),
        field("who", 4, RuntimeType::Entity),
    ]);
    let layout = RecordLayout::new(RuntimeSchema {
        size: 12,
        align: 4,
        root: RuntimeType::Array(Box::new(element), 3),
    })
    .unwrap();
    assert_eq!((layout.string_slots(), layout.entity_slots()), (3, 3));
    let mut row = layout.zeroed();
    for i in 0..3u32 {
        let at = |member: &str| layout.leaf(path(&layout, &format!("[{i}].{member}")).steps());
        let tag = format!("tag {i}");
        let mut view = row.view_mut();
        assert!(layout.write_leaf(at("n").unwrap(), &mut view, Value::U32(i + 1)));
        assert!(layout.write_leaf(at("tag").unwrap(), &mut view, Value::String(&tag)));
        assert!(layout.write_leaf(at("who").unwrap(), &mut view, Value::Entity(entity(i))));
    }
    let view = row.view();
    assert_eq!(view.bytes()[8..12], 3u32.to_le_bytes());
    assert_eq!(&*view.strings()[2], "tag 2");
    assert_eq!(view.entities()[1], Some(entity(1)));
    assert!(layout.leaf(path(&layout, "[2]").steps()).is_none());
    let items = DynValue::List(vec![
        record(&[]),
        record(&[("n", DynValue::Bool(true))]),
        record(&[]),
    ]);
    let root = path(&layout, "");
    let none = SchemaInfo::default();
    assert_eq!(
        layout
            .write_value(&mut row.view_mut(), &root, &items, &none)
            .unwrap_err(),
        DynError::WrongType {
            path: "[1].n".into(),
            expected: "u32",
        },
        "a nested member's error names its element and member"
    );
}

#[test]
fn more_slots_than_the_bound_are_refused() {
    let strings = |n| RuntimeSchema {
        size: 0,
        align: 1,
        root: RuntimeType::Array(Box::new(RuntimeType::String), n),
    };
    let most = RecordLayout::new(strings(MAX_RUNTIME_SLOTS)).unwrap();
    assert_eq!(most.string_slots(), MAX_RUNTIME_SLOTS);
    let error = RecordLayout::new(strings(MAX_RUNTIME_SLOTS + 1)).unwrap_err();
    assert!(error.0.contains("string and entity slots"), "{error}");
    let mixed = RuntimeSchema {
        size: 0,
        align: 1,
        root: RuntimeType::Struct(vec![
            field("a", 0, strings(MAX_RUNTIME_SLOTS).root),
            field("b", 0, RuntimeType::Entity),
        ]),
    };
    assert!(RecordLayout::new(mixed).is_err());
}

#[test]
fn members_and_elements_must_hold_a_byte_or_a_slot() {
    let empty = || RuntimeType::Struct(Vec::new());
    let root = |root| RuntimeSchema {
        size: 0,
        align: 4,
        root,
    };
    RecordLayout::new(root(empty())).unwrap();
    RecordLayout::new(root(RuntimeType::Array(Box::new(RuntimeType::U32), 0))).unwrap();
    for refused in [
        RuntimeType::Struct(vec![field("none", 0, empty())]),
        RuntimeType::Array(Box::new(empty()), 4),
        RuntimeType::Struct(vec![field(
            "none",
            0,
            RuntimeType::Array(Box::new(RuntimeType::String), 0),
        )]),
        RuntimeType::Array(Box::new(RuntimeType::Array(Box::new(empty()), 2)), 2),
    ] {
        let error = RecordLayout::new(root(refused.clone())).unwrap_err();
        assert!(
            error.0.contains("holds no byte or slot"),
            "{refused:?}: {error}"
        );
    }
    let slots = RuntimeType::Struct(vec![field("name", 0, RuntimeType::String)]);
    RecordLayout::new(root(RuntimeType::Array(Box::new(slots), 4))).unwrap();
}

#[test]
fn nesting_that_flattens_past_the_node_bound_is_refused() {
    let flags = |outer| RuntimeSchema {
        size: outer << 12,
        align: 1,
        root: RuntimeType::Array(
            Box::new(RuntimeType::Array(Box::new(RuntimeType::Bool), 1 << 12)),
            outer,
        ),
    };
    RecordLayout::new(flags(1 << 11)).unwrap();
    // 2^24 flags fit the size bound, but the array nodes flatten to 2^12 + 1 more nodes.
    let error = RecordLayout::new(flags(1 << 12)).unwrap_err();
    assert!(error.0.contains("flattens to more than"), "{error}");
}

#[test]
fn leaf_types_give_their_natural_layout() {
    let enumeration = RuntimeType::Enum(vec!["A".into()]);
    for (ty, layout) in [
        (RuntimeType::Bool, (1, 1)),
        (RuntimeType::U64, (8, 8)),
        (RuntimeType::Vec3, (12, 4)),
        (RuntimeType::Quat, (16, 4)),
        (enumeration, (4, 4)),
        (RuntimeType::String, (0, 1)),
        (RuntimeType::Entity, (0, 1)),
    ] {
        assert_eq!(ty.leaf_layout(), Some(layout), "{ty:?}");
    }
    let array = RuntimeType::Array(Box::new(RuntimeType::U32), 2);
    assert_eq!(array.leaf_layout(), None);
    assert_eq!(RuntimeType::Struct(Vec::new()).leaf_layout(), None);
}

#[test]
fn enums_need_distinct_non_empty_variants() {
    for names in [vec![], vec![String::new()], vec!["A".into(), "A".into()]] {
        let layout = RuntimeSchema {
            size: 4,
            align: 4,
            root: RuntimeType::Enum(names),
        };
        assert!(RecordLayout::new(layout).is_err());
    }
}

#[test]
fn check_refuses_wrong_sizes_slot_counts_booleans_and_enum_indices() {
    let layout = unit();
    assert!(layout.check(layout.zeroed().view()).is_ok());
    let mut short = vec![0; 8];
    short.pop();
    for bad in [
        Record::new(short, [Box::default()], [None]),
        Record::new(vec![0; 8], [], [None]),
        Record::new(vec![0; 8], [Box::default()], [None, None]),
    ] {
        assert!(layout.check(bad.view()).is_err());
    }
    let mut index = layout.zeroed();
    index.view_mut().bytes()[4] = 2;
    assert!(layout.check(index.view()).is_err(), "two variants");
    let flag = RecordLayout::new(RuntimeSchema {
        size: 1,
        align: 1,
        root: RuntimeType::Bool,
    })
    .unwrap();
    assert!(flag.check(Record::from(vec![2]).view()).is_err());
    let mut out = [0xff];
    assert!(flag.canonical(&[1], &mut out).is_ok());
    assert_eq!(out, [1]);
}

#[test]
fn every_leaf_kind_reads_and_writes() {
    let layout = unit();
    let mut row = layout.zeroed();
    let leaf = |text| layout.leaf(path(&layout, text).steps()).unwrap();
    let mut view = row.view_mut();
    assert!(layout.write_leaf(leaf("hp"), &mut view, Value::U32(7)));
    assert!(layout.write_leaf(leaf("state"), &mut view, Value::Enum("Run")));
    assert!(!layout.write_leaf(leaf("state"), &mut view, Value::Enum("Fly")));
    assert!(
        !leaf("state").write(&mut view, Value::Enum("Run")),
        "needs the layout"
    );
    assert!(layout.write_leaf(leaf("name"), &mut view, Value::String("scout")));
    assert!(layout.write_leaf(leaf("owner"), &mut view, Value::Entity(entity(4))));
    assert!(!layout.write_leaf(leaf("name"), &mut view, Value::U32(1)));
    let read = |text| layout.read_leaf(leaf(text), row.view());
    assert_eq!(read("hp"), Some(Value::U32(7)));
    assert_eq!(read("state"), Some(Value::Enum("Run")));
    assert_eq!(leaf("state").read(row.view()), None);
    assert_eq!(read("name"), Some(Value::String("scout")));
    assert_eq!(read("owner"), Some(Value::Entity(entity(4))));
    let mut view = row.view_mut();
    assert!(layout.write_leaf(leaf("owner"), &mut view, Value::None));
    assert_eq!(
        layout.read_leaf(leaf("owner"), row.view()),
        Some(Value::None)
    );
}

#[test]
fn whole_values_read_and_write_by_member_name() {
    let layout = unit();
    let mut row = layout.zeroed();
    let root = path(&layout, "");
    let value = record(&[
        ("hp", DynValue::Number(9.0)),
        ("state", DynValue::Enum("Run".into(), Vec::new())),
        ("name", DynValue::String("north".into())),
        ("owner", DynValue::Entity(entity(2))),
    ]);
    let none = SchemaInfo::default();
    layout
        .write_value(&mut row.view_mut(), &root, &value, &none)
        .unwrap();
    assert_eq!(
        layout.read_value(row.view(), &root).unwrap(),
        record(&[
            ("hp", DynValue::U32(9)),
            ("state", DynValue::Enum("Run".into(), Vec::new())),
            ("name", DynValue::String("north".into())),
            ("owner", DynValue::Entity(entity(2))),
        ])
    );
    let owner = path(&layout, "owner");
    layout
        .write_value(&mut row.view_mut(), &owner, &DynValue::None, &none)
        .unwrap();
    assert_eq!(
        layout.read_value(row.view(), &owner).unwrap(),
        DynValue::None
    );
    let wrong = |text: &str, value: DynValue| {
        let mut copy = row.clone();
        layout
            .write_value(&mut copy.view_mut(), &path(&layout, text), &value, &none)
            .unwrap_err()
    };
    assert!(matches!(
        wrong("name", DynValue::U32(1)),
        DynError::WrongType { .. }
    ));
    assert!(matches!(
        wrong("state", DynValue::Enum("Fly".into(), Vec::new())),
        DynError::UnknownVariant { .. }
    ));
    assert!(matches!(
        wrong("owner", DynValue::Bool(true)),
        DynError::WrongType { .. }
    ));
}

#[test]
fn absent_members_take_their_declared_default() {
    let layout = unit();
    let info = default_of(4, 2, DynValue::String("unnamed".into()));
    let mut row = layout.zeroed();
    let root = path(&layout, "");
    layout
        .write_value(&mut row.view_mut(), &root, &record(&[]), &info)
        .unwrap();
    assert_eq!(&*row.view().strings()[0], "unnamed");
    assert_eq!(layout.template(&info).unwrap(), row);
    let state = default_of(4, 1, DynValue::Enum("Run".into(), Vec::new()));
    assert_eq!(layout.template(&state).unwrap().view().bytes()[4], 1);
    let owner = default_of(4, 3, DynValue::Entity(entity(1)));
    assert!(matches!(
        layout.template(&owner).unwrap_err(),
        DynError::Invalid { path, .. } if path == "owner"
    ));
    let bad = default_of(4, 0, DynValue::String("x".into()));
    assert!(layout.template(&bad).is_err());
}

#[test]
fn conversion_copies_widens_adds_and_drops_by_name() {
    let from = declare(
        16,
        vec![
            field("keep", 0, RuntimeType::U32),
            field("wide", 4, RuntimeType::F32),
            field("count", 8, RuntimeType::I32),
            field("old", 12, RuntimeType::U32),
            field("label", 16, RuntimeType::String),
        ],
    );
    let to = RecordLayout::new(RuntimeSchema {
        size: 32,
        align: 8,
        root: RuntimeType::Struct(vec![
            field("label", 0, RuntimeType::String),
            field("count", 0, RuntimeType::F64),
            field("wide", 8, RuntimeType::F64),
            field("keep", 16, RuntimeType::U64),
            field("fresh", 24, RuntimeType::U32),
            field("named", 28, RuntimeType::U32),
        ]),
    })
    .unwrap();
    let defaults = default_of(6, 5, DynValue::U32(42));
    let plan = ConvertPlan::new(&from, &to, &defaults).unwrap();
    let report = plan.report();
    assert_eq!(report.kept, ["label"]);
    assert_eq!(report.widened, ["count", "wide", "keep"]);
    assert_eq!(report.added, ["fresh", "named"]);
    assert_eq!(report.dropped, ["old"]);
    assert!(plan.drops() && !plan.is_identity());
    let mut source = from.zeroed();
    let mut view = source.view_mut();
    view.bytes()[0..4].copy_from_slice(&7u32.to_le_bytes());
    view.bytes()[4..8].copy_from_slice(&1.5f32.to_le_bytes());
    view.bytes()[8..12].copy_from_slice(&(-3i32).to_le_bytes());
    view.strings()[0] = "kept".into();
    let out = plan.apply(source.view());
    let read = |text: &str| to.read_value(out.view(), &path(&to, text)).unwrap();
    assert_eq!(read("keep"), DynValue::U64(7));
    assert_eq!(read("wide"), DynValue::F64(1.5));
    assert_eq!(read("count"), DynValue::F64(-3.0));
    assert_eq!(read("label"), DynValue::String("kept".into()));
    assert_eq!(read("fresh"), DynValue::U32(0));
    assert_eq!(read("named"), DynValue::U32(42));
}

#[test]
fn nested_structs_and_array_prefixes_convert_and_enums_map_by_name() {
    let inner = |extra: bool| {
        let mut fields = vec![field("x", 0, RuntimeType::U32)];
        if extra {
            fields.push(field("y", 4, RuntimeType::U32));
        }
        RuntimeType::Struct(fields)
    };
    let layout = |len, extra, variants: &[&str]| RuntimeSchema {
        size: 32,
        align: 4,
        root: RuntimeType::Struct(vec![
            field(
                "mode",
                0,
                RuntimeType::Enum(variants.iter().map(|v| (*v).into()).collect()),
            ),
            field("list", 4, RuntimeType::Array(Box::new(inner(extra)), len)),
        ]),
    };
    let from = RecordLayout::new(layout(3, false, &["A", "B", "C"])).unwrap();
    let to = RecordLayout::new(layout(2, true, &["C", "A"])).unwrap();
    let plan = ConvertPlan::new(&from, &to, &SchemaInfo::default()).unwrap();
    let report = plan.report();
    assert_eq!(report.kept, ["mode", "list[].x"]);
    assert_eq!(report.added, ["list[].y"]);
    assert_eq!(report.dropped, ["mode.B", "list[2..3]"]);
    let mut source = from.zeroed();
    let mut view = source.view_mut();
    view.bytes()[0..4].copy_from_slice(&2u32.to_le_bytes());
    view.bytes()[8..12].copy_from_slice(&5u32.to_le_bytes());
    let out = plan.apply(source.view());
    let read = |text: &str| to.read_value(out.view(), &path(&to, text)).unwrap();
    assert_eq!(read("mode"), DynValue::Enum("C".into(), Vec::new()));
    assert_eq!(read("list[1].x"), DynValue::U32(5));
    let mut dropped = from.zeroed();
    dropped.view_mut().bytes()[0..4].copy_from_slice(&1u32.to_le_bytes());
    let out = plan.apply(dropped.view());
    assert_eq!(
        to.read_value(out.view(), &path(&to, "mode")).unwrap(),
        DynValue::Enum("C".into(), Vec::new()),
        "a dropped variant takes the target's absent value"
    );
}

#[test]
fn every_shared_element_converts_its_bytes_slots_and_variants() {
    let element = |widen: RuntimeType, states: &[&str], extra: bool| {
        let mut fields = vec![
            field("n", 0, widen),
            field(
                "state",
                8,
                RuntimeType::Enum(states.iter().map(|s| (*s).into()).collect()),
            ),
            field("tag", 12, RuntimeType::String),
            field("who", 12, RuntimeType::Entity),
        ];
        if extra {
            fields.insert(0, field("note", 12, RuntimeType::String));
        }
        RuntimeType::Struct(fields)
    };
    let layout = |element, len| RuntimeSchema {
        size: 16 * len,
        align: 8,
        root: RuntimeType::Struct(vec![field(
            "items",
            0,
            RuntimeType::Array(Box::new(element), len),
        )]),
    };
    let from = RecordLayout::new(layout(element(RuntimeType::U32, &["A", "B"], false), 3)).unwrap();
    let to = RecordLayout::new(layout(element(RuntimeType::U64, &["B", "A"], true), 4)).unwrap();
    let plan = ConvertPlan::new(&from, &to, &SchemaInfo::default()).unwrap();
    let report = plan.report();
    assert_eq!(report.widened, ["items[].n"]);
    assert_eq!(report.kept, ["items[].state", "items[].tag", "items[].who"]);
    assert_eq!(report.added, ["items[].note", "items[3..4]"]);
    assert!(!plan.drops());
    let mut source = from.zeroed();
    let mut view = source.view_mut();
    for i in 0..3u32 {
        let at = |member: &str| from.leaf(path(&from, &format!("items[{i}].{member}")).steps());
        let (tag, state) = (format!("tag {i}"), ["A", "B"][i as usize % 2]);
        assert!(from.write_leaf(at("n").unwrap(), &mut view, Value::U32(10 + i)));
        assert!(from.write_leaf(at("state").unwrap(), &mut view, Value::Enum(state)));
        assert!(from.write_leaf(at("tag").unwrap(), &mut view, Value::String(&tag)));
        assert!(from.write_leaf(at("who").unwrap(), &mut view, Value::Entity(entity(i))));
    }
    let out = plan.apply(source.view());
    for i in 0..4u32 {
        let read = |member: &str| {
            let at = to.leaf(path(&to, &format!("items[{i}].{member}")).steps());
            to.read_leaf(at.unwrap(), out.view())
        };
        if i == 3 {
            assert_eq!(read("n"), Some(Value::U64(0)), "an added element is absent");
            assert_eq!(read("who"), Some(Value::None));
            continue;
        }
        let (tag, state) = (format!("tag {i}"), ["A", "B"][i as usize % 2]);
        assert_eq!(read("n"), Some(Value::U64(u64::from(10 + i))));
        assert_eq!(read("state"), Some(Value::Enum(state)));
        assert_eq!(read("tag"), Some(Value::String(&tag)));
        assert_eq!(read("who"), Some(Value::Entity(entity(i))));
        assert_eq!(read("note"), Some(Value::String("")));
    }
}

#[test]
fn nested_arrays_convert_every_shared_element_of_every_level() {
    let grid = |leaf: RuntimeType, rows: usize, columns: usize, size: usize| {
        let row = RuntimeType::Array(Box::new(leaf), columns);
        declare(
            size,
            vec![field("grid", 0, RuntimeType::Array(Box::new(row), rows))],
        )
    };
    let from = grid(RuntimeType::U32, 2, 3, 24);
    let to = grid(RuntimeType::U64, 3, 2, 48);
    let plan = ConvertPlan::new(&from, &to, &SchemaInfo::default()).unwrap();
    let report = plan.report();
    assert_eq!(report.widened, ["grid[][]"]);
    assert_eq!(report.added, ["grid[2..3]"]);
    assert_eq!(report.dropped, ["grid[][2..3]"]);
    assert_eq!(plan.dropped().collect::<Vec<_>>(), report.dropped);
    let mut source = from.zeroed();
    let mut view = source.view_mut();
    for (i, j) in (0..2).flat_map(|i| (0..3).map(move |j| (i, j))) {
        let at = from.leaf(path(&from, &format!("grid[{i}][{j}]")).steps());
        assert!(from.write_leaf(at.unwrap(), &mut view, Value::U32(10 * i + j)));
    }
    let out = plan.apply(source.view());
    for (i, j) in (0..3u32).flat_map(|i| (0..2).map(move |j| (i, j))) {
        let at = to.leaf(path(&to, &format!("grid[{i}][{j}]")).steps());
        let expected = Value::U64(if i < 2 { u64::from(10 * i + j) } else { 0 });
        assert_eq!(to.read_leaf(at.unwrap(), out.view()), Some(expected));
    }
}

#[test]
fn whole_values_refuse_unknown_and_repeated_members() {
    let layout = unit();
    let root = path(&layout, "");
    let none = SchemaInfo::default();
    let write = |value: DynValue| {
        let mut row = layout.zeroed();
        layout.write_value(&mut row.view_mut(), &root, &value, &none)
    };
    assert_eq!(
        write(record(&[
            ("hp", DynValue::U32(1)),
            ("mana", DynValue::U32(2))
        ]))
        .unwrap_err(),
        DynError::UnknownMember {
            path: String::new(),
            name: "mana".into(),
        }
    );
    assert_eq!(
        write(record(&[
            ("hp", DynValue::U32(1)),
            ("hp", DynValue::U32(2))
        ]))
        .unwrap_err(),
        DynError::Invalid {
            path: "hp".into(),
            message: "member given twice".into(),
        }
    );
}

#[test]
fn a_change_of_kind_that_loses_values_is_refused_with_its_path() {
    let from = declare(8, vec![field("speed", 0, RuntimeType::F64)]);
    let to = declare(8, vec![field("speed", 0, RuntimeType::F32)]);
    assert_eq!(
        ConvertPlan::new(&from, &to, &SchemaInfo::default()).unwrap_err(),
        DynError::Lossy {
            path: "speed".into(),
            from: "f64",
            to: "f32",
        }
    );
    let text = declare(8, vec![field("speed", 0, RuntimeType::String)]);
    assert!(matches!(
        ConvertPlan::new(&from, &text, &SchemaInfo::default()).unwrap_err(),
        DynError::Lossy { to: "string", .. }
    ));
    let same = ConvertPlan::new(&from, &from, &SchemaInfo::default()).unwrap();
    assert!(same.is_identity() && !same.drops());
}
