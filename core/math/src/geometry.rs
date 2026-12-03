//! Bounding volumes, planes, rays and frustums in `f32`.
//!
//! Boundaries count as inside and touching counts as intersecting.

use crate::{Affine3, Mat3, Mat4, Quat, Vec3, Vec4};
use bytemuck::{Pod, Zeroable};

/// An axis-aligned box from its minimum and maximum corners.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Aabb {
    /// The corner with the smallest coordinates.
    pub min: Vec3,
    /// The corner with the largest coordinates.
    pub max: Vec3,
}

/// A ball.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Sphere {
    /// The center.
    pub center: Vec3,
    /// The radius.
    pub radius: f32,
}

/// The plane `normal . p + d = 0`; points with `normal . p + d > 0` are in front.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Plane {
    /// The normal, pointing to the front.
    pub normal: Vec3,
    /// The offset: minus the normal's dot product with any point on the plane.
    pub d: f32,
}

/// The half-line `origin + direction * t` for `t >= 0`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Ray {
    /// The start.
    pub origin: Vec3,
    /// The direction; need not be unit length (`t` is measured in its lengths).
    pub direction: Vec3,
}

/// The six planes bounding a view volume, normals pointing inward.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Frustum {
    /// In clip-space terms: `x >= -w`, `x <= w`, `y >= -w` (top in Vulkan's y-down clip space),
    /// `y <= w` (bottom), `z <= w` (near, reversed depth) and `z >= 0` (far).
    pub planes: [Plane; 6],
}

/// A box rotated about its center.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Obb {
    /// The center.
    pub center: Vec3,
    /// Half the size along each local axis.
    pub half_extents: Vec3,
    /// A unit quaternion from local to world axes.
    pub rotation: Quat,
}

/// The line segment from `a` to `b`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Segment {
    /// The start.
    pub a: Vec3,
    /// The end.
    pub b: Vec3,
}

/// The points within `radius` of a segment.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Capsule {
    /// The core segment.
    pub segment: Segment,
    /// The radius around it.
    pub radius: f32,
}

impl Aabb {
    /// The smallest box holding every point, or `None` for no points.
    pub fn from_points(points: &[Vec3]) -> Option<Self> {
        let (&first, rest) = points.split_first()?;
        Some(rest.iter().fold(
            Self {
                min: first,
                max: first,
            },
            |b, &p| Self {
                min: b.min.min(p),
                max: b.max.max(p),
            },
        ))
    }

    /// The midpoint.
    #[inline]
    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    /// Half the size along each axis.
    #[inline]
    pub fn half_extents(&self) -> Vec3 {
        (self.max - self.min) * 0.5
    }

    /// Whether `p` is inside or on the boundary.
    #[inline]
    pub fn contains(&self, p: Vec3) -> bool {
        self.min.x <= p.x
            && p.x <= self.max.x
            && self.min.y <= p.y
            && p.y <= self.max.y
            && self.min.z <= p.z
            && p.z <= self.max.z
    }

    /// The smallest box holding both.
    #[inline]
    pub fn union(&self, other: &Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    /// Every face moved outward by `margin` (inward when negative).
    #[inline]
    pub fn expand(&self, margin: f32) -> Self {
        let m = Vec3::splat(margin);
        Self {
            min: self.min - m,
            max: self.max + m,
        }
    }

    /// Whether the boxes overlap or touch.
    #[inline]
    pub fn intersects(&self, other: &Self) -> bool {
        self.min.x <= other.max.x
            && other.min.x <= self.max.x
            && self.min.y <= other.max.y
            && other.min.y <= self.max.y
            && self.min.z <= other.max.z
            && other.min.z <= self.max.z
    }

    /// The smallest axis-aligned box holding this box after `affine`.
    pub fn transformed(&self, affine: &Affine3) -> Self {
        let center = affine.transform_point3(self.center());
        let extents = abs_extents(&affine.matrix3, self.half_extents());
        Self {
            min: center - extents,
            max: center + extents,
        }
    }
}

impl Sphere {
    /// Whether `p` is inside or on the surface.
    #[inline]
    pub fn contains(&self, p: Vec3) -> bool {
        self.center.distance_squared(p) <= self.radius * self.radius
    }

