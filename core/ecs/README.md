# Tessera ECS

`World` owns generational entities, stable `Uid`s, typed resources and component storage.
Handles and component IDs belong to the world that issued them. Resolve a UID to find the local
handle after a move or clone.

Use `World::spawn` for a typed tuple and `spawn_batch` for a homogeneous iterator.
`spawn_batch` consumes the whole input before it spawns, so an iterator that panics leaves the
world unchanged. A `DynamicBundle` owns one runtime-defined row. A `DynamicSpawner` reuses its
staging slots across many rows and accepts both typed keys and validated runtime records. Shared
values group rows with the same dense shape into separate tables. A `TableData<T>` belongs to
the table and stays there when an entity moves. Table compaction releases empty shapes and their
shared keys.

`Component::STORAGE` defaults to contiguous dense columns. Choose `Sparse` for frequent
membership changes or `Toggle` for a packed zero-sized tag without a destructor. A mutable
dereference of `Mut<T>` marks the row changed. Call `track_added` or `track_removed` to enroll a
type. Removal callbacks receive the old value after row and identity indices have been repaired.
Typed `remove` returns the value without boxing it. Retirement drops a value that has no
destructor and no removal hook in place, without boxing it. Removal logs and observers still see
the entity.

`clone_world` clones component values, table data and shared values using their Rust clone
implementations. Register snapshot-enabled resources with `insert_clone_resource`. A resource
without that policy makes `clone_world` return `CloneError::Unclonable`.
`Component::REMAP` describes entity fields in dense or auxiliary values and returns a
`reflect::Result`. Clones rebind live source handles. A transfer rebinds references among the
entities moved in that call and carries their UIDs across worlds. Removal callbacks apply to
logical removal and destruction.

Every remap runs on a private copy before anything is published. A failed clone remap returns
`CloneError::Remap`. A failed `move_to` remap returns `StorageError::Reflection`, and a failed or
unwinding one leaves both worlds unchanged. A failed merge remap fails `step`. A remap that makes
two keys of one map equal fails instead of dropping an entry. In `clone_world`, two shared values
that remap to one value also fail. A move or merge interns them into one shared key instead.

Replacing a component calls its removal hook with the previous value after the new value is
installed. Removal logs track membership loss. `World::counters` counts spawns, logical
despawns, archetype changes and outgoing transfers (both in `moves`), and table creations.
A cloned world starts its own counts with the tables it copied.

## Queries

Prepare `QueryState<Data, Filter>` once per world. Data can be an entity, a read or write
borrow, an optional read, `Has<T>`, a shared value, table data, or a tuple of up to eight terms.
`each` visits matching rows. `each_in` follows an input list, repeats included, skipping
foreign and stale handles. `each_slices` supplies contiguous matching ranges for dense terms.
Taking a mutable slice stamps every row in its range. A dense `SliceRef` or `SliceMut` reports
its `component()` and an opaque `origin()` naming its table rows. Terms of one callback share an
origin. Only queries issue these slices. `par_each` splits disjoint row chunks on the
world's worker threads and joins them before returning. Repeated calls reuse those threads.
Mutable sparse queries can split work whether the planner scans table rows or starts with
sparse membership. Each worker owns its values and change stamps. A standalone `QueryState`
visits mutable `Toggle` values serially because it uses one representative. The scheduler can
run systems with disjoint mutable toggle grants in parallel. The tag occupies zero data bytes
and each granted entity owns its change stamp.
Use `world.lookup::<T>()` for repeated component reads under a shared world borrow.

Use `With<T>`, `Without<T>`, `Changed<T>`, `Added<T>` and `Enabled<T>` as filters.
Filter tuples are conjunctions and `Or<(A, B)>` accepts either predicate. `IncludeDisabled`
includes disabled entities and prefab definitions. Each query tracks its own last completed
run. Advance the change tick between observation windows. Query access declarations describe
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

## Scheduling

