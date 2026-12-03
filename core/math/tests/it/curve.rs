//! Cubic curves: endpoints and tangents of every form, lengths and the arc-length table.

use crate::{Rng, assert_near};
use std::f32::consts::{FRAC_PI_2, SQRT_2};
use tessera_math::{CubicBezier, Vec2, Vec3};

#[test]
fn every_form_meets_its_endpoints_and_tangents() {
    let mut rng = Rng::new(0x5eed_0401);
    for _ in 0..200 {
        let [p0, p1, p2, p3] = [0; 4].map(|_| rng.vec3(-10.0, 10.0));
        let bezier = CubicBezier::new([p0, p1, p2, p3]);
        assert_eq!(bezier.point(0.0), p0);
        assert_eq!(bezier.point(1.0), p3);
        assert_near(
            &bezier.derivative(0.0).to_array(),
            &((p1 - p0) * 3.0).to_array(),
            1e-5,
        );
        assert_near(
            &bezier.derivative(1.0).to_array(),
            &((p3 - p2) * 3.0).to_array(),
            1e-5,
        );
        let (m0, m1) = (rng.vec3(-5.0, 5.0), rng.vec3(-5.0, 5.0));
        let hermite = CubicBezier::from_hermite(p0, m0, p3, m1);
        assert_eq!(hermite.point(0.0), p0);
        assert_eq!(hermite.point(1.0), p3);
        assert_near(&hermite.derivative(0.0).to_array(), &m0.to_array(), 1e-5);
        assert_near(&hermite.derivative(1.0).to_array(), &m1.to_array(), 1e-5);
        let uniform = CubicBezier::from_catmull_rom(p0, p1, p2, p3);
        assert_eq!(uniform.point(0.0), p1);
        assert_eq!(uniform.point(1.0), p2);
        assert_near(
            &uniform.derivative(0.0).to_array(),
            &((p2 - p0) * 0.5).to_array(),
            1e-5,
        );
        let centripetal = CubicBezier::from_centripetal_catmull_rom(p0, p1, p2, p3);
        assert_eq!(centripetal.point(0.0), p1);
        assert_eq!(centripetal.point(1.0), p2);
        assert!(centripetal.point(0.5).is_finite());
    }
}

#[test]
fn hermite_segments_agree_with_the_hermite_basis() {
    let (p0, m0, p1, m1) = (
        Vec2::new(0.0, 0.0),
        Vec2::new(3.0, 1.0),
        Vec2::new(2.0, 2.0),
        Vec2::new(0.0, -4.0),
    );
    let curve = CubicBezier::from_hermite(p0, m0, p1, m1);
    for i in 0..=10 {
        let t = i as f32 / 10.0;
        let (t2, t3) = (t * t, t * t * t);
        let expected = p0 * (2.0 * t3 - 3.0 * t2 + 1.0)
            + m0 * (t3 - 2.0 * t2 + t)
            + p1 * (-2.0 * t3 + 3.0 * t2)
            + m1 * (t3 - t2);
        assert_near(&curve.point(t).to_array(), &expected.to_array(), 1e-5);
    }
}

#[test]
fn centripetal_segments_tolerate_coincident_points() {
    let (a, b, c) = (
        Vec3::ZERO,
        Vec3::new(1.0, 0.0, 0.0),
        Vec3::new(2.0, 1.0, 0.0),
    );
    for curve in [
        CubicBezier::from_centripetal_catmull_rom(a, a, b, c),
        CubicBezier::from_centripetal_catmull_rom(a, b, c, c),
        CubicBezier::from_centripetal_catmull_rom(a, b, b, c),
    ] {
        for i in 0..=8 {
            assert!(curve.point(i as f32 / 8.0).is_finite());
        }
    }
    // Collinear, evenly spaced points give the straight segment at constant speed.
    let line = CubicBezier::from_centripetal_catmull_rom(
        Vec3::ZERO,
        Vec3::X,
        Vec3::X * 2.0,
        Vec3::X * 3.0,
    );
    assert_near(&line.point(0.5).to_array(), &[1.5, 0.0, 0.0], 1e-6);
}

#[test]
fn lengths_and_the_arc_length_table() {
    let straight = CubicBezier::new([0.0f32, 1.0, 2.0, 3.0].map(|x| Vec3::new(x, 2.0 * x, 0.0)));
    let expected = 3.0 * 5.0f32.sqrt();
    assert!((straight.length(1) - expected).abs() <= 1e-5 * expected);
    // The standard four-point quarter circle of radius one. The curve itself is about 1.4e-4
    // longer than PI / 2; the quadrature matches a dense f64 polyline of the same curve.
    let k = 4.0 / 3.0 * (SQRT_2 - 1.0);
    let quarter = CubicBezier::new([
        Vec3::X,
        Vec3::new(1.0, k, 0.0),
        Vec3::new(k, 1.0, 0.0),
        Vec3::Y,
    ]);
    let length = quarter.length(16);
    let reference = polyline_length(&quarter, 100_000);
    assert!(
        (f64::from(length) - reference).abs() <= 1e-6 * reference,
        "{length} vs {reference}"
    );
    assert!((length - FRAC_PI_2).abs() <= 2e-4 * FRAC_PI_2, "{length}");
    let table = quarter.arc_length(16);
    assert_eq!(table.total(), length);
    assert_eq!(table.t_at(0.0), 0.0);
    assert_eq!(table.t_at(-1.0), 0.0);
    assert_eq!(table.t_at(table.total()), 1.0);
    assert_eq!(table.t_at(10.0), 1.0);
    for i in 0..=16 {
        let t = i as f32 / 16.0;
        let prefix = sub_curve(&quarter, 0.0, t).length(16);
        assert!((table.t_at(prefix) - t).abs() <= 1e-4, "sample {i}");
    }
    let mut previous = 0.0;
    for i in 0..=1000 {
        let t = table.t_at(table.total() * i as f32 / 1000.0);
        assert!(t >= previous);
        previous = t;
    }
    assert_eq!(quarter.length(0), quarter.length(1));
    assert_eq!(table.t_at(f32::NAN), 0.0);
    // A curve with a NaN point has a NaN total; looking up a distance must not panic.
    let broken = CubicBezier::new([Vec3::ZERO, Vec3::splat(f32::NAN), Vec3::X, Vec3::Y]);
    let table = broken.arc_length(4);
    assert!(table.total().is_nan());
    let _ = table.t_at(1.0);
}

/// The length of the polyline through `steps + 1` equally spaced points of the curve, all in
/// `f64`: an independent reference for the quadrature.
fn polyline_length(curve: &CubicBezier<Vec3>, steps: u32) -> f64 {
    let points = curve.points.map(|p| p.as_dvec3());
    let at = |t: f64| {
        let u = 1.0 - t;
        points[0] * (u * u * u)
            + points[1] * (3.0 * u * u * t)
            + points[2] * (3.0 * u * t * t)
            + points[3] * (t * t * t)
    };
    (0..steps)
        .map(|i| {
            at(f64::from(i) / f64::from(steps)).distance(at(f64::from(i + 1) / f64::from(steps)))
        })
        .sum()
}

/// The part of `curve` between parameters `a` and `b`, reparameterized to [0, 1]: exact, as
/// the Hermite form of a cubic restricted to an interval.
fn sub_curve(curve: &CubicBezier<Vec3>, a: f32, b: f32) -> CubicBezier<Vec3> {
    let (pa, pb) = (curve.point(a), curve.point(b));
    let (da, db) = (curve.derivative(a) * (b - a), curve.derivative(b) * (b - a));
    CubicBezier::from_hermite(pa, da, pb, db)
}
