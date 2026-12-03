//! Fixed-width encodings: exhaustive half-float checks, normalized integers, octahedral
//! vectors, smallest-three rotations and the fixed grid.

use crate::{Rng, assert_same_rotation};
use tessera_math::{
    DVec3, FixedGrid, IVec3, Quat, Vec2, Vec3, decode_f16, decode_octahedral, decode_snorm,
    decode_unorm, encode_f16, encode_octahedral, encode_snorm, encode_unorm, pack_octahedral,
    pack_quat, unpack_octahedral, unpack_quat,
};

/// `2^e` as an `f64`, for `e` in the normal exponent range.
fn exp2(e: i32) -> f64 {
    f64::from_bits(((e + 1023) as u64) << 52)
}

/// The value IEEE 754 defines for a binary16 code, in `f64`.
fn f16_value(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from((h >> 10) & 0x1f);
    let mantissa = f64::from(h & 0x3ff);
    match exponent {
        0 => sign * mantissa * exp2(-24),
        0x1f if mantissa == 0.0 => sign * f64::INFINITY,
        0x1f => f64::NAN,
        _ => sign * (1.0 + mantissa / 1024.0) * exp2(exponent - 15),
    }
}

#[test]
fn every_half_float_decodes_to_its_ieee_value() {
    for h in 0..=u16::MAX {
        let (actual, expected) = (decode_f16(h), f16_value(h));
        if expected.is_nan() {
            assert!(actual.is_nan(), "{h:#06x}");
        } else {
            assert_eq!(f64::from(actual), expected, "{h:#06x}");
            assert_eq!(actual.is_sign_negative(), h & 0x8000 != 0, "{h:#06x}");
        }
    }
}

#[test]
fn every_half_float_round_trips_and_nan_stays_nan() {
    for h in 0..=u16::MAX {
        let v = decode_f16(h);
        if v.is_nan() {
            let back = encode_f16(v);
            assert!(decode_f16(back).is_nan(), "{h:#06x}");
            assert_eq!(back & 0x8000, h & 0x8000);
        } else {
            assert_eq!(encode_f16(v), h, "{h:#06x}");
        }
    }
    assert!(decode_f16(encode_f16(f32::from_bits(0x7f80_0001))).is_nan());
}

#[test]
fn half_floats_round_to_nearest_with_ties_to_even() {
    let tie = |below: u16| (f64::from(decode_f16(below)) + f64::from(decode_f16(below + 1))) / 2.0;
    // Normal ties: 1 + 2^-11 lies between 1.0 (even) and the next half.
    assert_eq!(encode_f16(tie(0x3c00) as f32), 0x3c00);
    assert_eq!(encode_f16(tie(0x3c01) as f32), 0x3c02);
    // Subnormal ties, and the tie below the smallest subnormal.
    assert_eq!(encode_f16(tie(0x0001) as f32), 0x0002);
    assert_eq!(encode_f16(tie(0x0002) as f32), 0x0002);
    assert_eq!(encode_f16(tie(0x0000) as f32), 0x0000);
    assert_eq!(encode_f16(-tie(0x0000) as f32), 0x8000);
    // The tie between the largest subnormal and the smallest normal goes to the normal.
    assert_eq!(encode_f16(tie(0x03ff) as f32), 0x0400);
    // Overflow: the tie above the largest finite half (65504) rounds to infinity.
    assert_eq!(encode_f16(65_519.0), 0x7bff);
    assert_eq!(encode_f16(65_520.0), 0x7c00);
    assert_eq!(encode_f16(f32::MAX), 0x7c00);
    assert_eq!(encode_f16(f32::NEG_INFINITY), 0xfc00);
    assert_eq!(encode_f16(-0.0), 0x8000);
    assert_eq!(encode_f16(f32::from_bits(1)), 0x0000);
    // Random values encode to the nearest half: no neighbour is closer.
    let mut rng = Rng::new(0x5eed_0501);
    for _ in 0..100_000 {
        let v = f32::from_bits(rng.next_u32() & 0x47ff_ffff)
            * if rng.next_u32() & 1 == 0 { 1.0 } else { -1.0 };
        let h = encode_f16(v);
        if h & 0x7fff == 0x7c00 {
            // Overflow to infinity; the boundary cases are checked above.
            continue;
        }
        let error = (f64::from(decode_f16(h)) - f64::from(v)).abs();
        for neighbour in [h.wrapping_sub(1), h.wrapping_add(1)] {
            let n = f64::from(decode_f16(neighbour));
            if (neighbour & 0x7fff) < 0x7c00 && (neighbour & 0x8000) == (h & 0x8000) {
                assert!(error <= (n - f64::from(v)).abs(), "{v} -> {h:#06x}");
            }
        }
    }
}

