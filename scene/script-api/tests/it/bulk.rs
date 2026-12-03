//! Writable byte grants participate in normal world tracking and publish after a successful call.

use tessera_ecs::{Component, QueryState, Reflect, World};
use tessera_luau::{Error, Execution, Script, ScriptLimits};
use tessera_math::bytemuck::{Pod, Zeroable};
use tessera_script_api::{Field, SceneExt};

#[repr(C)]
#[derive(Clone, Copy, Component, Reflect, Pod, Zeroable)]
#[bytemuck(crate = "tessera_math::bytemuck")]
struct Sample {
    prefix: u32,
    value: u32,
}

#[repr(transparent)]
#[derive(Clone, Copy, Component, Reflect, Pod, Zeroable)]
#[bytemuck(crate = "tessera_math::bytemuck")]
struct Delta(u32);

#[derive(Clone, Component)]
struct Group;

#[repr(transparent)]
#[derive(Clone, Copy, Reflect, Pod, Zeroable)]
#[bytemuck(crate = "tessera_math::bytemuck")]
struct Managed(u32);

impl Component for Managed {
    const MANAGED: bool = true;
}

#[test]
fn frame_admission_reclaims_across_kernels_and_preserves_script_owned_buffers() {
    let module = r#"
        local prior
        return {
            keep = function(v, n)
                local data = v[1].data
                assert(buffer.len(data) == 4*n)
                if not prior then prior = data end
            end,
            check = function(v, n)
                assert(buffer.len(v[1].data) == 4*n and v[1].data ~= prior)
                assert(buffer.len(prior) == 800000 and buffer.readu32(prior, 0) == 7)
            end,
        }
    "#;
    let mut w = World::new();
    let id = w.reflect::<Delta>().unwrap();
    let field = Field::<Delta>::new(&w, &w.path_handle(id, "0").unwrap()).unwrap();
    let script = Script::new(
        module,
        Execution::Interpreter,
        ScriptLimits {
            memory_bytes: 2 << 20,
            ..Default::default()
        },
    )
    .unwrap();
    let mut keep = script.kernel("keep", &w).unwrap();
    let mut check = script.kernel("check", &w).unwrap();
    let rows = vec![Delta(7); 200_004];
    keep.buffers(&mut [field.detached(&rows[..200_000])])
        .unwrap();
    for n in [200_000, 200_001, 200_002, 200_003, 200_004] {
        check.buffers(&mut [field.detached(&rows[..n])]).unwrap();
    }
    // Either buffer fits alongside the retained alias, but the two together cannot.
    let slice = &rows[..170_000];
    let error = check
        .buffers(&mut [field.detached(slice), field.detached(slice)])
        .unwrap_err();
    assert!(matches!(error, Error::MemoryError(_)), "{error}");
    check.buffers(&mut [field.detached(&rows[..1])]).unwrap();
}

#[test]
fn five_small_shapes_reuse_their_exact_frames() {
    let module = r#"
        local seen = {}
        return { run = function(v,n)
            assert(buffer.len(v[1].data) == 4*n)
            if seen[n] then assert(seen[n] == v) end
            seen[n] = v
        end }
    "#;
    let mut w = World::new();
    let id = w.reflect::<Delta>().unwrap();
    let field = Field::<Delta>::new(&w, &w.path_handle(id, "0").unwrap()).unwrap();
    let script = Script::new(module, Execution::Interpreter, ScriptLimits::default()).unwrap();
    let mut kernel = script.kernel("run", &w).unwrap();
    let rows = [Delta(3); 5];
    for n in (1..=5).cycle().take(10) {
        kernel.buffers(&mut [field.detached(&rows[..n])]).unwrap();
    }
}

#[test]
fn rejected_selection_preserves_retained_buffers_and_world_ownership() {
    let mut world = World::new();
    let managed = world.reflect::<Managed>().unwrap();
    let layout = Field::<Managed>::new(&world, &world.path_handle(managed, "0").unwrap()).unwrap();
    assert!(layout.output().is_err());
    let p = world.reflect::<Sample>().unwrap();
    let d = world.reflect::<Delta>().unwrap();
    let p = Field::<Sample>::new(&world, &world.path_handle(p, "value").unwrap()).unwrap();
    let d = Field::<Delta>::new(&world, &world.path_handle(d, "0").unwrap()).unwrap();
    let a = world
        .spawn((
            Sample {
                prefix: 0,
                value: 7,
            },
            Delta(4),
        ))
        .unwrap();
    let b = world
        .spawn((Sample {
            prefix: 0,
            value: 99,
        },))
        .unwrap();
    let module = r#"
        local prior
        return {
            keep = function(views) prior = views[1].data end,
            check = function() return function() assert(buffer.readu32(prior,0) == 7) end end,
        }
    "#;
    let s = Script::new(module, Execution::Interpreter, ScriptLimits::default()).unwrap();
    let mut valid = s.scene(&world, &[a]).unwrap();
    let invalid = s.scene(&world, &[b]).unwrap();
    let mut kernel = s.kernel("keep", &world).unwrap();
    let fields = [p.input(), d.input()];
    kernel.packed(&mut world, &valid, &fields).unwrap();
    assert!(kernel.packed(&mut world, &invalid, &fields).is_err());
    s.call("check", &mut world, &mut valid).unwrap();
}

