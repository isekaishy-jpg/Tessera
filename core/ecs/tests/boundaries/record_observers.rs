//! Observers of runtime records, registered at the record's descriptor: a redeclaration fires
//! none, and a retirement publishes one removal per value only once the record is retired.

use crate::reflect::{DynValue, Record, RuntimeField, RuntimeSchema, RuntimeType, SchemaInfo};
use crate::{ComponentId, Entity, On, Storage, StorageError, World};
use std::sync::{Arc, Mutex};

/// `Health` with a `u32` `hp`, and optionally a `u32` `max`.
fn health(max: bool) -> RuntimeSchema {
    let field = |name: &str, offset| RuntimeField {
        name: name.into(),
        offset,
        kind: RuntimeType::U32,
    };
    let mut fields = vec![field("hp", 0)];
    if max {
        fields.push(field("max", 4));
    }
    RuntimeSchema {
        size: 4 * fields.len(),
        align: 4,
        root: RuntimeType::Struct(fields),
    }
}

/// A world declaring `Health` under `storage`, with two rows holding it.
fn world(storage: Storage) -> (World, ComponentId, [Entity; 2]) {
    let mut w = World::new();
    let id = w
        .reflect_dynamic_in("Health", health(false), storage)
        .unwrap();
    let rows = [(); 2].map(|()| w.spawn_empty());
    for (hp, &e) in (1u32..).zip(&rows) {
        w.insert_record(e, id, Record::from(hp.to_le_bytes().as_slice()))
            .unwrap();
    }
    (w, id, rows)
}

/// Record every event of `kind` at `id` in `seen`.
fn watch(w: &mut World, id: ComponentId, kind: On, seen: &Arc<Mutex<Vec<(On, Entity)>>>) {
    let seen = Arc::clone(seen);
    w.subscribe(
        id.index as usize,
        kind,
        Arc::new(move |_, e| seen.lock().unwrap().push((kind, e))),
    );
}

#[test]
fn a_redeclaration_fires_no_observer() {
    for storage in [Storage::Dense, Storage::Sparse] {
        let (mut w, id, rows) = world(storage);
        let seen = Arc::default();
        for kind in [On::Add, On::Set, On::Remove] {
            watch(&mut w, id, kind, &seen);
        }
        w.redeclare_dynamic("Health", health(true), SchemaInfo::default(), None)
            .unwrap();
        assert!(seen.lock().unwrap().is_empty());
        let hp = w.path_handle(id, "max").unwrap();
        assert_eq!(w.read(rows[0], &hp), Some(crate::Value::U32(0)));
    }
}

#[test]
fn a_retirement_publishes_one_removal_per_value_once_retired() {
    for storage in [Storage::Dense, Storage::Sparse] {
        let (mut w, id, rows) = world(storage);
        let refusals = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&refusals);
        w.subscribe(
            id.index as usize,
            On::Remove,
            Arc::new(move |w: &mut World, e| {
                assert!(w.reflected_component("Health").is_none());
                let record = Record::from(9u32.to_le_bytes().as_slice());
                let value = DynValue::Struct(Vec::new());
                log.lock().unwrap().push((
                    e,
                    w.insert_record(e, id, record),
                    w.insert_value(e, id, &value),
                ));
            }),
        );
        assert_eq!(w.retire_dynamic("Health").unwrap(), 2);
        let refusals = refusals.lock().unwrap();
        assert_eq!(refusals.len(), 2, "one removal per value");
        let refused = Err(StorageError::InvalidComponent(id));
        for (e, record, value) in refusals.iter() {
            assert!(rows.contains(e));
            assert_eq!((record, value), (&refused, &refused));
            assert!(!w.has_id(*e, id) && w.get_record(*e, id).is_none());
        }
    }
}
