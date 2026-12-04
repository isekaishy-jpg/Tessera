//! The carrier's two-part prefab and the checks performed at each simulation boundary.

use std::error::Error;
use std::thread;
use tessera_ecs::{
    ChildOf, Component, Entity, InstanceOf, Partition, Query, Reflect, ResMut, Schedule, Value,
    World,
};

/// Error type shared by the smoke executable's driver and phase checks.
pub(super) type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// FNV-1a 64-bit offset basis.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a 64-bit prime.
const FNV_PRIME: u64 = 0x100_0000_01b3;

/// Report a failed public contract with its stage or owner.
pub(super) fn check(ok: bool, requirement: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(requirement.to_owned().into())
    }
}

/// Integer motion keeps the fixture exact across script backends and scheduling modes.
#[derive(Clone, Component, Reflect)]
#[reflect(name = "Motion")]
struct Motion {
    /// Distance along this part's track.
    distance: i32,
    /// Signed distance traveled per fixed frame.
    speed: i32,
}

/// Enroll the consumer's native schema in each independently constructed world.
pub(super) fn empty() -> Result<World> {
    let mut world = World::new();
    world.persist::<Motion>()?;
    Ok(world)
}

/// Find the pair in a stable semantic order, independent of entity allocation or file order.
pub(super) fn actors(world: &World, root: &str) -> Result<[Entity; 2]> {
    let lookup = |path: &str| {
        world
            .lookup_path(path)
            .ok_or_else(|| format!("missing path {path}"))
    };
    Ok([lookup(root)?, lookup(&format!("{root}/payload"))?])
}

/// Produce an ordinary scene file containing only the two prefab definitions.
fn author() -> Result<Vec<u8>> {
    let mut w = empty()?;
    let root = w.spawn_prefab((Motion {
        distance: 10,
        speed: 3,
    },))?;
    let child = w.spawn_prefab((Motion {
        distance: 4,
        speed: -1,
    },))?;
    w.relate::<ChildOf>(child, root)?;
    w.set_name(root, "blueprint")?;
    w.set_name(child, "payload")?;
    Ok(w.save_scene(&[root, child])?)
}

/// Load on a worker, publish the section, then materialize overrides on a runtime instance.
pub(super) fn load_instance() -> Result<(World, [Entity; 2])> {
    let bytes = author()?;
    let worker = thread::Builder::new()
        .name("carrier-loader".into())
        .spawn(move || {
            let mut side = empty().map_err(|e| e.to_string())?;
            side.load(&bytes).map_err(|e| e.to_string())?;
            Ok::<_, String>(side)
        })?;
    let source = worker.join().map_err(|_| "carrier loader panicked")??;
    let mut main = empty()?;
    let mut merge = main.prepare_merge(source, Some(Partition(7)));
    let mut unfinished = 0;
    while !merge.step(&main, 1)? {
        check(main.is_empty(), "partial section became visible")?;
        unfinished += 1;
    }
    check(
        unfinished > 0 && main.is_empty(),
        "section must be private until publication",
    )?;
    let arrived = merge.finish(&mut main)?;
    let templates = actors(&main, "blueprint")?;
    check(
        arrived.len() == 2 && templates.iter().all(|e| arrived.contains(e)),
        "published different prefab owners",
    )?;
    check(
        templates.iter().all(|&e| {
            main.shared::<Partition>(e)
                .is_some_and(|p| p.0 == Partition(7))
        }),
        "wrong streamed section",
    )?;
    let root = main.instantiate(templates[0])?;
    main.set_name(root, "carrier")?;
    let owners = actors(&main, "carrier")?;
    for e in owners {
        check(
            main.get::<Motion>(e).is_none(),
            "instance unexpectedly owns template motion",
        )?;
        main.get_mut_override::<Motion>(e)
            .ok_or("missing inherited motion")?;
    }
    check_hierarchy(&main, owners)?;
    println!("streamed section=7 prefab_parts=2 instance_parts=2");
    Ok((main, owners))
}

