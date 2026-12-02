//! Cache eligibility for automatic and application-defined reflection visitors.

use crate::{Component, EntityRemapper, Reflect, World};

#[derive(Clone, Component, Reflect)]
#[component(reflect)]
struct Auto(Vec<u32>);

#[derive(Clone, Component, Reflect)]
struct Explicit([u32; 2]);

#[derive(Clone, Reflect)]
struct Custom(u32);

impl Component for Custom {
    const REMAP: Option<EntityRemapper<Self>> = Some(|value, _| {
        value.0 += 1;
        Ok(())
    });
}

#[test]
fn scalar_reflection_keeps_the_cache_and_explicit_remappers_take_precedence() {
    let mut src = World::new();
    let mut dst = World::new();
    src.reflect::<Explicit>().unwrap();
    for n in 0..3 {
        let e = src.spawn((Auto(vec![n]), Explicit([n, n]))).unwrap();
        let moved = src.move_to(&mut dst, &[e]).unwrap()[0];
        assert!(src.single_transfer.is_some());
        assert_eq!(dst.get::<Auto>(moved).unwrap().0, [n]);
    }
    src.reflect::<Custom>().unwrap();
    let e = src.spawn((Custom(4),)).unwrap();
    let moved = src.move_to(&mut dst, &[e]).unwrap()[0];
    assert_eq!(dst.get::<Custom>(moved).unwrap().0, 5);
}
