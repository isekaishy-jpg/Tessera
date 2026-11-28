//! Game frame with target acquisition, damage, ownership and change-driven extraction.

use super::common::{ms, report};
use std::collections::HashMap;
use std::time::Instant;
use tessera_ecs::*;

/// Declare distinct dense component types for each part of the gameplay fixture.
macro_rules! components {
    ($($name:ident($payload:ty)),+ $(,)?) => {$(
        #[derive(Clone)]
        struct $name($payload);
        impl Component for $name {}
    )+};
}
components!(
    Position([f32; 3]),
    Global([f32; 3]),
    Extent([f32; 4]),
    Motion([f32; 3]),
    Npc(f32),
    Side(usize),
    Health(f32),
    Owner(Entity),
    Target(Entity),
    Gun(f32),
    MeshId(u32),
    BodyId(u32)
);
/// Seconds advanced per simulation frame.
const DT: f32 = 1.0 / 60.0;

#[derive(Clone)]
/// Projectile with a finite lifetime and a generational target.
struct Shot {
    /// Seconds before delivery.
    remaining: f32,
    /// Target chosen at firing time.
    victim: Entity,
}
impl Component for Shot {}
#[derive(Clone)]
/// Remaining burn duration on an affected actor.
struct Fire(f32);
impl Component for Fire {
    const STORAGE: Storage = Storage::Sparse;
}
#[derive(Clone)]
/// Frequently toggled gameplay tag.
struct Stun;
impl Component for Stun {
    const STORAGE: Storage = Storage::Toggle;
}
/// Damage delivered to a particular actor on the next frame.
struct Hit(Entity);
#[derive(Default, PartialEq, Debug)]
/// Cumulative render extraction compared after every frame.
struct Extract {
    /// Number of transform rows extracted.
    count: usize,
    /// Sum of extracted horizontal coordinates.
    sum: f64,
}

/// Collect each team and retarget one tenth of its agents per frame.
fn acquire(
    mut agents: Query<'_, (Entity, &Npc, &Side)>,
    mut frame: Local<'_, usize>,
    commands: &mut Commands<'_>,
) {
    *frame += 1;
    let mut teams = [Vec::new(), Vec::new()];
    agents.each(|(e, _, team)| teams[team.0].push(e));
    let mut ordinal = 0;
    agents.each(|(e, _, team)| {
        ordinal += 1;
        if (ordinal + *frame).is_multiple_of(10) {
            let candidates = &teams[1 - team.0];
            if !candidates.is_empty() {
                commands.insert(
                    e,
                    Target(candidates[(7 * ordinal + *frame) % candidates.len()]),
                );
            }
        }
    });
}

/// Resolve each opponent and steer toward its current horizontal position.
fn steer(
    mut agents: Query<'_, (&Npc, &Target, &Position, &mut Motion)>,
    mut positions: Query<'_, &Position>,
) {
    agents.each(|(speed, target, here, mut vel)| {
        if let Some(there) = positions.get(target.0) {
            let dx = there.0[0] - here.0[0];
            let dz = there.0[2] - here.0[2];
            let length = (dx * dx + dz * dz).sqrt().max(0.001);
            vel.0 = [dx / length * speed.0, 0.0, dz / length * speed.0];
        }
    });
}

/// Advance nonstationary bodies and stamp their positions.
fn integrate(mut bodies: Query<'_, (&mut Position, &Motion)>) {
    bodies.each(|(mut p, v)| {
        if v.0 != [0.; 3] {
            for (at, speed) in p.0.iter_mut().zip(v.0) {
                *at += DT * speed;
            }
        }
    });
}

/// Fire a deferred projectile at the owner’s target on each cooldown.
fn shoot(
    mut guns: Query<'_, (&mut Gun, &Owner, &Global)>,
    mut aims: Query<'_, &Target>,
    commands: &mut Commands<'_>,
) {
    guns.each(|(mut gun, owner, at)| {
        gun.0 -= DT;
        if gun.0 <= 0.0 {
            gun.0 = 0.5;
            if let Some(target) = aims.get(owner.0) {
                commands.spawn((
                    Position(at.0),
                    Global(at.0),
                    Motion([0., 0., 20.]),
                    Shot {
                        remaining: 0.25,
                        victim: target.0,
                    },
                ));
            }
        }
    });
}

