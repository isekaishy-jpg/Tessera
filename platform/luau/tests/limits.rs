//! Bound the test process independently of the VM's cooperative deadline.

use bytemuck::{Pod, Zeroable};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use tessera_ecs::{Component, QueryState, Reflect, World};
use tessera_luau::{Execution, Field, MAX_SOURCE_BYTES, Script, ScriptLimits};

/// A writable kernel grant with an observable publication tick.
#[repr(transparent)]
#[derive(Clone, Copy, Component, Reflect, Pod, Zeroable)]
struct Score(u32);

/// Finite scalar and bulk work using the ordinary error-handling surface.
const WORK: &str = r#"
--!native
local function sum()
    local total = 0
    for i = 1, 500000000 do total += i end
    return total
end
local completed = 0
local function healthy()
    assert(completed == 0)
    local ok, a, b, c = pcall(function() return 2, nil, 3 end)
    assert(ok and a == 2 and b == nil and c == 3)
    local token = {}
    local caught, result = xpcall(function() error(token) end, function(e) return e end)
    assert(not caught and result == token)
    assert(require == nil and loadstring == nil and coroutine == nil and debug == nil)
end
return {
    rows = function() return function() pcall(sum) completed += 1 end end,
    one = function() return function() xpcall(sum, tostring) completed += 1 end end,
    batch = function(views)
        buffer.writeu32(views[1].data, 0, 9)
        sum()
        completed += 1
    end,
    healthy = function() return healthy end,
}
"#;

#[test]
fn protected_deadlines_return_control_and_allow_vm_reuse() {
    const CHILD: &str = "TESSERA_LUAU_DEADLINE_CHILD";

    if std::env::var_os(CHILD).is_none() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "protected_deadlines_return_control_and_allow_vm_reuse",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .spawn()
            .unwrap();
        let stop = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "{status}");
                return;
            }
            if Instant::now() >= stop {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("host did not regain control before the supervisor deadline");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    for execution in [Execution::Interpreter, Execution::NativeIfAvailable] {
        let limits = ScriptLimits {
            timeout: Duration::from_millis(40),
            ..Default::default()
        };
        let script = Script::new(WORK, execution, limits).unwrap();
        let mut world = World::new();
        let id = world.reflect::<Score>().unwrap();
        let field = Field::<Score>::new(&world, &world.path_handle(id, "0").unwrap()).unwrap();
        let row = world.spawn((Score(7),)).unwrap();
        let mut scene = script.scene(&world, &[row]).unwrap();
        let err = script.call("rows", &mut world, &mut scene).unwrap_err();
        assert!(err.to_string().contains("deadline"), "{err}");
        let err = script.each("one", &mut world, &mut scene).unwrap_err();
        assert!(err.to_string().contains("deadline"), "{err}");
        let mut batch = script.kernel("batch", &world).unwrap();
        let before = world.changed_tick::<Score>(row);
        world.advance_tick();
        let err = batch
            .packed(&mut world, &scene, &[field.output().unwrap()])
            .unwrap_err();
        assert!(err.to_string().contains("deadline"), "{err}");
        let mut query = QueryState::<&mut Score>::new(&mut world).unwrap();
        query
            .each_slices(&mut world, |scores| {
                let err = batch.columns(&mut [field.column_mut(scores)]).unwrap_err();
                assert!(err.to_string().contains("deadline"), "{err}");
            })
            .unwrap();
        assert_eq!(world.get::<Score>(row).unwrap().0, 7);
        assert_eq!(world.changed_tick::<Score>(row), before);
        script.call("healthy", &mut world, &mut scene).unwrap();
    }
}

#[test]
fn table_expressions_and_module_blocks_share_the_constructor() {
    for source in ["{}", "table.clone({})", "local m = {} return m"] {
        assert!(Script::new(source, Execution::Interpreter, ScriptLimits::default()).is_ok());
    }
}

#[test]
fn source_admission_checks_both_text_limits_before_compilation() {
    for memory_bytes in [1 << 19, 4 << 20] {
        let limits = ScriptLimits {
            memory_bytes,
            ..Default::default()
        };
        let size = memory_bytes.min(MAX_SOURCE_BYTES);
        let source = format!("return {{}}{}", " ".repeat(size - 9));
        assert!(Script::new(&source, Execution::Interpreter, limits).is_ok());
        let error = Script::new(&(source + " "), Execution::Interpreter, limits)
            .err()
            .unwrap();
        assert!(error.to_string().contains("oversized source"));
    }
}
