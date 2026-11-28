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
