//! The determinism digest: every result bit of a fixed sequence of operations, hashed. A change
//! in any result on another machine, target or build changes the digest.

use crate::Rng;
use tessera_math::{
    CubicBezier, Frustum, Mat4, Quat, Sphere, Transform, Vec3, encode_f16, linear_to_srgb,
    pack_octahedral, pack_quat, srgb_to_linear,
};

/// The digest recorded from the first passing run.
const DIGEST: u64 = 0x7928_eb29_2f51_48f3;

/// FNV-1a over little-endian words.
struct Fnv(u64);

impl Fnv {
    /// Mix in the bytes of `bits`.
    fn word(&mut self, bits: u64) {
        for byte in bits.to_le_bytes() {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }

    /// Mix in the bits of each value.
    fn floats(&mut self, values: &[f32]) {
        for v in values {
            self.word(u64::from(v.to_bits()));
        }
    }
}

#[test]
fn a_fixed_operation_sequence_hashes_to_the_recorded_digest() {
    let mut rng = Rng::new(0x5eed_0601);
    let mut hash = Fnv(0xcbf2_9ce4_8422_2325);
    for _ in 0..256 {
        let (axis, angle) = (rng.direction(), rng.range(-7.0, 7.0));
        let q = Quat::from_axis_angle(axis, angle);
        let r = Quat::from_rotation_arc(rng.direction(), rng.direction());
        let v = rng.vec3(-1000.0, 1000.0);
        hash.floats(&q.to_array());
        hash.floats(&(q * r).slerp(r, rng.range(0.0, 1.0)).to_array());
        hash.floats(&(q * v).to_array());
        let (axis, angle) = q.to_axis_angle();
        hash.floats(&[axis.x, axis.y, axis.z, angle, q.angle_between(r)]);
        let t = Transform {
            translation: v,
            rotation: q,
            scale: rng.vec3(0.1, 10.0),
        };
        let affine = t.to_affine();
        hash.floats(&affine.matrix3.to_cols_array());
        hash.floats(&t.inverse().transform_point(v).to_array());
        let m = Mat4::from_affine(&affine);
        hash.floats(&m.inverse().unwrap().to_cols_array());
        hash.floats(&[m.determinant()]);
        let projection = Mat4::perspective_infinite_reverse_z(rng.range(0.5, 2.0), 1.5, 0.1);
        let view = Mat4::look_to(v, axis, Vec3::UP);
        let clip = projection * view;
        hash.floats(&clip.project_point3(rng.vec3(-100.0, 100.0)).to_array());
        let frustum = Frustum::from_view_projection(&clip);
        hash.floats(&frustum.planes.map(|p| p.d));
        let sphere = Sphere {
            center: rng.vec3(-100.0, 100.0),
            radius: 5.0,
        };
        hash.word(u64::from(frustum.contains_sphere(&sphere)));
        let curve = CubicBezier::from_centripetal_catmull_rom(
            rng.vec3(-10.0, 10.0),
            rng.vec3(-10.0, 10.0),
            rng.vec3(-10.0, 10.0),
            rng.vec3(-10.0, 10.0),
        );
        let table = curve.arc_length(8);
        hash.floats(&[table.total(), table.t_at(table.total() * 0.3)]);
        hash.floats(&curve.point(0.7).to_array());
        let x = rng.range(-70_000.0, 70_000.0);
        hash.word(u64::from(encode_f16(x)));
        let c = rng.range(0.0, 1.0);
        hash.floats(&[srgb_to_linear(c), linear_to_srgb(c)]);
        hash.word(u64::from(pack_octahedral(axis)));
        hash.word(pack_quat(q, 16));
    }
    assert_eq!(hash.0, DIGEST, "digest {:#018x}", hash.0);
}