    /// Whether the spheres overlap or touch.
    #[inline]
    pub fn intersects(&self, other: &Self) -> bool {
        let r = self.radius + other.radius;
        self.center.distance_squared(other.center) <= r * r
    }

    /// Whether the sphere and the box overlap or touch. An inverted box (a minimum above its
    /// maximum, as an empty box being grown starts) or one with a NaN bound never does.
    #[inline]
    pub fn intersects_aabb(&self, aabb: &Aabb) -> bool {
        let ordered =
            aabb.min.x <= aabb.max.x && aabb.min.y <= aabb.max.y && aabb.min.z <= aabb.max.z;
        // `max` then `min`, not `Vec3::clamp`, which panics on an inverted or NaN box.
        ordered && self.contains(self.center.max(aabb.min).min(aabb.max))
    }
}

impl Plane {
    /// The plane through `point` with the given `normal`.
    #[inline]
    pub fn from_point_normal(point: Vec3, normal: Vec3) -> Self {
        Self {
            normal,
            d: -normal.dot(point),
        }
    }

    /// `normal . p + d`: the distance from the plane in normal lengths, positive in front.
    #[inline]
    pub fn signed_distance(&self, p: Vec3) -> f32 {
        self.normal.dot(p) + self.d
    }

    /// The same plane with a unit normal; a plane whose normal is zero or not finite is
    /// returned unchanged.
    #[inline]
    pub fn normalize(&self) -> Self {
        let length = self.normal.length();
        if length > 0.0 && length.is_finite() {
            Self {
                normal: self.normal / length,
                d: self.d / length,
            }
        } else {
            *self
        }
    }
}

impl Ray {
    /// `origin + direction * t`.
    #[inline]
    pub fn at(&self, t: f32) -> Vec3 {
        self.origin + self.direction * t
    }

    /// The parameters where the line enters and leaves the box, or `None` when the ray misses
    /// it. The entry is negative when the origin is inside.
    ///
    /// Slab test, one axis at a time. On an axis where the direction is zero the ray is
    /// inside that slab for every `t` when its origin is (boundary included), else it misses.
    pub fn intersect_aabb(&self, aabb: &Aabb) -> Option<(f32, f32)> {
        let axes = self
            .origin
            .to_array()
            .into_iter()
            .zip(self.direction.to_array())
            .zip(aabb.min.to_array().into_iter().zip(aabb.max.to_array()));
        let mut enter = f32::NEG_INFINITY;
        let mut exit = f32::INFINITY;
        for ((origin, direction), (min, max)) in axes {
            if direction == 0.0 {
                if origin < min || origin > max {
                    return None;
                }
            } else {
                let t0 = (min - origin) / direction;
                let t1 = (max - origin) / direction;
                enter = enter.max(t0.min(t1));
                exit = exit.min(t0.max(t1));
            }
        }
        (enter <= exit && exit >= 0.0).then_some((enter, exit))
    }

    /// The smallest `t >= 0` where the ray meets the sphere, or `None`.
    pub fn intersect_sphere(&self, sphere: &Sphere) -> Option<f32> {
        let offset = self.origin - sphere.center;
        let a = self.direction.length_squared();
        let half_b = offset.dot(self.direction);
        let c = offset.length_squared() - sphere.radius * sphere.radius;
        let discriminant = half_b * half_b - a * c;
        if discriminant < 0.0 {
            return None;
        }
        let root = discriminant.sqrt();
        let near = (-half_b - root) / a;
        let far = (-half_b + root) / a;
        if near >= 0.0 {
            Some(near)
        } else if far >= 0.0 {
            Some(far)
        } else {
            None
        }
    }

