//! Script-declared storage must use the same world, file and editor lifecycle as native values.

use std::sync::atomic::{AtomicUsize, Ordering};
use tessera_ecs::reflect::{Record, RuntimeField, RuntimeSchema, RuntimeType};
use tessera_ecs::{Component, DynamicBundle, Reflect, Storage, Value, World};

/// A script-declared `Health` record holding one `u32` field named `hp`.
fn health() -> RuntimeSchema {
    RuntimeSchema {
        size: 4,
        align: 4,
        root: RuntimeType::Struct(vec![RuntimeField {
            name: "hp".into(),
            offset: 0,
            kind: RuntimeType::U32,
        }]),
    }
}

#[test]
fn sparse_runtime_membership_follows_its_exact_owner_across_every_publication() {
    let mut w = World::new();
    let id = w
        .reflect_dynamic_in("Health", health(), Storage::Sparse)
        .unwrap();
    assert!(w.reflect_dynamic("Health", health()).is_err());
    let empty = w.spawn_empty();
    let mut writer = w.dynamic_spawner();
    writer.write_record(id, stored(13)).unwrap();
    let other = writer.spawn();
    let mut bundle = DynamicBundle::new(&w);
    bundle.push_record(&mut w, id, stored(17)).unwrap();
    let third = w.spawn_dynamic(bundle).unwrap();
    let uid = w.uid(empty).unwrap();
    let tables = w.stats().tables.len();
    w.begin_undo().unwrap();
    w.insert_record(empty, id, stored(21)).unwrap();
    let hp = w.path_handle(id, "hp").unwrap();
    w.write(empty, &hp, Value::U32(24)).unwrap();
    assert_eq!(w.end_undo().unwrap(), 1);
    assert_eq!(w.stats().tables.len(), tables);
    assert!(w.undo().unwrap());
    assert!(w.get_record(empty, id).is_none());
    assert!(w.redo().unwrap());
    for (e, n) in [(empty, 24), (other, 13), (third, 17)] {
        assert_eq!(w.read(e, &hp), Some(Value::U32(n)));
    }
    let saved = w.save().unwrap();
    let mut wrong = World::new();
    wrong.reflect_dynamic("Health", health()).unwrap();
    assert!(wrong.load(&saved).is_err());
    assert!(wrong.is_empty());
    assert!(w.move_to(&mut wrong, &[empty]).is_err());
    assert!(w.contains(empty));
    let mut loaded = World::new();
    loaded.load(&saved).unwrap();
    let e = loaded.resolve(uid).unwrap();
    let id = loaded.reflected_component("Health").unwrap();
    loaded.trim_tables(0);
    assert_eq!(loaded.get_record(e, id), Some(stored(24).view()));
    let mut side = World::new();
    let moved = loaded.move_to(&mut side, &[e]).unwrap()[0];
    let sid = side.reflected_component("Health").unwrap();
    assert_eq!(side.get_record(moved, sid), Some(stored(24).view()));
    assert!(side.reflect_dynamic("Health", health()).is_err());
    let mut play = World::new();
    play.merge(side).unwrap();
    let id = play.reflected_component("Health").unwrap();
    let row = play.resolve(uid).unwrap();
    assert_eq!(play.get_record(row, id), Some(stored(24).view()));
}

/// A `Health` record holding `value`.
fn stored(value: u32) -> Record {
    Record::from(value.to_le_bytes().as_slice())
}

/// Row captures of an entity carrying this component, counted through its `Clone`.
static CLONES: AtomicUsize = AtomicUsize::new(0);

#[derive(Component)]
struct Cloned;

impl Clone for Cloned {
    fn clone(&self) -> Self {
        CLONES.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

#[test]
fn sparse_runtime_write_to_a_non_member_captures_nothing() {
    let mut w = World::new();
    let id = w
        .reflect_dynamic_in("Health", health(), Storage::Sparse)
        .unwrap();
    let member = w.spawn((Cloned,)).unwrap();
    w.insert_record(member, id, stored(5)).unwrap();
    let stranger = w.spawn((Cloned,)).unwrap();
    let hp = w.path_handle(id, "hp").unwrap();
    let rows = |w: &World| {
        w.stats()
            .components
            .iter()
            .find(|c| c.component == id)
            .unwrap()
            .rows
    };
    w.begin_undo().unwrap();
    let before = CLONES.load(Ordering::Relaxed);
    assert!(w.write(stranger, &hp, Value::U32(9)).is_err());
    assert_eq!(CLONES.load(Ordering::Relaxed), before);
    assert_eq!(w.end_undo().unwrap(), 0);
    assert!(w.write(stranger, &hp, Value::U32(9)).is_err());
    assert!(w.get_record(stranger, id).is_none());
    assert_eq!(rows(&w), 1);
    w.begin_undo().unwrap();
    w.write(member, &hp, Value::U32(9)).unwrap();
    assert_eq!(CLONES.load(Ordering::Relaxed), before + 1);
    assert_eq!(w.end_undo().unwrap(), 1);
    assert_eq!(w.read(member, &hp), Some(Value::U32(9)));
}

#[repr(C)]
#[derive(Clone, Component, Reflect)]
#[component(reflect)]
struct Native {
    flag: u32,
    #[reflect(name = "axes")]
    values: [[f32; 2]; 3],
    label: String,
}

#[test]
fn native_offset_uses_the_compiler_layout_and_rejects_heap_and_foreign_paths() {
    let mut w = World::new();
    let id = w.reflect::<Native>().unwrap();
    let path = w.path_handle(id, "axes[1][1]").unwrap();
    let field = w.native_field::<Native>(&path).unwrap();
    assert_eq!(
        field.offset,
        std::mem::offset_of!(Native, values) + 3 * size_of::<f32>()
    );
    assert_eq!(field.size, 4);
    assert!(
        w.native_field::<Native>(&w.path_handle(id, "label").unwrap())
            .is_none()
    );
    assert!(World::new().native_field::<Native>(&path).is_none());
}
