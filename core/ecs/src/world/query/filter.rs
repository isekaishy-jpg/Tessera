//! Table and row predicates for typed queries.

use super::{QueryAccess, QueryError, World};
use crate::{ChangeTick, Component, Storage};
use std::marker::PhantomData;

/// Require component membership.
pub struct With<T>(PhantomData<fn() -> T>);

/// Exclude component membership.
pub struct Without<T>(PhantomData<fn() -> T>);

/// Select values changed since this query last completed.
pub struct Changed<T>(PhantomData<fn() -> T>);

/// Select components added since this query last completed.
pub struct Added<T>(PhantomData<fn() -> T>);

/// Select entities whose toggle bit for T is set.
pub struct Enabled<T>(PhantomData<fn() -> T>);

/// Include disabled entities and prefab definitions.
pub struct IncludeDisabled;

/// Match at least one alternative in the enclosed tuple.
pub struct Or<F>(PhantomData<fn() -> F>);

/// Extent of a predicate within one table.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Match {
    /// No row matches.
    None,
    /// Evaluate the predicate per row.
    Rows,
    /// Every row matches.
    All,
}

impl Match {
    /// Combine conjunctive predicates.
    fn and(self, b: Self) -> Self {
        match (self, b) {
            (Self::None, _) | (_, Self::None) => Self::None,
            (Self::All, Self::All) => Self::All,
            _ => Self::Rows,
        }
    }

    /// Combine alternatives.
    fn or(self, b: Self) -> Self {
        match (self, b) {
            (Self::All, _) | (_, Self::All) => Self::All,
            (Self::None, Self::None) => Self::None,
            _ => Self::Rows,
        }
    }

    /// Invert membership.
    fn invert(self) -> Self {
        match self {
            Self::All => Self::None,
            Self::None => Self::All,
            Self::Rows => self,
        }
    }
}

/// Private marker for built-in predicates.
mod sealed {
    /// Limits implementations to the predicates in this module.
    pub trait Filter {}
}

/// A predicate applied before invoking a query callback.
pub trait QueryFilter: sealed::Filter {
    /// Prepared predicate state.
    #[doc(hidden)]
    type Plan;

    /// Whether table signatures alone determine row membership.
    #[doc(hidden)]
    const TABLE_ONLY: bool = false;

    /// Opt-in to disabled and prefab tables.
    #[doc(hidden)]
    const INCLUDE: bool = false;

    /// Resolve descriptors, optionally installing a mandatory sparse driver.
    #[doc(hidden)]
    fn plan(w: &mut World, a: &mut QueryAccess, required: bool) -> Result<Self::Plan, QueryError>;

    /// Test a whole table before examining its rows.
    #[doc(hidden)]
    fn table(p: &Self::Plan, w: &World, t: usize, last: ChangeTick) -> Match;

    /// Bind the table once before checking individual row offsets.
    #[doc(hidden)]
    fn rows<'a>(
        p: &'a Self::Plan,
        w: &'a World,
        table: usize,
        last: ChangeTick,
    ) -> impl Fn(usize) -> bool + 'a;
}

/// Empty filters accept every otherwise eligible row.
macro_rules! all {
    ($ty:ty, $include:expr) => {
        impl sealed::Filter for $ty {}

        impl QueryFilter for $ty {
            type Plan = ();

            const INCLUDE: bool = $include;

            const TABLE_ONLY: bool = true;

            fn plan(_: &mut World, _: &mut QueryAccess, _: bool) -> Result<(), QueryError> {
                Ok(())
            }

            fn table(_: &(), _: &World, _: usize, _: ChangeTick) -> Match {
                Match::All
            }

            fn rows<'a>(
                _: &'a (),
                _: &'a World,
                _: usize,
                _: ChangeTick,
            ) -> impl Fn(usize) -> bool + 'a {
                |_| true
            }
        }
    };
}

all!((), false);
all!(IncludeDisabled, true);

