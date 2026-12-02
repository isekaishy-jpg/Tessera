//! Immutable graph projections shared by standalone and scheduled queries.
use super::binding::{Bindings, Read, ReadSource};
use super::data::sealed;
use super::system::Grant;
use super::{QueryAccess, QueryData, QueryError};
use crate::world::relation::prefab::Base;
use crate::world::slots::IdView;
use crate::{Component, Entity, InstanceOf, Relation, Shared, StorageError, Target, Uid, World};
use std::marker::PhantomData;
use std::ops::Range;

/// Nearest ancestor carrying T, following the directed exclusive relation R.
pub struct Up<R, T>(PhantomData<fn() -> (R, T)>);
/// The entity's own T, or the first T supplied by a prefab ancestor.
pub struct Inherit<T>(PhantomData<fn() -> T>);

/// Dense inherited values are either row-owned or shared by every instance in the range.
pub enum InheritedSlice<'a, T> {
    /// Owned overrides in physical order.
    Owned(&'a [T]),
    /// One prefab value repeated for this many rows.
    Shared(&'a T, usize),
}
impl<'a, T> InheritedSlice<'a, T> {
    /// Yield effective values in row order without copying the prefab value.
    pub fn iter(self) -> impl Iterator<Item = &'a T> {
        let len = match self {
            Self::Owned(values) => values.len(),
            Self::Shared(_, count) => count,
        };
        (0..len).map(move |row| match self {
            Self::Owned(values) => &values[row],
            Self::Shared(value, _) => value,
        })
    }
}

/// A row projection with an optional value shared by every row in the table.
pub struct TraversalView<'w, T> {
    /// Row-owned components or resolved ancestor references.
    own: Read<'w, T>,
    /// Nearest supplying prefab for the entire group.
    base: Option<&'w T>,
}

/// Operations supported by both validated binding implementations.
trait Source<'w> {
    /// Stable identity resolution.
    fn ids(&self) -> IdView<'w>;
    /// Candidate entities in binding order.
    fn owners(&self) -> impl Iterator<Item = Entity> + '_;
    /// Standalone lookup of a single physical row.
    fn point(&self) -> Option<(usize, Entity)> {
        None
    }
    /// Current table or selected ranges.
    fn read<T: Component>(&self, id: usize) -> Read<'w, T>;
    /// Family-wide immutable read with checked location.
    fn global<T: Component>(
        &self,
        id: usize,
        e: Entity,
        loc: crate::table::Location,
    ) -> Option<&'w T>;
    /// Stable prefab identity for this table.
    fn base(&self, id: usize) -> Option<Uid>;
}
impl<'w> Source<'w> for Bindings<'w, '_> {
    fn point(&self) -> Option<(usize, Entity)> {
        self.point
    }
    fn ids(&self) -> IdView<'w> {
        self.ids
    }
    fn owners(&self) -> impl Iterator<Item = Entity> + '_ {
        self.owners().iter().copied()
    }
    fn read<T: Component>(&self, id: usize) -> Read<'w, T> {
        self.read(id)
    }
    fn global<T: Component>(
        &self,
        id: usize,
        e: Entity,
        loc: crate::table::Location,
    ) -> Option<&'w T> {
        self.global(id, e, loc)
    }
    fn base(&self, id: usize) -> Option<Uid> {
        self.shared::<Base>(id).map(|b| b.0.0)
    }
}
impl<'w> Source<'w> for Grant<'_, 'w> {
    fn ids(&self) -> IdView<'w> {
        self.ids()
    }
    fn owners(&self) -> impl Iterator<Item = Entity> + '_ {
        self.owners()
    }
    fn read<T: Component>(&self, id: usize) -> Read<'w, T> {
        self.read(id)
    }
    fn global<T: Component>(
        &self,
        id: usize,
        e: Entity,
        loc: crate::table::Location,
    ) -> Option<&'w T> {
        self.global(id, e, loc)
    }
    fn base(&self, id: usize) -> Option<Uid> {
        self.shared::<Base>(id).map(|b| b.0.0)
    }
}

/// Resolved data, edge and private table grouping descriptors.
pub struct TraversalPlan {
    /// Component to return.
    value: usize,
    /// Authoritative forward column.
    edge: usize,
    /// Interned grouping for prefab instances.
    group: usize,
}