    /// The `t >= 0` where the ray meets the plane, or `None` when it is parallel to it or the
    /// plane is behind.
    pub fn intersect_plane(&self, plane: &Plane) -> Option<f32> {
        let denominator = plane.normal.dot(self.direction);
        if denominator == 0.0 {
            return None;
        }
        let t = -plane.signed_distance(self.origin) / denominator;
        (t >= 0.0).then_some(t)
    }
}

impl Frustum {
    /// The planes of a view-projection matrix into Vulkan clip space with reversed depth
    /// (Gribb and Hartmann), normalized.
    ///
    /// The far plane of an infinite projection has a zero normal and a positive offset, so
    /// every point passes it; it stays unnormalized.
    pub fn from_view_projection(m: &Mat4) -> Self {
        let t = m.transpose();
        let [x, y, z, w] = [t.x_axis, t.y_axis, t.z_axis, t.w_axis];
        Self {
            planes: [w + x, w - x, w + y, w - y, w - z, z].map(|row| plane(row).normalize()),
        }
    }

    /// Whether the sphere is at least partly inside every plane.
    pub fn contains_sphere(&self, sphere: &Sphere) -> bool {
        self.planes
            .iter()
            .all(|p| p.signed_distance(sphere.center) >= -sphere.radius)
    }

    /// Whether the box is at least partly inside every plane.
    ///
    /// Conservative: a box outside the frustum but not outside any single plane (near a
    /// corner) is reported as intersecting.
    pub fn intersects_aabb(&self, aabb: &Aabb) -> bool {
        self.planes.iter().all(|p| {
            let corner = Vec3::new(
                if p.normal.x >= 0.0 {
                    aabb.max.x
                } else {
                    aabb.min.x
                },
                if p.normal.y >= 0.0 {
                    aabb.max.y
                } else {
                    aabb.min.y
                },
                if p.normal.z >= 0.0 {
                    aabb.max.z
                } else {
                    aabb.min.z
                },
            );
            p.signed_distance(corner) >= 0.0
        })
    }
}

impl Obb {
    /// Whether `p` is inside or on the boundary.
    pub fn contains(&self, p: Vec3) -> bool {
        let local = (self.rotation.conjugate() * (p - self.center)).abs();
        local.x <= self.half_extents.x
            && local.y <= self.half_extents.y
            && local.z <= self.half_extents.z
    }

    /// The smallest axis-aligned box holding this box.
    pub fn to_aabb(&self) -> Aabb {
        let extents = abs_extents(&Mat3::from_quat(self.rotation), self.half_extents);
        Aabb {
            min: self.center - extents,
            max: self.center + extents,
        }
    }
}

impl Segment {
    /// The point of the segment nearest `p`.
    pub fn closest_point(&self, p: Vec3) -> Vec3 {
        let ab = self.b - self.a;
        let length_squared = ab.length_squared();
        if length_squared == 0.0 {
            return self.a;
        }
        let t = ((p - self.a).dot(ab) / length_squared).clamp(0.0, 1.0);
        self.a + ab * t
    }

    /// The squared distance from `p` to the segment.
    #[inline]
    pub fn distance_squared_to_point(&self, p: Vec3) -> f32 {
        self.closest_point(p).distance_squared(p)
    }
}

impl Capsule {
    /// Whether `p` is inside or on the surface.
    #[inline]
    pub fn contains(&self, p: Vec3) -> bool {
        self.segment.distance_squared_to_point(p) <= self.radius * self.radius
    }
}

/// The half extents of a box with half extents `e` after the linear map `m`, axis-aligned.
#[inline]
fn abs_extents(m: &Mat3, e: Vec3) -> Vec3 {
    m.x_axis.abs() * e.x + m.y_axis.abs() * e.y + m.z_axis.abs() * e.z
}

/// The plane `row . (p, 1) = 0`.
#[inline]
fn plane(row: Vec4) -> Plane {
    Plane {
        normal: row.truncate(),
        d: row.w,
    }
}
