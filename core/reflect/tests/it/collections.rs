//! Collection operations of `Reflect`: lengths, canonical key order, removal and clearing, their
//! forwarding through options, and entity map keys in paths and dynamic values.

use super::codec::entity;
use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tessera_ids::WorldId;
use tessera_reflect::{DynError, DynValue, Entity, FieldPath, MapKey, Reflect, Schema};

/// A payload-free enum used as a map key.
#[derive(Reflect, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Mode {
    Calm,
    Alert,
}

/// A threat table keyed by entity.
#[derive(Reflect, Clone, Debug, PartialEq)]
struct Threats {
    threat: HashMap<Entity, u32>,
}

/// Entity `index` of generation `generation` in the test world.
fn incarnation(index: u32, generation: u32) -> Entity {
    Entity::new(entity(0).world(), index, generation)
}

#[test]
fn lists_arrays_and_maps_report_their_counts() {
    let list = vec![1u32, 2, 3];
    let array = [0u32; 4];
    let map: HashMap<String, u32> = [("a".to_owned(), 1)].into();
    let tree: BTreeMap<u32, bool> = BTreeMap::new();
    assert_eq!(Reflect::count(&list), Some(3));
    assert_eq!(Reflect::count(&array), Some(4));
    assert_eq!(Reflect::count(&map), Some(1));
    assert_eq!(Reflect::count(&tree), Some(0));
    assert_eq!(Reflect::count(&7u32), None);
    assert_eq!(Reflect::count(&"text".to_owned()), None);
    assert_eq!(Reflect::keys(&list), None);
    assert_eq!(Reflect::keys(&7u32), None);
    let length: usize = array.len();
    assert_eq!(
        length, 4,
        "with Reflect in scope, an array keeps its own len"
    );
}

#[test]
fn map_keys_follow_their_encoded_bytes_whatever_the_hasher() {
    let keys: Vec<u32> = (0..64).map(|i| i * 37 % 1000).chain([1, 256]).collect();
    let mut first = HashMap::with_hasher(RandomState::new());
    let mut second = HashMap::with_hasher(RandomState::new());
    for &k in &keys {
        first.insert(k, true);
    }
    for &k in keys.iter().rev() {
        second.insert(k, true);
    }
    let order = Reflect::keys(&first).unwrap();
    assert_eq!(order, Reflect::keys(&second).unwrap());
    let tree: BTreeMap<u32, bool> = keys.iter().map(|&k| (k, true)).collect();
    assert_eq!(order, Reflect::keys(&tree).unwrap());
    let position = |k| order.iter().position(|key| *key == MapKey::U32(k)).unwrap();
    assert!(
        position(256) < position(1),
        "256 encodes as 00 01 00 00 and sorts before 1"
    );
    let modes: BTreeMap<Mode, u32> = [(Mode::Alert, 1), (Mode::Calm, 0)].into();
    assert_eq!(
        Reflect::keys(&modes).unwrap(),
        [
            MapKey::Variant("Calm".to_owned()),
            MapKey::Variant("Alert".to_owned())
        ]
    );
}

#[test]
fn entity_keys_order_by_slot_identity_then_world() {
    let (zero, later, reborn) = (incarnation(0, 0), incarnation(1, 0), incarnation(0, 1));
    let stranger = Entity::new(WorldId::issue(), 0, 0);
    let threat: HashMap<Entity, u32> = [(reborn, 3), (stranger, 4), (later, 2), (zero, 1)].into();
    assert_eq!(
        Reflect::keys(&threat).unwrap(),
        [
            MapKey::Entity(zero),
            MapKey::Entity(stranger),
            MapKey::Entity(later),
            MapKey::Entity(reborn)
        ],
        "slot identity index << 32 | generation, compared as little-endian bytes, then the \
         world issued first"
    );
}