impl TraversalPlan {
    /// Follow a pinned path. General exclusive relations can contain cycles.
    fn nearest<'w, R: Relation, T: Component>(
        &self,
        b: &impl Source<'w>,
        mut uid: Uid,
    ) -> Option<&'w T> {
        let ids = b.ids();
        // Brent's cycle check advances one edge per fetch and needs no visited allocation.
        let mut anchor = uid;
        let mut distance = 0usize;
        let mut interval = 1usize;
        loop {
            let (e, loc) = ids.resolve(uid)?;
            if let Some(value) = b.global(self.value, e, loc) {
                return Some(value);
            }
            uid = b.global::<Target<R>>(self.edge, e, loc)?.uid();
            if uid == anchor {
                return None;
            }
            distance += 1;
            if distance == interval {
                anchor = uid;
                interval = interval.saturating_mul(2);
                distance = 0;
            }
        }
    }
    /// Bind parent fetches once per eligible source row.
    fn up<'w, R: Relation, T: Component>(&self, b: &impl Source<'w>) -> TraversalView<'w, T> {
        let edges = b.read::<Target<R>>(self.edge);
        if let Some((row, entity)) = b.point() {
            return TraversalView {
                own: Read(ReadSource::Missing),
                base: edges
                    .at(entity, row)
                    .and_then(|edge| self.nearest::<R, T>(b, edge.uid())),
            };
        }
        let rows = b
            .owners()
            .enumerate()
            .map(|(i, e)| self.nearest::<R, T>(b, edges.at(e, i)?.uid()))
            .collect();
        TraversalView {
            own: Read(ReadSource::Selected(rows)),
            base: None,
        }
    }
    /// Resolve a shared prefab chain only once for this table or scheduler run.
    fn inherited<'w, T: Component>(&self, b: &impl Source<'w>) -> TraversalView<'w, T> {
        TraversalView {
            own: b.read(self.value),
            base: b
                .base(self.group)
                .and_then(|uid| self.nearest::<InstanceOf, T>(b, uid)),
        }
    }
}

/// Common row, split and binding behavior for the two graph projections.
macro_rules! traversal {
    ($term:ty, [$($generic:ident : $bound:ident),+], $kind:ty,
        $method:ident, [$($arg:ty),+], $is_up:expr) => {
        impl<$($generic: $bound),+> sealed::Term for $term {}
        impl<$($generic: $bound),+> QueryData for $term {
            type Plan = TraversalPlan;
            type View<'w> = TraversalView<'w, T>;
            type Item<'a> = &'a T;
            type Slice<'a> = InheritedSlice<'a, T>;
            const SLICES: bool = !$is_up && matches!(T::STORAGE, crate::Storage::Dense);

            fn plan(world: &mut World, access: &mut QueryAccess) -> Result<Self::Plan, QueryError> {
                if !<$kind>::EXCLUSIVE || <$kind>::SYMMETRIC {
                    return Err(StorageError::ExpectedHierarchy.into());
                }
                Ok(TraversalPlan {
                    value: access.global::<T>(world)?,
                    edge: access.global::<Target<$kind>>(world)?,
                    group: world.register::<Shared<Base>>().index as usize,
                })
            }

            fn matches(plan: &Self::Plan, dense: &[usize], shared: &[(usize, usize)]) -> bool {
                if $is_up {
                    dense.binary_search(&plan.edge).is_ok()
                } else {
                    T::STORAGE != crate::Storage::Dense
                        || dense.binary_search(&plan.value).is_ok()
                        || shared.binary_search_by_key(&plan.group, |entry| entry.0).is_ok()
                }
            }

            fn bind<'w>(plan: &Self::Plan, bindings: &mut Bindings<'w, '_>) -> Self::View<'w> {
                plan.$method::<$($arg),+>(bindings)
            }

            fn bind_system<'w>(plan: &Self::Plan, grant: &mut Grant<'_, 'w>) -> Self::View<'w> {
                plan.$method::<$($arg),+>(grant)
            }

            fn row<'a>(
                view: &'a mut Self::View<'_>, entity: Entity, row: usize,
            ) -> Option<Self::Item<'a>> {
                view.own.at(entity, row).or(view.base)
            }

            fn slice<'a>(
                view: &'a mut Self::View<'_>, _: &'a [Entity], range: Range<usize>,
            ) -> Option<Self::Slice<'a>> {
                match &view.own.0 {
                    ReadSource::Dense(values, _) => Some(InheritedSlice::Owned(&values[range])),
                    ReadSource::Missing => Some(InheritedSlice::Shared(view.base?, range.len())),
                    _ => None,
                }
            }

            fn dense_iter<'a>(
                slice: Self::Slice<'a>, _: usize,
            ) -> impl Iterator<Item = Self::Item<'a>> {
                slice.iter()
            }

            fn divisible(_: &Self::View<'_>) -> bool {
                true
            }

            fn split(view: Self::View<'_>, mid: usize) -> (Self::View<'_>, Self::View<'_>) {
                let (left, right) = view.own.halves(mid);
                (
                    TraversalView { own: left, base: view.base },
                    TraversalView { own: right, base: view.base },
                )
            }
        }
    };
}
traversal!(Up<R, T>, [R: Relation, T: Component], R, up, [R, T], true);
traversal!(Inherit<T>, [T: Component], InstanceOf, inherited, [T], false);