Register ordinary functions with `Schedule::add(&mut world, name, function)`. Their parameters
declare component and resource access. `Query` supports row iteration, parallel iteration,
table slices and lookup by entity. `Res` and `ResMut` borrow typed resources. `Local` retains
private state and `FrameAlloc` lends scratch space for one invocation. `WorldRef` provides shared
world access. Register an immediate structural operation with `add_exclusive`.

`before` and `after` order named systems or sets. `in_set` adds members, including nested sets.
`run_if` evaluates a condition at its first applicable member each frame. `with_phases` installs
the standard phases. `when` and `unless` select runtime flags. `StateMachine` runs exit and enter
schedules on transitions. `FixedStep::advance` returns the capped step count and interpolation
fraction for elapsed wall time.

Exit actions see the previous `State<S>` and entry actions see the target. If either phase
returns an error or unwinds, `machine.pending(&world)` reports the target and `in_state` is
false until execution resumes. A new transition returns `PendingExit` or `PendingEntry`.
After reconciling any partial effects, call `machine.retry(&mut world)` to replay the pending
phase from its start. Retrying entry preserves the completed exit. Alternatively,
`machine.abort(&mut world)` restores the previous state without running schedules. Only the
original machine may retry. A replacement machine of the same state type may abort.

`run` advances the change tick and delivers events, then executes compatible functions in batches.
A batch observing `Changed` or `Added` advances the change tick again before its commands publish.
The reader sees later writes on its next successful run. Events still rotate once per outer frame.
Use `set_workers` to cap the threads a batch uses, the calling thread included, and `set_work`
to estimate work beyond the first query. A system's weight is the larger of the rows its first
query selects and its `set_work` estimate. Each batch admits one thread per 65,536 rows of each
system's weight, at least one per system, within the cap. The world owns the worker threads.
They start on demand and are reused across schedules, frames and standalone `par_each` calls.
Lowering the cap leaves extra threads idle. Dropping the world joins them.
`run_sequential` uses the same publication boundaries on one thread. A command-created handle
can be referenced immediately and becomes live during playback. Commands apply in system order
after the batch. An interruption drops pending payloads. Earlier published mutations persist.
Replacing the world during an exclusive function or deferred command ends the schedule with
`ScheduleError::ForeignWorld`. A dynamic spawner reacquires its shared groups in the new world
and accepts component keys resolved there.

`EventWriter<T>` emits to next frame's `EventReader<T>`. Each `RemovedComponents<T>` parameter
keeps its own cursor. Insert `Signals::default()` as a resource for deduplicated entity wakeups in
table and row order. Register `World::observe::<T>` for `On::Add`, `On::Set` or `On::Remove`.
Observers see published mutations. Nested notifications run in FIFO order. An observer
registered during dispatch receives later notices only. An operation stages observer events
until its old-value hooks finish. A hook failure discards its undelivered batch. A failing
observer or world replacement ends that dispatch and discards its remaining events. Already
committed mutations persist.

Retiring a relation source publishes one removal for its original forward component. For a
many-target source the old-value hook receives the complete list. Surviving neighbors receive
the final replacement or removal of their own forward components.

`set_profiling(true)` records each system's last and mean execution time and the time spent
applying deferred outputs. `SystemTiming::workers` is the threads lent to the system's last
measured run: its share of the batch's admission, or 1 for an exclusive function.

Run `cargo bench -p tessera-ecs --bench schedule` for the 24-system partitioned frame, 10,000
observed insertions, and two 600-frame gameplay simulations. The partitioned benchmark uses
row-parallel matrix and bounds updates. The optional `-- --serial-rows` keeps these loops on
each system's thread. Each game frame checks entity count and extracted state against an
independent sequential run. The `seeding` mode prints the threads admitted to its first
frame's query as `seeding.first_workers`.

