//! A zone unload proves its selected rows free of per-row obligations before clearing in bulk.

use crate::{ChildOf, Component, Entity, LoadOptions, On, Shared, Storage, World};

#[derive(Clone)]
struct Zone;

impl Component for Zone {}

#[derive(Clone)]
struct Resident;

impl Component for Resident {}

#[derive(Clone)]
struct Mark;

impl Component for Mark {
    const STORAGE: Storage = Storage::Sparse;
}

#[derive(Clone)]
struct Flag;

impl Component for Flag {
    const STORAGE: Storage = Storage::Toggle;
}

/// Rows keyed by `Shared(1u8)`.
const ZONE: usize = 4;

/// Rows outside the zone, more than `ZONE` so a feature on all of them outnumbers the zone.
const RESIDENTS: usize = 12;

/// Per-row features. Each is an obligation only on a zone row.
#[derive(Clone, Copy, Debug)]
enum RowFeature {
    Name,
    External,
    Pin,
    Sparse,
    Toggle,
}

impl RowFeature {
    const ALL: [Self; 5] = [
        Self::Name,
        Self::External,
        Self::Pin,
        Self::Sparse,
        Self::Toggle,
    ];

    /// Give `row` the feature. Only loading creates an external edge, so that case loads a
    /// row and groups it like `row`.
    fn carry(self, w: &mut World, row: Entity, n: usize) {
        match self {
            Self::Name => w.set_name(row, &format!("row{n}")).unwrap(),
            Self::External => {
                let loaded = external_row(w);
                assert!(w.external.edges.contains_key(&loaded));
                if w.shared::<u8>(row).is_some() {
                    w.set_shared(loaded, Shared(1u8)).unwrap();
                }
            }
            Self::Pin => {
                w.begin_undo().unwrap();
                w.touch(row);
                assert_eq!(w.end_undo().unwrap(), 1);
            }
            Self::Sparse => assert!(w.insert(row, Mark).unwrap().is_none()),
            Self::Toggle => assert!(w.insert(row, Flag).unwrap().is_none()),
        }
    }
}

/// Removal callbacks registered per component. Each is an obligation only on a zone column.
#[derive(Clone, Copy, Debug)]
enum ColumnFeature {
    Hook,
    Log,
    Observer,
}

impl ColumnFeature {
    const ALL: [Self; 3] = [Self::Hook, Self::Log, Self::Observer];

    /// Register the callback for `T`.
    fn watch<T: Component>(self, w: &mut World) {
        match self {
            Self::Hook => w.on_remove::<T>(|_, _| {}),
            Self::Log => w.track_removed::<T>(),
            Self::Observer => w.observe::<T>(On::Remove, |_, _| {}),
        }
    }
}

/// A world with the zone rows and the resident rows.
fn fixture() -> (World, Vec<Entity>, Vec<Entity>) {
    let mut w = World::new();
    let zone = w.spawn_batch((0..ZONE).map(|_| (Zone,))).unwrap();
    for &e in &zone {
        w.set_shared(e, Shared(1u8)).unwrap();
    }
    let residents = w.spawn_batch((0..RESIDENTS).map(|_| (Resident,))).unwrap();
    (w, zone, residents)
}

/// Load a fresh row whose `ChildOf` parent stayed outside its scene.
fn external_row(w: &mut World) -> Entity {
    let mut source = World::new();
    let outside = source.spawn_empty();
    let member = source.spawn_empty();
    source.relate::<ChildOf>(member, outside).unwrap();
    let file = source.save_scene(&[member]).unwrap();
    let options = LoadOptions {
        keep_external: true,
        fresh_uids: true,
        ..Default::default()
    };
    w.load_with(&file, options).unwrap()[0]
}

/// The tables the proof covers, or `None` when it refuses.
fn proof(w: &World) -> Option<Vec<u32>> {
    let (id, key) = w.shared_key(&Shared(1u8)).unwrap();
    w.prove_unload(id, key).map(|unload| unload.tables)
}

/// The tables currently keyed by the zone value.
fn zone_tables(w: &World) -> Vec<u32> {
    let (id, key) = w.shared_key(&Shared(1u8)).unwrap();
    w.tables.sharing(id, key).to_vec()
}

#[test]
fn unrelated_features_keep_the_proof() {
    for feature in RowFeature::ALL {
        // One carrier walks the owners; all residents outnumber the zone and walk its rows.
        for carriers in [1, RESIDENTS] {
            let (mut w, _, residents) = fixture();
            for (n, &row) in residents[..carriers].iter().enumerate() {
                feature.carry(&mut w, row, n);
            }
            assert_eq!(
                proof(&w),
                Some(zone_tables(&w)),
                "{feature:?} on {carriers}"
            );
        }
    }
    for feature in ColumnFeature::ALL {
        let (mut w, ..) = fixture();
        feature.watch::<Resident>(&mut w);
        assert_eq!(proof(&w), Some(zone_tables(&w)), "{feature:?}");
    }
}

#[test]
fn obligations_refuse_the_proof() {
    let (mut w, ..) = fixture();
    w.begin_undo().unwrap();
    assert_eq!(proof(&w), None, "open edit");
    assert_eq!(w.end_undo().unwrap(), 0);
    assert_eq!(proof(&w), Some(zone_tables(&w)), "ended edit");
    for feature in RowFeature::ALL {
        // A zone row alone walks the owners; adding every resident walks the zone's rows.
        for carriers in [1, 1 + RESIDENTS] {
            let (mut w, zone, residents) = fixture();
            let rows: Vec<_> = zone[..1].iter().chain(&residents).copied().collect();
            for (n, &row) in rows[..carriers].iter().enumerate() {
                feature.carry(&mut w, row, n);
            }
            assert_eq!(proof(&w), None, "{feature:?} on {carriers}");
        }
    }
    for feature in ColumnFeature::ALL {
        let (mut w, ..) = fixture();
        feature.watch::<Zone>(&mut w);
        assert_eq!(proof(&w), None, "{feature:?}");
    }
}
