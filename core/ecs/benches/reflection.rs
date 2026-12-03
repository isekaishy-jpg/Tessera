//! Field projection and world file workloads on the sprint fixtures.

use common::{CELL, Pose, prototypes, random, spawn_cell};
use std::hint::black_box;
use std::process::{Command, ExitCode};
use std::time::Instant;
use tessera_bench::{ms, report};
use tessera_ecs::reflect::{Decoder, Encoder, Kind, PathStep, Result, SchemaBuilder};
use tessera_ecs::{ChildOf, Component, Entity, Reflect, Value, Vec3, World};

mod common;

impl Reflect for Pose {
    fn describe(b: &mut SchemaBuilder) -> Kind {
        Kind::Struct(
            ["x", "y", "z", "qx", "qy", "qz", "qw", "scale"]
                .map(|n| b.field::<f32>(n))
                .into(),
        )
    }

    fn encode(&self, out: &mut Encoder<'_>) -> Result<()> {
        for v in &self.0 {
            out.item(v)?;
        }
        Ok(())
    }

    fn decode(input: &mut Decoder<'_, '_>, node: usize) -> Result<Self> {
        let mut fields = [0.; 8];
        input.fields(node, |input, i, child| {
            fields[i] = input.item(child)?;
            Ok(())
        })?;
        Ok(Self(fields))
    }

    fn child(&self, step: &PathStep) -> Option<&dyn Reflect> {
        let PathStep::Field(i) = step else {
            return None;
        };
        self.0.get(*i).map(|v| v as &dyn Reflect)
    }
}

/// Random reads use the real mixed million-row workload and independently generated expected sum.
fn handles() -> bool {
    let specs = prototypes();
    let mut world = World::new();
    let mut rows = Vec::with_capacity(specs.len());
    for (cell, chunk) in specs.chunks_exact(CELL).enumerate() {
        rows.extend(spawn_cell(&mut world, cell, chunk, false));
    }
    let id = world.reflect::<Pose>().unwrap();
    let handle = world.path_handle(id, "scale").unwrap();
    let mut seed = 0x35_8a9f_b881;
    let mut times = Vec::new();
    for _ in 0..15 {
        let indices: Vec<_> = (0..100_000)
            .map(|_| random(&mut seed) as usize % rows.len())
            .collect();
        let expected: f64 = indices.iter().map(|&i| f64::from(specs[i].pose.0[7])).sum();
        let start = Instant::now();
        let sum: f64 = indices
            .iter()
            .map(|&i| {
                let Some(Value::F32(v)) = world.read(rows[i], &handle) else {
                    panic!("missing scale");
                };
                f64::from(v)
            })
            .sum();
        times.push(ms(start));
        assert_eq!(black_box(sum), expected);
    }
    report("field_handles", times, 9.7, "ms")
}

/// Hit points and capacity inside each unit.
#[derive(Clone, Reflect)]
struct Stats {
    /// Current hit points.
    hp: f32,
    /// Maximum hit points.
    max: f32,
}

/// String-owning persistence fixture.
#[derive(Clone, Component, Reflect)]
struct Unit {
    /// Unique display name.
    name: String,
    /// Nested statistics.
    stats: Stats,
    /// Fixed inventory slots.
    slots: [u32; 4],
    /// Live marker.
    alive: bool,
}

/// Authoring position, present on every editor row.
#[derive(Clone, Component, Reflect)]
struct Position(Vec3);

/// Optional editor entity with an indirect relationship to its parent.
#[derive(Clone, Component, Reflect)]
struct Npc {
    /// Authoring label.
    name: String,
    /// Hit points.
    hp: f32,
    /// Referenced waypoints.
    route: Vec<Entity>,
}

