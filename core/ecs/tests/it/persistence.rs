//! Real world files, schema-aware invalid inputs, and unchanged-destination checks.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use tessera_ecs::reflect::{self, RuntimeField, RuntimeSchema, RuntimeType};
use tessera_ecs::{ChildOf, Component, Entity, Reflect, Shared, World};

#[path = "../common/wire.rs"]
mod wire;

/// A representative persisted row containing scalar, variable-length and entity fields.
#[derive(Clone, Component, Reflect)]
struct Record {
    /// Boolean used to check scalar validation.
    live: bool,
    /// UTF-8 user label.
    label: String,
    /// References requiring the complete destination UID directory.
    links: Vec<Entity>,
}

/// Existing, independently owned destination resource.
#[derive(Reflect)]
struct Revision(u32);

#[test]
fn loading_interns_shared_values_before_publishing_runtime_rows() {
    thread_local! { static ARMED: Cell<bool> = const { Cell::new(false) }; }

    #[derive(Clone, Eq, Hash, PartialEq, Reflect)]
    struct Material(u32);

    impl Drop for Material {
        fn drop(&mut self) {
            assert!(!ARMED.replace(false), "retiring duplicate material");
        }
    }

    let mut source = World::new();
    source.persist_shared::<Material>().unwrap();
    let runtime = source
        .reflect_dynamic(
            "Weight",
            RuntimeSchema {
                size: 4,
                align: 4,
                root: RuntimeType::U32,
            },
        )
        .unwrap();
    let row = source.spawn_empty();
    let uid = source.uid(row).unwrap();
    source.set_shared(row, Shared(Material(5))).unwrap();
    let weight = 12u32.to_le_bytes();
    source
        .insert_record(row, runtime, reflect::Record::from(weight.as_slice()))
        .unwrap();
    let file = source.save().unwrap();

    let mut world = World::new();
    world.persist_shared::<Material>().unwrap();
    ARMED.set(true);
    let imported = world.load(&file).unwrap()[0];
    assert!(
        ARMED.replace(false),
        "new dictionary entry should move into the pool"
    );
    let runtime = world.reflected_component("Weight").unwrap();
    let bytes = |world: &World, e| world.get_record(e, runtime).map(|r| r.bytes().to_vec());
    assert_eq!(bytes(&world, imported), Some(weight.to_vec()));
    assert!(world.despawn(imported));

    let resident = world.spawn_empty();
    world.set_shared(resident, Shared(Material(5))).unwrap();
    ARMED.set(true);
    assert!(catch_unwind(AssertUnwindSafe(|| world.load(&file))).is_err());
    assert_eq!(world.resolve(uid), None);
    assert_eq!(world.len(), 1);
    assert_eq!(world.shared::<Material>(resident).unwrap().0.0, 5);
    let imported = world.load(&file).unwrap()[0];
    assert_eq!(bytes(&world, imported), Some(weight.to_vec()));
    assert!(world.save().is_ok());
    assert!(world.despawn(imported));
}

#[test]
fn corrupt_record_strings_and_unresolved_record_entities_are_refused() {
    const TEXT: &[u8] = b"hello";

    let mut source = World::new();
    let note = RuntimeSchema {
        size: 0,
        align: 1,
        root: RuntimeType::Struct(vec![
            RuntimeField {
                name: "text".into(),
                offset: 0,
                kind: RuntimeType::String,
            },
            RuntimeField {
                name: "who".into(),
                offset: 0,
                kind: RuntimeType::Entity,
            },
        ]),
    };
    let id = source.reflect_dynamic("Note", note).unwrap();
    let (row, other) = (source.spawn_empty(), source.spawn_empty());
    let record = reflect::Record::new([], [Box::from("hello")], [Some(other)]);
    source.insert_record(row, id, record).unwrap();
    let file = source.save().unwrap();
    let mut loaded = World::new();
    loaded.load(&file).unwrap();
    let at = file.windows(TEXT.len()).position(|s| s == TEXT).unwrap();
    let mut long = file.clone();
    long[at - 4..at].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut utf8 = file.clone();
    utf8[at] = 0xff;
    let mut unresolved = file;
    let who = at + TEXT.len()..at + TEXT.len() + 8;
    unresolved[who].copy_from_slice(&(u64::MAX - 1).to_le_bytes());
    for bad in [long, utf8, unresolved] {
        let mut w = World::new();
        assert!(w.load(&bad).is_err());
        assert!(w.is_empty() && w.reflected_component("Note").is_none());
    }
}

