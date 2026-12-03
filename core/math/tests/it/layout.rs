//! Sizes, alignments and field offsets: the scalar block layout GPU buffers and byte views
//! rely on.

use std::mem::{align_of, offset_of, size_of};
use tessera_math::bytemuck;
use tessera_math::{
    Aabb, Affine3, Capsule, CubicBezier, DVec3, FixedGrid, Frustum, IVec3, LinearRgba, Mat3, Mat4,
    Obb, Plane, Quat, Ray, Segment, Sphere, Srgba8, Transform, Vec2, Vec3, Vec4, WorldTransform,
};

/// `(size, align)` of `T`.
fn shape<T>() -> (usize, usize) {
    (size_of::<T>(), align_of::<T>())
}

#[test]
fn pod_types_pack_their_fields_without_padding() {
    assert_eq!(shape::<Vec2>(), (8, 4));
    assert_eq!(shape::<Vec3>(), (12, 4));
    assert_eq!(shape::<Vec4>(), (16, 4));
    assert_eq!(shape::<DVec3>(), (24, 8));
    assert_eq!(shape::<IVec3>(), (12, 4));
    assert_eq!(shape::<Quat>(), (16, 4));
    assert_eq!(shape::<Mat3>(), (36, 4));
    assert_eq!(shape::<Mat4>(), (64, 4));
    assert_eq!(shape::<Affine3>(), (48, 4));
    assert_eq!(shape::<Transform>(), (40, 4));
    assert_eq!(shape::<Aabb>(), (24, 4));
    assert_eq!(shape::<Sphere>(), (16, 4));
    assert_eq!(shape::<Plane>(), (16, 4));
    assert_eq!(shape::<Ray>(), (24, 4));
    assert_eq!(shape::<Frustum>(), (96, 4));
    assert_eq!(shape::<Obb>(), (40, 4));
    assert_eq!(shape::<Segment>(), (24, 4));
    assert_eq!(shape::<Capsule>(), (28, 4));
    assert_eq!(shape::<CubicBezier<Vec3>>(), (48, 4));
    assert_eq!(shape::<LinearRgba>(), (16, 4));
    assert_eq!(shape::<Srgba8>(), (4, 1));
}

#[test]
fn fields_sit_in_declaration_order() {
    assert_eq!(
        [
            offset_of!(Vec3, x),
            offset_of!(Vec3, y),
            offset_of!(Vec3, z)
        ],
        [0, 4, 8]
    );
    assert_eq!(
        [
            offset_of!(Quat, x),
            offset_of!(Quat, y),
            offset_of!(Quat, z),
            offset_of!(Quat, w)
        ],
        [0, 4, 8, 12]
    );
    assert_eq!(offset_of!(Mat3, z_axis), 24);
    assert_eq!(offset_of!(Mat4, w_axis), 48);
    assert_eq!(offset_of!(Affine3, translation), 36);
    assert_eq!(
        [
            offset_of!(Transform, rotation),
            offset_of!(Transform, scale)
        ],
        [12, 28]
    );
    assert_eq!(offset_of!(Sphere, radius), 12);
    assert_eq!(offset_of!(Plane, d), 12);
    assert_eq!(offset_of!(Obb, rotation), 24);
    assert_eq!(offset_of!(Capsule, radius), 24);
}

#[test]
fn types_with_padding_keep_their_documented_layout() {
    assert_eq!(shape::<WorldTransform>(), (56, 8));
    assert_eq!(
        [
            offset_of!(WorldTransform, rotation),
            offset_of!(WorldTransform, scale)
        ],
        [24, 40]
    );
    assert_eq!(shape::<FixedGrid>(), (40, 8));
}

#[test]
fn bytes_round_trip_through_bytemuck() {
    let t = Transform {
        translation: Vec3::new(1.0, -2.0, 3.5),
        rotation: Quat::new(0.0, 0.0, 0.6, 0.8),
        scale: Vec3::splat(2.0),
    };
    let bytes = bytemuck::bytes_of(&t);
    assert_eq!(&bytes[..4], &1.0f32.to_le_bytes());
    assert_eq!(bytemuck::pod_read_unaligned::<Transform>(bytes), t);
    let floats: [f32; 10] = bytemuck::cast(t);
    assert_eq!(floats, [1.0, -2.0, 3.5, 0.0, 0.0, 0.6, 0.8, 2.0, 2.0, 2.0]);
    assert_eq!(
        bytemuck::cast::<Vec3, [f32; 3]>(t.translation),
        t.translation.to_array()
    );
}
