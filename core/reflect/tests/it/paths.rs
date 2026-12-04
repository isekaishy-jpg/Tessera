//! `FieldPath` composition, canonical text and equality.

use std::collections::BTreeMap;
use std::sync::Arc;
use tessera_reflect::{DynError, FieldPath, Kind, MapKey, Reflect, Schema};

/// A map key enum of unit variants.
#[derive(Reflect, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Slot {
    Head,
    Hand,
}

/// A map key enum with a payload variant, which no path key can name.
#[derive(Reflect, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tagged {
    Plain,
    Wrapped(u32),
}

/// A variant with a payload.
#[derive(Reflect)]
enum Action {
    Wait,
    Move { to: f32 },
}

/// Members of every steppable kind, one with a dotted name.
#[derive(Reflect)]
struct Inventory {
    items: Vec<Item>,
    fixed: [u32; 4],
    names: BTreeMap<String, u32>,
    counts: BTreeMap<u32, u32>,
    slots: BTreeMap<Slot, u32>,
    tagged: BTreeMap<Tagged, u32>,
    action: Action,
    #[reflect(name = "odd.name")]
    odd: u32,
    maybe: Option<Item>,
}

/// One item.
#[derive(Reflect)]
struct Item {
    weight: f32,
}

/// The pinned schema of `Inventory`.
fn schema() -> Arc<Schema> {
    Arc::new(Schema::of::<Inventory>())
}

#[test]
fn composed_paths_equal_parsed_paths_with_the_same_text() {
    let schema = schema();
    let root = FieldPath::new(Arc::clone(&schema), "").unwrap();
    let parse = |text: &str| FieldPath::new(Arc::clone(&schema), text).unwrap();
    let cases = [
        (
            root.field("items")
                .unwrap()
                .index(2)
                .unwrap()
                .field("weight")
                .unwrap(),
            "items[2].weight",
        ),
        (root.field("fixed").unwrap().index(3).unwrap(), "fixed[3]"),
        (
            root.field("names")
                .unwrap()
                .key(MapKey::String("a.b".to_owned()))
                .unwrap(),
            "names[\"a.b\"]",
        ),
        (
            root.field("counts").unwrap().key(MapKey::U32(7)).unwrap(),
            "counts[7]",
        ),
        (
            root.field("slots")
                .unwrap()
                .key(MapKey::Variant("Hand".to_owned()))
                .unwrap(),
            "slots[Hand]",
        ),
        (
            root.field("action")
                .unwrap()
                .variant_field("Move", "to")
                .unwrap(),
            "action.Move.to",
        ),
        (root.field("odd.name").unwrap(), "[\"odd.name\"]"),
        (
            root.field("maybe").unwrap().field("weight").unwrap(),
            "maybe.weight",
        ),
    ];
    for (composed, text) in cases {
        assert_eq!(composed.text(), text);
        let parsed = parse(text);
        assert_eq!(composed, parsed, "{text}");
        assert_eq!(parsed.text(), text);
        assert_eq!(composed.kind(), parsed.kind());
    }
    assert_eq!(parse("names[\"k\"]").text(), "names[\"k\"]");
    assert_eq!(parse("names[k]").text(), "names[\"k\"]");
}

#[test]
fn composition_errors_name_the_step() {
    let schema = schema();
    let root = FieldPath::new(Arc::clone(&schema), "").unwrap();
    assert_eq!(
        root.field("nope").unwrap_err(),
        DynError::UnknownMember {
            path: String::new(),
            name: "nope".to_owned(),
        }
    );
    let fixed = root.field("fixed").unwrap();
    assert_eq!(
        fixed.index(4).unwrap_err(),
        DynError::OutOfRange {
            path: "fixed[4]".to_owned(),
        }
    );
    let action = root.field("action").unwrap();
    assert_eq!(
        action.variant_field("Run", "to").unwrap_err(),
        DynError::UnknownVariant {
            path: "action".to_owned(),
            name: "Run".to_owned(),
        }
    );
    assert_eq!(
        action.variant_field("Move", "from").unwrap_err(),
        DynError::UnknownMember {
            path: "action.Move".to_owned(),
            name: "from".to_owned(),
        }
    );
    let names = root.field("names").unwrap();
    assert_eq!(
        names.key(MapKey::U32(1)).unwrap_err(),
        DynError::WrongType {
            path: "names".to_owned(),
            expected: "string",
        }
    );
    let slots = root.field("slots").unwrap();
    assert!(matches!(
        slots.key(MapKey::Variant("Feet".to_owned())).unwrap_err(),
        DynError::UnknownVariant { .. }
    ));
    let tagged = root.field("tagged").unwrap();
    assert_eq!(
        tagged
            .key(MapKey::Variant("Wrapped".to_owned()))
            .unwrap_err(),
        DynError::Invalid {
            path: "tagged".to_owned(),
            message: "variant Wrapped has a payload and cannot key a map".to_owned(),
        }
    );
    assert_eq!(
        tagged
            .key(MapKey::Variant("Plain".to_owned()))
            .unwrap()
            .text(),
        "tagged[Plain]"
    );
    assert!(matches!(
        fixed.field("x").unwrap_err(),
        DynError::WrongType { .. }
    ));
    assert!(matches!(
        names.index(0).unwrap_err(),
        DynError::WrongType { .. }
    ));
}

#[test]
fn inner_kind_looks_through_options() {
    let maybe = FieldPath::new(schema(), "maybe").unwrap();
    assert!(matches!(maybe.kind(), Kind::Option(_)));
    assert!(matches!(maybe.inner_kind(), Kind::Struct(_)));
    let weight = maybe.field("weight").unwrap();
    assert_eq!(*weight.inner_kind(), Kind::F32);
    assert_eq!(weight.inner_kind(), weight.kind());
}

#[test]
fn paths_on_different_schema_allocations_differ() {
    let a = FieldPath::new(schema(), "odd.name");
    assert!(a.is_err(), "a bare dotted name is two steps");
    let a = FieldPath::new(schema(), "fixed[1]").unwrap();
    let b = FieldPath::new(schema(), "fixed[1]").unwrap();
    assert_ne!(a, b);
    assert_eq!(a, a.clone());
}
