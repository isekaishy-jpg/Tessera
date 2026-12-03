//! Bounding volumes, rays and frustums: hits, misses, grazes and both projections.

use crate::assert_near;
use std::f32::consts::FRAC_PI_2;
use tessera_math::{
    Aabb, Affine3, Capsule, Frustum, Mat3, Mat4, Obb, Plane, Quat, Ray, Segment, Sphere, Vec3,
};

/// The box from (-1, -1, -1) to (1, 1, 1).
const CUBE: Aabb = Aabb {
    min: Vec3::splat(-1.0),
    max: Vec3::splat(1.0),
};

#[test]
fn boxes() {
    assert_eq!(Aabb::from_points(&[]), None);
    let b = Aabb::from_points(&[Vec3::new(1.0, 5.0, -2.0), Vec3::new(-3.0, 2.0, 4.0)]).unwrap();
    assert_eq!(
        b,
        Aabb {
            min: Vec3::new(-3.0, 2.0, -2.0),
            max: Vec3::new(1.0, 5.0, 4.0)
        }
    );
    assert_eq!(b.center(), Vec3::new(-1.0, 3.5, 1.0));
    assert_eq!(b.half_extents(), Vec3::new(2.0, 1.5, 3.0));
    assert!(b.contains(Vec3::new(1.0, 5.0, 4.0)));
    assert!(!b.contains(Vec3::new(1.0, 5.0, 4.001)));
    assert_eq!(
        CUBE.union(&b),
        Aabb {
            min: Vec3::new(-3.0, -1.0, -2.0),
            max: Vec3::new(1.0, 5.0, 4.0)
        }
    );
    assert_eq!(
        CUBE.expand(0.5),
        Aabb {
            min: Vec3::splat(-1.5),
            max: Vec3::splat(1.5)
        }
    );
    let touching = Aabb {
        min: Vec3::new(1.0, -1.0, -1.0),
        max: Vec3::new(2.0, 1.0, 1.0),
    };
    assert!(CUBE.intersects(&touching));
    let apart = Aabb {
        min: Vec3::new(1.01, -1.0, -1.0),
        max: Vec3::new(2.0, 1.0, 1.0),
    };
    assert!(!CUBE.intersects(&apart));
    let slab = Aabb {
        min: Vec3::ZERO,
        max: Vec3::new(2.0, 1.0, 1.0),
    };
    let turned = slab.transformed(&Affine3::from_mat3_translation(
        Mat3::from_axis_angle(Vec3::Z, FRAC_PI_2),
        Vec3::new(0.0, 0.0, 10.0),
    ));
    assert_near(&turned.min.to_array(), &[-1.0, 0.0, 10.0], 1e-6);
    assert_near(&turned.max.to_array(), &[0.0, 2.0, 11.0], 1e-6);
}

#[test]
fn spheres_planes_segments_and_capsules() {
    let s = Sphere {
        center: Vec3::new(3.0, 0.0, 0.0),
        radius: 2.0,
    };
    assert!(s.contains(Vec3::new(1.0, 0.0, 0.0)));
    assert!(!s.contains(Vec3::new(0.99, 0.0, 0.0)));
    assert!(s.intersects(&Sphere {
        center: Vec3::new(-1.0, 0.0, 0.0),
        radius: 2.0
    }));
    assert!(!s.intersects(&Sphere {
        center: Vec3::new(-1.1, 0.0, 0.0),
        radius: 2.0
    }));
    assert!(s.intersects_aabb(&CUBE));
    assert!(
        !Sphere {
            center: Vec3::new(2.5, 2.5, 0.0),
            radius: 2.0
        }
        .intersects_aabb(&CUBE)
    );
    // The empty box a bounds fold starts from, and a box with a NaN bound: no panic, no hit.
    let empty = Aabb {
        min: Vec3::splat(f32::INFINITY),
        max: Vec3::splat(f32::NEG_INFINITY),
    };
    assert!(!s.intersects_aabb(&empty));
    let inverted = Aabb {
        min: Vec3::splat(1.0),
        max: Vec3::splat(-1.0),
    };
    assert!(!s.intersects_aabb(&inverted));
    let nan = Aabb {
        min: Vec3::new(f32::NAN, -1.0, -1.0),
        max: Vec3::ONE,
    };
    assert!(!s.intersects_aabb(&nan));
    let p = Plane::from_point_normal(Vec3::new(0.0, 0.0, 2.0), Vec3::new(0.0, 0.0, 2.0));
    assert_eq!(p.signed_distance(Vec3::new(5.0, 5.0, 3.0)), 2.0);
    let unit = p.normalize();
    assert_eq!((unit.normal, unit.d), (Vec3::Z, -2.0));
    assert_eq!(unit.signed_distance(Vec3::new(0.0, 0.0, -1.0)), -3.0);
    let flat = Plane {
        normal: Vec3::ZERO,
        d: 1.0,
    };
    assert_eq!(flat.normalize(), flat);
    let seg = Segment {
        a: Vec3::ZERO,
        b: Vec3::new(4.0, 0.0, 0.0),
    };
    assert_eq!(
        seg.closest_point(Vec3::new(1.0, 3.0, 0.0)),
        Vec3::new(1.0, 0.0, 0.0)
    );
    assert_eq!(seg.closest_point(Vec3::new(-2.0, 1.0, 0.0)), Vec3::ZERO);
    assert_eq!(seg.closest_point(Vec3::new(9.0, 1.0, 0.0)), seg.b);
    assert_eq!(seg.distance_squared_to_point(Vec3::new(2.0, 0.0, 3.0)), 9.0);
    let point = Segment {
        a: Vec3::ONE,
        b: Vec3::ONE,
    };
    assert_eq!(point.closest_point(Vec3::ZERO), Vec3::ONE);
    let capsule = Capsule {
        segment: seg,
        radius: 1.0,
    };
    assert!(capsule.contains(Vec3::new(4.5, 0.5, 0.0)));
    assert!(!capsule.contains(Vec3::new(5.1, 0.0, 0.0)));
}