/// Resolve membership without taking a data borrow.
fn membership<T: Component>(
    w: &mut World,
    a: &mut QueryAccess,
    required: bool,
) -> Result<usize, QueryError> {
    let id = w.prepare::<T>()?;
    if required && T::STORAGE == Storage::Sparse && !a.sparse.contains(&id) {
        a.sparse.push(id);
    }
    Ok(id)
}

/// Determine whether a type can occur in the specified table.
fn presence<T: Component>(id: usize, w: &World, t: usize) -> Match {
    if T::STORAGE == Storage::Dense {
        if w.tables.list[t].position(id).is_some() {
            Match::All
        } else {
            Match::None
        }
    } else if w.auxiliary.get(&id).is_some_and(|s| s.occupied()) {
        Match::Rows
    } else {
        Match::None
    }
}

/// Generate the component-membership predicates.
macro_rules! member {
    ($ty:ident, $negative:expr, $toggle:expr) => {
        impl<T: Component> sealed::Filter for $ty<T> {}

        impl<T: Component> QueryFilter for $ty<T> {
            type Plan = usize;

            const TABLE_ONLY: bool = matches!(T::STORAGE, Storage::Dense);

            fn plan(
                w: &mut World,
                a: &mut QueryAccess,
                required: bool,
            ) -> Result<usize, QueryError> {
                if $toggle && T::STORAGE != Storage::Toggle {
                    return Err(QueryError::ExpectedToggle(std::any::type_name::<T>()));
                }
                let id = membership::<T>(w, a, required && !$negative)?;
                if required {
                    let set = if $negative {
                        &mut a.excluded
                    } else {
                        &mut a.required
                    };
                    if !set.contains(&id) {
                        set.push(id);
                    }
                }
                Ok(id)
            }

            fn table(p: &usize, w: &World, t: usize, _: ChangeTick) -> Match {
                let state = presence::<T>(*p, w, t);
                if $negative { state.invert() } else { state }
            }

            fn rows<'a>(
                p: &'a usize,
                w: &'a World,
                t: usize,
                _: ChangeTick,
            ) -> impl Fn(usize) -> bool + 'a {
                let table = &w.tables.list[t];
                let dense = table.position(*p).is_some();
                let auxiliary = w.auxiliary.get(p);
                move |i| {
                    let present = if T::STORAGE == Storage::Dense {
                        dense
                    } else {
                        auxiliary.is_some_and(|a| a.row(table.entities[i]).is_some())
                    };
                    present != $negative
                }
            }
        }
    };
}

member!(With, false, false);
member!(Without, true, false);
member!(Enabled, false, true);

/// Generate row-tick predicates, including opt-in addition tracking.
macro_rules! stamp {
    ($ty:ident, $added:expr) => {
        impl<T: Component> sealed::Filter for $ty<T> {}

        impl<T: Component> QueryFilter for $ty<T> {
            type Plan = usize;

            fn plan(
                w: &mut World,
                a: &mut QueryAccess,
                required: bool,
            ) -> Result<usize, QueryError> {
                let id = membership::<T>(w, a, required)?;
                if $added {
                    w.track_added::<T>()?;
                }
                if !a.stamps.contains(&id) {
                    a.stamps.push(id);
                }
                Ok(id)
            }

            fn table(p: &usize, w: &World, t: usize, last: ChangeTick) -> Match {
                if T::STORAGE != Storage::Dense {
                    return presence::<T>(*p, w, t).and(Match::Rows);
                }
                let table = &w.tables.list[t];
                let Some(pos) = table.position(*p) else {
                    return Match::None;
                };
                let changes = &table.columns[pos].changes;
                let stamps = if $added {
                    let Some(added) = &changes.added else {
                        return Match::None;
                    };
                    added
                } else {
                    if !changes.latest.is_newer_than(last, w.change_tick) {
                        return Match::None;
                    }
                    &changes.written
                };
                match stamps.uniform() {
                    Some(tick) if tick.is_newer_than(last, w.change_tick) => Match::All,
                    Some(_) => Match::None,
                    None => Match::Rows,
                }
            }

            fn rows<'a>(
                p: &'a usize,
                w: &'a World,
                t: usize,
                last: ChangeTick,
            ) -> impl Fn(usize) -> bool + 'a {
                let table = &w.tables.list[t];
                let aux = w.auxiliary.get(p);
                let changes = if T::STORAGE == Storage::Dense {
                    table.position(*p).map(|col| &table.columns[col].changes)
                } else {
                    aux.map(|a| a.changes())
                };
                let stamps = changes.and_then(|c| {
                    if $added {
                        c.added.as_ref()
                    } else {
                        Some(&c.written)
                    }
                });
                let now = w.change_tick;
                move |i| {
                    let row = if T::STORAGE == Storage::Dense {
                        Some(i)
                    } else {
                        aux.and_then(|a| a.row(table.entities[i]))
                    };
                    row.zip(stamps)
                        .is_some_and(|(row, s)| s.at(row).is_newer_than(last, now))
                }
            }
        }
    };
}