| Scheduled workload | Median on the reference Windows machine | Limit |
| --- | ---: | ---: |
| 24 systems, 100 partitions, 1M entities | 35.052 ms | 35.2 ms |
| 10k observed insertions | 1.109 ms | 1.3 ms |
| Game frame, 2k NPCs, 57,683 final entities | 0.237 ms | 0.29 ms |
| Game frame, 20k NPCs, 82,205 final entities | 1.899 ms | 2.03 ms |

## Relationships and prefabs

Define a marker that implements `Relation`. By default each source can have several targets.
Set `EXCLUSIVE` for a single target, `SYMMETRIC` to maintain reciprocal links, or `CLEANUP` to
`Cleanup::DespawnSource` for ownership. The default cleanup removes links to destroyed targets.
`World::relate` and `unrelate` update both directions. Inspect outgoing links with `target`
or `targets`, and incoming sources with `related_to`. Queries can read `Target<R>` for an
exclusive edge and `Targets<R>` for a many-target list. A scheduled query's `get_uid` resolves
a stable target identity within that query's filters.

`ChildOf` owns the child and rejects cycles. Use `set_name` for a unique segment within its
parent's scope. `lookup_path("level/room/door")` resolves named segments from the root.
Reparenting checks the destination scope before moving the name. Clones preserve the hierarchy.
Moving a batch between worlds preserves internal edges and applies cleanup to sources left behind.

`Up<R, T>` reads the nearest ancestor carrying `T` along a directed exclusive relation.
`cascade_levels::<R>()` borrows parent-first levels in table and row order. Reparenting updates
the affected subtree. An order left unread past one pending edit per placed row is dropped and
rebuilt in full on the next request. `propagate::<R, Local, Global>` combines an entity's local
value with its direct parent's global value. It visits rows carrying both types and records each
write.

`spawn_prefab` creates a disabled definition. `instantiate` creates its instance tree.
Each effective child, including one inherited from a base, must also be a prefab definition.
`remove::<Prefab>` returns `None` while an instance or variant still uses that definition.
`InstanceOf` points from an instance or variant to its definition. `get_inherited::<T>`
resolves the nearest value and `get_mut_override::<T>` clones it on the first local write.
`Inherit<T>` resolves the shared base once per table during queries. Instances retain their
owned overrides if a definition is removed.

Run `cargo bench -p tessera-ecs --bench relations` for the graph, hierarchy and prefab workloads.
The 300k-edge build took 56.815 ms. Removing 1,000 targets and recounting the surviving pairs
took 2.537 ms. In the 100k-node forest, refreshing the order after 100 reparentings took
0.252 ms and propagating 3D transforms took 1.360 ms. The 100k-instance prefab added
4.797 MiB to the working set, including its caller's handles. Instantiation took 6.307 ms,
and reading the inherited values took 0.093 ms.

## Reflection and world files

Derive `Component` and `Reflect` on a cloneable component. Use `#[component(reflect)]` to
register its fields on first insertion, or call `world.reflect::<T>()` explicitly. Select a
storage policy with `#[component(storage = "sparse")]` or `"toggle"`. A stable wire name such
as `#[reflect(name = "game.Actor")]` survives Rust module renames. The same attribute on a
field or variant preserves its name across source edits. The `Reflect` derive, schemas and
codecs come from [`tessera-reflect`](../reflect/README.md); `tessera_ecs::reflect` re-exports
them beside the ECS's own `RegisterComponent` and `FieldHandle`.

Implicit field and enum variant names omit Rust's `r#` escape. Explicit
`#[reflect(name = "...")]` strings are used verbatim. Older saved schemas with an implicit
raw variant name still load. An exact declared variant name takes precedence during decoding.
Generic maps infer the key bounds needed for reflection, including in recursive types. For
custom type aliases, a type-level `#[reflect(bound = "K: tessera_ecs::Reflect + Ord")]`
replaces inferred field predicates. The type's declared where clause still applies.

