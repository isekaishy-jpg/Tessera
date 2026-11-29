//! Writable byte grants participate in normal world tracking and publish after a successful call.
use bytemuck::{Pod, Zeroable};
use tessera_ecs::{Component, QueryState, Reflect, World};
use tessera_luau::{Execution, Field, Script, ScriptLimits};

#[repr(C)]
#[derive(Clone, Copy, Component, Reflect, Pod, Zeroable)]
struct Sample {
    prefix: u32,
    value: u32,
}
#[repr(transparent)]
#[derive(Clone, Copy, Component, Reflect, Pod, Zeroable)]
struct Delta(u32);
#[derive(Clone, Component)]
struct Group;

#[repr(transparent)]
#[derive(Clone, Copy, Reflect, Pod, Zeroable)]
struct Managed(u32);
impl Component for Managed {
    const MANAGED: bool = true;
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
    let tick = w.advance_tick();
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
    w.advance_tick();
    let last = w.changed_tick::<Sample>(a);
    q.each_slices(&mut w, |(rows, deltas)| {
        let mut invalid = [p.column_mut(rows), d.column(&deltas[..0])];
        assert!(add.columns(&mut invalid).is_err());
    })
    .unwrap();
    assert_eq!(w.changed_tick::<Sample>(a), last);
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
