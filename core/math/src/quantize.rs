//! Fixed-width encodings: unorm and snorm integers, octahedral unit vectors, smallest-three
//! rotations, fixed-point grid positions and IEEE half floats.
//!
//! `encode` and `decode` turn one value into one integer and back; `pack` and `unpack` put
//! several values in one word. Rounding is to nearest, halves away from zero, except
//! [`encode_f16`] (ties to even, as IEEE 754 specifies).

use crate::{DVec3, IVec3, Quat, Vec2, Vec3};
use std::f32::consts::{FRAC_1_SQRT_2, SQRT_2};
use std::ops::RangeInclusive;

/// The widths [`encode_unorm`] and [`decode_unorm`] accept.
const UNORM_BITS: RangeInclusive<u32> = 1..=24;

/// The widths [`encode_snorm`] and [`decode_snorm`] accept: one bit holds no magnitude.
const SNORM_BITS: RangeInclusive<u32> = 2..=24;

/// The component widths [`pack_quat`] and [`unpack_quat`] accept: three components and the
/// two-bit index fit in 62 bits.
const QUAT_BITS: RangeInclusive<u32> = 2..=20;

/// The widths [`FixedGrid`] accepts.
const GRID_BITS: RangeInclusive<u32> = 1..=32;

/// `x` clamped to [0, 1] as an integer in [0, 2^bits - 1]; NaN encodes as zero.
///
/// # Panics
///
/// When `bits` is outside 1..=24 (wider codes have steps finer than an `f32` near one).
#[inline]
pub fn encode_unorm(x: f32, bits: u32) -> u32 {
    let max = unorm_max(bits);
    (x.clamp(0.0, 1.0) * max as f32).round() as u32
}

/// The value of a unorm code: `v / (2^bits - 1)`, codes above the maximum clamped to one.
///
/// # Panics
///
/// When `bits` is outside 1..=24.
#[inline]
pub fn decode_unorm(v: u32, bits: u32) -> f32 {
    let max = unorm_max(bits);
    v.min(max) as f32 / max as f32
}

/// `x` clamped to [-1, 1] as an integer in [-(2^(bits-1) - 1), 2^(bits-1) - 1], symmetric
/// about zero; NaN encodes as zero.
///
/// # Panics
///
/// When `bits` is outside 2..=24.
#[inline]
pub fn encode_snorm(x: f32, bits: u32) -> i32 {
    let max = snorm_max(bits);
    (x.clamp(-1.0, 1.0) * max as f32).round() as i32
}

/// The value of a snorm code: `v / (2^(bits-1) - 1)` clamped to [-1, 1], so the one code
/// below `-max` also decodes to -1.
///
/// # Panics
///
/// When `bits` is outside 2..=24.
#[inline]
pub fn decode_snorm(v: i32, bits: u32) -> f32 {
    let max = snorm_max(bits);
    (v as f32 / max as f32).clamp(-1.0, 1.0)
}

/// A non-zero finite vector's direction as a point of the square [-1, 1]^2: the octahedron
/// `|x| + |y| + |z| = 1` with its lower half folded out over the corners.
pub fn encode_octahedral(v: Vec3) -> Vec2 {
    // Scaling by the largest magnitude first keeps the sum in [1, 3], so it cannot overflow for
    // large vectors or lose precision for tiny ones.
    let v = v / v.x.abs().max(v.y.abs()).max(v.z.abs());
    let n = v / (v.x.abs() + v.y.abs() + v.z.abs());
    if n.z >= 0.0 {
        Vec2::new(n.x, n.y)
    } else {
        fold(n.x, n.y)
    }
}

/// The unit vector of an octahedral code.
pub fn decode_octahedral(e: Vec2) -> Vec3 {
    let z = 1.0 - e.x.abs() - e.y.abs();
    let xy = if z < 0.0 { fold(e.x, e.y) } else { e };
    Vec3::new(xy.x, xy.y, z).normalize_or_zero()
}