A handwritten `Component` implementation can opt into the same enrollment by declaring
`const REFLECT: Option<reflect::RegisterComponent<Self>> = Some(reflect::RegisterComponent::AUTO);`
with `use tessera_ecs::reflect;`. The descriptor registers the component's own type in the
world receiving the value.

`world.path_handle(id, "stats.hp")` binds a checked path to the component in one world.
`read(entity, &handle)` borrows its current leaf. `write(entity, &handle, Value::F32(20.0))`
updates that leaf and records its change tick. Paths support tuple positions, array and list
indices, named enum payloads and map keys such as `inventory["gem"][1]`. Use an empty path
for a scalar or the active enum variant. A bracketed JSON string selects a literal wire name,
including punctuation, as in `["stats.hp"]` or `state["mode.fast"]["speed[0]"]`.
Handles survive row moves and storage compaction. `handle.path()` gives the canonical `text()`
and `inner_kind()`; `field`, `index`, `key` and `variant_field` compose a handle one step at a
time.

`read_value(entity, &handle)` returns the selected value, a leaf, struct, enum, collection or
option, as a `DynValue`, or `DynError::Unavailable` for a missing row, an empty option, an
inactive variant or a missing element. `assign_value(entity, &handle, &value)` replaces it in
one tracked write. Members the value leaves out take their declared defaults, else their missing
values (in a runtime record zero bytes, an empty string, no entity or the first variant). Every
entity in the value must be alive. A failure changes neither the component nor its change tick
nor the undo history. `field_info(&handle)` returns the `MemberInfo` of the nearest member on the
path. A script number (`DynValue::Number`) converts into an integer field only when it is integral
and at most 2^53 - 1 (`MAX_EXACT_INTEGER`).

Automatic entity remapping follows the registered schema. Scalar-only components keep the
single-row transfer cache eligible. Maps with scalar keys update entity-bearing values in place.
An explicit `Component::REMAP` still runs for its component, including scalar-only schemas.

`persist::<T>()` registers a typed component for saving and loading. Register singletons with
`persist_resource::<T>()` and custom relationships with `persist_relation::<R>()` in both
worlds. ChildOf, InstanceOf, names, disabled rows and prefab definitions round-trip
automatically.

Declare a runtime record with `reflect_dynamic(name, RuntimeSchema)` using the layout types in
`tessera_ecs::reflect`: scalars at explicit offsets, enums, and string and entity leaves held
in slots beside the fixed bytes (see [`tessera-reflect`](../reflect/README.md)). Choose sparse
membership with `reflect_dynamic_in(name, schema, Storage::Sparse)`. Dense records live in
contiguous columns, so a record without string or entity leaves allocates nothing per row.
`insert_record(entity, id, record)` attaches or replaces a `Record` checked against the layout,
and `get_record` borrows one; `DynamicBundle::push_record` and `DynamicSpawner::write_record`
stage one. A component registered with `register_dynamic` (no layout) takes a byte-only
`Record::from(bytes)`. Entity slots remap through clones, moves, merges and scene instancing as
entity fields do, and a dead entity in a slot fails a save. World files carry each
declaration, its storage policy and its rows: fixed bytes with padding zeroed, strings as UTF-8
and entities by stable identity.

Each reflected component keeps its annotations (docs, script names and flags; see
[`tessera-reflect`](../reflect/README.md)). `world.reflect::<T>()` refuses annotations that do
not fit the schema, such as a range on a text field. Declare a runtime record's annotations with
`reflect_dynamic_with(name, schema, storage, SchemaInfo)`, indexed by the nodes of
`RecordLayout::schema()`. A member's declared default (`MemberInfo::default_value`) is what it
takes when a value leaves it out; an entity member's may only be none. An unnamed root takes the
component name when that name is an ASCII identifier. Repeating a declaration with the same
layout and storage replaces its annotations and nothing else; `reflect_dynamic` and
`reflect_dynamic_in` keep them. World files carry no annotations, so a loaded runtime record has
none until it is declared again.

