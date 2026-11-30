//! Typed fetches for entity rows and contiguous table slices.

use super::binding::{Bindings, Presence, Read, ReadSource, Write, WriteSource};
use super::system::Grant;
use super::{Has, QueryAccess, QueryError, World};
use crate::{Component, Entity, Mut, Shared, Storage, TableData, Tick};
use std::hash::Hash;
use std::ops::{Deref, DerefMut, Range};

/// Writable table slice. First mutable access marks every row exposed by this guard.
pub struct SliceMut<'a, T> {
    /// Component values in the matching run.
    values: &'a mut [T],
    /// Change metadata owned by precisely this range.
    stamps: SliceStamps<'a>,
    /// Whether mutable slice access has already marked this range.
    marked: bool,
    /// Current world clock.
    now: Tick,
}
/// A standalone full-table loan has exclusive access to its compressed stamp representation.
enum SliceStamps<'a> {
    /// Partial or scheduled loan with independently writable row stamps.
    Rows(&'a mut [Tick]),
    /// All rows may be recorded as one tick without writing a separate stamp per row.
    Whole(&'a mut crate::column::Stamps),
}
impl<T> Deref for SliceMut<'_, T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        self.values
    }
}
impl<T> DerefMut for SliceMut<'_, T> {
    fn deref_mut(&mut self) -> &mut [T] {
        if !self.marked {
            match &mut self.stamps {
                SliceStamps::Rows(rows) => rows.fill(self.now),
                SliceStamps::Whole(column) => column.fill(self.now),
            }
            self.marked = true;
        }
        self.values
    }
}

/// Implemented only by engine-defined query terms and tuples.
pub(super) mod sealed {
    /// Marker preventing external fetch implementations.
    pub trait Term {}
}

/// A data projection usable in a QueryState.
pub trait QueryData: sealed::Term {
    /// Descriptor indices retained between runs.
    #[doc(hidden)]
    type Plan;
    /// Typed storage pinned for one table visit.
    #[doc(hidden)]
    type View<'w>: Send;
    /// Value exposed to a row callback.
    type Item<'a>;
    /// Contiguous values exposed to a slice callback.
    type Slice<'a>;
    /// Whether the projection can expose slices.
    #[doc(hidden)]
    const SLICES: bool;
    /// A shared world borrow can supply this projection directly from its table directories.
    #[doc(hidden)]
    const SHARED_SLICES: bool = false;
    /// Bind immutable families once, then borrow each matched table by index.
    #[doc(hidden)]
    fn shared_slices<'w>(
        _: &Self::Plan,
        _: &'w World,
    ) -> impl Fn(usize) -> Option<Self::Slice<'w>> {
        |_| None
    }
    /// Validate and resolve component access.
    #[doc(hidden)]
    fn plan(w: &mut World, a: &mut QueryAccess) -> Result<Self::Plan, QueryError>;
    /// Test the immutable dense and shared signatures.
    #[doc(hidden)]
    fn matches(p: &Self::Plan, dense: &[usize], shared: &[(usize, usize)]) -> bool;
    /// Bind concrete values for a previously matched table.
    #[doc(hidden)]
    fn bind<'w>(p: &Self::Plan, b: &mut Bindings<'w, '_>) -> Self::View<'w>;
    /// Bind a previously partitioned function-system grant.
    #[doc(hidden)]
    fn bind_system<'w>(p: &Self::Plan, g: &mut Grant<'_, 'w>) -> Self::View<'w>;
    /// Fetch one row, skipping missing auxiliary data.
    #[doc(hidden)]
    fn row<'a>(v: &'a mut Self::View<'_>, e: Entity, i: usize) -> Option<Self::Item<'a>>;
    /// Borrow the contiguous range.
    #[doc(hidden)]
    fn slice<'a>(
        v: &'a mut Self::View<'_>,
        es: &'a [Entity],
        r: Range<usize>,
    ) -> Option<Self::Slice<'a>>;
    /// Project a dense row after validating the complete contiguous range once.
    #[doc(hidden)]
    fn dense_iter<'a>(slice: Self::Slice<'a>, len: usize) -> impl Iterator<Item = Self::Item<'a>>;
    /// Test if the view can be divided into disjoint work.
    #[doc(hidden)]
    fn divisible(v: &Self::View<'_>) -> bool;
    /// Split the view at a table row, preserving the entity ordering in both halves.
    #[doc(hidden)]
    fn split(v: Self::View<'_>, mid: usize) -> (Self::View<'_>, Self::View<'_>);
}

impl<'w, T: Component> Read<'w, T> {
    /// Borrow a row without exposing the storage representation.
    pub(super) fn at(&self, entity: Entity, row: usize) -> Option<&'w T> {
        match &self.0 {
            ReadSource::Dense(values) => values.get(row),
            ReadSource::Aux(store) => store.get(entity),
            ReadSource::Selected(rows) => rows[row],
            ReadSource::Missing => None,
        }
    }

    /// Divide immutable dense slices or share independent read-only membership.
    pub(super) fn halves(self, mid: usize) -> (Self, Self) {
        match self.0 {
            ReadSource::Dense(values) => {
                let (left, right) = values.split_at(mid);
                (
                    Self(ReadSource::Dense(left)),
                    Self(ReadSource::Dense(right)),
                )
            }
            ReadSource::Aux(store) => (Self(ReadSource::Aux(store)), Self(ReadSource::Aux(store))),
            ReadSource::Selected(mut rows) => {
                let right = rows.split_off(mid);
                (
                    Self(ReadSource::Selected(rows)),
                    Self(ReadSource::Selected(right)),
                )
            }
            ReadSource::Missing => (Self(ReadSource::Missing), Self(ReadSource::Missing)),
        }
    }
}

