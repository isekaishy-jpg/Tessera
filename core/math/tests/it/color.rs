//! sRGB transfer functions and 8-bit colour.

use tessera_math::{LinearRgba, Srgba8, linear_to_srgb, srgb_to_linear};

#[test]
fn transfer_functions_match_published_values() {
    assert_eq!(srgb_to_linear(0.0), 0.0);
    assert_eq!(linear_to_srgb(0.0), 0.0);
    assert!((srgb_to_linear(1.0) - 1.0).abs() <= 1e-6);
    assert!((linear_to_srgb(1.0) - 1.0).abs() <= 1e-6);
    // IEC 61966-2-1 reference points.
    assert!((srgb_to_linear(0.5) - 0.214_041_14).abs() <= 1e-6);
    assert!((linear_to_srgb(0.18) - 0.461_356_1).abs() <= 1e-6);
    assert!((srgb_to_linear(0.04045) - 0.003_130_8).abs() <= 1e-7);
    // The two pieces meet at the threshold.
    assert!((linear_to_srgb(0.003_130_8) - 0.04045).abs() <= 1e-6);
    let mut previous = 0.0;
    for i in 0..=1000 {
        let v = srgb_to_linear(i as f32 / 1000.0);
        assert!(v >= previous);
        previous = v;
    }
}

#[test]
fn every_8_bit_code_round_trips() {
    for v in 0..=255u8 {
        let c = Srgba8::new(v, 255 - v, v / 2, v);
        assert_eq!(LinearRgba::from_srgba8(c).to_srgba8(), c);
    }
    let mid = LinearRgba::from_srgba8(Srgba8::new(128, 0, 255, 128));
    assert!((mid.r - 0.215_860_5).abs() <= 1e-6);
    assert_eq!((mid.g, mid.b), (0.0, 1.0));
    assert!((mid.a - 128.0 / 255.0).abs() <= 1e-7);
    let clamped = LinearRgba::new(-1.0, 2.0, 0.5, 1.0).to_srgba8();
    assert_eq!(clamped, Srgba8::new(0, 255, 188, 255));
}
