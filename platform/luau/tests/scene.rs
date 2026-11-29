//! Exercise the public sandbox API against live worlds and persisted runtime declarations.
use tessera_ecs::{Value, World};
use tessera_luau::{Execution, Script, ScriptLimits};

/// Module used by each isolated VM in this suite.
const SOURCE: &str = include_str!("scene.luau");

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
fn module_and_call_limits_leave_the_vm_usable() {
    let limits = ScriptLimits {
        memory_bytes: 1 << 20,
        timeout: std::time::Duration::from_millis(20),
    };
    for mode in [Execution::Interpreter, Execution::NativeIfAvailable] {
        assert!(
            Script::new(
                "local n=0 for i=1,100000000 do n+=i end return {n}",
                mode,
                limits
            )
            .is_err()
        );
        let script = Script::new(SOURCE, mode, limits).unwrap();
        let mut w = World::new();
        let mut scene = script.scene(&w, &[]).unwrap();
        for name in ["time", "memory"] {
            assert!(script.call(name, &mut w, &mut scene).is_err(), "{name}");
            script.call("empty", &mut w, &mut scene).unwrap();
        }
    }
}