`redeclare_dynamic(name, schema, info, migrate)` gives a runtime record a new layout under the
same id and converts every copy of its rows (dense columns, the sparse store, undo and redo
images) by member name, as `ConvertPlan` does, returning its `ConvertReport`. A change of kind
that loses values is refused unless a `migrate` callback finishes each converted row. A
`migrate` error or panic, or a migrated row the new layout's `check` refuses, leaves the world
as it was. Converted rows are stamped at the current change tick; no observer runs. The record
keeps its storage policy. It is refused while an edit is open and for an unknown or opaque
name. Field handles compiled before go stale: `read` answers `None` and `write`,
`read_value` and `assign_value` answer `DynError::Stale`. `rebind(&handle)` binds the path
again, failing for a dropped member; Rust handles never go stale. A `DynamicBundle` or
`ComponentValue` holding a record of the earlier declaration is refused.

`retire_dynamic(name)` removes every value of a runtime record, forgets it in undo and redo
images and drops its declaration, so it is neither listed, resolved nor saved, then publishes
one `On::Remove` per removed value. A later `reflect_dynamic*` of the name, a load, merge or
move revives the same id with any layout under the storage policy it had.

Loads, `merge` and `move_to` convert a runtime record whose saved or source layout differs
from the live declaration: lossless differences silently, while a lossy change of kind
refuses. A load that would drop members, array elements or enum variants is refused, naming
the first eight dropped paths and counting the rest, unless `LoadOptions::drop_fields` is set;
a merge or move that would drop refuses.

`schema(id)`, `annotations(id)`, `runtime_schema(id)` and `is_runtime(id)` read one component and
answer `None` or `false` for an id of another world. `reflected()` lists every reflected component
by stable name in name order. `check_script_names()` reports each script name that two types
share, naming the Rust type paths or runtime components involved. The instantiations of one
generic type count as one type.

Value operations by id act on reflected Rust components of dense or sparse storage and on
runtime records, with the same change ticks, hooks, observers, removal logs and undo captures as
their typed twins. `has_id(entity, id)` answers for every storage, toggles and shared values
included. `get_id` borrows a Rust component as `&dyn Reflect`. `update_id(entity, id, f)` edits
it in place; when `f` returns `false`, nothing changes. `insert_value(entity, id, &value)` builds
a component or record from a `DynValue`. `remove_id` removes either kind. `clone_id` copies the
exact value into a `ComponentValue` (read it with `as_reflect` or `as_record`), which
`insert_id` pastes into any entity of the same world, as often as it is cloned.
`DynamicBundle::push_value` stages a value as `push` does. The errors come in this order:
`ForeignBundle`; `InvalidComponent` for an id of another world, a toggle, a shared value, an
unreflected type, or a record where the operation needs a Rust value; `ManagedComponent` for a
component only its world API changes (`is_managed(id)`, as for `Target<R>`); `DuplicateComponent`;
`MissingEntity`; `MissingComponent`; `Value` for a value that does not build, a dead entity in it
included.

`read_at(entity, &handle)` borrows the node a handle selects and `update_at` edits it in place.
`Reflect::count`, `keys`, `list_remove`, `map_remove` and `clear` work on that node.
`list_insert(entity, &handle, index, &value)` and `map_insert(entity, &handle, &key, &value)` add
an element or entry in one tracked write; an index past the list is `DynError::OutOfRange` and an
empty option on the path `DynError::Unavailable`. The added element, key and value must hold
only live entities; the collection's other entries are not checked. Map keys enumerate in
canonical order, entity keys by slot identity, then by world.

`reflect_resource::<T>()` reflects a resource type by its stable name and returns a
`ResourceId`; `persist_resource` reflects it too. `reflected_resource(name)`,
`reflected_resources()`, `resource_schema(id)` and `resource_annotations(id)` mirror the
component catalogue. `resource_handle(id, path)` binds a `ResourceHandle` for `read_resource`
and `write_resource`, and `get_resource` and `update_resource` reach the whole value. Resource
writes are untracked: resources have no change ticks and no undo.

