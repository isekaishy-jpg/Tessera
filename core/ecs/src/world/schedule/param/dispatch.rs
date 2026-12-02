//! Pin storage, check disjoint row selections and dispatch scheduled functions.

use super::*;
use crate::world::schedule::{Runner, SystemTiming};
use crate::world::workers::{Pool, ROWS_PER_WORKER, Workers};
use std::sync::OnceLock;
use std::time::Duration;

/// A measured system's duration and the threads lent to it, the calling thread included.
type Measured = Option<(Duration, usize)>;

/// Rows at which a system's work justifies its own worker in a parallel batch.
const SUBSTANTIAL_ROWS: usize = ROWS_PER_WORKER / 2;

/// Immutable frame services that outlive each invocation in a batch.
#[derive(Clone, Copy)]
struct Services<'w> {
    /// Structurally pinned column allocations.
    directory: &'w Directory<'w>,
    /// Optional full-world inspection admitted by the planner.
    world: Option<&'w World>,
    /// Source of additional reservations.
    allocator: &'w Allocator,
    /// Origin of handles.
    id: WorldId,
    /// Previous frame's event buffers.
    events: &'w Events,
    /// Removal logs as of the last publication.
    removed: &'w HashMap<usize, Vec<Entity>>,
    /// Log clearing generation.
    removal_epoch: u64,
}

/// Validated query selections for each function, in parameter order.
struct Plan {
    /// Exact component rows authorized in this batch.
    selections: Vec<Vec<Rows>>,
    /// Relative cost estimate for each system.
    weights: Vec<usize>,
}

/// Resolve memberships and check every overlapping value declaration before pinning the world.
fn select(
    systems: &mut [&mut Registered],
    world: &World,
    estimates: &[usize],
    demand: &mut Demand,
) -> Result<Plan, ScheduleError> {
    let mut selections = Vec::with_capacity(systems.len());
    for s in systems.iter_mut() {
        let mut plans = Vec::with_capacity(s.access.queries.len());
        s.invoke.select(world, &mut plans)?;
        assert_eq!(plans.len(), s.access.queries.len());
        for (access, plan) in s.access.queries.iter().zip(&plans) {
            demand.add(access, plan);
        }
        selections.push(plans);
    }
    let weights: Vec<_> = estimates
        .iter()
        .zip(&selections)
        .map(|(&hint, plans)| hint.max(plans.first().map_or(0, |plan| plan.len)))
        .collect();
    let mut prior: Vec<(&QueryAccess, &Selection)> = Vec::new();
    for (s, plans) in systems.iter().zip(&selections) {
        for (a, plan) in s.access.queries.iter().zip(plans) {
            if prior.iter().any(|(b, previous)| {
                a.across_conflicts(b) || (a.value_overlap(b) && plan.overlaps(previous))
            }) {
                return Err(ScheduleError::Conflict(
                    "overlapping selected component rows".into(),
                ));
            }
            prior.push((a, plan));
        }
    }
    Ok(Plan {
        selections,
        weights,
    })
}

impl Plan {
    /// All editing snapshots precede workers sharing or mutating the selected values.
    fn capture_edits(&self, systems: &[&mut Registered], world: &mut World) {
        if world.editing() {
            for (s, plans) in systems.iter().zip(&self.selections) {
                for (access, plan) in s.access.queries.iter().zip(plans) {
                    plan.capture_edits(world, access);
                }
            }
        }
    }
}

