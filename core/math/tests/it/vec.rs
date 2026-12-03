//! Vectors against glam, conversions, constants and degenerate normalization.

use crate::{Rng, assert_near, g3};
use std::collections::HashSet;
use tessera_math::{DVec3, IVec3, Vec2, Vec3, Vec4};

#[test]
fn vec3_arithmetic_matches_glam_exactly() {
    let mut rng = Rng::new(0x5eed_0001);
    for _ in 0..1000 {
        let (a, b, s) = (
            rng.vec3(-100.0, 100.0),
            rng.vec3(-100.0, 100.0),
            rng.range(0.5, 4.0),
        );
        let (ga, gb) = (g3(a), g3(b));
        assert_eq!((a + b).to_array(), (ga + gb).to_array());
        assert_eq!((a - b).to_array(), (ga - gb).to_array());
        assert_eq!((a * b).to_array(), (ga * gb).to_array());
        assert_eq!((a / b).to_array(), (ga / gb).to_array());
        assert_eq!((a * s).to_array(), (ga * s).to_array());
        assert_eq!((s * a).to_array(), (s * ga).to_array());
        assert_eq!((a / s).to_array(), (ga / s).to_array());
        assert_eq!((s / a).to_array(), (s / ga).to_array());
        assert_eq!((-a).to_array(), (-ga).to_array());
        assert_eq!(a.dot(b), ga.dot(gb));
        assert_eq!(a.cross(b).to_array(), ga.cross(gb).to_array());
        assert_eq!(a.min(b).to_array(), ga.min(gb).to_array());
        assert_eq!(a.max(b).to_array(), ga.max(gb).to_array());
        assert_eq!(a.abs().to_array(), ga.abs().to_array());
        assert_eq!(a.element_sum(), ga.element_sum());
        assert_eq!(a.length_squared(), ga.length_squared());
        assert_eq!(a.length(), ga.length());
        assert_eq!(a.distance(b), ga.distance(gb));
        assert_eq!(a.distance_squared(b), ga.distance_squared(gb));
        let lo = a.min(b);
        let hi = a.max(b);
        let c = rng.vec3(-120.0, 120.0);
        assert_eq!(
            c.clamp(lo, hi).to_array(),
            g3(c).clamp(g3(lo), g3(hi)).to_array()
        );
    }
}

#[test]
fn vec3_interpolation_and_normalization_match_glam_within_rounding() {
    let mut rng = Rng::new(0x5eed_0002);
    for _ in 0..1000 {
        let (a, b, t) = (
            rng.vec3(-100.0, 100.0),
            rng.vec3(-100.0, 100.0),
            rng.range(0.0, 1.0),
        );
        assert_near(
            &a.lerp(b, t).to_array(),
            &g3(a).lerp(g3(b), t).to_array(),
            1e-5,
        );
        assert_near(
            &a.normalize_or_zero().to_array(),
            &g3(a).normalize_or_zero().to_array(),
            1e-6,
        );
        let unit = a.try_normalize().unwrap();
        assert!((unit.length() - 1.0).abs() <= 1e-6);
    }
    let (a, b) = (Vec3::new(1.0, 2.0, 3.0), Vec3::new(-4.0, 0.5, 8.0));
    assert_eq!(a.lerp(b, 0.0), a);
    assert_eq!(a.lerp(b, 1.0), b);
}

#[test]
fn other_widths_match_glam() {
    let mut rng = Rng::new(0x5eed_0003);
    for _ in 0..200 {
        let (a, b) = (rng.vec3(-10.0, 10.0), rng.vec3(-10.0, 10.0));
        let (a2, b2) = (Vec2::new(a.x, a.y), Vec2::new(b.x, b.y));
        let (ga2, gb2) = (glam::Vec2::new(a.x, a.y), glam::Vec2::new(b.x, b.y));
        assert_eq!((a2 * b2 - a2).to_array(), (ga2 * gb2 - ga2).to_array());
        assert_eq!(a2.dot(b2), ga2.dot(gb2));
        assert_eq!(a2.length(), ga2.length());
        let (a4, b4) = (a.extend(b.x), b.extend(a.z));
        let (ga4, gb4) = (g3(a).extend(b.x), g3(b).extend(a.z));
        assert_eq!((a4 + b4 * 2.0).to_array(), (ga4 + gb4 * 2.0).to_array());
        assert_eq!(a4.dot(b4), ga4.dot(gb4));
        assert_eq!(a4.element_sum(), ga4.element_sum());
        let (da, db) = (a.as_dvec3(), b.as_dvec3());
        let (gda, gdb) = (
            glam::DVec3::from_array(da.to_array()),
            glam::DVec3::from_array(db.to_array()),
        );
        assert_eq!(da.cross(db).to_array(), gda.cross(gdb).to_array());
        assert_eq!(da.dot(db), gda.dot(gdb));
        assert_eq!(da.length(), gda.length());
    }
}

