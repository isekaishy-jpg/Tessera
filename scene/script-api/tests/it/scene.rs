//! Exercise the public sandbox API against live worlds and persisted runtime declarations.

use std::time::Duration;
use tessera_ecs::reflect::{DynValue, RuntimeField, RuntimeSchema, RuntimeType, SchemaInfo};
use tessera_ecs::{Component, Reflect, Value, World};
use tessera_luau::{Error, Execution, MAX_EXACT_INTEGER, Script, ScriptLimits};
use tessera_math::DVec3;
use tessera_script_api::SceneExt;

/// Module used by each isolated VM in this suite.
const SOURCE: &str = include_str!("scene.luau");

#[test]
fn each_stops_at_the_first_error_and_can_be_called_again() {
    let source = r#"
        local seen = {}
        return {
            visit = function()
                return function(row)
                    table.insert(seen, row)
                    if #seen == 2 then error("second row") end
                end
            end,
            verify = function()
                return function(rows)
                    assert(#seen == 5)
                    assert(seen[1] == rows[1] and seen[2] == rows[2])
                    for i = 1, 3 do assert(seen[2 + i] == rows[i]) end
                end
            end,
        }
    "#;
    for mode in [Execution::Interpreter, Execution::NativeIfAvailable] {
        let mut world = World::new();
        let rows = [(); 3].map(|()| world.spawn_empty());
        let script = Script::new(source, mode, ScriptLimits::default()).unwrap();
        let mut scene = script.scene(&world, &rows).unwrap();
        let error = script.each("visit", &mut world, &mut scene).unwrap_err();
        assert!(error.to_string().contains("second row"), "{error}");
        script.each("visit", &mut world, &mut scene).unwrap();
        script.call("verify", &mut world, &mut scene).unwrap();
    }
}

#[test]
fn declarations_and_revocable_grants_follow_generations_and_storage() {
    for mode in [Execution::Interpreter, Execution::NativeIfAvailable] {
        let mut w = World::new();
        let a = w.spawn_empty();
        let b = w.spawn_empty();
        let uid = w.uid(a).unwrap();
        let script = Script::new(SOURCE, mode, ScriptLimits::default()).unwrap();
        let mut scene = script.scene(&w, &[a, b]).unwrap();
        assert!(script.scene(&w, &[a, a]).is_err());
        w.begin_undo().unwrap();
        script.call("fields", &mut w, &mut scene).unwrap();
        assert_eq!(w.end_undo().unwrap(), 2);
        let id = w.reflected_component("Health").unwrap();
        let hp = w.path_handle(id, "hp").unwrap();
        assert_eq!(w.read(a, &hp), Some(Value::U32(42)));
        w.undo().unwrap();
        assert!(w.get_record(a, id).is_none());
        w.redo().unwrap();
        script.call("rejected", &mut w, &mut scene).unwrap();
        let sid = w.reflected_component("Shield").unwrap();
        let axis = w.path_handle(sid, "axis").unwrap();
        assert_eq!(w.read(a, &axis), Some(Value::Vec3([1., -2., 3.])));
        let mut other = World::new();
        other.load(&w.save().unwrap()).unwrap();
        let leaf = other
            .path_handle(other.reflected_component("Health").unwrap(), "max")
            .unwrap();
        assert_eq!(
            other.read(other.resolve(uid).unwrap(), &leaf),
            Some(Value::U64(MAX_EXACT_INTEGER))
        );
        let bonus = other
            .path_handle(leaf.component(), r#"["hp.bonus[1]"]"#)
            .unwrap();
        assert_eq!(
            other.read(other.resolve(uid).unwrap(), &bonus),
            Some(Value::U32(7))
        );
        assert!(script.call("empty", &mut other, &mut scene).is_err());
        let other_vm = Script::new(SOURCE, mode, ScriptLimits::default()).unwrap();
        assert!(other_vm.call("empty", &mut w, &mut scene).is_err());
        let mut next = script.scene(&w, &[b]).unwrap();
        script.call("stale", &mut w, &mut next).unwrap();
        assert!(w.despawn(a));
        let recycled = w.spawn_empty();
        script.call("reincarnation", &mut w, &mut scene).unwrap();
        assert!(w.get_record(recycled, id).is_none());
    }
}

#[test]
fn string_entity_and_enum_members_cross_both_ways() {
    for mode in [Execution::Interpreter, Execution::NativeIfAvailable] {
        let mut w = World::new();
        let rows = [w.spawn_empty(), w.spawn_empty()];
        let script = Script::new(SOURCE, mode, ScriptLimits::default()).unwrap();
        let mut scene = script.scene(&w, &rows).unwrap();
        script.call("members", &mut w, &mut scene).unwrap();
        let id = w.reflected_component("Tag").unwrap();
        let read = |e, path| w.read(e, &w.path_handle(id, path).unwrap());
        assert_eq!(read(rows[0], "label"), Some(Value::String("ranger")));
        assert_eq!(read(rows[0], "mode"), Some(Value::Enum("Run")));
        assert_eq!(read(rows[0], "owner"), Some(Value::None));
        assert_eq!(read(rows[1], "owner"), Some(Value::Entity(rows[0])));
    }
}

/// Binds `Stats.hp` in one invocation and uses the same field ID after a redeclaration.
const REDECLARED: &str = r#"
local hp
return {
    bind = function(api)
        hp = api.field("Stats", "hp")
        return function(rows) api.set(rows[1], hp, 5) end
    end,
    reuse = function(api)
        return function(rows)
            assert(api.get(rows[1], hp) == 5)
            api.set(rows[1], hp, 9)
            assert(api.field("Stats", "hp") == hp)
        end
    end,
}
"#;

#[test]
fn field_ids_follow_a_redeclared_record() {
    let stats = |kind, size| RuntimeSchema {
        size,
        align: size,
        root: RuntimeType::Struct(vec![RuntimeField {
            name: "hp".into(),
            offset: 0,
            kind,
        }]),
    };
    let mut w = World::new();
    let id = w
        .reflect_dynamic("Stats", stats(RuntimeType::U32, 4))
        .unwrap();
    let row = w.spawn_empty();
    w.insert_value(row, id, &DynValue::Struct(Vec::new()))
        .unwrap();
    let script = Script::new(REDECLARED, Execution::Interpreter, ScriptLimits::default()).unwrap();
    let mut scene = script.scene(&w, &[row]).unwrap();
    script.call("bind", &mut w, &mut scene).unwrap();
    let wide = stats(RuntimeType::U64, 8);
    w.redeclare_dynamic("Stats", wide, SchemaInfo::default(), None)
        .unwrap();
    script.call("reuse", &mut w, &mut scene).unwrap();
    let hp = w.path_handle(id, "hp").unwrap();
    assert_eq!(w.read(row, &hp), Some(Value::U64(9)));
}

/// A Rust component with an optional, a double-precision, two opaque and a wide member.
#[derive(Clone, Component, Reflect)]
#[reflect(name = "Beacon")]
struct Beacon {
    charge: Option<u32>,
    at: DVec3,
    #[reflect(opaque)]
    serial: u64,
    #[reflect(opaque)]
    small: u32,
    wide: u64,
}

/// Reads and writes `Beacon` members: `nil`, number triples, opaque values across integer types
/// and the bound error.
const VALUES: &str = r#"
return {
    values = function(api)
        local charge = api.field("Beacon", "charge")
        local at = api.field("Beacon", "at")
        local serial = api.field("Beacon", "serial")
        local small = api.field("Beacon", "small")
        local wide = api.field("Beacon", "wide")
        return function(rows)
            local a, b = rows[1], rows[2]
            assert(api.get(a, charge) == nil)
            api.set(a, charge, 4)
            assert(api.get(a, charge) == 4)
            api.set(b, charge, nil)
            local p = api.get(a, at)
            assert(p[1] == 1.5 and p[2] == -2 and p[3] == 1e12)
            api.set(a, at, {p[3], p[2], p[1]})
            assert(not pcall(api.set, a, at, {1, 2}))
            local s = api.get(a, serial)
            assert(type(s) == "userdata")
            assert(s == api.get(a, serial))
            assert(s ~= api.get(b, serial))
            assert(tostring(s) == "18446744073709551615")
            assert(not pcall(api.set, b, serial, 5))
            assert(api.get(a, small) == api.get(b, serial))
            assert(not pcall(api.set, a, small, s))
            api.set(b, small, api.get(b, serial))
            api.set(b, serial, s)
            local ok, err = pcall(api.get, a, wide)
            assert(not ok and string.find(tostring(err), "wide: integer above", 1, true))
            assert(api.get(b, wide) == 0)
        end
    end,
}
"#;

#[test]
fn options_doubles_and_opaque_integers_cross_both_ways() {
    for mode in [Execution::Interpreter, Execution::NativeIfAvailable] {
        let mut w = World::new();
        w.reflect::<Beacon>().unwrap();
        let a = w
            .spawn((Beacon {
                charge: None,
                at: DVec3::new(1.5, -2.0, 1e12),
                serial: u64::MAX,
                small: 1,
                wide: u64::MAX,
            },))
            .unwrap();
        let b = w
            .spawn((Beacon {
                charge: Some(9),
                at: DVec3::default(),
                serial: 1,
                small: 0,
                wide: 0,
            },))
            .unwrap();
        let script = Script::new(VALUES, mode, ScriptLimits::default()).unwrap();
        let mut scene = script.scene(&w, &[a, b]).unwrap();
        script.call("values", &mut w, &mut scene).unwrap();
        let (a, b) = (w.get::<Beacon>(a).unwrap(), w.get::<Beacon>(b).unwrap());
        assert_eq!((a.charge, b.charge), (Some(4), None));
        assert_eq!(a.at, DVec3::new(1e12, -2.0, 1.5));
        assert_eq!((a.small, b.small, b.serial), (1, 1, u64::MAX));
    }
}

#[test]
fn module_evaluation_times_out_and_memory_exhaustion_allows_vm_reuse() {
    for mode in [Execution::Interpreter, Execution::NativeIfAvailable] {
        let error = Script::new(
            "local n=0 for i=1,100000000 do n+=i end return {n}",
            mode,
            ScriptLimits {
                timeout: Duration::from_millis(20),
                ..Default::default()
            },
        )
        .err()
        .expect("long module evaluation must time out");
        assert!(error.to_string().contains("deadline"), "{error}");
        let script = Script::new(
            SOURCE,
            mode,
            ScriptLimits {
                memory_bytes: 1 << 20,
                timeout: Duration::from_secs(2),
            },
        )
        .unwrap();
        let mut w = World::new();
        let mut scene = script.scene(&w, &[]).unwrap();
        let error = script.call("memory", &mut w, &mut scene).unwrap_err();
        assert!(matches!(error, Error::MemoryError(_)), "{error}");
        script.call("empty", &mut w, &mut scene).unwrap();
    }
}