#[test]
fn lists_and_maps_remove_and_clear_but_arrays_refuse() {
    let mut list = vec![10u32, 20, 30];
    assert!(list.list_remove(1));
    assert_eq!(list, [10, 30]);
    assert!(!list.list_remove(2));
    assert!(!list.map_remove(&MapKey::U32(0)));
    assert!(Reflect::clear(&mut list));
    assert!(list.is_empty());
    let mut array = [1u32, 2];
    assert!(!array.list_remove(0));
    assert!(!Reflect::clear(&mut array));
    assert_eq!(array, [1, 2]);
    let mut map: HashMap<u32, u32> = [(1, 10), (2, 20)].into();
    assert!(map.map_remove(&MapKey::U32(1)));
    assert!(!map.map_remove(&MapKey::U32(1)));
    assert!(!map.list_remove(0));
    assert_eq!(map, [(2, 20)].into());
    let mut modes: BTreeMap<Mode, u32> = [(Mode::Alert, 1), (Mode::Calm, 0)].into();
    assert!(modes.map_remove(&MapKey::Variant("Alert".to_owned())));
    assert_eq!(modes, [(Mode::Calm, 0)].into());
    assert!(Reflect::clear(&mut modes));
    assert!(modes.is_empty());
    assert!(!7u32.list_remove(0) && !Reflect::clear(&mut 7u32));
}

#[test]
fn options_forward_collection_operations_to_their_payload() {
    let mut full = Some(vec![1u32, 2]);
    let mut empty: Option<Vec<u32>> = None;
    assert_eq!(Reflect::count(&full), Some(2));
    assert_eq!(Reflect::count(&empty), None);
    assert!(full.list_remove(0));
    assert!(!empty.list_remove(0));
    assert!(Reflect::clear(&mut full));
    assert!(!Reflect::clear(&mut empty));
    assert_eq!(full, Some(Vec::new()));
    let mut table = Some(HashMap::from([(4u32, 1u32)]));
    assert_eq!(Reflect::keys(&table).unwrap(), [MapKey::U32(4)]);
    assert!(table.map_remove(&MapKey::U32(4)));
    let none: Option<HashMap<u32, u32>> = None;
    assert_eq!(Reflect::keys(&none), None);
    assert!(!Option::<HashMap<u32, u32>>::None.map_remove(&MapKey::U32(4)));
}

#[test]
fn entity_keys_compose_render_and_select_entries() {
    let schema = Arc::new(Schema::of::<Threats>());
    let threat = FieldPath::new(Arc::clone(&schema), "threat").unwrap();
    let target = incarnation(3, 1);
    let entry = threat.key(MapKey::Entity(target)).unwrap();
    assert_eq!(entry.text(), "threat[entity(3,1)]");
    assert!(
        FieldPath::new(Arc::clone(&schema), "threat[entity(3,1)]").is_err(),
        "no text parses to an entity key"
    );
    assert!(matches!(
        threat.key(MapKey::U32(3)),
        Err(DynError::WrongType { .. })
    ));
    let value = Threats {
        threat: [(target, 9), (incarnation(0, 0), 4)].into(),
    };
    let mut read = DynValue::of(&value).unwrap();
    assert_eq!(read.at_mut(&entry), Some(&mut DynValue::U32(9)));
    assert_eq!(
        DynValue::from(&MapKey::Entity(target)),
        DynValue::Entity(target)
    );
    assert_eq!(
        DynValue::from(&MapKey::Variant("Calm".to_owned())),
        DynValue::Enum("Calm".to_owned(), Vec::new())
    );
}

#[test]
fn entity_keyed_maps_read_in_canonical_order() {
    let (zero, later, reborn) = (incarnation(0, 0), incarnation(1, 0), incarnation(0, 1));
    let threat: HashMap<Entity, u32> = [(reborn, 3), (zero, 1), (later, 2)].into();
    assert_eq!(
        DynValue::of(&threat).unwrap(),
        DynValue::Map(vec![
            (DynValue::Entity(zero), DynValue::U32(1)),
            (DynValue::Entity(later), DynValue::U32(2)),
            (DynValue::Entity(reborn), DynValue::U32(3)),
        ])
    );
    let stranger = Entity::new(WorldId::issue(), 0, 0);
    let mixed: HashMap<Entity, u32> = [(stranger, 2), (zero, 1)].into();
    assert_eq!(
        DynValue::of(&mixed).unwrap(),
        DynValue::Map(vec![
            (DynValue::Entity(zero), DynValue::U32(1)),
            (DynValue::Entity(stranger), DynValue::U32(2)),
        ]),
        "entities of two worlds in one slot read apart, the earlier world first"
    );
}