/// Deliver expired projectiles through the frame event channel.
fn expire(
    mut shots: Query<'_, (Entity, &mut Shot)>,
    mut hits: EventWriter<'_, Hit>,
    commands: &mut Commands<'_>,
) {
    shots.each(|(e, mut shot)| {
        shot.remaining -= DT;
        if shot.remaining <= 0.0 {
            hits.send(Hit(shot.victim));
            commands.despawn(e);
        }
    });
}

/// Apply hits and queue death or sparse burning membership.
fn damage(
    hits: EventReader<'_, Hit>,
    mut health: Query<'_, &mut Health>,
    commands: &mut Commands<'_>,
) {
    for (i, hit) in hits.iter().enumerate() {
        if let Some(mut hp) = health.get(hit.0) {
            if hp.0 <= 0.0 {
                continue;
            }
            hp.0 -= 10.0;
            if hp.0 <= 0.0 {
                commands.despawn(hit.0);
            } else if i.is_multiple_of(4) {
                commands.insert(hit.0, Fire(1.0));
            }
        }
    }
}

/// Advance only actors with an active sparse damage effect.
fn burn(mut active: Query<'_, (Entity, &mut Fire, &mut Health)>, commands: &mut Commands<'_>) {
    active.each(|(e, mut fire, mut hp)| {
        fire.0 -= DT;
        hp.0 -= DT * 2.0;
        if fire.0 <= 0.0 {
            commands.remove::<Fire>(e);
        }
    });
}

/// Flip the packed stun bit for one percent of actors.
fn stun(
    mut agents: Query<'_, (Entity, &Npc, Has<Stun>)>,
    mut frame: Local<'_, usize>,
    commands: &mut Commands<'_>,
) {
    *frame += 1;
    let mut ordinal = 0usize;
    agents.each(|(e, _, active)| {
        ordinal += 1;
        if (13 * ordinal + *frame).is_multiple_of(100) {
            if active {
                commands.remove::<Stun>(e);
            } else {
                commands.insert(e, Stun);
            }
        }
    });
}

/// Assemble the dense bundle shared by new and replacement actors.
fn soldier(p: [f32; 3], side: usize) -> (Position, Global, Extent, Motion, Npc, Health, Side) {
    (
        Position(p),
        Global(p),
        Extent([p[0], p[1], p[2], 1.]),
        Motion([0.; 3]),
        Npc(3.),
        Health(100.),
        Side(side),
    )
}

/// Fill vacancies after damage has retired an actor.
fn repopulate(
    mut agents: Query<'_, &Npc>,
    limit: Res<'_, usize>,
    mut frame: Local<'_, u32>,
    commands: &mut Commands<'_>,
) {
    *frame += 1;
    let mut present = 0;
    agents.each(|_| present += 1);
    for i in present..*limit {
        let side = i % 2;
        let p = [
            (i % 100) as f32 * 4.,
            0.,
            (*frame % 50) as f32 + side as f32 * 200.,
        ];
        commands.spawn(soldier(p, side));
    }
}

/// Resolve each owner and transform its weapon to world space.
fn follow(
    mut children: Query<'_, (&Owner, &Position, &mut Global), With<Gun>>,
    mut parents: Query<'_, &Global, Without<Gun>>,
) {
    children.each(|(owner, local, mut global)| {
        if let Some(base) = parents.get(owner.0) {
            global.0 = std::array::from_fn(|axis| base.0[axis] + local.0[axis]);
        }
    });
}

/// Only root entities with a changed local position require propagation.
type ChangedRoots = (Changed<Position>, Without<Owner>);

/// Propagate changed local positions to root world transforms.
fn transform(mut changed: Query<'_, (&Position, &mut Global), ChangedRoots>) {
    changed.each(|(p, mut global)| global.0 = p.0);
}
/// Update bounds centers for changed world transforms.
fn bounds(mut changed: Query<'_, (&Global, &mut Extent), Changed<Global>>) {
    changed.each(|(g, mut extent)| extent.0[..3].copy_from_slice(&g.0));
}
/// Accumulate the exact changes visible to the render extract.
fn extract(mut changed: Query<'_, &Global, Changed<Global>>, mut stats: ResMut<'_, Extract>) {
    let mut count = 0;
    let mut sum = 0.0;
    changed.each(|p| {
        count += 1;
        sum += f64::from(p.0[0] + p.0[2]);
    });
    stats.count += count;
    stats.sum += sum;
}