#[test]
fn oriented_boxes() {
    let obb = Obb {
        center: Vec3::new(10.0, 0.0, 0.0),
        half_extents: Vec3::new(2.0, 1.0, 1.0),
        rotation: Quat::from_rotation_z(FRAC_PI_2),
    };
    // The long local X axis now lies along world Y.
    assert!(obb.contains(Vec3::new(10.0, 1.9, 0.0)));
    assert!(!obb.contains(Vec3::new(11.5, 0.0, 0.0)));
    let b = obb.to_aabb();
    assert_near(&b.min.to_array(), &[9.0, -2.0, -1.0], 1e-6);
    assert_near(&b.max.to_array(), &[11.0, 2.0, 1.0], 1e-6);
}

#[test]
fn rays_against_boxes() {
    let ray = Ray {
        origin: Vec3::new(-5.0, 0.0, 0.0),
        direction: Vec3::X,
    };
    assert_eq!(ray.intersect_aabb(&CUBE), Some((4.0, 6.0)));
    assert_eq!(ray.at(4.0), Vec3::new(-1.0, 0.0, 0.0));
    let inside = Ray {
        origin: Vec3::ZERO,
        direction: Vec3::new(0.0, 2.0, 0.0),
    };
    assert_eq!(inside.intersect_aabb(&CUBE), Some((-0.5, 0.5)));
    let behind = Ray {
        origin: Vec3::new(5.0, 0.0, 0.0),
        direction: Vec3::X,
    };
    assert_eq!(behind.intersect_aabb(&CUBE), None);
    let miss = Ray {
        origin: Vec3::new(-5.0, 1.5, 0.0),
        direction: Vec3::X,
    };
    assert_eq!(miss.intersect_aabb(&CUBE), None);
    // Parallel to a face, in its plane: a graze is a hit.
    let graze = Ray {
        origin: Vec3::new(-5.0, 1.0, 0.0),
        direction: Vec3::X,
    };
    assert_eq!(graze.intersect_aabb(&CUBE), Some((4.0, 6.0)));
    // Along an edge, with two zero direction components on boundary planes.
    let edge = Ray {
        origin: Vec3::new(-5.0, 1.0, -1.0),
        direction: Vec3::X,
    };
    assert_eq!(edge.intersect_aabb(&CUBE), Some((4.0, 6.0)));
    let diagonal = Ray {
        origin: Vec3::splat(-3.0),
        direction: Vec3::ONE,
    };
    assert_eq!(diagonal.intersect_aabb(&CUBE), Some((2.0, 4.0)));
    let corner = Ray {
        origin: Vec3::new(-2.0, 0.0, 0.0),
        direction: Vec3::new(1.0, 1.0, 0.0),
    };
    assert_eq!(corner.intersect_aabb(&CUBE), Some((1.0, 1.0)));
}