impl<T: Component> sealed::Term for &T {}
impl<T: Component> QueryData for &T {
    type Plan = usize;
    type View<'w> = Read<'w, T>;
    type Item<'a> = &'a T;
    type Slice<'a> = &'a [T];
    const SLICES: bool = matches!(T::STORAGE, Storage::Dense);
    const SHARED_SLICES: bool = Self::SLICES;
    fn shared_slices<'w>(id: &usize, w: &'w World) -> impl Fn(usize) -> Option<&'w [T]> {
        let family = w.tables.values.typed::<T>(*id);
        move |table| family?.get(table).map(Vec::as_slice)
    }
    fn plan(w: &mut World, a: &mut QueryAccess) -> Result<usize, QueryError> {
        a.value::<T>(w, false, true)
    }
    fn matches(id: &usize, dense: &[usize], _: &[(usize, usize)]) -> bool {
        T::STORAGE != Storage::Dense || dense.binary_search(id).is_ok()
    }
    fn bind<'w>(id: &usize, b: &mut Bindings<'w, '_>) -> Read<'w, T> {
        b.read(*id)
    }
    fn bind_system<'w>(id: &usize, g: &mut Grant<'_, 'w>) -> Self::View<'w> {
        g.read(*id)
    }
    fn row<'a>(v: &'a mut Read<'_, T>, e: Entity, i: usize) -> Option<&'a T> {
        v.at(e, i)
    }
    fn slice<'a>(v: &'a mut Read<'_, T>, _: &'a [Entity], r: Range<usize>) -> Option<&'a [T]> {
        match &v.0 {
            ReadSource::Dense(s) => Some(&s[r]),
            _ => None,
        }
    }
    #[inline]
    fn dense_iter<'a>(slice: Self::Slice<'a>, _: usize) -> impl Iterator<Item = Self::Item<'a>> {
        slice.iter()
    }
    fn divisible(_: &Read<'_, T>) -> bool {
        true
    }
    fn split(v: Self::View<'_>, mid: usize) -> (Self::View<'_>, Self::View<'_>) {
        v.halves(mid)
    }
}