/// Build a real file through normal public ECS APIs.
fn fixture() -> Vec<u8> {
    let mut w = World::new();
    w.persist::<Record>().unwrap();
    w.persist_resource::<Revision>().unwrap();
    let parent = w.spawn_empty();
    let child = w
        .spawn((Record {
            live: true,
            label: "sample-record".into(),
            links: vec![parent],
        },))
        .unwrap();
    w.relate::<ChildOf>(child, parent).unwrap();
    w.set_name(parent, "root").unwrap();
    w.set_name(child, "child").unwrap();
    w.insert_resource(Revision(9));
    w.save().unwrap()
}

/// Validate the entire public destination following either outcome.
fn exercise(bytes: &[u8]) -> bool {
    let mut w = World::new();
    w.persist::<Record>().unwrap();
    w.persist_resource::<Revision>().unwrap();
    let old = w.spawn_empty();
    let uid = w.uid(old).unwrap();
    w.set_name(old, "existing").unwrap();
    w.insert_resource(Revision(15));
    let pending = w.reserve();
    let before = w.counters();
    let accepted = match w.load(bytes) {
        Ok(rows) => {
            for &e in &rows {
                assert_eq!(w.resolve(w.uid(e).unwrap()), Some(e));
                if let Some(r) = w.get::<Record>(e) {
                    assert!(r.links.iter().all(|&target| rows.contains(&target)));
                }
                if let Some(parent) = w.target::<ChildOf>(e) {
                    assert!(rows.contains(&parent));
                    assert!(
                        w.related_to::<ChildOf>(parent)
                            .iter()
                            .any(|child| child == e)
                    );
                }
            }
            assert_eq!(w.len(), rows.len() + 1);
            true
        }
        Err(_) => {
            assert_eq!(w.len(), 1);
            assert_eq!(w.counters(), before);
            assert_eq!(w.resource::<Revision>().unwrap().0, 15);
            assert_eq!(w.lookup_path("root"), None);
            false
        }
    };
    assert_eq!(w.lookup_path("existing"), Some(old));
    assert_eq!(w.resolve(uid), Some(old));
    assert!(!w.contains(pending.entity()));
    w.materialize(pending).unwrap();
    accepted
}

#[test]
fn rejects_invalid_scalars_names_references_and_cycles() {
    const LABEL: &[u8] = b"sample-record";

    let file = fixture();
    assert!(exercise(&file));
    let label = file.windows(LABEL.len()).position(|s| s == LABEL).unwrap();
    // A Record row: `live` (1 byte), the label length (4), the label, the link count (4) and
    // each link's UID (8).
    let live = label - 5;
    let first_link = label + LABEL.len() + 4..label + LABEL.len() + 12;
    // The family byte of the signature (`TSECS\0`, family, version).
    let family = 6;
    for (pos, value) in [(live, 2), (label, 0xff), (0, 0), (family, 99)] {
        let mut invalid = file.clone();
        invalid[pos] = value;
        assert!(!exercise(&invalid));
    }
    let mut invalid = file.clone();
    invalid[first_link].fill(0);
    assert!(!exercise(&invalid));
    let mut cycle = file.clone();
    let end = cycle.len();
    let source = cycle[end - 8..end - 4].to_vec();
    cycle[end - 4..].copy_from_slice(&source);
    assert!(!exercise(&cycle));
    let mut duplicate = file.clone();
    duplicate.copy_within(wire::uid(0), wire::uid(1).start);
    assert!(!exercise(&duplicate));
    let mut extra = file;
    extra.push(1);
    assert!(!exercise(&extra));
}

