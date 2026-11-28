# ECS smoke test

Run `tessera-ecs-smoke.exe` from the Windows distribution, or run
`cargo run --release -p tessera-ecs-smoke` from the checkout. The scene and its Luau
calibration module are embedded. The executable requires no graphics device or scene files.

The demo loads a two-part carrier prefab on a worker, merges it into section 7, instantiates
it and takes ownership of its motion components. Four scheduled frames move the carrier and
payload to distances 22 and 0. A Luau calibration edit moves them to 30 and 3. The demo
checks both instances, both original prefab definitions, undo, redo and saved-file reload.

| Phase | Carrier | Payload | Checksum |
| --- | ---: | ---: | --- |
| Scheduled and undone | 22 | 0 | `d7d9b37f1735eeeb` |
| Scripted, redone and reloaded | 30 | 3 | `16abbb75671041ff` |

The checksum includes both distances and each sparse calibration value's presence and offset.
The program also prints observed entity, populated-table, section and calibration counts.
A failed invariant prints a diagnostic to standard error and returns an unsuccessful exit code.

`--sequential` runs the schedule on the calling thread. `--interpreter` selects the Luau
interpreter. The default permits native script code generation on supported hosts. Run
`cargo test -p tessera-ecs-smoke` to compare playback across all four combinations.

The [ECS qualification report](QUALIFICATION.md) lists reference-machine measurements,
acceptance limits and reproduction commands for the production workloads.
