//! Exercise the public sandbox API against live worlds and persisted runtime declarations.
use tessera_ecs::{Value, World};
use tessera_luau::{Execution, Script, ScriptLimits};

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
        assert!(w.get_bytes(a, id).is_none());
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
            Some(Value::U64(u64::MAX))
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
        assert!(w.get_bytes(recycled, id).is_none());
    }
}

#[test]
fn module_evaluation_times_out_and_memory_exhaustion_allows_vm_reuse() {
    for mode in [Execution::Interpreter, Execution::NativeIfAvailable] {
        let error = Script::new(
            "local n=0 for i=1,100000000 do n+=i end return {n}",
            mode,
            ScriptLimits {
                timeout: std::time::Duration::from_millis(20),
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
                timeout: std::time::Duration::from_secs(2),
            },
        )
        .unwrap();
        let mut w = World::new();
        let mut scene = script.scene(&w, &[]).unwrap();
        let error = script.call("memory", &mut w, &mut scene).unwrap_err();
        assert!(
            matches!(error, tessera_luau::Error::MemoryError(_)),
            "{error}"
        );
        script.call("empty", &mut w, &mut scene).unwrap();
    }
}