/// Confirm both instance-to-template links, parent links and unchanged template data.
pub(super) fn check_hierarchy(world: &World, owners: [Entity; 2]) -> Result<()> {
    let templates = actors(world, "blueprint")?;
    for ((source, definition), expected) in
        owners.into_iter().zip(templates).zip([(10, 3), (4, -1)])
    {
        check(
            world.target::<InstanceOf>(source) == Some(definition),
            "instance lost its template",
        )?;
        let motion = world
            .get::<Motion>(definition)
            .ok_or("missing template motion")?;
        check(
            (motion.distance, motion.speed) == expected,
            "template motion changed",
        )?;
    }
    check(
        world.target::<ChildOf>(owners[1]) == Some(owners[0])
            && world.target::<ChildOf>(templates[1]) == Some(templates[0]),
        "payload lost its parent",
    )
}

/// Run two ordered systems and independently verify their output on each of four frames.
pub(super) fn simulate(world: &mut World, sequential: bool) -> Result<()> {
    world.insert_resource(0i32);
    let mut schedule = Schedule::new();
    schedule.add(world, "advance", |mut q: Query<'_, &mut Motion>| {
        q.each(|mut m| m.distance += m.speed)
    })?;
    schedule.add(
        world,
        "measure",
        |mut q: Query<'_, &Motion>, mut sum: ResMut<'_, i32>| {
            *sum = 0;
            q.each(|motion| *sum += motion.distance);
        },
    )?;
    schedule.after("measure", "advance")?;
    schedule.set_profiling(true);
    for frame in 1..=4 {
        if sequential {
            schedule.run_sequential(world)?;
        } else {
            schedule.run(world)?;
        }
        check(
            world.resource::<i32>() == Some(&(14 + 2 * frame)),
            "scheduled frame total",
        )?;
    }
    check(
        schedule.timings().len() == 2 && schedule.timings().iter().all(|t| t.runs == 4),
        "system profiling counts",
    )?;
    println!("schedule frames=4 systems=2");
    Ok(())
}

/// State in the fixed order [carrier, payload].
#[derive(Debug, PartialEq, Eq)]
pub(super) struct State {
    /// Authored distance overridden on each instance.
    distances: [i32; 2],
    /// Presence and value of each script-declared sparse record.
    offsets: [Option<i32>; 2],
}

impl State {
    /// Read the typed and dynamic components independently from the engine.
    pub(super) fn inspect(world: &World, owners: [Entity; 2]) -> Result<Self> {
        let distance = |e| {
            world
                .get::<Motion>(e)
                .map(|m| m.distance)
                .ok_or("missing instance motion")
        };
        let mut offsets = [None; 2];
        if let Some(id) = world.reflected_component("Calibration") {
            let field = world.path_handle(id, "offset")?;
            for (&e, slot) in owners.iter().zip(&mut offsets) {
                if world.get_record(e, id).is_some() {
                    let Some(Value::I32(value)) = world.read(e, &field) else {
                        return Err("unreadable calibration".into());
                    };
                    *slot = Some(value);
                }
            }
        }
        Ok(Self {
            distances: [distance(owners[0])?, distance(owners[1])?],
            offsets,
        })
    }

    /// Compare every value to the known outcome, then print the observed state.
    pub(super) fn verify(
        world: &World,
        owners: [Entity; 2],
        phase: &str,
        distances: [i32; 2],
        offsets: [Option<i32>; 2],
    ) -> Result<Self> {
        let actual = Self::inspect(world, owners)?;
        if actual != (Self { distances, offsets }) {
            return Err(format!(
                "{phase}: expected {distances:?} {offsets:?}, observed {actual:?}"
            )
            .into());
        }
        actual.print(phase);
        Ok(actual)
    }

    /// FNV-1a over little-endian distances and explicitly tagged calibration fields.
    pub(super) fn print(&self, phase: &str) {
        let mut hash = FNV_OFFSET;
        for (&d, &offset) in self.distances.iter().zip(&self.offsets) {
            for byte in d
                .to_le_bytes()
                .into_iter()
                .chain([u8::from(offset.is_some())])
                .chain(offset.unwrap_or_default().to_le_bytes())
            {
                hash = (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
            }
        }
        println!(
            "{phase} distances={:?} offsets={:?} checksum={hash:016x}",
            self.distances, self.offsets
        );
    }
}
