//! Slice origins after binding and splitting views, and views without a table position.

use super::super::QueryAccess;
use super::super::binding::{Bindings, Read, ReadSource, Write, WriteSource};
use super::*;
use crate::{Component, Entity, QueryData, World};

#[derive(Clone)]
struct Number(u32);

impl Component for Number {}

#[derive(Clone)]
struct Weight(u32);

impl Component for Weight {}

/// A world whose ten rows share one table, its table index and both descriptor indices.
fn table() -> (World, usize, usize, usize) {
    let mut world = World::new();
    let rows = world
        .spawn_batch((0..10).map(|i| (Number(i), Weight(i))))
        .unwrap();
    let table = world.live(rows[0]).unwrap().location.table as usize;
    let number = world.prepare::<Number>().unwrap();
    let weight = world.prepare::<Weight>().unwrap();
    (world, table, number, weight)
}

/// Component and origin a slice of `rows` must report for a view starting at `first`.
fn expected(
    world: WorldId,
    id: usize,
    table: usize,
    first: usize,
    rows: Range<usize>,
) -> (ComponentId, SliceOrigin) {
    let place = Place::new(world, id, table, first).advance(rows.start);
    (place.component(), place.origin(rows.len()))
}

#[test]
fn split_read_views_name_their_own_table_rows() {
    let (mut world, table, number, _) = table();
    let id = world.id;
    let mut access = QueryAccess::new(id);
    access.value::<Number>(&mut world, false, true).unwrap();
    let (mut bindings, entities) = Bindings::new(&mut world, table, &access, None);
    let view = <&Number>::bind(&number, &mut bindings);
    let (mut left, right) = <&Number>::split(view, 4);
    let (mut middle, mut last) = <&Number>::split(right, 2);
    let slice = <&Number>::slice(&mut left, entities, 0..4).unwrap();
    assert_eq!(
        (slice.component(), slice.origin()),
        expected(id, number, table, 0, 0..4)
    );
    assert_eq!(slice[3].0, 3);
    let slice = <&Number>::slice(&mut middle, entities, 1..2).unwrap();
    assert_eq!(
        (slice.component(), slice.origin()),
        expected(id, number, table, 5, 0..1)
    );
    assert_eq!(slice[0].0, 5);
    let slice = <&Number>::slice(&mut last, entities, 0..4).unwrap();
    assert_eq!(
        (slice.component(), slice.origin()),
        expected(id, number, table, 6, 0..4)
    );
    let optional = <Option<&Number>>::slice(&mut last, entities, 2..4)
        .unwrap()
        .unwrap();
    assert_eq!(optional.origin(), expected(id, number, table, 8, 0..2).1);
    assert_eq!(optional[1].0, 9);
}

#[test]
fn split_write_views_name_their_own_table_rows() {
    for whole in [false, true] {
        let (mut world, table, _, weight) = table();
        let id = world.id;
        let mut access = QueryAccess::new(id);
        access.value::<Weight>(&mut world, true, true).unwrap();
        let (mut bindings, entities) = Bindings::new(&mut world, table, &access, None);
        bindings.whole_slice = whole;
        let mut view = <&mut Weight>::bind(&weight, &mut bindings);
        assert_eq!(matches!(view.0, WriteSource::Column(..)), whole);
        let whole_view = <&mut Weight>::slice(&mut view, entities, 0..10).unwrap();
        assert_eq!(
            (whole_view.component(), whole_view.origin()),
            expected(id, weight, table, 0, 0..10)
        );
        let (mut left, right) = <&mut Weight>::split(view, 3);
        let (mut middle, mut last) = <&mut Weight>::split(right, 5);
        let slice = <&mut Weight>::slice(&mut left, entities, 1..3).unwrap();
        assert_eq!(slice.origin(), expected(id, weight, table, 0, 1..3).1);
        let slice = <&mut Weight>::slice(&mut middle, entities, 0..5).unwrap();
        assert_eq!(slice.origin(), expected(id, weight, table, 3, 0..5).1);
        assert_eq!(slice[0].0, 3);
        let slice = <&mut Weight>::slice(&mut last, entities, 0..2).unwrap();
        assert_eq!(slice.origin(), expected(id, weight, table, 8, 0..2).1);
        assert_eq!(slice[1].0, 9);
    }
}

#[test]
fn views_without_a_table_position_lend_no_slice() {
    // `Region::Auxiliary(aux, [entity])` lends one auxiliary row through a dense view with no
    // table position. Such a view must never produce a slice that names table rows.
    let values = [Number(7)];
    let none: &[Entity] = &[];
    let mut read = Read(ReadSource::Dense(&values[..], None));
    assert!(<&Number>::slice(&mut read, none, 0..1).is_none());
    assert!(<Option<&Number>>::slice(&mut read, none, 0..1).is_none());
    let mut weights = [Weight(7)];
    let mut ticks = [ChangeTick::default()];
    let mut write = Write(WriteSource::Dense(
        &mut weights[..],
        &mut ticks[..],
        ChangeTick::default(),
        None,
    ));
    assert!(<&mut Weight>::slice(&mut write, none, 0..1).is_none());
}
