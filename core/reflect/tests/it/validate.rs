//! Checks on annotation tables, the shared defaults and context scopes.

use tessera_reflect::{
    MemberInfo, NodeInfo, Reflect, Schema, SchemaInfo, Scope, Tag, VariantInfo, is_identifier,
};

/// A numeric, a text and an enum member.
#[derive(Reflect)]
struct Record {
    count: u32,
    label: String,
    mode: Mode,
}

/// Two unit variants.
#[derive(Reflect)]
enum Mode {
    On,
    Off,
}

/// The schema and annotations of `Record`.
fn record() -> (Schema, SchemaInfo) {
    let planned = Schema::planned::<Record>();
    (planned.schema, planned.info)
}

/// The validation error text.
fn refusal(schema: &Schema, info: &SchemaInfo) -> String {
    info.validate(schema).unwrap_err().to_string()
}

#[test]
fn derived_and_empty_annotations_are_valid() {
    let (schema, info) = record();
    info.validate(&schema).unwrap();
    SchemaInfo::default().validate(&schema).unwrap();
}

#[test]
fn ranges_need_a_numeric_member_and_finite_ordered_bounds() {
    let (schema, mut info) = record();
    info.nodes[0].members.to_mut()[1].range = Some((0.0, 1.0));
    assert!(refusal(&schema, &info).contains("label"));
    let (_, mut info) = record();
    for bounds in [(1.0, 0.0), (f64::NAN, 1.0), (0.0, f64::INFINITY)] {
        info.nodes[0].members.to_mut()[0].range = Some(bounds);
        assert!(refusal(&schema, &info).contains("count"));
    }
    info.nodes[0].members.to_mut()[0].range = Some((-5.0, 5.0));
    info.validate(&schema).unwrap();
}

/// Optional members.
#[derive(Reflect)]
struct Optional {
    id: Option<u64>,
    speed: Option<f32>,
    name: Option<String>,
}

#[test]
fn opaque_needs_an_integer_member_and_sees_through_options() {
    let (schema, mut info) = record();
    info.nodes[0].members.to_mut()[1].opaque = true;
    assert!(refusal(&schema, &info).contains("opaque on non-integer member label"));
    let (_, mut info) = record();
    info.nodes[0].members.to_mut()[0].opaque = true;
    info.validate(&schema).unwrap();
    let planned = Schema::planned::<Optional>();
    let (schema, mut info) = (planned.schema, planned.info);
    let members = info.nodes[0].members.to_mut();
    members[0].opaque = true;
    members[1].range = Some((0.0, 9.0));
    info.validate(&schema).unwrap();
    info.nodes[0].members.to_mut()[2].opaque = true;
    assert!(refusal(&schema, &info).contains("name"));
}

#[test]
fn lists_must_be_empty_or_match_the_schema() {
    let (schema, info) = record();
    let mut fewer = info.clone();
    fewer.nodes[0].members.to_mut().pop();
    assert!(refusal(&schema, &fewer).contains("member annotations"));
    let mut extra = info.clone();
    extra.nodes.push(NodeInfo::default());
    assert!(refusal(&schema, &extra).contains("more nodes"));
    let mut variants = info.clone();
    variants.nodes[0].variants = vec![VariantInfo::default()].into();
    assert!(refusal(&schema, &variants).contains("variant annotations"));
    let mode = schema
        .nodes
        .iter()
        .position(|k| matches!(k, tessera_reflect::Kind::Enum(_)))
        .unwrap();
    let mut short = info.clone();
    short.nodes[mode].variants.to_mut().pop();
    assert!(refusal(&schema, &short).contains("variant annotations"));
    let mut leaf = info;
    leaf.nodes[1].members = vec![MemberInfo::default()].into();
    assert!(refusal(&schema, &leaf).contains("node without members or variants"));
}

#[test]
fn script_names_must_be_ascii_identifiers() {
    let (schema, info) = record();
    for bad in ["two words", "1st", "game.Record", "Café"] {
        let mut named = info.clone();
        named.nodes[0].name = bad.into();
        assert!(refusal(&schema, &named).contains("script name"), "{bad}");
    }
    let mut named = info;
    named.nodes[0].name = "_Record2".into();
    named.validate(&schema).unwrap();
    assert!(is_identifier("_") && is_identifier("a1") && !is_identifier(""));
}

#[test]
fn tag_keys_are_unique_per_item() {
    let (schema, info) = record();
    let mut node = info.clone();
    node.nodes[0].name = "".into();
    node.nodes[0].tags = vec![Tag::new("k", "a"), Tag::new("k", "b")].into();
    assert!(refusal(&schema, &node).ends_with("repeated tag key k on node 0"));
    let mut member = info;
    member.nodes[0].members.to_mut()[0].tags =
        vec![Tag::new("k", "a"), Tag::new("j", "b"), Tag::new("k", "c")].into();
    assert!(refusal(&schema, &member).contains("count"));
}

#[test]
fn missing_entries_read_as_the_empty_default() {
    let info = SchemaInfo::default();
    assert_eq!(*info.node(7), NodeInfo::EMPTY);
    assert_eq!(*info.node(7).member(3), MemberInfo::default());
    assert_eq!(info.node(7).member(3).scope, Scope::ALL);
    assert_eq!(*info.node(7).variant(1).field(2), MemberInfo::default());
    assert_eq!(NodeInfo::default(), NodeInfo::EMPTY);
}

#[test]
fn scopes_unite_and_default_to_every_context() {
    const NETWORK: Scope = Scope::SERVER.union(Scope::CLIENT);
    assert_eq!(NETWORK, Scope::SERVER | Scope::CLIENT);
    assert!(NETWORK.contains(Scope::CLIENT) && !NETWORK.contains(Scope::EDITOR));
    assert_eq!(NETWORK.bits(), 0b0011);
    assert_eq!(Scope::default(), Scope::ALL);
    assert_eq!(Scope::ALL.bits(), 0b1111);
    for each in [Scope::SERVER, Scope::CLIENT, Scope::EDITOR, Scope::MODS] {
        assert!(Scope::ALL.contains(each));
    }
}
