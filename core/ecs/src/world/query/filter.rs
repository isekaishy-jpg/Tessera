//! Table and row predicates for typed queries.

use super::{QueryAccess, QueryError, World};
use crate::{Component, Entity, Storage, Tick};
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
    /// Opt-in to disabled and prefab tables.
    #[doc(hidden)]
    const INCLUDE: bool = false;
    /// Resolve descriptors, optionally installing a mandatory sparse driver.
    #[doc(hidden)]
    fn plan(w: &mut World, a: &mut QueryAccess, required: bool) -> Result<Self::Plan, QueryError>;
    /// Test a whole table before examining its rows.
    #[doc(hidden)]
    fn table(p: &Self::Plan, w: &World, t: usize, last: Tick) -> Match;
    /// Test an individual live entity.
    #[doc(hidden)]
    fn row(p: &Self::Plan, w: &World, e: Entity, last: Tick) -> bool;
}

/// Empty filters accept every otherwise eligible row.
macro_rules! all {
    ($ty:ty,$include:expr) => {
        impl sealed::Filter for $ty {}
        impl QueryFilter for $ty {
            type Plan = ();
            const INCLUDE: bool = $include;
            fn plan(_: &mut World, _: &mut QueryAccess, _: bool) -> Result<(), QueryError> {
                Ok(())
            }
            fn table(_: &(), _: &World, _: usize, _: Tick) -> Match {
                Match::All
            }
            fn row(_: &(), _: &World, _: Entity, _: Tick) -> bool {
                true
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

/// Test membership for dense or auxiliary data.
fn has<T: Component>(id: usize, w: &World, e: Entity) -> bool {
    if T::STORAGE == Storage::Dense {
        let at = w.live(e).unwrap().location;
        w.tables.list[at.table as usize].position(id).is_some()
    } else {
        w.auxiliary[&id].row(e).is_some()
    }
}

/// Generate the component-membership predicates.
macro_rules! member {
    ($ty:ident,$negative:expr,$toggle:expr) => {
        impl<T: Component> sealed::Filter for $ty<T> {}
        impl<T: Component> QueryFilter for $ty<T> {
            type Plan = usize;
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
            fn table(p: &usize, w: &World, t: usize, _: Tick) -> Match {
                let state = presence::<T>(*p, w, t);
                if $negative { state.invert() } else { state }
            }
            fn row(p: &usize, w: &World, e: Entity, _: Tick) -> bool {
                has::<T>(*p, w, e) != $negative
            }
        }
    };
}
member!(With, false, false);
member!(Without, true, false);
member!(Enabled, false, true);

/// Generate row-tick predicates, including opt-in addition tracking.
macro_rules! stamp {
    ($ty:ident,$added:expr,$get:ident) => {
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
            fn table(p: &usize, w: &World, t: usize, last: Tick) -> Match {
                if presence::<T>(*p, w, t) == Match::None {
                    return Match::None;
                }
                if !$added && T::STORAGE == Storage::Dense {
                    let tab = &w.tables.list[t];
                    let col = &tab.columns[tab.position(*p).unwrap()];
                    if !col.changes.latest.is_newer_than(last, w.tick) {
                        return Match::None;
                    }
                }
                Match::Rows
            }
            fn row(_: &usize, w: &World, e: Entity, last: Tick) -> bool {
                w.$get::<T>(e)
                    .is_some_and(|tick| tick.is_newer_than(last, w.tick))
            }
        }
    };
}
stamp!(Changed, false, changed_tick);
stamp!(Added, true, added_tick);

/// Compose filters and ensure OR branches never become individually required sparse drivers.
macro_rules! filters {
    ($($t:ident $i:tt),+) => {
        impl<$($t: QueryFilter),+> sealed::Filter for ($($t,)+) {}
        impl<$($t: QueryFilter),+> QueryFilter for ($($t,)+) {
            type Plan = ($($t::Plan,)+);
            const INCLUDE: bool = $($t::INCLUDE)||+;

            fn plan(
                world: &mut World, access: &mut QueryAccess, required: bool,
            ) -> Result<Self::Plan, QueryError> {
                Ok(($($t::plan(world, access, required)?,)+))
            }

            fn table(plan: &Self::Plan, world: &World, table: usize, last: Tick) -> Match {
                Match::All$(.and($t::table(&plan.$i, world, table, last)))+
            }

            fn row(plan: &Self::Plan, world: &World, entity: Entity, last: Tick) -> bool {
                $($t::row(&plan.$i, world, entity, last))&&+
            }
        }

        impl<$($t: QueryFilter),+> sealed::Filter for Or<($($t,)+)> {}
        impl<$($t: QueryFilter),+> QueryFilter for Or<($($t,)+)> {
            type Plan = ($($t::Plan,)+);
            const INCLUDE: bool = $($t::INCLUDE)||+;

            fn plan(
                world: &mut World, access: &mut QueryAccess, _: bool,
            ) -> Result<Self::Plan, QueryError> {
                Ok(($($t::plan(world, access, false)?,)+))
            }

            fn table(plan: &Self::Plan, world: &World, table: usize, last: Tick) -> Match {
                Match::None$(.or($t::table(&plan.$i, world, table, last)))+
            }

            fn row(plan: &Self::Plan, world: &World, entity: Entity, last: Tick) -> bool {
                $($t::row(&plan.$i, world, entity, last))||+
            }
        }
    };
}
filters!(A 0);
filters!(A 0,B 1);
filters!(A 0,B 1,C 2);
filters!(A 0,B 1,C 2,D 3);
filters!(A 0,B 1,C 2,D 3,E 4);
filters!(A 0,B 1,C 2,D 3,E 4,F 5);