impl<T: Component> sealed::Term for Option<&T> {}
impl<T: Component> QueryData for Option<&T> {
    type Plan = usize;
    type View<'w> = Read<'w, T>;
    type Item<'a> = Option<&'a T>;
    type Slice<'a> = Option<&'a [T]>;
    const SLICES: bool = matches!(T::STORAGE, Storage::Dense);
    fn plan(w: &mut World, a: &mut QueryAccess) -> Result<usize, QueryError> {
        a.value::<T>(w, false, false)
    }
    fn matches(_: &usize, _: &[usize], _: &[(usize, usize)]) -> bool {
        true
    }
    fn bind<'w>(id: &usize, b: &mut Bindings<'w, '_>) -> Read<'w, T> {
        b.read(*id)
    }
    fn bind_system<'w>(id: &usize, g: &mut Grant<'_, 'w>) -> Self::View<'w> {
        g.read(*id)
    }
    fn row<'a>(v: &'a mut Read<'_, T>, e: Entity, i: usize) -> Option<Self::Item<'a>> {
        Some(v.at(e, i))
    }
    fn slice<'a>(
        v: &'a mut Read<'_, T>,
        _: &'a [Entity],
        r: Range<usize>,
    ) -> Option<Self::Slice<'a>> {
        Some(match &v.0 {
            ReadSource::Dense(s) => Some(&s[r]),
            _ => None,
        })
    }
    #[inline]
    fn dense_iter<'a>(slice: Self::Slice<'a>, len: usize) -> impl Iterator<Item = Self::Item<'a>> {
        (0..len).map(move |row| slice.map(|values| &values[row]))
    }
    fn divisible(_: &Read<'_, T>) -> bool {
        true
    }
    fn split(v: Self::View<'_>, mid: usize) -> (Self::View<'_>, Self::View<'_>) {
        v.halves(mid)
    }
}

impl<T: Component> sealed::Term for &mut T {}
impl<T: Component> QueryData for &mut T {
    type Plan = usize;
    type View<'w> = Write<'w, T>;
    type Item<'a> = Mut<'a, T>;
    type Slice<'a> = SliceMut<'a, T>;
    const SLICES: bool = matches!(T::STORAGE, Storage::Dense);
    fn plan(w: &mut World, a: &mut QueryAccess) -> Result<usize, QueryError> {
        a.value::<T>(w, true, true)
    }
    fn matches(id: &usize, dense: &[usize], shared: &[(usize, usize)]) -> bool {
        <&T>::matches(id, dense, shared)
    }
    fn bind<'w>(id: &usize, b: &mut Bindings<'w, '_>) -> Write<'w, T> {
        b.write(*id)
    }
    fn bind_system<'w>(id: &usize, g: &mut Grant<'_, 'w>) -> Self::View<'w> {
        g.write(*id)
    }
    fn row<'a>(v: &'a mut Write<'_, T>, e: Entity, i: usize) -> Option<Mut<'a, T>> {
        match &mut v.0 {
            WriteSource::Selected(rows, now) => {
                let (value, stamp) = &mut rows[i];
                Some(Mut::tracked_row(value, stamp, *now))
            }
            WriteSource::Indexed(rows, now) => {
                let (value, stamp) = rows[i].as_mut()?;
                Some(Mut::tracked_row(value, stamp, *now))
            }
            WriteSource::Sparse(slots, now) => {
                let index = slots.binary_search_by_key(&i, |entry| entry.0).ok()?;
                let (_, value, stamp) = &mut slots[index];
                Some(Mut::tracked_row(value, stamp, *now))
            }
            WriteSource::Dense(s, t, now) => Some(Mut::tracked_row(&mut s[i], &mut t[i], *now)),
            WriteSource::Column(s, changes, now) => {
                let len = s.len();
                Some(Mut::new(&mut s[i], changes, i, len, *now))
            }
            WriteSource::Aux(store, now) => store.get_mut(e, *now),
        }
    }
    fn slice<'a>(
        v: &'a mut Write<'_, T>,
        _: &'a [Entity],
        r: Range<usize>,
    ) -> Option<SliceMut<'a, T>> {
        let (values, stamps, now) = match &mut v.0 {
            WriteSource::Dense(s, ticks, now) => {
                (&mut s[r.clone()], SliceStamps::Rows(&mut ticks[r]), *now)
            }
            WriteSource::Column(s, changes, now) => {
                let stamps = if r == (0..s.len()) {
                    SliceStamps::Whole(&mut changes.written)
                } else {
                    SliceStamps::Rows(&mut changes.written.rows_mut(s.len())[r.clone()])
                };
                (&mut s[r], stamps, *now)
            }
            _ => return None,
        };
        Some(SliceMut {
            values,
            stamps,
            marked: false,
            now,
        })
    }
    #[inline]
    fn dense_iter<'a>(slice: Self::Slice<'a>, _: usize) -> impl Iterator<Item = Self::Item<'a>> {
        let now = slice.now;
        let ticks = match slice.stamps {
            SliceStamps::Rows(rows) => rows,
            SliceStamps::Whole(column) => column.rows_mut(slice.values.len()),
        };
        slice
            .values
            .iter_mut()
            .zip(ticks)
            .map(move |(v, t)| Mut::tracked_row(v, t, now))
    }
    fn divisible(v: &Write<'_, T>) -> bool {
        !matches!(v.0, WriteSource::Aux(..))
    }
    fn split(v: Self::View<'_>, mid: usize) -> (Self::View<'_>, Self::View<'_>) {
        match v.0 {
            WriteSource::Column(s, changes, now) => {
                let ticks = changes.written.rows_mut(s.len());
                Self::split(Write(WriteSource::Dense(s, ticks, now)), mid)
            }
            WriteSource::Dense(s, t, now) => {
                let (a, b) = s.split_at_mut(mid);
                let (x, y) = t.split_at_mut(mid);
                (
                    Write(WriteSource::Dense(a, x, now)),
                    Write(WriteSource::Dense(b, y, now)),
                )
            }
            WriteSource::Sparse(mut slots, now) => {
                let mut right = slots.split_off(slots.partition_point(|entry| entry.0 < mid));
                for (row, _, _) in &mut right {
                    *row -= mid;
                }
                (
                    Write(WriteSource::Sparse(slots, now)),
                    Write(WriteSource::Sparse(right, now)),
                )
            }
            WriteSource::Indexed(mut rows, now) => {
                let right = rows.split_off(mid);
                (
                    Write(WriteSource::Indexed(rows, now)),
                    Write(WriteSource::Indexed(right, now)),
                )
            }
            WriteSource::Selected(mut rows, now) => {
                let right = rows.split_off(mid);
                (
                    Write(WriteSource::Selected(rows, now)),
                    Write(WriteSource::Selected(right, now)),
                )
            }
            WriteSource::Aux(..) => unreachable!("singleton toggle writes stay serial"),
        }
    }
}