#[test]
fn unorm_codes() {
    assert_eq!(encode_unorm(0.0, 8), 0);
    assert_eq!(encode_unorm(1.0, 8), 255);
    assert_eq!(encode_unorm(1.5, 8), 255);
    assert_eq!(encode_unorm(-0.5, 8), 0);
    assert_eq!(encode_unorm(f32::NAN, 8), 0);
    assert_eq!(encode_unorm(0.5, 1), 1);
    assert_eq!(encode_unorm(1.0, 24), (1 << 24) - 1);
    assert_eq!(decode_unorm(255, 8), 1.0);
    assert_eq!(decode_unorm(300, 8), 1.0);
    for bits in [1, 8, 16] {
        let max = (1u32 << bits) - 1;
        for v in 0..=max {
            assert_eq!(encode_unorm(decode_unorm(v, bits), bits), v);
        }
    }
    let mut previous = 0;
    for i in 0..=10_000 {
        let code = encode_unorm(i as f32 / 10_000.0, 10);
        assert!(code >= previous);
        previous = code;
    }
}

#[test]
fn snorm_codes_are_symmetric() {
    assert_eq!(encode_snorm(1.0, 8), 127);
    assert_eq!(encode_snorm(-1.0, 8), -127);
    assert_eq!(encode_snorm(-2.0, 8), -127);
    assert_eq!(encode_snorm(0.0, 8), 0);
    assert_eq!(encode_snorm(f32::NAN, 8), 0);
    assert_eq!(decode_snorm(-128, 8), -1.0);
    assert_eq!(decode_snorm(-127, 8), -1.0);
    assert_eq!(decode_snorm(0, 8), 0.0);
    assert_eq!(encode_snorm(-1.0, 2), -1);
    for v in -127..=127 {
        assert_eq!(encode_snorm(decode_snorm(v, 8), 8), v);
        assert_eq!(decode_snorm(v, 8), -decode_snorm(-v, 8));
    }
}

#[test]
#[should_panic]
fn unorm_rejects_widths_beyond_f32_precision() {
    encode_unorm(0.5, 25);
}

#[test]
#[should_panic]
fn snorm_rejects_a_single_bit() {
    encode_snorm(0.5, 1);
}

#[test]
fn octahedral_vectors() {
    for axis in [
        Vec3::X,
        Vec3::Y,
        Vec3::Z,
        Vec3::NEG_X,
        Vec3::NEG_Y,
        Vec3::NEG_Z,
    ] {
        assert_eq!(decode_octahedral(encode_octahedral(axis)), axis);
        assert_eq!(unpack_octahedral(pack_octahedral(axis)), axis);
    }
    assert_eq!(encode_octahedral(Vec3::NEG_Z), Vec2::new(1.0, 1.0));
    // Magnitudes whose sum would overflow, and subnormal ones: the direction survives.
    for scale in [3e38, 1e-40] {
        let e = encode_octahedral(Vec3::new(scale, scale, 0.0));
        assert_eq!(e, Vec2::new(0.5, 0.5), "{scale}");
        let d = decode_octahedral(e);
        assert!(d.distance(Vec3::new(1.0, 1.0, 0.0).normalize_or_zero()) <= 1e-6);
    }
    let mut rng = Rng::new(0x5eed_0502);
    for _ in 0..10_000 {
        let v = rng.direction();
        let e = encode_octahedral(v * 7.0);
        assert!(e.x.abs() <= 1.0 && e.y.abs() <= 1.0);
        assert!(decode_octahedral(e).distance(v) <= 1e-6);
        // Two 16-bit codes: a step of 2 / 65534 on the square, at most about 1e-4 on the sphere.
        assert!(unpack_octahedral(pack_octahedral(v)).distance(v) <= 1e-4);
    }
}

