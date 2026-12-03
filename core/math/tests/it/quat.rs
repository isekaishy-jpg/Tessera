//! Quaternions against glam, the rotation convention and degenerate inputs.

use crate::{Rng, assert_near, assert_same_rotation, g3, gq};
use std::f32::consts::{FRAC_PI_2, PI};
use tessera_math::{Mat3, Quat, Vec3};

#[test]
fn constructors_match_glam() {
    let mut rng = Rng::new(0x5eed_0101);
    for _ in 0..1000 {
        let (axis, angle) = (rng.direction(), rng.range(-PI, PI));
        let q = Quat::from_axis_angle(axis, angle);
        let g = glam::Quat::from_axis_angle(g3(axis), angle);
        assert_near(&q.to_array(), &g.to_array(), 1e-6);
        assert_near(
            &Quat::from_rotation_x(angle).to_array(),
            &glam::Quat::from_rotation_x(angle).to_array(),
            1e-6,
        );
        assert_near(
            &Quat::from_rotation_y(angle).to_array(),
            &glam::Quat::from_rotation_y(angle).to_array(),
            1e-6,
        );
        assert_near(
            &Quat::from_rotation_z(angle).to_array(),
            &glam::Quat::from_rotation_z(angle).to_array(),
            1e-6,
        );
        let (from, to) = (rng.direction(), rng.direction());
        let arc = Quat::from_rotation_arc(from, to);
        assert_near(
            &arc.to_array(),
            &glam::Quat::from_rotation_arc(g3(from), g3(to)).to_array(),
            1e-5,
        );
        assert_near(&(arc * from).to_array(), &to.to_array(), 1e-5);
        let m = Mat3::from_quat(q);
        assert_same_rotation(Quat::from_mat3(&m), q, 1e-6);
    }
}

#[test]
fn products_match_glam() {
    let mut rng = Rng::new(0x5eed_0102);
    for _ in 0..1000 {
        let (a, b, v) = (rng.rotation(), rng.rotation(), rng.vec3(-50.0, 50.0));
        assert_eq!((a * b).to_array(), (gq(a) * gq(b)).to_array());
        assert_near(&(a * v).to_array(), &(gq(a) * g3(v)).to_array(), 1e-5);
        assert_near(&((a * b) * v).to_array(), &(a * (b * v)).to_array(), 1e-4);
        assert_eq!(a.dot(b), gq(a).dot(gq(b)));
        assert_eq!(a.conjugate().to_array(), gq(a).conjugate().to_array());
        assert_same_rotation(a * a.inverse(), Quat::IDENTITY, 1e-6);
    }
}

#[test]
fn interpolation_and_decomposition_match_glam() {
    let mut rng = Rng::new(0x5eed_0103);
    for _ in 0..1000 {
        let (a, b, t) = (rng.rotation(), rng.rotation(), rng.range(0.0, 1.0));
        let expected = Quat::from_array(gq(a).slerp(gq(b), t).to_array());
        assert_same_rotation(a.slerp(b, t), expected, 1e-5);
        let n = a.nlerp(b, t);
        assert!((n.length() - 1.0).abs() <= 1e-6);
        // glam approximates acos with a polynomial, so the reference here is f64 libm::acos of
        // the same dot product: equal within two f32 ulps of angles up to PI.
        let dot = f64::from(a.dot(b).abs().min(1.0));
        let reference = 2.0 * tessera_math::libm::acos(dot);
        assert!((f64::from(a.angle_between(b)) - reference).abs() <= 1e-6);
        let (axis, angle) = a.to_axis_angle();
        let (g_axis, g_angle) = gq(a).to_axis_angle();
        assert_near(&axis.to_array(), &g_axis.to_array(), 1e-5);
        assert!((angle - g_angle).abs() <= 1e-5);
        assert_same_rotation(Quat::from_axis_angle(axis, angle), a, 1e-5);
    }
    let (a, b) = (Quat::from_rotation_x(0.3), Quat::from_rotation_y(-1.2));
    assert_same_rotation(a.slerp(b, 0.0), a, 1e-6);
    assert_same_rotation(a.slerp(b, 1.0), b, 1e-6);
    let near = Quat::from_rotation_x(0.3001);
    assert_same_rotation(a.slerp(near, 0.5), Quat::from_rotation_x(0.30005), 1e-6);
    let opposite = Quat::new(-b.x, -b.y, -b.z, -b.w);
    assert_same_rotation(a.slerp(opposite, 0.5), a.slerp(b, 0.5), 1e-6);
}