impl sealed::Term for Entity {}
impl QueryData for Entity {
    type Plan = ();
    type View<'w> = ();
    type Item<'a> = Entity;
    type Slice<'a> = &'a [Entity];
    const SLICES: bool = true;
    const SHARED_SLICES: bool = true;
    fn shared_slices<'w>(_: &(), w: &'w World) -> impl Fn(usize) -> Option<&'w [Entity]> {
        move |table| Some(w.tables.list[table].entities.as_slice())
    }
    fn plan(_: &mut World, _: &mut QueryAccess) -> Result<(), QueryError> {
        Ok(())
    }
    fn matches(_: &(), _: &[usize], _: &[(usize, usize)]) -> bool {
        true
    }
    fn bind(_: &(), _: &mut Bindings<'_, '_>) {}
    fn bind_system(_: &(), _: &mut Grant<'_, '_>) {}
    fn row(_: &mut (), e: Entity, _: usize) -> Option<Entity> {
        Some(e)
    }
    fn slice<'a>(_: &'a mut (), es: &'a [Entity], r: Range<usize>) -> Option<&'a [Entity]> {
        Some(&es[r])
    }
    #[inline]
    fn dense_iter<'a>(slice: Self::Slice<'a>, _: usize) -> impl Iterator<Item = Self::Item<'a>> {
        slice.iter().copied()
    }
    fn divisible(_: &()) -> bool {
        true
    }
    fn split(_: Self::View<'_>, _: usize) -> (Self::View<'_>, Self::View<'_>) {
        ((), ())
    }
}