/// Measure complete saves and loads and check the restored scene outside the timed region.
fn round_trips(
    w: &World,
    caps: [f64; 2],
    label: &str,
    register: impl Fn(&mut World),
    verify: impl Fn(&World, &[Entity]),
) -> bool {
    let mut saves = Vec::new();
    let mut loads = Vec::new();
    for _ in 0..11 {
        let start = Instant::now();
        let bytes = w.save().unwrap();
        saves.push(ms(start));
        let mut restored = World::new();
        register(&mut restored);
        let start = Instant::now();
        let rows = restored.load(&bytes).unwrap();
        loads.push(ms(start));
        assert_eq!(w.len(), rows.len());
        verify(&restored, &rows);
    }
    let saved = report(&format!("{label}_save"), saves, caps[0], "ms");
    report(&format!("{label}_load"), loads, caps[1], "ms") && saved
}

/// Each 100k-row import must recover the original UID and every nested field.
fn units() -> bool {
    let register = |w: &mut World| w.persist::<Unit>().unwrap();
    let mut w = World::new();
    register(&mut w);
    let originals = w
        .spawn_batch((0..100_000).map(|i| {
            (Unit {
                name: format!("unit {i}"),
                stats: Stats {
                    hp: i as f32,
                    max: 100.,
                },
                slots: [i, 1, 2, 3],
                alive: true,
            },)
        }))
        .unwrap();
    round_trips(&w, [11.7, 40.1], "units", register, |dest, rows| {
        for (i, (&e, &old)) in rows.iter().zip(&originals).enumerate() {
            assert_eq!(w.uid(old), dest.uid(e));
            let unit = dest.get::<Unit>(e).unwrap();
            assert_eq!(unit.name, w.get::<Unit>(old).unwrap().name);
            assert_eq!(unit.slots, [i as u32, 1, 2, 3]);
            assert_eq!(
                (unit.stats.hp, unit.stats.max, unit.alive),
                (i as f32, 100., true)
            );
        }
    })
}

/// Ten thousand authored entities with alternating nested route and hierarchy ownership.
fn author() -> bool {
    let register = |w: &mut World| {
        w.persist::<Position>().unwrap();
        w.persist::<Npc>().unwrap();
    };
    let mut w = World::new();
    register(&mut w);
    let mut rows = Vec::new();
    for i in 0..10_000 {
        let p = Position(Vec3::new(i as f32, 0., 1.));
        let e = if i % 2 == 0 {
            w.spawn((p,)).unwrap()
        } else {
            let parent = rows[i - 1];
            let npc = Npc {
                name: format!("npc{i}"),
                hp: 10.,
                route: vec![parent],
            };
            let e = w.spawn((p, npc)).unwrap();
            w.relate::<ChildOf>(e, parent).unwrap();
            e
        };
        rows.push(e);
    }
    round_trips(&w, [2., 7.], "editor", register, |dest, loaded| {
        for (i, (&old, &e)) in rows.iter().zip(loaded).enumerate() {
            assert_eq!(w.uid(old), dest.uid(e));
            assert_eq!(
                dest.get::<Position>(e).unwrap().0,
                Vec3::new(i as f32, 0., 1.)
            );
            if i % 2 == 1 {
                let npc = dest.get::<Npc>(e).unwrap();
                assert_eq!(npc.route, [loaded[i - 1]]);
                assert_eq!(dest.target::<ChildOf>(e), Some(loaded[i - 1]));
                assert_eq!(npc.name, w.get::<Npc>(old).unwrap().name);
                assert_eq!(npc.hp, 10.);
            }
        }
    })
}

/// Keep the large mixed scene outside the persistence workload's allocator lifetime.
fn main() -> ExitCode {
    let mode = std::env::args().find(|s| matches!(&**s, "handles" | "units" | "editor"));
    let ok = match mode.as_deref() {
        Some("handles") => handles(),
        Some("units") => units(),
        Some("editor") => author(),
        _ => ["handles", "units", "editor"]
            .into_iter()
            .map(|m| {
                let mut child = Command::new(std::env::current_exe().unwrap());
                child.arg(m);
                if std::env::args().any(|arg| arg == "--samples") {
                    child.arg("--samples");
                }
                child.status().unwrap().success()
            })
            .fold(true, |all, passed| all & passed),
    };
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