#[test]
fn rays_against_spheres_and_planes() {
    let s = Sphere {
        center: Vec3::new(0.0, 10.0, 0.0),
        radius: 2.0,
    };
    let ray = Ray {
        origin: Vec3::ZERO,
        direction: Vec3::Y,
    };
    assert_eq!(ray.intersect_sphere(&s), Some(8.0));
    let scaled = Ray {
        origin: Vec3::ZERO,
        direction: Vec3::new(0.0, 4.0, 0.0),
    };
    assert_eq!(scaled.intersect_sphere(&s), Some(2.0));
    let inside = Ray {
        origin: s.center,
        direction: Vec3::Y,
    };
    assert_eq!(inside.intersect_sphere(&s), Some(2.0));
    let away = Ray {
        origin: Vec3::ZERO,
        direction: Vec3::NEG_Y,
    };
    assert_eq!(away.intersect_sphere(&s), None);
    let miss = Ray {
        origin: Vec3::new(3.0, 0.0, 0.0),
        direction: Vec3::Y,
    };
    assert_eq!(miss.intersect_sphere(&s), None);
    let tangent = Ray {
        origin: Vec3::new(2.0, 0.0, 0.0),
        direction: Vec3::Y,
    };
    assert_eq!(tangent.intersect_sphere(&s), Some(10.0));
    let still = Ray {
        origin: Vec3::ZERO,
        direction: Vec3::ZERO,
    };
    assert_eq!(still.intersect_sphere(&s), None);
    let floor = Plane::from_point_normal(Vec3::new(0.0, 0.0, -2.0), Vec3::Z);
    let down = Ray {
        origin: Vec3::ZERO,
        direction: Vec3::new(0.0, 0.0, -0.5),
    };
    assert_eq!(down.intersect_plane(&floor), Some(4.0));
    assert_eq!(ray.intersect_plane(&floor), None);
    let up = Ray {
        origin: Vec3::ZERO,
        direction: Vec3::Z,
    };
    assert_eq!(up.intersect_plane(&floor), None);
}

#[test]
fn perspective_frustum_culls_both_ways_with_an_infinite_far_plane() {
    let projection = Mat4::perspective_infinite_reverse_z(FRAC_PI_2, 1.0, 0.1);
    let view = Mat4::look_to(Vec3::new(0.0, -10.0, 0.0), Vec3::FORWARD, Vec3::UP);
    let f = Frustum::from_view_projection(&(projection * view));
    let at = |x: f32, y: f32, z: f32, radius: f32| Sphere {
        center: Vec3::new(x, y, z),
        radius,
    };
    assert!(f.contains_sphere(&at(0.0, 0.0, 0.0, 1.0)));
    assert!(f.contains_sphere(&at(0.0, 1e6, 0.0, 1.0)));
    assert!(!f.contains_sphere(&at(0.0, -20.0, 0.0, 1.0)));
    // A 90 degree field of view: the edges are the diagonals x = +-distance.
    assert!(!f.contains_sphere(&at(12.0, 0.0, 0.0, 1.0)));
    assert!(f.contains_sphere(&at(10.5, 0.0, 0.0, 1.0)));
    assert!(!f.contains_sphere(&at(0.0, 0.0, 12.0, 1.0)));
    // Straddling the near plane.
    assert!(f.contains_sphere(&at(0.0, -10.5, 0.0, 1.0)));
    assert!(!f.contains_sphere(&at(0.0, -11.5, 0.0, 1.0)));
    let far = f.planes[5];
    assert_eq!(far.normal, Vec3::ZERO);
    assert!(far.d > 0.0);
    let box_at = |c: Vec3| Aabb {
        min: c - Vec3::ONE,
        max: c + Vec3::ONE,
    };
    assert!(f.intersects_aabb(&box_at(Vec3::new(0.0, 5.0, 0.0))));
    assert!(f.intersects_aabb(&box_at(Vec3::new(10.5, 0.0, 0.0))));
    assert!(!f.intersects_aabb(&box_at(Vec3::new(0.0, -20.0, 0.0))));
    assert!(!f.intersects_aabb(&box_at(Vec3::new(-15.0, 0.0, 0.0))));
}

#[test]
fn orthographic_frustum_has_six_finite_planes() {
    let projection = Mat4::orthographic_reverse_z(-5.0, 5.0, -5.0, 5.0, 1.0, 50.0);
    let f = Frustum::from_view_projection(&projection);
    for p in f.planes {
        assert!((p.normal.length() - 1.0).abs() <= 1e-6);
    }
    let at = |x: f32, y: f32, z: f32| Sphere {
        center: Vec3::new(x, y, z),
        radius: 0.5,
    };
    assert!(f.contains_sphere(&at(0.0, 20.0, 0.0)));
    assert!(f.contains_sphere(&at(5.2, 20.0, -5.2)));
    assert!(!f.contains_sphere(&at(0.0, 51.0, 0.0)));
    assert!(!f.contains_sphere(&at(0.0, 0.0, 0.0)));
    assert!(!f.contains_sphere(&at(0.0, 20.0, 6.0)));
    let straddling = Aabb {
        min: Vec3::new(4.0, 40.0, -1.0),
        max: Vec3::new(6.0, 60.0, 1.0),
    };
    assert!(f.intersects_aabb(&straddling));
    let beyond = Aabb {
        min: Vec3::new(-1.0, 51.0, -1.0),
        max: Vec3::new(1.0, 60.0, 1.0),
    };
    assert!(!f.intersects_aabb(&beyond));
}
