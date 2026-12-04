//! Declared member defaults: decoding, `missing()`, construction and `MemberInfo::default_value`.

use super::codec::{entity, load, save};
use std::sync::atomic::{AtomicUsize, Ordering};
use tessera_reflect::{DynValue, Entity, EntityMapper, Reflect, Schema};

/// A settings record before it gained members.
#[derive(Reflect)]
#[reflect(name = "Settings")]
struct SettingsV1 {
    volume: f32,
}

/// `SettingsV1` with defaulted members.
#[derive(Reflect, Debug, PartialEq)]
#[reflect(name = "Settings")]
struct Settings {
    volume: f32,
    #[reflect(default = default_title)]
    title: String,
    #[reflect(default)]
    lives: u32,
    mode: Mode,
}

/// The declared title.
fn default_title() -> String {
    "untitled".to_owned()
}

/// A variant with a defaulted payload field.
#[derive(Reflect, Debug, PartialEq)]
enum Mode {
    Normal {
        #[reflect(default = hard)]
        level: u32,
    },
    Off,
}

/// The declared level.
fn hard() -> u32 {
    3
}

#[test]
fn members_added_after_a_save_load_with_their_declared_defaults() {
    let loaded: Settings = load(save(&SettingsV1 { volume: 0.5 })).unwrap();
    assert_eq!(
        loaded,
        Settings {
            volume: 0.5,
            title: "untitled".to_owned(),
            lives: 0,
            mode: Mode::Normal { level: 3 },
        }
    );
    assert_eq!(Settings::missing().unwrap().mode, Mode::Normal { level: 3 });
}

#[test]
fn member_info_holds_each_declared_default() {
    let planned = Schema::planned::<Settings>();
    let root = planned.info.node(0);
    assert_eq!(root.member(0).default_value, None);
    assert_eq!(
        root.member(1).default_value,
        Some(DynValue::String("untitled".to_owned()))
    );
    assert_eq!(root.member(2).default_value, Some(DynValue::U32(0)));
    let mode = planned
        .info
        .nodes
        .iter()
        .find(|n| n.name == "Mode")
        .unwrap();
    assert_eq!(
        mode.variant(0).field(0).default_value,
        Some(DynValue::U32(3))
    );
    planned.info.validate(&planned.schema).unwrap();
}

/// A generic member that takes its type's `Default`; the derive adds the bound.
#[derive(Reflect, Debug, PartialEq)]
#[reflect(name = "Slot")]
struct Slot<T> {
    id: u32,
    #[reflect(default)]
    held: T,
}

/// `Slot` before it gained `held`.
#[derive(Reflect)]
#[reflect(name = "Slot")]
struct SlotV1 {
    id: u32,
}

#[test]
fn a_generic_member_takes_its_types_default() {
    let loaded: Slot<String> = load(save(&SlotV1 { id: 2 })).unwrap();
    assert_eq!(
        loaded,
        Slot {
            id: 2,
            held: String::new()
        }
    );
}

/// Calls of [`counted`].
static CALLS: AtomicUsize = AtomicUsize::new(0);

/// A declared default that counts its calls.
fn counted() -> u32 {
    CALLS.fetch_add(1, Ordering::Relaxed);
    7
}

/// An entity holder whose other member declares a counted default.
#[derive(Reflect)]
struct Holder {
    owner: Entity,
    #[reflect(default = counted)]
    #[allow(dead_code, reason = "read only through reflection")]
    level: u32,
}

#[test]
fn a_standalone_remap_reads_no_declared_default() {
    let mut holder = Holder {
        owner: entity(1),
        level: 0,
    };
    EntityMapper::apply(&mut holder, &|_| entity(2)).unwrap();
    assert_eq!(holder.owner, entity(2));
    assert_eq!(CALLS.load(Ordering::Relaxed), 0);
}

/// A recursive type whose recursive member declares a default.
#[derive(Reflect, Debug, PartialEq)]
struct Tree {
    label: u32,
    #[reflect(default = sapling)]
    children: Vec<Tree>,
}

/// One leaf child.
fn sapling() -> Vec<Tree> {
    vec![Tree {
        label: 1,
        children: Vec::new(),
    }]
}

#[test]
fn a_recursive_type_reads_its_default_against_the_finished_schema() {
    let planned = Schema::planned::<Tree>();
    let child = DynValue::Struct(vec![
        ("label".to_owned(), DynValue::U32(1)),
        ("children".to_owned(), DynValue::List(Vec::new())),
    ]);
    assert_eq!(
        planned.info.node(0).member(1).default_value,
        Some(DynValue::List(vec![child]))
    );
    assert_eq!(Tree::missing().unwrap().children, sapling());
}
