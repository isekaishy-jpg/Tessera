//! Matrices against glam, the projection and view conventions, and singular inputs.

use crate::{Rng, assert_near, g3, gm3, gm4, gq};
use std::f32::consts::FRAC_PI_2;
use tessera_math::{Affine3, Mat3, Mat4, Quat, Vec3, Vec4};

/// A well-conditioned matrix: rotation, scale in [0.5, 2) and translation in [-50, 50).
fn trs(rng: &mut Rng) -> Mat4 {
    Mat4::from_scale_rotation_translation(rng.vec3(0.5, 2.0), rng.rotation(), rng.vec3(-50.0, 50.0))
}

#[test]
fn products_and_constructors_match_glam_exactly() {
    let mut rng = Rng::new(0x5eed_0201);
    for _ in 0..500 {
        let (q, s, t) = (rng.rotation(), rng.vec3(0.5, 2.0), rng.vec3(-50.0, 50.0));
        let m3 = Mat3::from_quat(q);
        assert_eq!(
            m3.to_cols_array(),
            glam::Mat3::from_quat(gq(q)).to_cols_array()
        );
        let m4 = Mat4::from_scale_rotation_translation(s, q, t);
        let g4 = glam::Mat4::from_scale_rotation_translation(g3(s), gq(q), g3(t));
        assert_eq!(m4.to_cols_array(), g4.to_cols_array());
        let (a, b, v) = (trs(&mut rng), trs(&mut rng), rng.vec3(-10.0, 10.0));
        assert_eq!((a * b).to_cols_array(), (gm4(a) * gm4(b)).to_cols_array());
        let v4 = v.extend(rng.range(-2.0, 2.0));
        assert_eq!(
            (a * v4).to_array(),
            (gm4(a) * glam::Vec4::from_array(v4.to_array())).to_array()
        );
        assert_eq!(
            a.transform_point3(v).to_array(),
            gm4(a).transform_point3(g3(v)).to_array()
        );
        assert_eq!(
            a.transform_vector3(v).to_array(),
            gm4(a).transform_vector3(g3(v)).to_array()
        );
        assert_eq!(
            a.project_point3(v).to_array(),
            gm4(a).project_point3(g3(v)).to_array()
        );
        assert_eq!(
            a.transpose().to_cols_array(),
            gm4(a).transpose().to_cols_array()
        );
        let n = Mat3::from_cols(
            rng.vec3(-2.0, 2.0),
            rng.vec3(-2.0, 2.0),
            rng.vec3(-2.0, 2.0),
        );
        assert_eq!((m3 * n).to_cols_array(), (gm3(m3) * gm3(n)).to_cols_array());
        assert_eq!((n * v).to_array(), (gm3(n) * g3(v)).to_array());
        assert_eq!(
            n.transpose().to_cols_array(),
            gm3(n).transpose().to_cols_array()
        );
        assert_eq!(
            Mat3::from_scale(s).to_cols_array(),
            glam::Mat3::from_diagonal(g3(s)).to_cols_array()
        );
        assert_eq!(
            Mat4::from_translation(t).to_cols_array(),
            glam::Mat4::from_translation(g3(t)).to_cols_array()
        );
    }
}

#[test]
fn inverses_and_determinants_match_glam_within_rounding() {
    let mut rng = Rng::new(0x5eed_0202);
    for _ in 0..500 {
        let m = trs(&mut rng);
        let inverse = m.inverse().unwrap();
        assert_near(
            &inverse.to_cols_array(),
            &gm4(m).inverse().to_cols_array(),
            1e-4,
        );
        assert_near(
            &(m * inverse).to_cols_array(),
            &Mat4::IDENTITY.to_cols_array(),
            1e-4,
        );
        assert!((m.determinant() - gm4(m).determinant()).abs() <= 1e-4 * m.determinant().abs());
        let n = Mat3::from_cols(
            rng.vec3(-2.0, 2.0),
            rng.vec3(-2.0, 2.0),
            rng.vec3(-2.0, 2.0),
        );
        // glam expands the 3x3 determinant in a different order: equal within rounding.
        assert!((n.determinant() - gm3(n).determinant()).abs() <= 1e-5);
        if n.determinant().abs() < 0.1 {
            continue;
        }
        let inverse = n.inverse().unwrap();
        assert_near(
            &inverse.to_cols_array(),
            &gm3(n).inverse().to_cols_array(),
            1e-4,
        );
        assert_near(
            &(n * inverse).to_cols_array(),
            &Mat3::IDENTITY.to_cols_array(),
            1e-4,
        );
    }
}

#[test]
fn singular_matrices_have_no_inverse() {
    assert_eq!(Mat3::ZERO.inverse(), None);
    assert_eq!(Mat4::ZERO.inverse(), None);
    let c = Vec3::new(1.0, 2.0, 3.0);
    assert_eq!(Mat3::from_cols(c, c, Vec3::Z).inverse(), None);
    let c4 = Vec4::new(1.0, 2.0, 3.0, 4.0);
    assert_eq!(Mat4::from_cols(c4, c4, Vec4::Z, Vec4::W).inverse(), None);
    let nan = Mat3::from_cols(Vec3::splat(f32::NAN), Vec3::Y, Vec3::Z);
    assert_eq!(nan.inverse(), None);
    assert_eq!(Mat4::IDENTITY.inverse(), Some(Mat4::IDENTITY));
    assert_eq!(Mat3::default(), Mat3::IDENTITY);
    assert_eq!(Mat4::default().determinant(), 1.0);
}

