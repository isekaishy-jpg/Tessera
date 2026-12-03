//! Asset handles across registries, world files, worker merges and reflected fields.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tessera_asset::{Assets, Handle, WeakHandle};
use tessera_ecs::{ChildOf, LoadOptions, World};
use tessera_reflect::{Reflect, Schema};

struct Mesh(u32);

/// Persist both handle kinds and share `assets` with `w`.
fn enroll(w: &mut World, assets: &Assets<Mesh>) {
    w.persist::<Handle<Mesh>>().unwrap();
    w.persist::<WeakHandle<Mesh>>().unwrap();
    w.insert_clone_resource(assets.clone());
}

#[test]
fn handles_round_trip_through_a_worker_merge() {
    let assets = Assets::default();
    let mut origin = World::new();
    enroll(&mut origin, &assets);
    let root = origin.spawn_empty();
    let child = origin.spawn_empty();
    origin.relate::<ChildOf>(child, root).unwrap();
    origin.set_name(root, "room").unwrap();
    origin.set_name(child, "chair").unwrap();
    let handle = assets.get("studio/chair");
    handle.replace(Mesh(8));
    origin.insert(child, handle.clone()).unwrap();
    origin.insert(root, handle.downgrade()).unwrap();
    let bytes = origin.save_scene(&[child, root]).unwrap();
    let mut worker = World::new();
    enroll(&mut worker, &assets);
    let options = LoadOptions {
        keep_external: true,
        ..Default::default()
    };
    worker.load_with(&bytes, options).unwrap();
    let mut main = World::new();
    enroll(&mut main, &assets);
    main.merge(worker).unwrap();
    let root = main.lookup_path("room").unwrap();
    let child = main.lookup_path("room/chair").unwrap();
    assert_eq!(
        main.get::<Handle<Mesh>>(child).unwrap().value().unwrap().0,
        8
    );
    assert_eq!(
        main.get::<WeakHandle<Mesh>>(root)
            .unwrap()
            .upgrade()
            .unwrap()
            .path(),
        handle.path()
    );
}

#[test]
fn weak_registry_has_explicit_lifetimes() {
    struct Payload(Arc<AtomicUsize>);

    impl Drop for Payload {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    let counter = Arc::new(AtomicUsize::new(0));
    let assets = Assets::default();
    let weak = assets.weak("m");
    let a = assets.get("m");
    a.replace(Payload(counter.clone()));
    let b = weak.upgrade().unwrap();
    drop(a);
    assert!(b.value().is_some());
    drop(b);
    assert_eq!(counter.load(Ordering::Relaxed), 1);
    assert!(weak.upgrade().is_none());
    let reloaded = assets.get("m");
    assert!(weak.upgrade().is_some());
    drop(reloaded);
}

#[derive(Reflect)]
struct AssetList<A> {
    meshes: Vec<Handle<A>>,
}

#[test]
fn handle_fields_reflect_without_a_reflected_asset() {
    let meshes = Assets::<Mesh>::default();
    let list = AssetList {
        meshes: vec![meshes.get("hero")],
    };
    assert_eq!(list.meshes[0].path(), "hero");
    Schema::of::<AssetList<Mesh>>().validate().unwrap();
}