/// Build two teams, owned weapons, stationary props and falling bodies.
fn scene(count: usize) -> (World, Schedule) {
    let mut w = World::new();
    w.spawn_batch((0..50_000u32).map(|i| {
        let p = [(i % 250) as f32 * 2., 0., (i / 250) as f32 * 2.];
        (
            Position(p),
            Global(p),
            Extent([p[0], 0., p[2], 1.]),
            MeshId(i % 64),
        )
    }))
    .unwrap();
    w.spawn_batch((0..5_000u32).map(|i| {
        let p = [(i % 70) as f32 * 3., 5., (i / 70) as f32 * 3.];
        (
            Position(p),
            Global(p),
            Extent([p[0], p[1], p[2], 0.5]),
            MeshId(1u32),
            Motion([0., -0.1, 0.]),
            BodyId(i),
        )
    }))
    .unwrap();
    let mut children = HashMap::with_capacity(count);
    for i in 0..count {
        let side = i % 2;
        let rank = i / 2;
        let p = [
            (rank % 100) as f32 * 4.,
            0.,
            (rank / 100) as f32 * 4. + side as f32 * 200.,
        ];
        let e = w.spawn(soldier(p, side)).unwrap();
        let child = w
            .spawn((
                Owner(e),
                Position([0.5, 1., 0.]),
                Global([0.; 3]),
                Gun((rank % 30) as f32 * DT),
            ))
            .unwrap();
        children.insert(e, child);
    }
    w.insert_resource(children);
    w.observe::<Npc>(On::Remove, |w, e| {
        if let Some(child) = w
            .resource_mut::<HashMap<Entity, Entity>>()
            .unwrap()
            .remove(&e)
        {
            w.despawn(child);
        }
    });
    w.insert_resource(count);
    w.insert_resource(Extract::default());
    // Static asset and body identifiers also distinguish these archetypes from the moving actors.
    let mut ids = QueryState::<(&MeshId, Option<&BodyId>)>::new(&mut w).unwrap();
    let mut body_sum = 0;
    let mut assets = 0;
    ids.each(&mut w, |(mesh, body)| {
        assets += u64::from(mesh.0);
        if let Some(body) = body {
            body_sum += u64::from(body.0);
        }
    })
    .unwrap();
    assert_eq!(body_sum, 4_999 * 5_000 / 2);
    assert_eq!(assets, (0..50_000u64).map(|i| i % 64).sum::<u64>() + 5_000);
    let mut s = Schedule::new();
    macro_rules! register { ($($f:ident),+) => { $(s.add(&mut w,stringify!($f),$f).unwrap();)+ }; }
    register!(
        acquire, steer, integrate, shoot, expire, damage, burn, stun, repopulate, follow,
        transform, bounds, extract
    );
    (w, s)
}

/// Compare two independent full runs at each size, including every frame's extracted state.
pub(super) fn measure(count: usize) -> bool {
    let mut states = Vec::new();
    let mut samples = Vec::new();
    for parallel in [false, true] {
        let (mut w, mut schedule) = scene(count);
        let profile = parallel && std::env::args().any(|s| s == "--profile");
        schedule.set_profiling(profile);
        for frame in 0..600 {
            let start = Instant::now();
            if parallel {
                schedule.run(&mut w).unwrap();
            } else {
                schedule.run_sequential(&mut w).unwrap();
            }
            let elapsed = ms(start);
            let stats = w.resource::<Extract>().unwrap();
            let state = (w.len(), stats.count, stats.sum.to_bits());
            if parallel {
                assert_eq!(state, states[frame], "game frame {frame}");
                if frame >= 60 {
                    samples.push(elapsed);
                }
            } else {
                states.push(state);
            }
        }
        if profile {
            for timing in schedule.timings() {
                println!(
                    "{} mean={:?} last={:?}",
                    timing.name, timing.mean, timing.last
                );
            }
            println!("last playback {:?}", schedule.apply_time());
        }
    }
    println!(
        "npcs={count} final_entities={} extracted={}",
        states[599].0, states[599].1
    );
    report(
        "game_frame",
        samples,
        if count == 2000 { 0.29 } else { 2.03 },
        "ms",
    )
}