#[test]
fn conversions_and_constants() {
    let v = Vec3::from_array([1.0, 2.0, 3.0]);
    assert_eq!(v, Vec3::new(1.0, 2.0, 3.0));
    assert_eq!(<[f32; 3]>::from(v), [1.0, 2.0, 3.0]);
    assert_eq!(Vec3::from([4.0, 5.0, 6.0]).to_array(), [4.0, 5.0, 6.0]);
    assert_eq!(v.extend(4.0), Vec4::new(1.0, 2.0, 3.0, 4.0));
    assert_eq!(v.extend(4.0).truncate(), v);
    assert_eq!(Vec3::splat(2.0), Vec3::new(2.0, 2.0, 2.0));
    assert_eq!(Vec3::default(), Vec3::ZERO);
    assert_eq!(Vec4::ONE.element_sum(), 4.0);
    assert_eq!(
        (Vec3::RIGHT, Vec3::FORWARD, Vec3::UP),
        (Vec3::X, Vec3::Y, Vec3::Z)
    );
    assert_eq!(Vec3::RIGHT.cross(Vec3::FORWARD), Vec3::UP);
    assert_eq!(DVec3::RIGHT.cross(DVec3::FORWARD), DVec3::UP);
    assert_eq!(-Vec3::X, Vec3::NEG_X);
    assert_eq!(-Vec2::Y, Vec2::NEG_Y);
    assert_eq!(-Vec4::W, Vec4::NEG_W);
    assert_eq!(-IVec3::Z, IVec3::NEG_Z);
    let big = DVec3::new(1e10 + 0.25, -3.5, 0.1);
    assert_eq!(big.as_vec3(), Vec3::new(1e10, -3.5, 0.1));
    assert_eq!(
        Vec3::new(0.1, 0.2, 0.3).as_dvec3().as_vec3(),
        Vec3::new(0.1, 0.2, 0.3)
    );
    let i = IVec3::new(-7, 0, 16_777_217);
    assert_eq!(i.as_vec3(), Vec3::new(-7.0, 0.0, 16_777_216.0));
    assert_eq!(i.as_dvec3(), DVec3::new(-7.0, 0.0, 16_777_217.0));
}

#[test]
fn indexing_and_assignment_follow_field_order() {
    let mut v = Vec4::new(1.0, 2.0, 3.0, 4.0);
    assert_eq!([v[0], v[1], v[2], v[3]], [1.0, 2.0, 3.0, 4.0]);
    v[2] = 9.0;
    assert_eq!(v.z, 9.0);
    let mut a = Vec3::new(1.0, 2.0, 3.0);
    a += Vec3::ONE;
    a -= Vec3::new(0.0, 1.0, 0.0);
    a *= Vec3::new(2.0, 2.0, 0.5);
    a /= Vec3::new(1.0, 2.0, 1.0);
    a *= 3.0;
    a /= 2.0;
    assert_eq!(a, Vec3::new(6.0, 3.0, 3.0));
}

#[test]
#[should_panic]
fn indexing_past_the_last_component_panics() {
    let v = Vec2::new(1.0, 2.0);
    let _ = v[2];
}

#[test]
fn degenerate_lengths_do_not_normalize() {
    assert_eq!(Vec3::ZERO.try_normalize(), None);
    assert_eq!(Vec3::ZERO.normalize_or_zero(), Vec3::ZERO);
    assert_eq!(Vec3::new(f32::INFINITY, 0.0, 0.0).try_normalize(), None);
    assert_eq!(
        Vec3::new(f32::NAN, 0.0, 0.0).normalize_or_zero(),
        Vec3::ZERO
    );
    // The length comes from the squared length: tiny vectors normalize until it underflows.
    let tiny = f32::from_bits((127 - 60) << 23);
    assert_eq!(Vec3::new(tiny, 0.0, 0.0).try_normalize(), Some(Vec3::X));
    assert_eq!(Vec3::new(1e-30, 0.0, 0.0).try_normalize(), None);
    assert_eq!(Vec3::new(3e38, 3e38, 0.0).try_normalize(), None);
    assert!(Vec3::ONE.is_finite());
    assert!(!Vec3::new(0.0, f32::NAN, 0.0).is_finite());
}

#[test]
fn integer_vectors_use_integer_arithmetic() {
    let a = IVec3::new(7, -7, 9);
    let b = IVec3::new(2, 2, -4);
    assert_eq!(a + b, IVec3::new(9, -5, 5));
    assert_eq!(a - b, IVec3::new(5, -9, 13));
    assert_eq!(a * b, IVec3::new(14, -14, -36));
    assert_eq!(a / b, IVec3::new(3, -3, -2));
    assert_eq!(a * 2, IVec3::new(14, -14, 18));
    assert_eq!(a.dot(b), 14 - 14 - 36);
    assert_eq!(a.abs(), IVec3::new(7, 7, 9));
    assert_eq!(a.min(b), IVec3::new(2, -7, -4));
    assert_eq!(a.element_sum(), 9);
    let set: HashSet<IVec3> = [a, b, a].into_iter().collect();
    assert_eq!(set.len(), 2);
}