#[test]
fn columns_and_conversions() {
    let m = Mat4::from_cols(
        Vec4::X * 2.0,
        Vec4::Y * 3.0,
        Vec4::Z * 4.0,
        Vec4::new(5.0, 6.0, 7.0, 1.0),
    );
    assert_eq!([m.col(0), m.col(3)], [m.x_axis, m.w_axis]);
    assert_eq!(m.to_cols_array()[12..], [5.0, 6.0, 7.0, 1.0]);
    let affine = Affine3::from_mat3_translation(
        Mat3::from_scale(Vec3::new(2.0, 3.0, 4.0)),
        Vec3::new(5.0, 6.0, 7.0),
    );
    assert_eq!(Mat4::from_affine(&affine), m);
    let r = Mat3::from_axis_angle(Vec3::Z, FRAC_PI_2);
    assert_near(&(r * Vec3::X).to_array(), &Vec3::Y.to_array(), 1e-6);
    assert_eq!(Mat3::IDENTITY.col(2), Vec3::Z);
}

#[test]
#[should_panic]
fn a_column_past_the_last_panics() {
    let _ = Mat3::IDENTITY.col(3);
}

#[test]
fn perspective_maps_view_space_to_reversed_vulkan_clip_space() {
    let (fov, aspect, near) = (1.2, 16.0 / 9.0, 0.1);
    let p = Mat4::perspective_infinite_reverse_z(fov, aspect, near);
    // The near plane is depth 1, depth falls toward 0 with distance.
    assert_near(
        &p.project_point3(Vec3::new(0.0, near, 0.0)).to_array(),
        &[0.0, 0.0, 1.0],
        1e-6,
    );
    let far = p.project_point3(Vec3::new(0.0, 1000.0, 0.0));
    assert!(far.z > 0.0 && far.z < 1e-3);
    let farther = p.project_point3(Vec3::new(0.0, 2000.0, 0.0));
    assert!(farther.z < far.z);
    // Up is negative clip y (Vulkan's y points down); right is positive clip x.
    assert!(p.project_point3(Vec3::new(0.0, 10.0, 1.0)).y < 0.0);
    assert!(p.project_point3(Vec3::new(1.0, 10.0, 0.0)).x > 0.0);
    // The top edge of the field of view is clip y -1, the right edge clip x 1.
    let half = tessera_math::libm::tanf(fov * 0.5);
    assert_near(
        &[p.project_point3(Vec3::new(0.0, 5.0, 5.0 * half)).y],
        &[-1.0],
        1e-5,
    );
    assert_near(
        &[p.project_point3(Vec3::new(5.0 * half * aspect, 5.0, 0.0)).x],
        &[1.0],
        1e-5,
    );
}

#[test]
fn orthographic_maps_the_box_to_reversed_vulkan_clip_space() {
    let o = Mat4::orthographic_reverse_z(-4.0, 6.0, -2.0, 3.0, 1.0, 101.0);
    assert_near(
        &o.project_point3(Vec3::new(-4.0, 1.0, -2.0)).to_array(),
        &[-1.0, 1.0, 1.0],
        1e-6,
    );
    assert_near(
        &o.project_point3(Vec3::new(6.0, 101.0, 3.0)).to_array(),
        &[1.0, -1.0, 0.0],
        1e-6,
    );
    assert_near(
        &o.project_point3(Vec3::new(1.0, 51.0, 0.5)).to_array(),
        &[0.0, 0.0, 0.5],
        1e-6,
    );
}

#[test]
fn look_to_is_the_inverse_of_the_camera_frame() {
    let mut rng = Rng::new(0x5eed_0203);
    for _ in 0..200 {
        let (eye, forward) = (rng.vec3(-100.0, 100.0), rng.direction());
        if forward.cross(Vec3::UP).length() < 0.1 {
            continue;
        }
        let view = Mat4::look_to(eye, forward, Vec3::UP);
        let camera =
            Mat4::from_scale_rotation_translation(Vec3::ONE, Quat::look_to(forward, Vec3::UP), eye);
        assert_near(
            &(view * camera).to_cols_array(),
            &Mat4::IDENTITY.to_cols_array(),
            1e-4,
        );
        assert_near(&view.transform_point3(eye).to_array(), &[0.0; 3], 1e-4);
        assert_near(
            &view.transform_point3(eye + forward * 5.0).to_array(),
            &[0.0, 5.0, 0.0],
            1e-4,
        );
        assert!(view.transform_vector3(Vec3::UP).z > 0.0);
    }
    // Looking straight up: a finite view that still puts the view direction on +Y.
    let eye = Vec3::new(1.0, 2.0, 3.0);
    let up_view = Mat4::look_to(eye, Vec3::UP, Vec3::UP);
    assert!(up_view.to_cols_array().iter().all(|c| c.is_finite()));
    assert_near(
        &up_view.transform_point3(eye + Vec3::UP * 5.0).to_array(),
        &[0.0, 5.0, 0.0],
        1e-5,
    );
}