/// [`encode_octahedral`] as two 16-bit snorm codes: x in the low half, y in the high half.
pub fn pack_octahedral(v: Vec3) -> u32 {
    let e = encode_octahedral(v);
    let x = encode_snorm(e.x, 16) as u16;
    let y = encode_snorm(e.y, 16) as u16;
    u32::from(x) | (u32::from(y) << 16)
}

/// The unit vector of a [`pack_octahedral`] code.
pub fn unpack_octahedral(p: u32) -> Vec3 {
    let x = i32::from(p as u16 as i16);
    let y = i32::from((p >> 16) as u16 as i16);
    decode_octahedral(Vec2::new(decode_snorm(x, 16), decode_snorm(y, 16)))
}

/// A unit quaternion in `2 + 3 * bits` bits (smallest three): the index of its largest
/// component in bits 0..2, then the other three in order as `bits`-wide snorm codes over
/// [-1/sqrt(2), 1/sqrt(2)]. The sign is chosen so the dropped component is positive (`q` and
/// `-q` are the same rotation).
///
/// # Panics
///
/// When `bits` is outside 2..=20.
pub fn pack_quat(q: Quat, bits: u32) -> u64 {
    check_quat_bits(bits);
    let c = q.to_array();
    // The first of equal largest magnitudes wins.
    let largest = (1..4).fold(
        0,
        |best, i| {
            if c[i].abs() > c[best].abs() { i } else { best }
        },
    );
    let sign = if c[largest] < 0.0 { -1.0 } else { 1.0 };
    let mask = (1u64 << bits) - 1;
    let mut packed = largest as u64;
    let mut shift = 2;
    for (i, &v) in c.iter().enumerate() {
        if i != largest {
            let code = encode_snorm(v * sign * SQRT_2, bits);
            packed |= (code as u64 & mask) << shift;
            shift += bits;
        }
    }
    packed
}

/// The rotation of a [`pack_quat`] code, normalized.
///
/// # Panics
///
/// When `bits` is outside 2..=20.
pub fn unpack_quat(packed: u64, bits: u32) -> Quat {
    check_quat_bits(bits);
    let largest = (packed & 3) as usize;
    let mask = (1u64 << bits) - 1;
    let mut c = [0.0f32; 4];
    let mut shift = 2;
    let mut sum = 0.0;
    for (i, slot) in c.iter_mut().enumerate() {
        if i != largest {
            // Sign-extend the `bits`-wide two's complement code.
            let raw = ((packed >> shift) & mask) as u32;
            let code = ((raw << (32 - bits)) as i32) >> (32 - bits);
            *slot = decode_snorm(code, bits) * FRAC_1_SQRT_2;
            sum += *slot * *slot;
            shift += bits;
        }
    }
    c[largest] = (1.0 - sum).max(0.0).sqrt();
    Quat::from_array(c).normalize_or_identity()
}

/// Positions as signed integer multiples of `step` from `origin`, each component within
/// `bits` bits.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FixedGrid {
    /// The position of code (0, 0, 0).
    pub origin: DVec3,
    /// The distance between neighbouring codes.
    pub step: f64,
    /// The signed width of each code component, 1..=32.
    pub bits: u32,
}

impl FixedGrid {
    /// The nearest grid code of `p`, or `None` when a component falls outside
    /// [-2^(bits-1), 2^(bits-1) - 1] or is not finite.
    ///
    /// # Panics
    ///
    /// When `bits` is outside 1..=32.
    pub fn encode(&self, p: DVec3) -> Option<IVec3> {
        assert!(
            GRID_BITS.contains(&self.bits),
            "grid width {} outside {GRID_BITS:?}",
            self.bits
        );
        let limit = (1u64 << (self.bits - 1)) as f64;
        let q = (p - self.origin) / self.step;
        let code = |v: f64| {
            let r = v.round();
            (-limit..limit).contains(&r).then_some(r as i32)
        };
        Some(IVec3::new(code(q.x)?, code(q.y)?, code(q.z)?))
    }

