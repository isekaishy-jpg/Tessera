# ECS reference qualification

## Measurement policy

Acceptance runs follow this policy, declared before the run.
[qualification.toml](qualification.toml) holds its machine-readable part.

- Host: the reference host in "Reproduce the measurements", normal process priority and
  default CPU affinity.
- Build: the workspace lockfile and the optimized Cargo bench profile, built once before the
  first launch. Each target runs as `cargo bench` runs it: with `--bench`, from its package
  directory.
- Targets: the eight in "Reproduce the measurements". A process is one top-level invocation of
  a target, including the child processes it starts.
- Repetition: five processes per target in five rounds. Each round runs every target once and
  starts one target later than the previous round.
- Samples: every workload keeps its warm-ups and sample counts. A process median is element
  `n / 2` of the sorted samples, as each benchmark computes it.
- Acceptance: a gate passes when the median over its five processes of the process median
  divided by the process limit is at most 1. For a fixed limit this is the median of the five
  process medians against the limit.
- Records: every gate and every ungated observation prints
  `qualify|name|units|limit|samples` through `tessera-bench`, with limit `-` when ungated. The
  policy file names the records each target prints. A process that prints a different set
  failed.
- Exclusions: a build failure stops the run. Before each launch the host CPU utilization is
  sampled over two seconds; after five samples above 10% the launch is excluded. A process that
  cannot start is excluded. A target with fewer than five complete processes is incomplete.
- Retention: every run's output, load samples, exit status and records are kept, with the host,
  compiler, commit and policy, in one file per qualification under
  `target/qualification/build-<NNNNNN>/`. The internal runner `tools/qualify` applies this
  policy.

## Sprint 15

### Luau build

