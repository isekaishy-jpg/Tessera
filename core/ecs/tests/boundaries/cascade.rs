//! An order nobody reads stops collecting pending edits once rebuilding it costs no more.

use super::*;

/// Levels of `ChildOf`, roots first, each in physical order.
fn levels(w: &mut World) -> Vec<Vec<Entity>> {
    w.cascade_levels::<ChildOf>()
        .unwrap()
        .iter()
        .map(|level| level.iter().collect())
        .collect()
}

#[test]
fn an_unread_order_drops_its_backlog_and_rebuilds_on_the_next_request() {
    let mut w = World::new();
    let root = w.spawn_empty();
    let children: Vec<_> = (0..8).map(|_| w.spawn_empty()).collect();
    for &child in &children {
        w.relate::<ChildOf>(child, root).unwrap();
    }
    assert_eq!(levels(&mut w), [vec![root], children.clone()]);
    let k = w.graph.find::<ChildOf>().unwrap();
    let placed = w.graph.kinds[k].order.as_ref().unwrap().slots.len();
    // A short burst stays incremental.
    let early = w.spawn_empty();
    assert!(w.graph.kinds[k].order.is_some());
    assert!(w.despawn(early));
    // Each spawn and despawn records a move; past one per placed slot the order is dropped.
    for _ in 0..placed {
        let e = w.spawn_empty();
        assert!(w.despawn(e));
        let pending = w.graph.kinds[k].order.as_ref().map_or(0, |o| o.dirty.len());
        assert!(
            pending <= placed,
            "{pending} pending edits for {placed} slots"
        );
    }
    assert!(w.graph.kinds[k].order.is_none());
    assert!(!w.graph.tracks_orders);
    assert_eq!(levels(&mut w), [vec![root], children]);
    assert!(w.graph.tracks_orders);
}