    /// The position of a grid code: `origin + code * step`.
    #[inline]
    pub fn decode(&self, code: IVec3) -> DVec3 {
        self.origin + code.as_dvec3() * self.step
    }
}

/// The nearest IEEE half float, ties to even. Values beyond the largest half overflow to
/// infinity, values below half the smallest subnormal to signed zero, and NaN stays NaN (quiet,
/// with the top payload bits kept).
pub fn encode_f16(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let exponent = (x >> 23) & 0xff;
    let mantissa = x & 0x7f_ffff;
    if exponent == 0xff {
        return if mantissa == 0 {
            sign | 0x7c00
        } else {
            sign | 0x7e00 | (mantissa >> 13) as u16
        };
    }
    // The exponent rebiased from 127 to 15.
    let e = exponent as i32 - 112;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        // Subnormal: the significand with its implicit bit, in units of 2^-24.
        let significand = mantissa | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1 << (shift - 1);
        let rest = significand & ((1 << shift) - 1);
        let mut h = significand >> shift;
        if rest > half || (rest == half && h & 1 == 1) {
            h += 1;
        }
        return sign | h as u16;
    }
    let mut h = ((e as u32) << 10) | (mantissa >> 13);
    let rest = mantissa & 0x1fff;
    // A carry out of the mantissa raises the exponent, up to infinity: still the nearest.
    if rest > 0x1000 || (rest == 0x1000 && h & 1 == 1) {
        h += 1;
    }
    sign | h as u16
}

/// The exact `f32` value of an IEEE half float.
pub fn decode_f16(h: u16) -> f32 {
    let sign = u32::from(h & 0x8000) << 16;
    let exponent = u32::from((h >> 10) & 0x1f);
    let mantissa = u32::from(h & 0x3ff);
    match exponent {
        0 => {
            // Zero and subnormals: mantissa * 2^-24, exact in f32.
            let magnitude = mantissa as f32 * (1.0 / 16_777_216.0);
            f32::from_bits(sign | magnitude.to_bits())
        }
        0x1f => f32::from_bits(sign | 0x7f80_0000 | (mantissa << 13)),
        _ => f32::from_bits(sign | ((exponent + 112) << 23) | (mantissa << 13)),
    }
}

/// `2^bits - 1` for a unorm width.
///
/// # Panics
///
/// When `bits` is outside [`UNORM_BITS`].
#[inline]
fn unorm_max(bits: u32) -> u32 {
    assert!(
        UNORM_BITS.contains(&bits),
        "unorm width {bits} outside {UNORM_BITS:?}"
    );
    (1 << bits) - 1
}

/// Rejects a [`pack_quat`] component width outside [`QUAT_BITS`].
///
/// # Panics
///
/// When `bits` is outside [`QUAT_BITS`].
#[inline]
fn check_quat_bits(bits: u32) {
    assert!(
        QUAT_BITS.contains(&bits),
        "quaternion component width {bits} outside {QUAT_BITS:?}"
    );
}

/// `2^(bits-1) - 1` for a snorm width.
///
/// # Panics
///
/// When `bits` is outside [`SNORM_BITS`].
#[inline]
fn snorm_max(bits: u32) -> i32 {
    assert!(
        SNORM_BITS.contains(&bits),
        "snorm width {bits} outside {SNORM_BITS:?}"
    );
    (1 << (bits - 1)) - 1
}

/// The octahedral fold of the lower hemisphere: `((1 - |y|) sign x, (1 - |x|) sign y)`, with
/// zero counted as positive.
#[inline]
fn fold(x: f32, y: f32) -> Vec2 {
    let sign = |v: f32| if v >= 0.0 { 1.0 } else { -1.0 };
    Vec2::new((1.0 - y.abs()) * sign(x), (1.0 - x.abs()) * sign(y))
}