#[test]
fn positive_rotation_is_counterclockwise_about_the_axis() {
    let q = Quat::from_rotation_z(FRAC_PI_2);
    assert_near(&(q * Vec3::X).to_array(), &Vec3::Y.to_array(), 1e-6);
    assert_near(&(q * Vec3::Y).to_array(), &Vec3::NEG_X.to_array(), 1e-6);
    let x = Quat::from_rotation_x(FRAC_PI_2);
    assert_near(&(x * Vec3::Y).to_array(), &Vec3::Z.to_array(), 1e-6);
    let y = Quat::from_rotation_y(FRAC_PI_2);
    assert_near(&(y * Vec3::Z).to_array(), &Vec3::X.to_array(), 1e-6);
    // `a * b` applies `b` first.
    let both = q * x;
    assert_near(
        &(both * Vec3::Y).to_array(),
        &(q * (x * Vec3::Y)).to_array(),
        1e-6,
    );
}

#[test]
fn look_to_aims_local_forward_and_up() {
    let mut rng = Rng::new(0x5eed_0104);
    for _ in 0..200 {
        let forward = rng.direction();
        let up = Vec3::UP;
        if forward.cross(up).length() < 0.1 {
            continue;
        }
        let q = Quat::look_to(forward * 3.0, up);
        assert_near(&(q * Vec3::FORWARD).to_array(), &forward.to_array(), 1e-5);
        let local_up = q * Vec3::UP;
        assert!(local_up.dot(up) > 0.0);
        assert!(local_up.dot(forward).abs() <= 1e-5);
        assert!((local_up.length() - 1.0).abs() <= 1e-5);
    }
    assert_same_rotation(Quat::look_to(Vec3::FORWARD, Vec3::UP), Quat::IDENTITY, 1e-7);
}

#[test]
fn look_to_handles_a_parallel_or_zero_pair() {
    for (forward, up) in [
        (Vec3::UP, Vec3::UP),
        (Vec3::NEG_Z * 2.0, Vec3::UP),
        (Vec3::X, Vec3::ZERO),
    ] {
        let q = Quat::look_to(forward, up);
        assert!((q.length() - 1.0).abs() <= 1e-6, "{forward:?} {up:?}");
        assert_near(
            &(q * Vec3::FORWARD).to_array(),
            &forward.normalize_or_zero().to_array(),
            1e-6,
        );
    }
    assert_eq!(Quat::look_to(Vec3::ZERO, Vec3::UP), Quat::IDENTITY);
}

#[test]
fn degenerate_inputs() {
    assert_eq!(Quat::default(), Quat::IDENTITY);
    assert_eq!(
        Quat::new(0.0, 0.0, 0.0, 0.0).normalize_or_identity(),
        Quat::IDENTITY
    );
    assert_eq!(Quat::from_rotation_arc(Vec3::X, Vec3::X), Quat::IDENTITY);
    let half_turn = Quat::from_rotation_arc(Vec3::UP, -Vec3::UP);
    assert_near(
        &(half_turn * Vec3::UP).to_array(),
        &(-Vec3::UP).to_array(),
        1e-6,
    );
    assert!((half_turn.length() - 1.0).abs() <= 1e-6);
    assert_eq!(Quat::IDENTITY.to_axis_angle(), (Vec3::X, 0.0));
    assert_eq!(
        Quat::from_array([1.0, 2.0, 3.0, 4.0]).to_array(),
        [1.0, 2.0, 3.0, 4.0]
    );
    assert_eq!(<[f32; 4]>::from(Quat::IDENTITY), [0.0, 0.0, 0.0, 1.0]);
}
