# Tessera world streaming

`tessera-world-streaming` holds streaming policy that sits above the ECS. The ECS supplies the
mechanisms (scene files, worker merges, section unloads by `Shared<Partition>`); this crate
decides how streamed content is simulated.

`LodPolicy::new(&[1, 4, 16], &[(9., 11.), (29., 31.)])` defines three simulation tiers with
update periods 1, 4 and 16 frames and hysteresis bands between them. `tier(previous, distance)`
selects a tier, keeping the current one at a band's edge. Store the tier as a shared value and
call `due(tier, frame)` inside a shared-value table slice query to update each eligible table.

Run `cargo bench -p tessera-world-streaming --bench streaming` for worker load, main-thread
publication, section unload, scene instancing and simulation cadence. Append `-- scene` or
`-- lod` to run only the scene workloads or only the cadence workload. The 50k scene contains
1,000 roots, 49,000 NPCs with owned routes, typed mesh handles and eight shared material
values. The benchmark checks all 200,000 resident positions and partitions after unload, and
its limits are in the [ECS qualification report](../../tests/ecs-smoke/QUALIFICATION.md).
