# Tessera ECS

`World` owns generational entities, stable `Uid`s, typed resources and component storage.
Handles and component IDs belong to the world that issued them. Resolve a UID to find the local
handle after a move or clone.

Use `World::spawn` for a typed tuple and `spawn_batch` for a homogeneous iterator. A
`DynamicBundle` owns one runtime-defined row. A `DynamicSpawner` reuses its staging slots across
many rows and accepts both typed keys and validated opaque bytes. Shared values group rows with
the same dense shape into separate tables. A `TableData<T>` belongs to the table and stays there
when an entity moves. Table compaction releases empty shapes and their shared keys.

`Component::STORAGE` defaults to contiguous dense columns. Choose `Sparse` for frequent
membership changes or `Toggle` for a packed zero-sized tag without a destructor. A mutable
dereference of `Mut<T>` marks the row changed. Call `track_added` or `track_removed` to enroll a
type. Removal callbacks receive the old value after row and identity indices have been repaired.

`clone_world` clones component values, table data and shared values using their Rust clone
implementations. Register snapshot-enabled resources with `insert_clone_resource`.
`Component::REMAP` describes entity fields in dense or auxiliary values. Clones rebind live
source handles. A transfer rebinds references among the entities moved in that call and carries
their UIDs across worlds. Removal callbacks apply to logical removal and destruction.

Replacing a component calls its removal hook with the previous value after the new value is
installed. Removal logs track membership loss. `World::counters` counts spawns, logical
despawns, archetype changes and outgoing transfers (both in `moves`), and table creations.
A cloned world starts its own counts with the tables it copied.

## Queries

Prepare `QueryState<Data, Filter>` once per world. Data can be an entity, a read or write
borrow, an optional read, `Has<T>`, a shared value, table data, or a tuple of up to eight terms.
`each` visits matching rows. `each_in` follows an input list, repeats included, skipping
foreign and stale handles. `each_slices` supplies contiguous matching ranges for dense terms.
Taking a mutable slice stamps every row in its range. `par_each` splits disjoint row chunks and
joins the workers before returning. Writes to a singleton toggle representative run serially.
Use `world.lookup::<T>()` for repeated component reads under a shared world borrow.

Use `With<T>`, `Without<T>`, `Changed<T>`, `Added<T>` and `Enabled<T>` as filters.
Filter tuples are conjunctions and `Or<(A, B)>` accepts either predicate. `IncludeDisabled`
includes disabled entities and prefab definitions. Each query tracks its own last completed
run. Advance the world tick between observation windows. Query access declarations describe
logical conflicts. Simultaneous execution also requires physically disjoint storage borrows.

Run `cargo bench -p tessera-ecs --bench query` to check the serial and disabled workloads.
The same release fixture as the storage benchmark repeats eight query shapes three times
over one million entities and checks the aggregate against an independent calculation.
The table gives the median of five interleaved flat and partitioned rounds. The flat
24-pass medians ranged from 34.916 to 38.165 ms, with one round above the limit.
The partitioned medians ranged from 44.787 to 45.053 ms.

| Layout | 24 passes | Limit | Transform update, all rows | Transform update, 1% disabled |
| --- | ---: | ---: | ---: | ---: |
| Flat | 35.038 ms | 36.4 ms | 5.503 ms | 5.410 ms |
| Partitioned | 44.938 ms | 45.6 ms | 6.393 ms | 6.380 ms |

## Storage benchmark

Run `cargo bench -p tessera-ecs --bench storage` on the reference Windows machine. Append
`-- --samples` for individual observations or select `-- flat`, `-- partitioned` or
`-- structural`. Each layout runs in a fresh process. The command checks medians against
the [sprint 11 acceptance limits](../../design/stack/ecs-scope.md).

The fixture creates 100 cells of 10,000 entities with five independently optional components.
Memory is the process working-set delta after spawn, including returned handles. Random access
uses freshly sampled live handles each round. The clone measurement uses the populated world
before any churn. The transfer measurement moves 10,000 string-owning units one at a time.
The 50,000-row unload measures storage teardown. Sprint 11 assigns full-scene unload to streaming.

The following medians were measured on the six-core i5-9600K with Rust 1.95.0, x86-64 MSVC,
default optimized Cargo bench profile. Times are milliseconds except where labeled.

| Workload | Flat | Partitioned |
| --- | ---: | ---: |
| 1M working set, MiB | 152.72 | 188.32 |
| Generic spawn, 10k | 1.122 | 1.751 |
| Clone, 1M | 33.928 | 61.622 |
| Random reads, 100k | 3.247 | 2.939 |
| Change and find, 10k | 2.100 | 2.863 |
| Toggle add / remove, 100k | 4.609 / 2.538 | 5.061 / 2.606 |
| Sparse add / remove, 10k | 0.715 / 0.530 | 0.751 / 0.558 |
| Unload one cell | — | 0.092 |

Typed five-component spawn took 0.837 ms for 10k. Batch spawn took 3.429 ms for 100k.
Transferring 10k units took 1.815 ms. Unloading a 50k storage section took 0.745 ms.