stamp!(Changed, false);
stamp!(Added, true);

/// Compose filters and ensure OR branches never become individually required sparse drivers.
macro_rules! filters {
    ($($t:ident $i:tt),+) => {
        impl<$($t: QueryFilter),+> sealed::Filter for ($($t,)+) {}

        impl<$($t: QueryFilter),+> QueryFilter for ($($t,)+) {
            type Plan = ($($t::Plan,)+);

            const INCLUDE: bool = $($t::INCLUDE)||+;

            const TABLE_ONLY: bool = $($t::TABLE_ONLY)&&+;

            fn plan(
                world: &mut World,
                access: &mut QueryAccess,
                required: bool,
            ) -> Result<Self::Plan, QueryError> {
                Ok(($($t::plan(world, access, required)?,)+))
            }

            fn table(plan: &Self::Plan, world: &World, table: usize, last: ChangeTick) -> Match {
                Match::All$(.and($t::table(&plan.$i, world, table, last)))+
            }

            fn rows<'a>(
                plan: &'a Self::Plan,
                world: &'a World,
                table: usize,
                last: ChangeTick,
            ) -> impl Fn(usize) -> bool + 'a {
                let predicates = ($($t::rows(&plan.$i, world, table, last),)+);
                move |row| $(predicates.$i(row))&&+
            }
        }

        impl<$($t: QueryFilter),+> sealed::Filter for Or<($($t,)+)> {}

        impl<$($t: QueryFilter),+> QueryFilter for Or<($($t,)+)> {
            type Plan = ($($t::Plan,)+);

            const INCLUDE: bool = $($t::INCLUDE)||+;

            const TABLE_ONLY: bool = $($t::TABLE_ONLY)&&+;

            fn plan(
                world: &mut World,
                access: &mut QueryAccess,
                _: bool,
            ) -> Result<Self::Plan, QueryError> {
                Ok(($($t::plan(world, access, false)?,)+))
            }

            fn table(plan: &Self::Plan, world: &World, table: usize, last: ChangeTick) -> Match {
                Match::None$(.or($t::table(&plan.$i, world, table, last)))+
            }

            fn rows<'a>(
                plan: &'a Self::Plan,
                world: &'a World,
                table: usize,
                last: ChangeTick,
            ) -> impl Fn(usize) -> bool + 'a {
                let predicates = ($($t::rows(&plan.$i, world, table, last),)+);
                move |row| $(predicates.$i(row))||+
            }
        }
    };
}

filters!(A 0);
filters!(A 0, B 1);
filters!(A 0, B 1, C 2);
filters!(A 0, B 1, C 2, D 3);
filters!(A 0, B 1, C 2, D 3, E 4);
filters!(A 0, B 1, C 2, D 3, E 4, F 5);
