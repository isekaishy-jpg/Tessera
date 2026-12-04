//! Reflected event channels: sends from logical values beside typed writers, reads as reflected
//! values, refusals, and cloned worlds.

use tessera_ecs::reflect::{DynError, DynValue, PathStep};
use tessera_ecs::{
    Entity, EventId, EventReader, EventWriter, Reflect, ResMut, Schedule, Value, World,
};

/// A hit on a target.
#[derive(Clone, Debug, PartialEq, Reflect)]
#[reflect(name = "test.Hit")]
struct Hit {
    /// Damage dealt.
    amount: u32,
    target: Option<Entity>,
}

/// A hit of `amount` as a logical value.
fn hit(amount: u32) -> DynValue {
    DynValue::Struct(vec![("amount".to_owned(), DynValue::U32(amount))])
}

/// The amounts of the current frame's reflected hits.
fn amounts(w: &World, id: EventId) -> Vec<Option<Value<'_>>> {
    w.read_events(id)
        .map(|event| event.child(&PathStep::Field(0)).and_then(Reflect::leaf))
        .collect()
}

#[test]
fn sent_events_reach_readers_after_one_frame_in_publication_order() {
    let mut w = World::new();
    let id = w.reflect_event::<Hit>().unwrap();
    w.insert_resource(Vec::<u32>::new());
    let mut schedule = Schedule::new();
    schedule
        .add(
            &mut w,
            "read",
            |events: EventReader<'_, Hit>, mut seen: ResMut<'_, Vec<u32>>| {
                seen.extend(events.iter().map(|hit| hit.amount));
            },
        )
        .unwrap();
    schedule
        .add(&mut w, "write", |mut events: EventWriter<'_, Hit>| {
            events.send(Hit {
                amount: 1,
                target: None,
            });
        })
        .unwrap();
    schedule.after("write", "read").unwrap();
    w.send_event(id, &hit(2)).unwrap();
    assert_eq!(
        w.read_events(id).len(),
        0,
        "a send is pending until the frame boundary"
    );
    schedule.run(&mut w).unwrap();
    assert_eq!(w.resource::<Vec<u32>>(), Some(&vec![2]));
    w.send_event(id, &hit(3)).unwrap();
    schedule.run(&mut w).unwrap();
    assert_eq!(w.resource::<Vec<u32>>(), Some(&vec![2, 1, 3]));
    assert_eq!(amounts(&w, id), [Some(Value::U32(1)), Some(Value::U32(3))]);
}

#[test]
fn wrong_values_dead_entities_and_foreign_ids_are_refused() {
    let mut w = World::new();
    let id = w.reflect_event::<Hit>().unwrap();
    assert!(matches!(
        w.send_event(id, &DynValue::Bool(true)),
        Err(DynError::WrongType { .. })
    ));
    let dead = w.spawn_empty();
    assert!(w.despawn(dead));
    let at_dead = DynValue::Struct(vec![("target".to_owned(), DynValue::Entity(dead))]);
    assert!(matches!(
        w.send_event(id, &at_dead),
        Err(DynError::DeadEntity { .. })
    ));
    let mut other = World::new();
    let foreign = other.reflect_event::<Hit>().unwrap();
    assert_eq!(
        w.send_event(foreign, &hit(1)),
        Err(DynError::Invalid {
            path: String::new(),
            message: "event of another world".to_owned()
        })
    );
    assert_eq!(w.read_events(foreign).len(), 0);
    assert!(w.event_schema(foreign).is_none() && w.event_annotations(foreign).is_none());
    Schedule::new().run(&mut w).unwrap();
    assert_eq!(w.read_events(id).len(), 0, "refused sends publish nothing");
}

#[test]
fn cloned_worlds_read_no_events_and_can_send() {
    let mut w = World::new();
    let id = w.reflect_event::<Hit>().unwrap();
    w.send_event(id, &hit(4)).unwrap();
    Schedule::new().run(&mut w).unwrap();
    assert_eq!(amounts(&w, id), [Some(Value::U32(4))]);
    let mut copy = w.clone_world().unwrap();
    let cid = copy.reflected_event("test.Hit").unwrap();
    assert_ne!(cid, id);
    assert_eq!(copy.read_events(cid).len(), 0);
    copy.send_event(cid, &hit(5)).unwrap();
    Schedule::new().run(&mut copy).unwrap();
    assert_eq!(amounts(&copy, cid), [Some(Value::U32(5))]);
    let info = copy.event_annotations(cid).unwrap();
    assert_eq!(info.nodes[0].members[0].doc, "Damage dealt.");
    assert_eq!(
        copy.reflected_events().collect::<Vec<_>>(),
        [("test.Hit", cid)]
    );
    assert_eq!(w.reflect_event::<Hit>(), Ok(id));
}
