//! The derive's annotations: docs, flags, ranges, scopes, tags and script names per node.

use std::any::type_name;
use tessera_reflect::{MemberInfo, NodeInfo, Reflect, Schema, SchemaInfo, Scope, Tag, VariantInfo};

/// Statistics with every member annotation.
#[derive(Reflect)]
struct Stats {
    /// Current hit points.
    ///
    ///     never above max
    #[reflect(min = 0, max = 1000, scope = "server|editor")]
    hp: f32,
    #[doc = "  Maximum hit points."]
    #[reflect(read_only, tag(ui = "slider"), tag(unit = "hp"))]
    max: u32,
    #[reflect(hidden, opaque, name = "serial_id")]
    serial: u64,
    plain: i32,
}

/// What a unit is doing.
#[derive(Reflect)]
enum Order {
    /// Standing still.
    Idle,
    #[reflect(hidden, scope = "client", tag(icon = "move"))]
    Move {
        /// Destination along the track.
        #[reflect(min = -10.5, max = 10.5)]
        to: f64,
        speed: f32,
    },
    Hold(#[reflect(read_only)] u32),
}

///
/// A soldier.
///
#[derive(Reflect)]
#[reflect(script_name = "Unit", tag(net = "replicated"))]
struct Soldier {
    stats: Stats,
    order: Order,
}

/// A generic payload.
#[derive(Reflect)]
struct Payload<T>(T);

/// Two instantiations of one generic type.
#[derive(Reflect)]
struct Pair {
    first: Payload<f32>,
    second: Payload<u32>,
}

/// A recursive type.
#[derive(Reflect)]
struct Tree {
    label: String,
    children: Vec<Tree>,
}

/// The annotations of `T` in schema order.
fn info<T: Reflect>() -> SchemaInfo {
    Schema::planned::<T>().info
}

/// The node annotated with Rust type `T`.
fn node<T>(info: &SchemaInfo) -> &NodeInfo {
    let rust = type_name::<T>();
    info.nodes
        .iter()
        .find(|n| n.rust == rust)
        .unwrap_or_else(|| panic!("no node for {rust}"))
}

#[test]
fn struct_members_carry_docs_flags_ranges_scopes_and_tags() {
    let info = info::<Stats>();
    let root = info.node(0);
    assert_eq!(root.name, "Stats");
    assert_eq!(root.rust, type_name::<Stats>());
    assert_eq!(root.doc, "Statistics with every member annotation.");
    let hp = root.member(0);
    assert_eq!(hp.doc, "Current hit points.\n\n    never above max");
    assert_eq!(hp.range, Some((0.0, 1000.0)));
    assert_eq!(hp.scope, Scope::SERVER | Scope::EDITOR);
    assert!(!hp.read_only && !hp.hidden && !hp.opaque);
    let max = root.member(1);
    assert_eq!(max.doc, "Maximum hit points.");
    assert!(max.read_only);
    assert_eq!(
        *max.tags,
        [Tag::new("ui", "slider"), Tag::new("unit", "hp")]
    );
    let serial = root.member(2);
    assert!(serial.hidden && serial.opaque);
    assert_eq!(serial.scope, Scope::ALL);
    assert_eq!(*root.member(3), MemberInfo::default());
    assert!(root.variants.is_empty());
}

#[test]
fn enum_variants_and_payload_fields_carry_annotations() {
    let info = info::<Order>();
    let root = info.node(0);
    assert_eq!(root.name, "Order");
    assert!(root.members.is_empty());
    assert_eq!(root.variants.len(), 3);
    assert_eq!(root.variant(0).doc, "Standing still.");
    assert!(root.variant(0).fields.is_empty());
    let moving = root.variant(1);
    assert!(moving.hidden);
    assert_eq!(moving.scope, Scope::CLIENT);
    assert_eq!(*moving.tags, [Tag::new("icon", "move")]);
    assert_eq!(moving.field(0).doc, "Destination along the track.");
    assert_eq!(moving.field(0).range, Some((-10.5, 10.5)));
    assert_eq!(*moving.field(1), MemberInfo::default());
    assert!(root.variant(2).field(0).read_only);
    assert_eq!(*root.variant(3), VariantInfo::default());
}

#[test]
fn script_names_default_to_the_ident_and_take_overrides() {
    let info = info::<Soldier>();
    let root = info.node(0);
    assert_eq!(root.name, "Unit");
    assert_eq!(root.doc, "A soldier.");
    assert_eq!(*root.tags, [Tag::new("net", "replicated")]);
    assert_eq!(node::<Stats>(&info).name, "Stats");
    assert_eq!(node::<Order>(&info).name, "Order");
}

/// Const parameters spelled like the generated annotation statics, in either case.
#[derive(Reflect)]
struct Statics<const INFO: usize, const __TESSERA_TABLE_0: usize> {
    #[reflect(tag(size = "info"))]
    first: [u32; INFO],
    second: [u32; __TESSERA_TABLE_0],
}

#[test]
fn generated_statics_stay_clear_of_const_parameters() {
    let info = info::<Statics<1, 2>>();
    assert_eq!(*info.node(0).member(0).tags, [Tag::new("size", "info")]);
    assert_eq!(info.node(0).name, "Statics");
}

/// A type whose ident is not an ASCII identifier.
#[derive(Reflect)]
struct Größe(u32);

/// The same type with a script name.
#[derive(Reflect)]
#[reflect(script_name = "Size")]
struct Maß(u32);

#[test]
fn a_type_ident_outside_ascii_derives_unnamed_unless_given_a_script_name() {
    assert_eq!(info::<Größe>().node(0).name, "");
    assert_eq!(
        info::<Größe>().node(0).doc,
        "A type whose ident is not an ASCII identifier."
    );
    assert_eq!(info::<Maß>().node(0).name, "Size");
}

#[test]
fn nested_and_generic_types_get_node_info_with_their_own_rust_paths() {
    let planned = Schema::planned::<Pair>();
    assert_eq!(planned.info.nodes.len(), planned.schema.nodes.len());
    let floats = node::<Payload<f32>>(&planned.info);
    let integers = node::<Payload<u32>>(&planned.info);
    assert_eq!((&*floats.name, &*integers.name), ("Payload", "Payload"));
    assert_ne!(floats.rust, integers.rust);
    assert_eq!(floats.doc, "A generic payload.");
    assert_eq!(node::<f32>(&planned.info).name, "");
}

#[test]
fn recursive_types_get_one_annotated_node_each() {
    let planned = Schema::planned::<Tree>();
    assert_eq!(planned.info.nodes.len(), planned.schema.nodes.len());
    assert_eq!(planned.info.node(0).name, "Tree");
    assert_eq!(node::<Vec<Tree>>(&planned.info).name, "");
    planned.info.validate(&planned.schema).unwrap();
}

#[test]
fn hand_written_impls_keep_empty_annotations_with_rust_paths() {
    for (info, rust) in [
        (info::<u32>(), type_name::<u32>()),
        (info::<Vec<String>>(), type_name::<Vec<String>>()),
    ] {
        let root = info.node(0);
        assert_eq!(root.rust, rust);
        let mut empty = root.clone();
        empty.rust = "".into();
        assert_eq!(empty, NodeInfo::EMPTY);
    }
}

#[test]
fn annotations_never_change_the_schema() {
    #[derive(Reflect)]
    struct Plain {
        level: u32,
        label: String,
    }

    /// Annotated twin.
    #[derive(Reflect)]
    #[reflect(script_name = "Gauge", tag(net = "owner"))]
    struct Annotated {
        /// Fill level.
        #[reflect(read_only, min = 0, max = 10, scope = "mods")]
        level: u32,
        #[reflect(hidden, opaque, tag(ui = "text"))]
        label: String,
    }

    assert_eq!(Schema::of::<Plain>(), Schema::of::<Annotated>());
    assert_ne!(
        info::<Plain>().nodes[0].members,
        info::<Annotated>().nodes[0].members
    );
}

#[test]
fn opaque_round_trips_through_annotation_tables() {
    let info = info::<Stats>();
    let copy = info.clone();
    assert_eq!(copy, info);
    assert!(copy.node(0).member(2).opaque);
    assert!(!copy.node(0).member(1).opaque);
}