/// Dispatch a batch over values physically borrowed once from the resource map. Workers are
/// admitted from this batch's own selections, after any earlier batch published its rows.
pub(in crate::world::schedule) fn run_batch(
    systems: &mut [&mut Registered],
    world: &mut World,
    pool: &OnceLock<Pool>,
    cap: usize,
    estimates: &[usize],
    profile: bool,
) -> Result<Vec<Measured>, ScheduleError> {
    for s in systems.iter() {
        for &(id, _, name) in &s.access.resources {
            if !world.resources.contains_key(&id) {
                return Err(ScheduleError::MissingResource(name));
            }
        }
    }
    let mut demand = Demand::default();
    let plan = select(systems, world, estimates, &mut demand)?;
    plan.capture_edits(systems, world);
    let workers = Workers::admit(pool, cap, &plan.weights);
    let mut grants: Vec<Vec<(TypeId, ResourceLoan<'_>)>> =
        (0..systems.len()).map(|_| Vec::new()).collect();
    let shared = systems.iter().any(|s| s.access.world);
    let mut whole_world = None;
    let directory;
    if shared {
        directory = Directory::read(world, &demand);
        for (system, loans) in systems.iter().zip(&mut grants) {
            for &(id, _, _) in &system.access.resources {
                if let Some(value) = world.resources.get(&id) {
                    loans.push((id, ResourceLoan::Read(value.as_ref())));
                }
            }
        }
        whole_world = Some(&*world);
    } else {
        directory = Directory::write(
            &mut world.tables,
            &mut world.auxiliary,
            &world.shared,
            crate::world::slots::IdView {
                slots: &world.slots,
                id: world.id,
                identities: &world.identities,
                uids: &world.uids,
            },
            world.tick,
            &demand,
        );
        for (&id, value) in &mut world.resources {
            let mut destinations = systems.iter().enumerate().filter_map(|(i, s)| {
                let (_, write, _) = s.access.resources.iter().find(|(key, _, _)| *key == id)?;
                Some((i, *write))
            });
            if let Some((first, write)) = destinations.next() {
                if write {
                    grants[first].push((id, ResourceLoan::Write(value.as_mut())));
                } else {
                    let shared = &**value;
                    grants[first].push((id, ResourceLoan::Read(shared)));
                    for (next, _) in destinations {
                        grants[next].push((id, ResourceLoan::Read(shared)));
                    }
                }
            }
        }
    }
    let services = Services {
        directory: &directory,
        world: whole_world,
        id: world.id,
        allocator: &world.pool,
        events: &world.events,
        removed: &world.removed,
        removal_epoch: world.removal_epoch,
    };
    dispatch(systems, plan, grants, services, workers, profile)
}

/// Run data-only batches against a single pinned directory. No structural publication,
/// whole-world read, resource borrow or change filter crosses these boundaries. Each batch
/// admits workers from its own selections.
pub(in crate::world::schedule) fn run_pinned(
    runners: &mut [Runner],
    batches: &[Vec<usize>],
    work: &[usize],
    world: &mut World,
    pool: &OnceLock<Pool>,
    cap: usize,
    mut timings: Option<&mut [SystemTiming]>,
) -> Result<(), ScheduleError> {
    let mut functions: Vec<_> = runners
        .iter_mut()
        .map(|r| match r {
            Runner::Function(f) => Some(f.as_mut()),
            Runner::Exclusive(_) => unreachable!("a pinned schedule contains only functions"),
        })
        .collect();
    let mut demand = Demand::default();
    let mut prepared = Vec::with_capacity(batches.len());
    for batch in batches {
        let mut systems: Vec<_> = batch
            .iter()
            .map(|&i| functions[i].take().unwrap())
            .collect();
        let estimates: Vec<_> = batch.iter().map(|&i| work[i]).collect();
        let plan = select(&mut systems, world, &estimates, &mut demand)?;
        prepared.push((systems, plan));
    }
    for (systems, plan) in &prepared {
        plan.capture_edits(systems, world);
    }
    let directory = Directory::write(
        &mut world.tables,
        &mut world.auxiliary,
        &world.shared,
        crate::world::slots::IdView {
            slots: &world.slots,
            id: world.id,
            identities: &world.identities,
            uids: &world.uids,
        },
        world.tick,
        &demand,
    );
    let services = Services {
        directory: &directory,
        world: None,
        id: world.id,
        allocator: &world.pool,
        events: &world.events,
        removed: &world.removed,
        removal_epoch: world.removal_epoch,
    };
    for ((mut systems, plan), ids) in prepared.into_iter().zip(batches) {
        let resources = (0..systems.len()).map(|_| Vec::new()).collect();
        let workers = Workers::admit(pool, cap, &plan.weights);
        let times = dispatch(
            &mut systems,
            plan,
            resources,
            services,
            workers,
            timings.is_some(),
        )?;
        if let Some(timings) = timings.as_deref_mut() {
            for (&id, time) in ids.iter().zip(times) {
                if let Some(time) = time {
                    timings[id].observe(time);
                }
            }
        }
        for system in systems {
            system.invoke.finish();
        }
    }
    Ok(())
}

/// All typed loans end before this call returns or unwinds. A later batch may then use
/// different permissions on the same pinned backing allocations.
fn dispatch<'w>(
    systems: &mut [&mut Registered],
    plan: Plan,
    grants: Vec<Vec<(TypeId, ResourceLoan<'w>)>>,
    context: Services<'w>,
    workers: Workers<'w>,
    profile: bool,
) -> Result<Vec<Measured>, ScheduleError> {
    let Plan {
        selections,
        weights,
    } = plan;
    let worker_limit = workers.limit;
    // Reserve-capable systems share a worker so entity allocation follows publication order.
    let mut reservation_work = 0usize;
    let mut independent = 0;
    for (system, &rows) in systems.iter().zip(&weights) {
        if system.access.commands || system.access.world {
            reservation_work = reservation_work.saturating_add(rows);
        } else if rows >= SUBSTANTIAL_ROWS {
            independent += 1;
        }
    }
    let substantial = independent + usize::from(reservation_work >= SUBSTANTIAL_ROWS);
    let parallel = worker_limit > 1 && substantial >= 2;
    let mut budgets = vec![1; systems.len()];
    if parallel {
        for _ in systems.len()
            ..worker_limit.min(
                weights
                    .iter()
                    .copied()
                    .fold(0usize, usize::saturating_add)
                    .div_ceil(ROWS_PER_WORKER),
            )
        {
            let Some(i) = (0..systems.len()).max_by_key(|&i| weights[i] / budgets[i]) else {
                break;
            };
            budgets[i] += 1;
        }
    } else {
        budgets.fill(worker_limit);
    }
    let inputs =
        grants
            .into_iter()
            .zip(selections)
            .zip(budgets)
            .map(|((resources, selections), budget)| Inputs {
                workers: workers.share(budget),
                selections: selections.into_iter().map(Some).collect(),
                directory: context.directory,
                resources,
                id: context.id,
                allocator: context.allocator,
                world: context.world,
                events: context.events,
                removed: context.removed,
                removal_epoch: context.removal_epoch,
            });
    let run = |system: &mut Registered, inputs: Inputs<'_>| {
        let lent = inputs.workers.limit;
        let start = profile.then(std::time::Instant::now);
        system.run(inputs)?;
        Ok(start.map(|s| (s.elapsed(), lent)))
    };
    let tasks = systems.iter_mut().zip(inputs);
    if !parallel {
        return tasks.map(|(s, inputs)| run(s, inputs)).collect();
    }
    let count = tasks.len();
    let group_count = count.min(worker_limit);
    let mut groups: Vec<Vec<_>> = (0..group_count).map(|_| Vec::new()).collect();
    let mut loads = vec![0usize; group_count];
    let mut ranked = Vec::with_capacity(count);
    for (index, (system, input)) in tasks.enumerate() {
        if system.access.commands || system.access.world {
            groups[0].push((index, system, input));
            loads[0] = loads[0].saturating_add(weights[index]);
        } else {
            ranked.push((index, (system, input)));
        }
    }
    ranked.sort_by_key(|(index, _)| std::cmp::Reverse(weights[*index]));
    for (index, (system, input)) in ranked {
        let group = (0..group_count)
            .min_by_key(|&i| (loads[i], groups[i].len()))
            .unwrap();
        loads[group] = loads[group].saturating_add(weights[index]);
        groups[group].push((index, system, input));
    }
    let run_group = |jobs: Vec<(usize, &mut &mut Registered, Inputs<'_>)>| {
        jobs.into_iter()
            .map(|(i, system, input)| Ok((i, run(system, input)?)))
            .collect::<Result<Vec<_>, ScheduleError>>()
    };
    let mut groups: Vec<_> = groups
        .into_iter()
        .filter(|g| !g.is_empty())
        .map(|g| (g, Ok(Vec::new())))
        .collect();
    workers.groups(&mut groups, &|(jobs, result)| {
        *result = run_group(std::mem::take(jobs));
    });
    let mut times = vec![None; count];
    for (_, group) in groups {
        for (i, time) in group? {
            times[i] = time;
        }
    }
    Ok(times)
}
