//! Measure complete host-to-VM updates and validate every owner's resulting transform.

#![forbid(unsafe_code)]

use std::process::ExitCode;
use std::time::Instant;
use tessera_bench::{ms, report};
use tessera_ecs::{Component, Entity, Quat, QueryState, Reflect, Vec3, World};
use tessera_luau::{Execution, Script, ScriptLimits};
use tessera_math::bytemuck::{Pod, Zeroable};
use tessera_script_api::{Field, SceneExt};

/// Timed passes per workload.
const PASSES: usize = 23;

/// Each workload with its native and interpreter limits in ms: the policy aggregate times 1.2,
/// rounded up to three significant digits (tests/ecs-smoke/QUALIFICATION.md, "Sprint 15").
const WORKLOADS: [(&str, f64, f64); 4] = [
    ("each", 2.39, 2.49),
    ("list", 2.21, 2.37),
    ("packed", 0.313, 1.18),
    ("columns", 1.29, 10.4),
];

/// Thirty-two byte pose used in both selected-row and whole-column workloads.
#[repr(C)]
#[derive(Clone, Copy, Component, Reflect, Pod, Zeroable)]
#[bytemuck(crate = "tessera_math::bytemuck")]
#[reflect(name = "Transform")]
struct Transform {
    /// Position updated by every kernel.
    translation: Vec3,
    /// Rotation must be preserved by all paths.
    rotation: Quat,
    /// Scale must be preserved by all paths.
    scale: f32,
}

/// Twelve byte velocity column.
#[repr(C)]
#[derive(Clone, Copy, Component, Reflect, Pod, Zeroable)]
#[bytemuck(crate = "tessera_math::bytemuck")]
#[reflect(name = "Velocity")]
struct Velocity {
    /// Three independent linear velocities.
    linear: Vec3,
}

/// Initial values with signs and row-dependent values on every axis.
fn pair(i: usize) -> (Transform, Velocity) {
    let n = i as f32;
    (
        Transform {
            translation: Vec3::new(n * 0.002, 400. - n * 0.001, -17.),
            rotation: Quat::IDENTITY,
            scale: 1.5,
        },
        Velocity {
            linear: Vec3::new((i % 47) as f32 - 12., 5., -3.),
        },
    )
}

/// Verify every selected owner, every skipped owner and the unedited bytes of each component.
fn verify(world: &World, rows: &[Entity], mode: &str, passes: usize) {
    for (i, &e) in rows.iter().enumerate() {
        let (start, v) = pair(i);
        let mut expected = start.translation.to_array();
        if i.is_multiple_of(10) || mode == "columns" {
            for _ in 0..passes {
                for (x, speed) in expected.iter_mut().zip(v.linear.to_array()) {
                    *x = if matches!(mode, "list" | "each") {
                        *x + speed * 0.016f32
                    } else {
                        (f64::from(*x) + f64::from(speed) * 0.016) as f32
                    };
                }
            }
        }
        let out = world.get::<Transform>(e).unwrap();
        assert_eq!(out.translation.to_array(), expected, "{mode} row {i}");
        assert_eq!(out.rotation, start.rotation);
        assert_eq!(out.scale, start.scale);
        assert_eq!(world.get::<Velocity>(e).unwrap().linear, v.linear);
    }
}

/// Median of complete invocations after warming caches and VM buffers.
fn workload(execution: Execution, mode: &str, limit: f64) -> bool {
    let mut world = World::new();
    let p = world.reflect::<Transform>().unwrap();
    let v = world.reflect::<Velocity>().unwrap();
    let pos =
        Field::<Transform>::new(&world, &world.path_handle(p, "translation").unwrap()).unwrap();
    let vel = Field::<Velocity>::new(&world, &world.path_handle(v, "linear").unwrap()).unwrap();
    let rows = world.spawn_batch((0..100_000).map(pair)).unwrap();
    let selected: Vec<_> = rows.iter().step_by(10).copied().collect();
    let script = Script::new(
        include_str!("movement.luau"),
        execution,
        ScriptLimits::default(),
    )
    .unwrap();
    let mut scene = script.scene(&world, &selected).unwrap();
    let mut kernel = script.kernel("columns", &world).unwrap();
    let mut query = QueryState::<(&mut Transform, &Velocity)>::new(&mut world).unwrap();
    let fields = [pos.output().unwrap(), vel.input()];
    let mut times = Vec::new();
    for i in 0..PASSES {
        let start = Instant::now();
        match mode {
            "each" => script.each("each", &mut world, &mut scene).unwrap(),
            "list" => script.call("list", &mut world, &mut scene).unwrap(),
            "packed" => kernel.packed(&mut world, &scene, &fields).unwrap(),
            "columns" => query
                .each_slices(&mut world, |(p, v)| {
                    kernel
                        .columns(&mut [pos.column_mut(p), vel.column(v)])
                        .unwrap();
                })
                .unwrap(),
            _ => unreachable!(),
        }
        if i >= 4 {
            times.push(ms(start));
        }
    }
    verify(&world, &rows, mode, PASSES);
    let backend = if execution == Execution::Interpreter {
        "interpreter"
    } else {
        "native"
    };
    report(&format!("{backend}.{mode}"), times, limit, "ms")
}

/// Run every script workload under each available execution mode.
fn main() -> ExitCode {
    let mut pass = true;
    for execution in [Execution::NativeIfAvailable, Execution::Interpreter] {
        if execution == Execution::NativeIfAvailable && !Execution::native_available() {
            continue;
        }
        for (name, native, interpreted) in WORKLOADS {
            let limit = if execution == Execution::Interpreter {
                interpreted
            } else {
                native
            };
            pass &= workload(execution, name, limit);
        }
    }
    if pass {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