`reflect_event::<T>()` reflects an event type and returns an `EventId`. `read_events(id)` lists
the current frame's events as `&dyn Reflect` in publication order. `send_event(id, &value)`
appends one to the pending frame, as an `EventWriter` publication, so readers see it after the
next frame boundary. A cloned world starts with empty channels. Components, resources and events
keep separate name namespaces.

`World::native_field::<T>(&handle)` returns the actual offset and width of a fixed native leaf.
`FieldHandle::kind()` reports its logical type. `Vec3`, `DVec3`, `Quat` and `WorldTransform`
come from [`tessera-math`](../math/README.md); `Vec3` and `Quat` are always plain data, so typed
buffer consumers such as the [script API](../../scene/script-api/README.md) can carry them.

A file starts `TSECS\0`, a family byte (1 world, 2 scene) and its format version, now 2.
Version 1 added option and `DVec3` values, version 2 runtime records with string, entity and
enum leaves. A build loads every version up to its own and names a newer version in its error.

`save()` returns bytes in UID order. `load(&bytes)` merges them into the destination and returns
the new handles in file order. The loader stages typed values and checks the complete graph
before publishing rows. Existing UIDs and root names must be distinct. References resolve to
their final handles, and observers see the complete import. Import replaces saved resources and
preserves unrelated values. A source reference must resolve inside the saved world.

Scene load and worker merge publish initial adds in imported row order. A symmetric edge that
changes a resident component also delivers one Add or Set for that resident, after the complete
graph and names are visible. A replacement hook receives the resident's pre-import value.

Fields and enum variants match by wire name throughout a nested value. Added fields use their
declared default (`#[reflect(default)]` or `#[reflect(default = path)]`), else their
`Reflect::missing` value. Numbers default to zero, strings, collections and options to empty,
quaternions and world transforms to identity. A derived enum defaults to its first variant with
defaulted fields. Entity fields require a saved reference. A saved value loads into an `Option`
field, and a saved option into a plain field, where an empty option takes that same default.
Fixed arrays keep their common prefix. Removed fields still undergo validation.

Run `cargo bench -p tessera-ecs --bench reflection` for random reads on the million-row mixed
world, 100k string-owning units and a 10k-row editor scene. The native persistence tests run
4,000 deterministic mutations of a real save and verify destination invariants on every load.

On the reference i5-9600K, 100k random field reads took 9.368 ms. Saving and loading the
100k units took 6.268 and 27.390 ms. The editor scene took 1.163 and 4.006 ms.

## Streaming scenes

`save_scene(&entities)` writes selected rows in UID order and records references to other
entities by UID. Register table-shared values with `persist_shared::<T>()`. Give each worker
the component and relation registrations needed by the scene. Use `load_with` and
`LoadOptions { keep_external: true, ..Default::default() }` to retain unresolved references
while decoding on the worker. `LoadOptions::fresh_uids` gives each instance its own identities.
When a referenced UID has become local, saving checks the resolved relationships and sibling
names together. Conflicting staged scenes return an error before a file is produced.
Full-world files from build 50 remain readable.

`main.merge_section(side, Partition(id))` consumes the worker world, preserves its material
keys and returns handles in source table and row order. Its resources stay world-local.
For frame-budgeted preparation, use `main.prepare_merge(side, Some(Partition(id)))`, call
`step(&main, row_budget)` until it returns `true`, then call `finish(&mut main)`. Each row
is visited once for reservation and once for remapping. The final exclusive call validates
the destination and publishes the rows, graph and names before dispatching observers.
Dropping the preparation cancels its reservations. `despawn_shared(&Shared(Partition(id)))`
unloads the section and applies ordinary relationship cleanup across its boundary. The section
unloads in bulk when no edit is open, its rows have no name, external edge, undo pin, sparse or
toggle membership, its dense columns have no removal hook, log or `On::Remove` observer, the
world registers only exclusive, non-prefab relations, and every edge touching the section
stays inside it.