#[test]
fn smallest_three_rotations() {
    assert_eq!(pack_quat(Quat::IDENTITY, 10) & 3, 3);
    assert_eq!(
        unpack_quat(pack_quat(Quat::IDENTITY, 10), 10),
        Quat::IDENTITY
    );
    let negated = Quat::new(-0.0, -0.0, -0.0, -1.0);
    assert_eq!(unpack_quat(pack_quat(negated, 10), 10), Quat::IDENTITY);
    let mut rng = Rng::new(0x5eed_0503);
    for _ in 0..10_000 {
        let q = rng.rotation();
        let packed = pack_quat(q, 16);
        assert!(packed < 1 << 50);
        // A 16-bit snorm step over +-1/sqrt(2) is about 2.2e-5 per component.
        assert_same_rotation(unpack_quat(packed, 16), q, 5e-5);
        assert_same_rotation(unpack_quat(pack_quat(q, 20), 20), q, 4e-6);
        let coarse = unpack_quat(pack_quat(q, 2), 2);
        assert!((coarse.length() - 1.0).abs() <= 1e-6);
    }
}

#[test]
#[should_panic]
fn smallest_three_rejects_wide_components() {
    pack_quat(Quat::IDENTITY, 21);
}

#[test]
fn fixed_grid_positions() {
    let grid = FixedGrid {
        origin: DVec3::new(1000.0, -50.0, 0.0),
        step: 0.25,
        bits: 20,
    };
    let mut rng = Rng::new(0x5eed_0504);
    for _ in 0..10_000 {
        let limit = 1 << 19;
        let code = IVec3::new(
            (rng.next_u32() % (2 * limit)) as i32 - limit as i32,
            (rng.next_u32() % (2 * limit)) as i32 - limit as i32,
            (rng.next_u32() % (2 * limit)) as i32 - limit as i32,
        );
        assert_eq!(grid.encode(grid.decode(code)), Some(code));
    }
    assert_eq!(
        grid.encode(DVec3::new(1000.1, -50.0, 0.0)),
        Some(IVec3::ZERO)
    );
    assert_eq!(
        grid.encode(DVec3::new(1000.125, -50.0, 0.0)),
        Some(IVec3::X)
    );
    let top = grid.origin + DVec3::splat(0.25 * f64::from((1 << 19) - 1));
    assert_eq!(grid.encode(top), Some(IVec3::splat((1 << 19) - 1)));
    assert_eq!(grid.encode(top + DVec3::X * 0.25), None);
    let bottom = grid.origin - DVec3::splat(0.25 * f64::from(1 << 19));
    assert_eq!(grid.encode(bottom), Some(IVec3::splat(-(1 << 19))));
    assert_eq!(grid.encode(bottom - DVec3::Y * 0.25), None);
    assert_eq!(grid.encode(DVec3::new(f64::NAN, 0.0, 0.0)), None);
    let one_bit = FixedGrid {
        origin: DVec3::ZERO,
        step: 1.0,
        bits: 1,
    };
    assert_eq!(one_bit.encode(DVec3::splat(-1.0)), Some(IVec3::splat(-1)));
    assert_eq!(one_bit.encode(DVec3::splat(1.0)), None);
    let full = FixedGrid {
        origin: DVec3::ZERO,
        step: 1.0,
        bits: 32,
    };
    assert_eq!(
        full.encode(DVec3::splat(f64::from(i32::MAX))),
        Some(IVec3::splat(i32::MAX))
    );
    assert_eq!(full.encode(DVec3::splat(f64::from(i32::MAX) + 1.0)), None);
}