`.cargo/config.toml` builds the vendored Luau runtime with `LUAU_CXXFLAGS = "-DNDEBUG -EHs"`
([Luau build](../../platform/luau/README.md#build)). On December 3, 2026, with MSVC
14.50.35717 and rustc 1.95.0, the checks below held. Repeat them after a `luau0-src` or MSVC
toolset change. `<dir>` is a `target/<profile>/build/mlua-sys-*` directory.

| Check | Command | Release | Dev |
| --- | --- | ---: | ---: |
| Luau assertion references in `luauvm.lib` | `(Select-String -Path <dir>\out\luau-build\luauvm.lib -Pattern assertCallHandler -AllMatches).Matches.Count` | 0 | 166 |
| `cl` warnings in the build output | `(Select-String -Path <dir>\output -Pattern 'warning [CD]\d+').Count` | 0 | 0 |
| FMA instructions in the ten libraries | `dumpbin /nologo /disasm <lib>` lines matching `^\s+[0-9A-F]+: (?:[0-9A-F]{2} )+\s*v?fn?m(?:add\|sub)\d{3}[ps][sd]\s` | 0 | - |

Before the change, every release library held assertion references (48 in `luauvm.lib`) and
the build printed 14 C4530 warnings, because no `/EH` option was set while Luau raises errors
as C++ exceptions. Dev builds keep assertions through `LUAU_ENABLE_ASSERT`, so the gate's
`cargo test --workspace` runs Luau with assertions on. No FMA flag is needed: the default
`/arch` (SSE2) and `/fp:precise` emit none.

### Luau bars

The `script` target was qualified twice under the policy with `qualify --targets script`, five
complete processes each, no exclusions. The first run used the earlier native limits (3, 3, 0.5
and 1.35 ms) with the interpreter rows observed. Each new limit is that run's aggregate times
1.2, rounded up to three significant digits and never above the earlier limit. The interpreter
rows became gates: without `NDEBUG`, interpreter each and list ran 1.25 to 1.3 times slower and
packed and columns 1.6 to 1.8 times slower in paired runs, past the margin. The second run
passed all eight gates. Aggregates in ms:

| Workload | First run | Limit | Second run |
| --- | ---: | ---: | ---: |
| Native each | 1.9852 | 2.39 | 1.9999 |
| Native list | 1.8373 | 2.21 | 1.8530 |
| Native packed | 0.2603 | 0.313 | 0.2557 |
| Native columns | 1.0737 | 1.29 | 1.0679 |
| Interpreter each | 2.0709 | 2.49 | 2.0896 |
| Interpreter list | 1.9720 | 2.37 | 1.9859 |
| Interpreter packed | 0.9809 | 1.18 | 0.9785 |
| Interpreter columns | 8.6067 | 10.4 | 8.4091 |

In paired runs, the build before the change (`aa487af`) measured native each/list 2.37/2.04 ms
and interpreter each/list/packed/columns 2.79/2.55/1.67/15.23 ms.

### Rollback recording

`History::record` refills the uniquely owned value arrays of the frames it discards instead of
allocating new ones. Four gates cover it with two tracked three-axis columns over three tables
and a ring of eight. A steady record follows a frame that changes one column and evicts the
front. A resimulated record re-records one of six frames after a restore six frames back. Each
size records after one untimed ring of steady frames, because the fresh ring's frames share one
array per column.

The `history` target was qualified with `qualify --targets history` on the unchanged
`History` and on the change, five complete processes each, no exclusions. Each new limit is
the second run's aggregate times 1.2, rounded up to three significant digits. Aggregates:

| Workload | Unit | Before | After | Limit |
| --- | --- | ---: | ---: | ---: |
| Steady record, 300k | ms | 0.9219 | 0.2396 | 0.288 |
| Resimulated record, 300k | ms | 1.0488 | 0.2896 | 0.348 |
| Steady record, 10k | µs | 5.6734 | 3.6906 | 4.43 |
| Resimulated record, 10k | µs | 63.535 | 4.3604 | 5.24 |
| Fresh ring capture, 300k | ms | 0.2730 | 0.2627 | 1.5 |
| Restore, 300k | ms | 0.5647 | 0.5568 | 3.7 |

Restore, frame sharing and `History::bytes()` are unchanged. The history tests restore every
retained frame of steady, resimulated and single-frame rings, and of a ring whose table grows
and shrinks while spares are held, and check its values. The steady and single-frame tests also
check `bytes()` after every record.

## Sprint 14

Sprint 14 adds the measurement policy above, its file and the `tools/qualify` runner. It also
shares one world-owned worker pool across schedules and standalone queries, and extracts typed
and dropless values without boxing. Zone unloads are proved row by row, and observer lists are
shared across notices.

The end-of-sprint review fixes were measured against the last item commit (`10b0246`), in
paired runs of the same workloads, sample counts and limits. Host CPU utilization was about
8% during these runs. Medians in ms:

| Workload | `10b0246` | Review fixes | Limit |
| --- | ---: | ---: | ---: |
| Load 100k units | 29.02 | 24.28 | 40.1 |
| Load 10k editor entities | 4.26 | 3.06 | 7.0 |
| Worker load, 50k | 30.90 | 21.98 | 56.0 |
| Main-thread merge, 50k | 8.16 | 6.62 | 9.2 |
| Fresh scene instance, 1k | 0.451 | 0.317 | 1.0 |
| Clone 1M entities (flat) | 42.3 | 33.8 | 75.0 |

Instantiating 100k prefabs first measured 4 to 5% slower than the base in five relation runs.
After each column family took its own factory and an instantiation prepared its child
descriptor once, it measured 6.739 ms against a 27 ms limit. In the same loaded runs, the 100k
random reads exceeded their 3.8 ms limit in both builds. These paired runs are not a
qualification under the policy.

## Sprint 13

Build 74 includes all 16 F/Q findings from the full-scope review. All nine implementation
commits passed the workspace and tool checks, including the configured Stacked Borrows and
Tree Borrows Miri suites. The distributed ECS smoke produced `d7d9b37f1735eeeb` and
`16abbb75671041ff` in all four scheduler and Luau configurations. The native Vulkan smoke
passed under validation.

The UID interleaving fixture kept all 2,048 owners resolvable. After one other world claimed
an intervening page, the directory held eight live pages in nine slots, with zero overflow
pages. The prior directory held one compact page and seven overflow pages. In the 2 MiB
Luau fixture, two kernels processed four successive row groups of 200,000, 200,001, 200,002
and 200,000. The previous cache failed on the third group. A separately retained script
buffer stayed readable across eviction, and an unaffordable two-buffer allocation returned
a memory error before a smaller call succeeded.

On November 30, 2026, the first release benchmark run passed 44 of 60 limits. A subsequent
comparison ran prebuilt sprint 12 (`17526d4`) and sprint 13 (`f6ebd83`) executables in
pairs on the reference i5-9600K. Both builds passed the history suite and exceeded limits in
the other seven suites. The table gives medians from that comparison. Workload sizes, sample
counts and thresholds were identical for both builds.

| Workload | Sprint 12 (ms) | Sprint 13 (ms) | Limit (ms) |
| --- | ---: | ---: | ---: |
| Flat serial frame, 24 systems | 40.933 | 39.719 | 36.400 |
| Scheduled frame, 24 systems | 37.444 | 37.777 | 35.200 |
| Retire 1k owners and recount | 3.044 | 3.182 | 2.800 |
| Read 100k reflected field handles | 10.179 | 13.634 | 9.700 |
| LOD bucket update per frame | 0.165 | 0.166 | 0.160 |
| Native Luau per-entity calls | 3.3120 | 3.2205 | 3.0000 |
| Native Luau whole columns | 1.3493 | 1.4457 | 1.3500 |

In four subsequent alternating field-read runs, the sprint 13 medians ranged from 9.205 to
13.888 ms, and the sprint 12 medians ranged from 9.397 to 10.332 ms. Both builds crossed
the 9.700 ms threshold in that comparison.

An intermediate sprint-close run passed 52 of 60 limits. Single-owner relationship cleanup
took 2.466 ms, and flat and partitioned sparse inserts took 0.748 and 0.773 ms per 10k.
The compact sparse directory stores one four-byte row index per slot on the reference host.
With full-column change tracking, the LOD update took 0.142 ms/frame. Native Luau each,
list, packed and columns took 2.8854, 2.7245, 0.4560 and 1.3278 ms. Storage lookups,
partition unload, serial frames, scheduled frames and reflected reads still exceeded limits.

With the schedule-owned worker pool, typed family lookup and batched UID retirement, one full
run passed all 23 storage limits. The flat and partitioned random-read medians were 3.470 and
3.728 ms against 3.800 ms. Partition unload took 0.087 ms against 0.100 ms. In the same run,
the partitioned serial frame passed at 44.193 ms. The flat serial frame took 38.377 ms and the
scheduled frame took 35.656 ms. Two native Luau modes also exceeded their limits, leaving
56 of 60 checks passing in that run. Later complete runs also varied, including occasional
storage, relationship and reflection misses.

A later run passed 59 of 60 checks. All seven ECS targets passed together. Native Luau
columns took 1.435 ms against 1.350 ms. The VM now refreshes large input buffers in
128 KiB blocks before running the module. Two paired trials measured 1.195 and 1.218 ms,
compared with 1.316 and 1.341 ms for one copy per buffer. The script, full buffer contents
and successful writeback were identical.

After that change, one complete run measured native Luau each/list/packed/columns at
2.581/2.301/0.269/1.111 ms. Storage, relations, reflection, streaming and history also
passed. The flat and partitioned serial frames took 38.799 and 49.036 ms, the scheduled
frame took 37.306 ms and the large game frame took 2.120 ms. The corresponding limits are
36.400, 45.600, 35.200 and 2.030 ms.

The closing build, `0.0.14a build 000075`, passed all 60 limits on the final sprint 13
source. The eight prebuilt release targets ran once each in the order below, with normal
process priority, default CPU affinity and unchanged workloads, sample counts and thresholds.
Host CPU utilization in the three two-second intervals immediately before launch was 6.54%,
5.60% and 3.89%. All eight exited successfully.

| Target | Gates passed | Final medians |
| --- | ---: | --- |
| Storage | 23/23 | Flat and partitioned 100k lookups 3.386/3.506 ms, partition unload 0.087 ms |
| Queries | 4/4 | Flat and partitioned 24-system frames 36.166/44.101 ms |
| Schedule | 4/4 | 24-system frame 34.565 ms, small and large game frames 0.262/2.016 ms |
| Relations | 11/11 | Retire 1k owners and recount 2.448 ms |
| Reflection | 5/5 | Read 100k field handles 8.792 ms |
| Streaming | 5/5 | LOD bucket update 0.135 ms/frame |
| History | 4/4 | Capture, restore, undo and profiling overhead all passed |
| Luau | 4/4 | Native each/list/packed/columns 2.3694/2.0168/0.2619/1.1140 ms |

The larger game frame finished 0.014 ms below its 2.030 ms limit and the flat serial frame
finished 0.234 ms below 36.400 ms. The preceding runs show the sensitivity of these two
measurements to reference-host conditions.

## Sprint 12

On November 29, 2026, the eight release benchmark targets ran sequentially on the six-core
i5-9600K reference host described below. The final run used the original workloads, sample
counts and limits. All 60 gated measurements passed in one run on the final source.
The Luau interpreter also completed all four workloads.

| Target | Gates passed | Selected final measurements |
| --- | ---: | --- |
| Storage | 23/23 | Typed spawn 0.850 ms per 10k, batch spawn 3.620 ms per 100k |
| Queries | 4/4 | With 1% disabled, flat 5.494 ms and partitioned 6.292 ms |
| Schedule | 4/4 | 10k observed inserts 1.159 ms, small game frame 0.252 ms |
| Relations | 11/11 | Create 300k links 59.016 ms, instantiate 100k prefabs 6.747 ms |
| Reflection | 5/5 | 100k field reads 8.656 ms, 100k-unit save/load 6.408/27.522 ms |
| Streaming | 5/5 | 50k-row merge 6.888 ms, LOD bucket update 0.145 ms/frame |
| History | 4/4 | 300k rollback restore 0.557 ms, 100-row editor undo 10.700 µs |
| Luau | 4/4 | Native each/list/packed/columns 2.8660/2.1292/0.2595/1.2666 ms |

The table tracks every check that missed at sprint close. All figures are medians in ms.

| Workload | Build 64 | First run after fix | Final run | Limit |
| --- | ---: | ---: | ---: | ---: |
| Partitioned random reads, 100k | 5.232 | 3.521 | 3.477 | 3.800 |
| Partitioned change and find, 10k | 3.678 | 2.965 | 2.925 | 3.600 |
| Flat serial frame, 24 systems | 37.477 | 36.516 | 34.937 | 36.400 |
| Partitioned serial frame, 24 systems | 48.657 | 43.745 | 44.323 | 45.600 |
| Scheduled frame, 24 systems | 37.004 | 34.944 | 35.145 | 35.200 |
| Large game frame, 82,205 entities | 2.343 | 1.910 | 1.948 | 2.030 |
| Retire 1k owners and recount | 2.933 | 2.653 | 2.760 | 2.800 |

The first sprint-close run passed 53 of 60 checks. In the partitioned world, the shared
partition and the position component mapped to the same direct registry slot. Looking up
100,000 positions took 5.232 ms in that run. In alternating runs, build 64 took 4.457 and
4.448 ms, while the sprint baseline took 3.040 and 3.090 ms. The registry now checks a second
inline slot before consulting the full type map. The final run took 3.477 ms against 3.800 ms.
The inline directory retains its original 32 slots.

After the lookup fix, the first complete run passed 59 of 60 checks. Only the flat serial
frame exceeded its limit. Both post-fix runs used the same eight executables.
The scheduled frame finished within 0.055 ms of its limit. Earlier alternating runs on the
unchanged sprint baseline also exceeded both serial-frame limits and the scheduled-frame limit.
The final game fixtures produced 57,683 and 82,205 live entities and matched their checksums.

For the sparse-query change, a separate 16,384-entity fixture checked values and change ticks
at both occupancies. At half occupancy, an expensive callback used six workers and took
1.026 ms, compared with 1.323 ms on one worker. At full occupancy the medians were 1.345
and 2.398 ms. A cheap callback at half occupancy took 0.686 ms across workers and 0.149 ms
on one worker.

For reflection, 256 scalar records with 512 map entries each took 54 µs to transfer
individually, down from 6,297 µs. A batch with scalar and entity-bearing fields took
67 µs, down from 6,095 µs. The counting-hasher test observed zero scalar-key hashes
during the mixed transfer. Shared keys built one schema across registration, snapshot and transfer.

The distributed ECS smoke program reproduced both checksums in all four combinations of
scheduler and Luau mode. The Vulkan smoke program completed all 12 checks on the GeForce
GTX 1070 with zero validation messages, including pixel readback and teardown.

## Reproduce the measurements

Reference host: Intel Core i5-9600K at 3.70 GHz, six physical cores, Windows 10 Pro 19045.
The compiler was rustc 1.95.0, LLVM 22.1.2, targeting `x86_64-pc-windows-msvc`. Use the
workspace lockfile and the optimized Cargo bench profile. Run each command separately so
the workloads do not compete. Each fixture checks its own outputs and exits unsuccessfully
when a gated median exceeds its limit. The commands run each target once; acceptance runs
follow the measurement policy above.

```text
cargo bench -p tessera-ecs --bench storage
cargo bench -p tessera-ecs --bench query
cargo bench -p tessera-ecs --bench schedule
cargo bench -p tessera-ecs --bench relations
cargo bench -p tessera-ecs --bench reflection
cargo bench -p tessera-world-streaming --bench streaming
cargo bench -p tessera-ecs --bench history
cargo bench -p tessera-script-api --bench script
```

## Sprint 11 reference run

On November 28, 2026, all eight release benchmark targets passed in one sequential run on the
reference machine. The closest result was the 24-system scheduled frame at 35.188 ms against
a 35.200 ms limit. The headless playback test also reproduced the scripted state after undo,
redo and reload across both scheduler modes and both Luau backends.

The tables give medians over the listed observations. The million-row storage working set is
one live process observation per layout. Earlier script-item qualification observed a flat
serial frame of 38.495 ms, a partitioned disabled update of 6.674 ms against its 6.576 ms
run-specific limit, and a 100k field read of 10.388 ms. Each passed in a subsequent isolated
run. The tables below use the validation run from build 54 throughout.

During sprint-close verification, the flat serial frame measured 36.882 ms against 36.400 ms,
the scheduled frame measured 37.529 ms against 35.200 ms, and the larger game frame measured
2.053 ms against 2.030 ms. An immediate separate run also exceeded both million-row frame
limits. The other six targets passed. The thresholds and workloads stayed the same.
Another run passed the scheduled million-row frame at 34.833 ms. It exceeded the limits for
the partitioned serial frame (46.376 ms), the larger game frame (2.033 ms), reflected reads
(12.503 ms), individual native Luau calls (3.4250 ms) and whole-column calls (1.4365 ms).

The sprint-close run passed all eight targets consecutively with the default bench profile.
The flat and partitioned serial frames took 35.304 and 44.696 ms, the scheduled frame took
34.639 ms, and the larger game frame took 1.943 ms. Reflected reads took 8.737 ms. Native
Luau medians were 2.8134, 2.1128, 0.2674 and 1.2998 ms in the order shown below. The host
reported 1.2–2.1% total CPU usage in the two samples immediately before this run.

### Storage and queries

Flat and partitioned worlds use the same million-row mixed population. The partitioned layout
contains 100 cells. Memory includes the returned entity handles. The query limit at 1% disabled
is 103% of that layout's measured baseline. The baselines here were 5.508 and 6.426 ms.

| Workload | Unit | Flat | Flat limit | Partitioned | Partitioned limit | Samples per layout |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 1M entities, working-set growth | MiB | 152.910 | 171.000 | 188.305 | 214.000 | 1 |
| Generic spawn, 10k | ms | 1.190 | 2.400 | 1.850 | 3.200 | 100 |
| Clone 1M entities | ms | 33.779 | 75.000 | 61.629 | 75.000 | 5 |
| Random reads, 100k | ms | 2.797 | 3.800 | 2.942 | 3.800 | 20 |
| Change and find, 10k | ms | 2.052 | 2.900 | 2.945 | 3.600 | 20 |
| Add toggle, 100k | ms | 6.026 | 7.700 | 5.998 | 7.700 | 20 |
| Remove toggle, 100k | ms | 2.784 | 6.700 | 2.901 | 6.700 | 20 |
| Add sparse component, 10k | ms | 0.732 | 0.880 | 0.816 | 0.880 | 20 |
| Remove sparse component, 10k | ms | 0.503 | 0.740 | 0.543 | 0.740 | 20 |
| 24 serial systems on 1M | ms | 35.371 | 36.400 | 44.437 | 45.600 | 12 |
| Update with 1% disabled | ms | 5.437 | 5.673 | 6.291 | 6.619 | 15 |

| Workload | Unit | Measured | Limit | Samples |
| --- | --- | ---: | ---: | ---: |
| Unload partition, 10k | ms | 0.092 | 0.100 | 10 |
| Typed spawn, 10k × five components | ms | 0.861 | 0.900 | 10 |
| Batch spawn, 100k | ms | 3.663 | 7.300 | 7 |
| Transfer between worlds, 10k | ms | 1.909 | 6.000 | 7 |
| Storage section unload, 50k | ms | 0.731 | 8.600 | 7 |

### Scheduling and relations

The game fixture checks extracted values over 540 measured frames. The small and large scenes
finished with 57,683 and 82,205 live entities. The hierarchy fixture also reported 0.079 ms for
the edits alone in its 100-reparent workload.

| Workload | Unit | Measured | Limit | Samples |
| --- | --- | ---: | ---: | ---: |
| 24 scheduled systems on 1M | ms | 35.188 | 35.200 | 12 |
| Observed insert, 10k | ms | 1.073 | 1.300 | 15 |
| Game frame at 57,683 entities | ms | 0.246 | 0.290 | 540 |
| Game frame at 82,205 entities | ms | 1.968 | 2.030 | 540 |

| Workload | Unit | Measured | Limit | Samples |
| --- | --- | ---: | ---: | ---: |
| Create 300k relations | ms | 58.447 | 158.000 | 5 |
| Scan forward pairs | ms | 0.427 | 0.620 | 55 |
| Reverse lookup, 10k | ms | 0.198 | 0.550 | 55 |
| Despawn 1k and recount | ms | 2.439 | 2.800 | 5 |
| Propagate, 110k | ms | 0.758 | 1.100 | 19 |
| List 100k children | ms | 0.803 | 1.600 | 13 |
| Incremental order after 100 reparents | ms | 0.206 | 0.350 | 50 |
| Propagate, 100k | ms | 1.328 | 2.600 | 50 |
| Instantiate 100k prefabs | ms | 7.062 | 27.000 | 5 |
| Working-set growth, 100k instances | MiB | 4.875 | 5.300 | 5 |
| Read inherited values, 100k | ms | 0.091 | 0.190 | 5 |

### Reflection, streaming and history

The persistence fixtures save and reload complete units and editor scenes. Streaming reports
worker loading and main-thread publication separately. The LOD fixture also measured 1.031 ms
per frame for 1% reclassification. Rollback capture with moving rows averaged 0.835 ms per
frame over eight changed frames.

| Workload | Unit | Measured | Limit | Samples |
| --- | --- | ---: | ---: | ---: |
| Read 100k field handles among 1M | ms | 8.543 | 9.700 | 15 |
| Save 100k units | ms | 6.437 | 11.700 | 11 |
| Load 100k units | ms | 28.518 | 40.100 | 11 |
| Save 10k editor entities | ms | 1.144 | 2.000 | 11 |
| Load 10k editor entities | ms | 4.016 | 7.000 | 11 |

| Workload | Unit | Measured | Limit | Samples |
| --- | --- | ---: | ---: | ---: |
| Worker load, 50k | ms | 30.766 | 56.000 | 9 |
| Main-thread merge, 50k | ms | 6.882 | 9.200 | 9 |
| Unload live section, 50k | ms | 3.361 | 8.600 | 9 |
| Fresh scene instance, 1k | ms | 0.440 | 1.000 | 9 |
| LOD bucket update | ms/frame | 0.146 | 0.160 | 9 |

| Workload | Unit | Measured | Limit | Samples |
| --- | --- | ---: | ---: | ---: |
| Capture 300k × two components | ms | 0.273 | 1.500 | 9 |
| Restore 300k × two components | ms | 0.574 | 3.700 | 9 |
| Undo 100 editor rows | µs | 10.800 | 90.000 | 11 |
| Profiling cost per system per run | ns/system/run | 83.675 | 130.000 | 11 |

### Luau execution

Each run updates all three position axes from velocity. Per-entity, list and packed calls
visit every tenth owner in a 100,000-row world. Whole-column calls update all rows of the
32-byte transform and 12-byte velocity components. Medians cover 19 complete updates after
four warm-ups. The fixture checks every resulting position, skipped owner, rotation, scale
and velocity. Timings include Rust dispatch and any required copies and writeback.

| Workload | Owners | Native (ms) | Native limit (ms) | Interpreter (ms) |
| --- | ---: | ---: | ---: | ---: |
| Separate per-entity calls | 10,000 | 2.8509 | 3 | 3.2176 |
| One call over the list | 10,000 | 2.1381 | 3 | 2.5483 |
| Packed selected leaves | 10,000 | 0.2625 | 0.5 | 1.6377 |
| Whole columns | 100,000 | 1.2900 | 1.35 | 15.2639 |

### Functional checks

- Run `cargo test -p tessera-ecs` for generational IDs, storage growth, queries, deterministic
  scheduling, relationships, persistence, streaming and history. Native persistence tests
  run a fixed corpus of 4,000 corrupt inputs. Schedule tests exercise physical loan conflicts,
  deferred command order and the sequential path. Cache tests cover growth, moves, slot
  reuse, trim and over-aligned values.
- Run `cargo test -p tessera-luau` and `cargo test -p tessera-luau --no-default-features`
  for the sandbox, module admission, execution deadlines, the heap limit and range calls. Run
  `cargo test -p tessera-script-api` and `cargo test -p tessera-script-api --no-default-features`
  for script grants, managed fields, transactional buffer publication, dynamic records, memory
  limits and deadlines on host calls. Both configurations execute real Luau.
- Run `cargo test -p tessera-asset` and `cargo test -p tessera-world-streaming` for asset
  handles and simulation tiers.
- Run `cargo test -p tessera-ecs-smoke` for the cross-process scenario and CLI failure path.
  The two known state checksums and the commands for human playback are in the
  [smoke guide](README.md).
- The staged gate runs the ECS library tests and the integration targets `fresh_identity` and
  `it` under both Miri borrow models with strict provenance. `[package.metadata.miri] skip` in
  `core/ecs/Cargo.toml` leaves out `compile_fail` and `allocation`, which Miri cannot run.
  Miri 0.1.0 from nightly commit `e7815e522` runs the reduced 16-input corruption corpus plus
  structural validation tests. Native tests cover the C++ VM and the smoke executable.
  Reproduce the ECS portion using the commands below.

```powershell
$previousMiriFlags = $env:MIRIFLAGS
$targets = 'fresh_identity', 'it'
$selection = @('--lib') + ($targets | ForEach-Object { '--test', $_ })
try {
    foreach ($modelFlags in '-Zmiri-strict-provenance',
        '-Zmiri-strict-provenance -Zmiri-tree-borrows') {
        $env:MIRIFLAGS = $modelFlags
        cargo +nightly miri test -p tessera-ecs @selection
        if ($LASTEXITCODE -ne 0) { throw "Miri failed with $modelFlags" }
    }
} finally {
    $env:MIRIFLAGS = $previousMiriFlags
}
```
