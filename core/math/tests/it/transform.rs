//! Affine and scale-rotation-translation transforms, local and world.

use crate::{Rng, assert_near};
use std::f32::consts::FRAC_PI_2;
use tessera_math::{Affine3, DVec3, Mat3, Mat4, Quat, Transform, Vec3, WorldTransform};

/// A transform with a uniform scale in [0.5, 2).
fn uniform(rng: &mut Rng) -> Transform {
    Transform {
        translation: rng.vec3(-50.0, 50.0),
        rotation: rng.rotation(),
        scale: Vec3::splat(rng.range(0.5, 2.0)),
    }
}

#[test]
fn every_form_of_a_transform_maps_points_alike() {
    let mut rng = Rng::new(0x5eed_0301);
    for _ in 0..500 {
        let t = Transform {
            translation: rng.vec3(-50.0, 50.0),
            rotation: rng.rotation(),
            scale: rng.vec3(0.5, 2.0),
        };
        let p = rng.vec3(-10.0, 10.0);
        let expected = t.transform_point(p).to_array();
        assert_near(
            &t.to_affine().transform_point3(p).to_array(),
            &expected,
            1e-5,
        );
        let m = Mat4::from_scale_rotation_translation(t.scale, t.rotation, t.translation);
        assert_near(&m.transform_point3(p).to_array(), &expected, 1e-5);
        assert_near(
            &t.transform_vector(p).to_array(),
            &t.to_affine().transform_vector3(p).to_array(),
            1e-5,
        );
    }
}

#[test]
fn composition_and_inverse_are_exact_for_uniform_scale() {
    let mut rng = Rng::new(0x5eed_0302);
    for _ in 0..500 {
        let (parent, child, p) = (uniform(&mut rng), uniform(&mut rng), rng.vec3(-10.0, 10.0));
        assert_near(
            &parent.mul_transform(&child).transform_point(p).to_array(),
            &parent.transform_point(child.transform_point(p)).to_array(),
            1e-4,
        );
        let a = parent.to_affine() * child.to_affine();
        assert_near(
            &a.transform_point3(p).to_array(),
            &parent.mul_transform(&child).transform_point(p).to_array(),
            1e-4,
        );
        assert_near(
            &parent
                .inverse()
                .transform_point(parent.transform_point(p))
                .to_array(),
            &p.to_array(),
            1e-4,
        );
        let inverse = parent.to_affine().inverse().unwrap();
        assert_near(
            &inverse
                .transform_point3(parent.transform_point(p))
                .to_array(),
            &p.to_array(),
            1e-4,
        );
    }
}

#[test]
fn identities_constructors_and_axes() {
    assert_eq!(Transform::default(), Transform::IDENTITY);
    assert_eq!(Affine3::default(), Affine3::IDENTITY);
    assert_eq!(WorldTransform::default(), WorldTransform::IDENTITY);
    let p = Vec3::new(1.0, 2.0, 3.0);
    assert_eq!(Transform::IDENTITY.transform_point(p), p);
    assert_eq!(
        Transform::from_translation(p).transform_point(Vec3::ZERO),
        p
    );
    assert_eq!(
        Transform::from_scale(Vec3::splat(2.0)).transform_point(p),
        p * 2.0
    );
    let turn = Transform::from_rotation(Quat::from_rotation_z(FRAC_PI_2));
    assert_near(&turn.forward().to_array(), &Vec3::NEG_X.to_array(), 1e-6);
    assert_near(&turn.right().to_array(), &Vec3::Y.to_array(), 1e-6);
    assert_near(&turn.up().to_array(), &Vec3::Z.to_array(), 1e-6);
    let singular = Affine3::from_mat3_translation(Mat3::ZERO, p);
    assert_eq!(singular.inverse(), None);
}

#[test]
fn world_transforms_keep_precision_far_from_the_origin() {
    let far = DVec3::new(12_345_678.25, -9_876_543.5, 120.0);
    let world = WorldTransform {
        translation: far,
        rotation: Quat::from_rotation_z(FRAC_PI_2),
        scale: Vec3::ONE,
    };
    // An offset of 1 cm survives: f32 alone would round it away at this distance.
    let p = world.transform_point(Vec3::new(0.01, 0.0, 0.0));
    assert!((p.y - (far.y + 0.01)).abs() < 1e-6);
    let camera = far + DVec3::new(2.0, 0.0, 0.0);
    let local = world.relative_to(camera);
    assert_eq!(local.translation, Vec3::new(-2.0, 0.0, 0.0));
    assert_eq!(local.rotation, world.rotation);
    assert_eq!(world.to_affine_relative(camera), local.to_affine());
    let child = Transform::from_translation(Vec3::new(0.0, 3.0, 0.0));
    let placed = world.mul_transform(&child);
    assert!((placed.translation.x - (far.x - 3.0)).abs() < 1e-6);
    assert_eq!(placed.rotation, world.rotation);
    assert_eq!(
        WorldTransform::from_translation(far).transform_point(Vec3::ZERO),
        far
    );
}