impl<T: Component> sealed::Term for Has<T> {}
impl<T: Component> QueryData for Has<T> {
    type Plan = usize;
    type View<'w> = Presence<'w>;
    type Item<'a> = bool;
    type Slice<'a> = bool;
    const SLICES: bool = matches!(T::STORAGE, Storage::Dense);
    fn plan(w: &mut World, a: &mut QueryAccess) -> Result<usize, QueryError> {
        let id = w.prepare::<T>()?;
        if !a.has.contains(&id) {
            a.has.push(id);
        }
        Ok(id)
    }
    fn matches(_: &usize, _: &[usize], _: &[(usize, usize)]) -> bool {
        true
    }
    fn bind<'w>(id: &usize, b: &mut Bindings<'w, '_>) -> Presence<'w> {
        b.presence(*id)
    }
    fn bind_system<'w>(id: &usize, g: &mut Grant<'_, 'w>) -> Self::View<'w> {
        g.presence(*id)
    }
    fn row(v: &mut Presence<'_>, entity: Entity, _: usize) -> Option<bool> {
        Some(v.at(entity))
    }
    fn slice(v: &mut Presence<'_>, _: &[Entity], _: Range<usize>) -> Option<bool> {
        v.uniform()
    }
    #[inline]
    fn dense_iter<'a>(slice: Self::Slice<'a>, len: usize) -> impl Iterator<Item = Self::Item<'a>> {
        std::iter::repeat_n(slice, len)
    }
    fn divisible(_: &Presence<'_>) -> bool {
        true
    }
    fn split(v: Self::View<'_>, _: usize) -> (Self::View<'_>, Self::View<'_>) {
        (v, v)
    }
}

/// Implement immutable data shared by all rows in a table.
macro_rules! table_term {
    ($ty:ident, $key:expr, $method:ident, $matches:expr $(, $bound:path)*) => {
        impl<T: Clone + Send + Sync + 'static $(+ $bound)*> sealed::Term for $ty<T> {}
        impl<T: Clone + Send + Sync + 'static $(+ $bound)*> QueryData for $ty<T> {
            type Plan = usize;
            type View<'w> = Option<&'w $ty<T>>;
            type Item<'a> = &'a $ty<T>;
            type Slice<'a> = &'a $ty<T>;
            const SLICES: bool = true;

            fn plan(world: &mut World, _: &mut QueryAccess) -> Result<usize, QueryError> {
                Ok(($key)(world))
            }

            fn matches(id: &usize, _: &[usize], shared: &[(usize, usize)]) -> bool {
                ($matches)(*id, shared)
            }

            fn bind<'w>(id: &usize, bindings: &mut Bindings<'w, '_>) -> Self::View<'w> {
                bindings.$method::<T>(*id)
            }

            fn bind_system<'w>(id:&usize, grant:&mut Grant<'_, 'w>)->Self::View<'w> {
                grant.$method::<T>(*id)
            }

            fn row<'a>(
                view: &'a mut Self::View<'_>, _: Entity, _: usize,
            ) -> Option<Self::Item<'a>> {
                *view
            }

            fn slice<'a>(
                view: &'a mut Self::View<'_>, _: &'a [Entity], _: Range<usize>,
            ) -> Option<Self::Slice<'a>> {
                *view
            }

            #[inline]
            fn dense_iter<'a>(
                slice: Self::Slice<'a>, len: usize,
            ) -> impl Iterator<Item = Self::Item<'a>> {
                std::iter::repeat_n(slice, len)
            }

            fn divisible(_: &Self::View<'_>) -> bool {
                true
            }

            fn split(view: Self::View<'_>, _: usize) -> (Self::View<'_>, Self::View<'_>) {
                (view, view)
            }
        }
    };
}
table_term!(
    Shared,
    |w: &mut World| w.register::<Shared<T>>().index as usize,
    shared,
    |id, s: &[(usize, usize)]| s.binary_search_by_key(&id, |x| x.0).is_ok(),
    Eq,
    Hash
);
table_term!(TableData, |_: &mut World| 0, data, |_, _| { true });

