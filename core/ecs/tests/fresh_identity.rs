//! This process owns its UID issuer so other tests cannot invalidate its cached blocks.
use tessera_ecs::{ChildOf, LoadOptions, World};

#[test]
fn fresh_instances_keep_the_destinations_ordinary_uid_block() {
    let mut template = World::new();
    template.spawn_empty();
    let mut file = template.save().unwrap();
    file[12..20].copy_from_slice(&(u64::MAX - 1).to_le_bytes());
    let mut world = World::new();
    let resident = world.spawn_empty();
    let mut previous = world.uid(resident).unwrap().get();
    let fresh = LoadOptions {
        fresh_uids: true,
        ..Default::default()
    };
    for _ in 0..4 {
        let entity = world.load_with(&file, fresh).unwrap()[0];
        let uid = world.uid(entity).unwrap();
        assert_eq!(uid.get(), previous + 1);
        assert_eq!(world.resolve(uid), Some(entity));
        previous = uid.get();
    }

    let candidate = previous + 1;
    file[12..20].copy_from_slice(&candidate.to_le_bytes());
    let instance = world.load_with(&file, fresh).unwrap()[0];
    previous = world.uid(instance).unwrap().get();
    assert_eq!(previous, candidate + 1);

    // An unresolved external parent must still reserve its UID in this process.
    let parent = template.spawn_empty();
    let child = template.spawn_empty();
    template.relate::<ChildOf>(child, parent).unwrap();
    let mut scene = template.save_scene(&[child]).unwrap();
    assert_eq!(
        &scene[24..32],
        &template.uid(parent).unwrap().get().to_le_bytes()
    );
    let external = previous + 1;
    scene[24..32].copy_from_slice(&external.to_le_bytes());
    let imported = world
        .load_with(
            &scene,
            LoadOptions {
                keep_external: true,
                ..fresh
            },
        )
        .unwrap()[0];
    assert_ne!(world.uid(imported).unwrap().get(), external);
}
