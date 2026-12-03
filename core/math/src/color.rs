//! Colour: linear RGBA in `f32`, sRGB-encoded RGBA in 8 bits, and the sRGB transfer functions
//! (IEC 61966-2-1).

use crate::encode_unorm;
use bytemuck::{Pod, Zeroable};

/// Linear-light colour with straight (not premultiplied) alpha.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct LinearRgba {
    /// Red.
    pub r: f32,
    /// Green.
    pub g: f32,
    /// Blue.
    pub b: f32,
    /// Alpha.
    pub a: f32,
}

/// sRGB-encoded colour in 8 bits per channel; alpha is stored linearly.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Pod, Zeroable)]
pub struct Srgba8 {
    /// Red, sRGB-encoded.
    pub r: u8,
    /// Green, sRGB-encoded.
    pub g: u8,
    /// Blue, sRGB-encoded.
    pub b: u8,
    /// Alpha, linear.
    pub a: u8,
}

impl LinearRgba {
    /// A colour from its channels.
    #[inline]
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// The linear colour of an 8-bit sRGB colour.
    pub fn from_srgba8(c: Srgba8) -> Self {
        let channel = |v: u8| f32::from(v) / 255.0;
        Self::new(
            srgb_to_linear(channel(c.r)),
            srgb_to_linear(channel(c.g)),
            srgb_to_linear(channel(c.b)),
            channel(c.a),
        )
    }

    /// The nearest 8-bit sRGB colour; channels are clamped to [0, 1].
    pub fn to_srgba8(&self) -> Srgba8 {
        let code = |v: f32| encode_unorm(v, 8) as u8;
        Srgba8 {
            r: code(linear_to_srgb(self.r)),
            g: code(linear_to_srgb(self.g)),
            b: code(linear_to_srgb(self.b)),
            a: code(self.a),
        }
    }
}

impl Srgba8 {
    /// A colour from its channels.
    #[inline]
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

/// The linear value of an sRGB-encoded channel in [0, 1].
#[inline]
pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        libm::powf((c + 0.055) / 1.055, 2.4)
    }
}

/// The sRGB encoding of a linear channel in [0, 1].
#[inline]
pub fn linear_to_srgb(l: f32) -> f32 {
    if l <= 0.003_130_8 {
        l * 12.92
    } else {
        1.055 * libm::powf(l, 1.0 / 2.4) - 0.055
    }
}