Typed asset handles that save by path are in [`tessera-asset`](../../scene/asset/README.md).
Simulation tiers and the streaming benchmark (worker load, main-thread publication, section
unload, scene instancing and simulation cadence) are in
[`tessera-world-streaming`](../../scene/world-streaming/README.md).

## Rollback, editor undo and statistics

Use a `History` per simulation world. Enroll dense `Copy` components before recording the
first frame. The ring shares unchanged columns and row directories between retained frames.

```rust
let mut frames = History::new(8)?;
frames.track::<Position>(&mut world)?;
frames.track::<Velocity>(&mut world)?;
frames.record(&world, 30)?;
simulate(&mut world);
let restored = frames.restore(&mut world, 30)?;
```

`frames.track_id(&mut world, id)` enrolls a dense runtime record the same way. Restore writes each
selected value to the original entity at the current change tick. `restored.skipped` counts cells
lost to deletion or component removal, and record cells recorded before the record was redeclared
or retired. On a replay, recording a previous frame number replaces that frame and discards its
later branch. `frames.bytes()` reports the unique retained value and entity arrays. A record refills
the value arrays of the frames it discards, the evicted front and a replaced branch, when no
retained frame shares them, instead of allocating new ones. `bytes()` does not count these spares.
The ring and its spares hold at most the arrays of one frame more than a full ring.

For an editor command, call `world.begin_undo()?`, edit through the ordinary component,
reflection, query or structural APIs, then call `world.end_undo()?`. The return value is
the number of distinct entities touched. A writable grant captures the row's state once.
`cancel_undo` rolls back the open edit. `undo` and `redo` return `false` at the end of their
respective histories. An empty edit preserves redo. By default a world retains 64 edits.
`set_undo_capacity` bounds that history and `clear_undo` releases it. Deleted entities retain
their original runtime handles and UIDs while a step refers to them. A conflicting sibling
name or relationship causes undo to return an error before changing the world.

Editor steps cover entity components, names, shared groups and relationships. Resources,
table data and schedule timing belong to their respective world or schedule. For a transfer
between two editor worlds, open an edit on each world whose side of the move needs undo.
Use `world.clone_world()?` to enter Play with an independent world and edit history.

`world.stats()` reports live entities, physical tables, populated partitions and each
component's occupied rows, tables and logical bytes. Shared values count once per live key.
Sparse indices, toggle bitsets and a runtime record's string and entity slots count toward
occupied bytes. The estimate excludes spare capacity, heap allocations owned by user components
or by a record's strings, and allocator overhead.
`Schedule::set_profiling(true)` enables per-system timings and command playback timing.

Run `cargo bench -p tessera-ecs --bench history` for simulation rollback (a fresh ring and a
restore on 300,000 rows, steady and resimulated recording on 300,000 and 10,000 rows), undo in
a 10,000-entity editor scene and profiling on 24 systems.

## Storage benchmark

Run `cargo bench -p tessera-ecs --bench storage` on the reference Windows machine. Append
`-- --samples` for individual observations or select `-- flat`, `-- partitioned` or
`-- structural`. Each layout runs in a fresh process. The command checks medians against
the [published acceptance limits and reference
measurements](../../tests/ecs-smoke/QUALIFICATION.md).

The fixture creates 100 cells of 10,000 entities with five independently optional components.
Memory is the process working-set delta after spawn, including returned handles. Random access
uses freshly sampled live handles each round. The clone measurement uses the populated world
before any churn. The transfer measurement moves 10,000 string-owning units one at a time.
The 50,000-row unload measures storage teardown. The `tessera-world-streaming` `streaming`
fixture measures full-scene unload.