#[test]
fn files_carry_their_family_and_format_version() {
    let file = fixture();
    assert_eq!(file[..8], *b"TSECS\0\x01\x02");
    for version in [0, 1] {
        let mut older = file.clone();
        older[7] = version;
        assert!(exercise(&older));
    }
    let mut future = file;
    future[7] = 3;
    let error = World::new().load(&future).unwrap_err();
    assert!(error.to_string().contains("format version 3"), "{error}");
    assert!(!exercise(&future));
}

/// A settings component before it gained a defaulted member.
#[derive(Clone, Component, Reflect)]
#[reflect(name = "Settings")]
struct SettingsV1 {
    volume: u32,
}

/// `SettingsV1` with a member that declares its default.
#[derive(Clone, Component, Reflect)]
#[reflect(name = "Settings")]
struct Settings {
    volume: u32,
    #[reflect(default = default_title)]
    title: String,
}

/// The declared title.
fn default_title() -> String {
    "untitled".to_owned()
}

#[test]
fn a_member_added_after_a_save_loads_with_its_declared_default() {
    let mut old = World::new();
    old.persist::<SettingsV1>().unwrap();
    old.spawn((SettingsV1 { volume: 3 },)).unwrap();
    let file = old.save().unwrap();
    let mut new = World::new();
    new.persist::<Settings>().unwrap();
    let row = new.load(&file).unwrap()[0];
    let settings = new.get::<Settings>(row).unwrap();
    assert_eq!((settings.volume, settings.title.as_str()), (3, "untitled"));
}

/// Small reproducible generator with a nonzero state.
fn next(seed: &mut u64) -> usize {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed >> 16) as usize
}

#[test]
fn mutated_world_files_preserve_the_public_invariants() {
    let baseline = fixture();
    let mut seed = 0x8fd3_b729_5a40_c631;
    let mut rejected = 0;
    // Native runs exercise the full corpus. Miri also runs the targeted structural tests above.
    let cases = if cfg!(miri) { 16 } else { 4000 };
    for i in 0..cases {
        let mut file = baseline.clone();
        let pos = next(&mut seed) % file.len();
        match i % 5 {
            0 => file.truncate(pos),
            1 => {
                file[pos] ^= 1 << (next(&mut seed) % 8);
            }
            2 => {
                let n = (next(&mut seed) % 8 + 1).min(file.len() - pos);
                for byte in &mut file[pos..pos + n] {
                    *byte = next(&mut seed) as u8;
                }
            }
            3 => {
                file.insert(pos, next(&mut seed) as u8);
            }
            _ => {
                file.remove(pos);
            }
        }
        rejected += usize::from(!exercise(&file));
    }
    assert!(rejected > cases / 2);
}

#[test]
fn imported_active_and_distant_uids_leave_fresh_allocations_unique() {
    let mut live = World::new();
    let start = live.spawn_empty();
    let next_local = live.uid(start).unwrap().get() + 1;
    let mut saved = World::new();
    saved.spawn_empty();
    saved.spawn_empty();
    let mut file = saved.save().unwrap();
    file[wire::uid(0)].copy_from_slice(&next_local.to_le_bytes());
    file[wire::uid(1)].copy_from_slice(&(u64::MAX - 7).to_le_bytes());
    let loaded = live.load(&file).unwrap();
    let uid = live.uid(loaded[0]).unwrap();
    for _ in 0..257 {
        let fresh = live.spawn_empty();
        assert_ne!(live.uid(fresh), Some(uid));
    }
    assert_eq!(live.resolve(uid), Some(loaded[0]));
    assert_eq!(live.uid(loaded[1]).unwrap().get(), u64::MAX - 7);
}