/// Keep single and paired dense projections on the standard slice iterator's zip/fold path.
macro_rules! dense_tuple_iter {
    ($s:ident, $len:ident; $t:ident $i:tt) => {
        $t::dense_iter($s.$i, $len).map(|a| (a,))
    };
    ($s:ident, $len:ident; $a:ident $i:tt, $b:ident $j:tt) => {
        $a::dense_iter($s.$i, $len).zip($b::dense_iter($s.$j, $len))
    };
    ($s:ident, $len:ident; $($ty:ident $i:tt),+) => {{
        let mut iterators = ($($ty::dense_iter($s.$i, $len),)+);
        std::iter::from_fn(move || Some(($(iterators.$i.next()?,)+)))
    }};
}

/// Compose independently bound tuple members without reborrowing the entire world.
macro_rules! tuple {
    ($($ty:ident $pos:tt $a:ident $b:ident),+) => {
        impl<$($ty: QueryData),+> sealed::Term for ($($ty,)+) {}
        impl<$($ty: QueryData),+> QueryData for ($($ty,)+) {
            type Plan = ($($ty::Plan,)+);
            type View<'w> = ($($ty::View<'w>,)+);
            type Item<'a> = ($($ty::Item<'a>,)+);
            type Slice<'a> = ($($ty::Slice<'a>,)+);
            const SLICES: bool = $($ty::SLICES)&&+;
            const SHARED_SLICES: bool = $($ty::SHARED_SLICES)&&+;

            fn shared_slices<'w>(plan: &Self::Plan, world: &'w World)
                -> impl Fn(usize) -> Option<Self::Slice<'w>> {
                let families = ($($ty::shared_slices(&plan.$pos, world),)+);
                move |table| Some(($((families.$pos)(table)?,)+))
            }

            fn plan(world: &mut World, access: &mut QueryAccess) -> Result<Self::Plan, QueryError> {
                Ok(($($ty::plan(world, access)?,)+))
            }

            fn matches(plan: &Self::Plan, dense: &[usize], shared: &[(usize, usize)]) -> bool {
                $($ty::matches(&plan.$pos, dense, shared))&&+
            }

            fn bind<'w>(plan: &Self::Plan, bindings: &mut Bindings<'w, '_>) -> Self::View<'w> {
                ($($ty::bind(&plan.$pos, bindings),)+)
            }

            fn bind_system<'w>(plan:&Self::Plan, grant:&mut Grant<'_, 'w>)->Self::View<'w> {
                ($($ty::bind_system(&plan.$pos, grant),)+)
            }

            fn row<'a>(
                view: &'a mut Self::View<'_>, entity: Entity, row: usize,
            ) -> Option<Self::Item<'a>> {
                Some(($($ty::row(&mut view.$pos, entity, row)?,)+))
            }

            fn slice<'a>(
                view: &'a mut Self::View<'_>, entities: &'a [Entity], range: Range<usize>,
            ) -> Option<Self::Slice<'a>> {
                Some(($($ty::slice(&mut view.$pos, entities, range.clone())?,)+))
            }

            #[inline]
            fn dense_iter<'a>(
                slice: Self::Slice<'a>, len: usize,
            ) -> impl Iterator<Item = Self::Item<'a>> {
                dense_tuple_iter!(slice, len; $($ty $pos),+)
            }

            fn divisible(view: &Self::View<'_>) -> bool {
                $($ty::divisible(&view.$pos))&&+
            }

            fn split(view: Self::View<'_>, mid: usize) -> (Self::View<'_>, Self::View<'_>) {
                $(let ($a, $b) = $ty::split(view.$pos, mid);)+
                (($($a,)+), ($($b,)+))
            }
        }
    };
}
tuple!(A 0 a b);
tuple!(A 0 a b,B 1 c d);
tuple!(A 0 a b,B 1 c d,C 2 e f);
tuple!(A 0 a b,B 1 c d,C 2 e f,D 3 g h);
tuple!(A 0 a b,B 1 c d,C 2 e f,D 3 g h,E 4 j k);
tuple!(A 0 a b,B 1 c d,C 2 e f,D 3 g h,E 4 j k,F 5 l m);
tuple!(A 0 a b,B 1 c d,C 2 e f,D 3 g h,E 4 j k,F 5 l m,G 6 n o);
tuple!(A 0 a b,B 1 c d,C 2 e f,D 3 g h,E 4 j k,F 5 l m,G 6 n o,H 7 p q);