/// Same kernel serves a packed leaf or a whole component at a nonzero offset.
const MODULE: &str = r#"
local function add(v,n)
    local dst, src = v[1],v[2]
    assert(buffer.len(dst.data) == n*dst.stride)
    for i=0,n-1 do
        local p = dst.offset+i*dst.stride
        local d = src.offset+i*src.stride
        buffer.writeu32(dst.data,p,buffer.readu32(dst.data,p)+buffer.readu32(src.data,d))
        buffer.writeu32(src.data,d,999)
    end
end
return {add=add, fail=function(v,n) add(v,n) error("rollback") end}
"#;

/// Keeps the buffers of one successful call, then checks that no later call refreshed them.
const INSPECT: &str = r#"
local copies = {}
return {
    keep = function(v, n)
        for i = 1, #v do copies[i] = {data = v[i].data, bytes = buffer.tostring(v[i].data)} end
    end,
    check = function() return function()
        assert(#copies == 2)
        for _, copy in copies do assert(buffer.tostring(copy.data) == copy.bytes) end
    end end,
}
"#;

#[test]
fn detached_buffers_write_back_on_success_without_stamping() {
    let module = r#"
        local function bump(v, n)
            local data = v[1].data
            for i = 0, n - 1 do buffer.writeu32(data, 4*i, buffer.readu32(data, 4*i) + 1) end
        end
        return {bump = bump, fail = function(v, n) bump(v, n) error("rollback") end}
    "#;
    let mut w = World::new();
    let id = w.reflect::<Delta>().unwrap();
    let field = Field::<Delta>::new(&w, &w.path_handle(id, "0").unwrap()).unwrap();
    let row = w.spawn((Delta(9),)).unwrap();
    let script = Script::new(module, Execution::Interpreter, ScriptLimits::default()).unwrap();
    let mut bump = script.kernel("bump", &w).unwrap();
    let mut fail = script.kernel("fail", &w).unwrap();
    let before = w.changed_tick::<Delta>(row);
    w.advance_change_tick();
    let mut values = [Delta(1), Delta(2)];
    bump.buffers(&mut [field.detached_mut(&mut values)])
        .unwrap();
    assert_eq!(values.map(|v| v.0), [2, 3]);
    assert!(
        fail.buffers(&mut [field.detached_mut(&mut values)])
            .is_err()
    );
    bump.buffers(&mut [field.detached(&values)]).unwrap();
    assert_eq!(values.map(|v| v.0), [2, 3]);
    assert_eq!(w.changed_tick::<Delta>(row), before);
    assert_eq!(w.get::<Delta>(row).unwrap().0, 9);
    let error = bump
        .buffers(&mut [field.detached(&values), field.detached(&values[..1])])
        .unwrap_err();
    assert!(
        error.to_string().contains("mismatched row counts"),
        "{error}"
    );
    let mut other = World::new();
    let id = other.reflect::<Delta>().unwrap();
    let foreign = Field::<Delta>::new(&other, &other.path_handle(id, "0").unwrap()).unwrap();
    let error = bump.buffers(&mut [foreign.detached(&values)]).unwrap_err();
    assert!(error.to_string().contains("foreign buffer"), "{error}");
}

#[test]
fn whole_and_packed_calls_validate_and_track_their_exact_grants() {
    let mut w = World::new();
    let (p, d) = (
        w.reflect::<Sample>().unwrap(),
        w.reflect::<Delta>().unwrap(),
    );
    let p = Field::<Sample>::new(&w, &w.path_handle(p, "value").unwrap()).unwrap();
    let d = Field::<Delta>::new(&w, &w.path_handle(d, "0").unwrap()).unwrap();
    let make = || Sample {
        prefix: 789,
        value: 10,
    };
    let a = w.spawn((make(), Delta(3))).unwrap();
    let b = w.spawn((make(), Delta(5), Group)).unwrap();
    let c = w.spawn((make(), Delta(7))).unwrap();
    let s = Script::new(
        MODULE,
        Execution::NativeIfAvailable,
        ScriptLimits::default(),
    )
    .unwrap();
    let scene = s.scene(&w, &[c, a]).unwrap();
    let empty = s.scene(&w, &[]).unwrap();
    let fields = [p.output().unwrap(), d.input()];
    let mut add = s.kernel("add", &w).unwrap();
    let mut fail = s.kernel("fail", &w).unwrap();
    let original = w.changed_tick::<Sample>(a);
    let tick = w.advance_change_tick();
    assert!(fail.packed(&mut w, &scene, &fields).is_err());
    assert!(
        add.packed(&mut w, &scene, &[p.output().unwrap(), p.output().unwrap()])
            .is_err()
    );
    assert_eq!(w.changed_tick::<Sample>(a), original);
    add.packed(&mut w, &empty, &fields).unwrap();
    w.begin_undo().unwrap();
    add.packed(&mut w, &scene, &fields).unwrap();
    assert_eq!(w.end_undo().unwrap(), 2);
    assert_eq!(w.changed_tick::<Sample>(a), Some(tick));
    assert_eq!(w.get::<Sample>(c).unwrap().value, 17);
    assert_eq!(w.get::<Sample>(b).unwrap().value, 10);
    assert_eq!(w.get::<Delta>(c).unwrap().0, 7);
    assert!(w.undo().unwrap());
    assert_eq!(w.get::<Sample>(a).unwrap().value, 10);
    assert!(w.redo().unwrap());
    let mut q = QueryState::<(&mut Sample, &Delta)>::new(&mut w).unwrap();
    // Mixed-provenance grants fail before any frame refresh or stamp. The inspecting script
    // caches the frame these grants would reuse and keeps its bytes for comparison.
    let inspect = Script::new(INSPECT, Execution::Interpreter, ScriptLimits::default()).unwrap();
    let mut keep = inspect.kernel("keep", &w).unwrap();
    let mut other = World::new();
    let id = other.reflect::<Delta>().unwrap();
    let foreign = Field::<Delta>::new(&other, &other.path_handle(id, "0").unwrap()).unwrap();
    other.spawn_batch([(Delta(100),), (Delta(200),)]).unwrap();
    let mut elsewhere = QueryState::<&Delta>::new(&mut other).unwrap();
    q.each_slices(&mut w, |(rows, deltas)| {
        if rows.len() == 2 {
            keep.columns(&mut [p.column_mut(rows), d.column(deltas)])
                .unwrap();
        }
    })
    .unwrap();
    w.advance_change_tick();
    let ticks = [a, b, c].map(|e| w.changed_tick::<Sample>(e));
    for (field, error) in [(d, "another component"), (foreign, "foreign column")] {
        q.each_slices(&mut w, |(rows, _)| {
            if rows.len() != 2 {
                return;
            }
            let mut rows = Some(rows);
            elsewhere
                .each_slices(&mut other, |deltas| {
                    let mut mixed = [p.column_mut(rows.take().unwrap()), field.column(deltas)];
                    let message = keep.columns(&mut mixed).unwrap_err().to_string();
                    assert!(message.contains(error), "{message}");
                })
                .unwrap();
        })
        .unwrap();
    }
    assert_eq!([a, b, c].map(|e| w.changed_tick::<Sample>(e)), ticks);
    let mut probe = inspect.scene(&w, &[c]).unwrap();
    inspect.call("check", &mut w, &mut probe).unwrap();
    let mut groups = 0;
    q.each_slices(&mut w, |(rows, deltas)| {
        let mut columns = [p.column_mut(rows), d.column(deltas)];
        assert!(fail.columns(&mut columns).is_err());
        add.columns(&mut columns).unwrap();
        groups += 1;
    })
    .unwrap();
    assert_eq!(groups, 2);
    for (e, n) in [(a, 16), (b, 15), (c, 24)] {
        let row = w.get::<Sample>(e).unwrap();
        assert_eq!((row.prefix, row.value), (789, n));
    }
    assert!(w.despawn(a));
    assert!(add.packed(&mut w, &scene, &fields).is_err());
    assert_eq!(w.get::<Sample>(c).unwrap().value, 24);
    let replacement = w.spawn((make(), Delta(11))).unwrap();
    let refreshed = s.scene(&w, &[replacement]).unwrap();
    add.packed(&mut w, &refreshed, &fields).unwrap();
    assert_eq!(w.get::<Sample>(replacement).unwrap().value, 21);
    assert_eq!(w.get::<Sample>(c).unwrap().value, 24);
    let foreign = World::new();
    assert!(
        s.kernel("add", &foreign)
            .unwrap()
            .packed(&mut w, &scene, &fields)
            .is_err()
    );
}
