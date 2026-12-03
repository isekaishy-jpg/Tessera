//! Run and verify an authored ECS scene through simulation, editing and persistence.

#![forbid(unsafe_code)]

use carrier::{Result, State, check};
use std::process::ExitCode;
use tessera_luau::{Execution, Script, ScriptLimits};
use tessera_script_api::SceneExt;

mod carrier;

/// Parse the two independently selectable execution modes and run the same scenario.
fn run() -> Result<()> {
    let mut sequential = false;
    let mut execution = Execution::NativeIfAvailable;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--sequential" => sequential = true,
            "--interpreter" => execution = Execution::Interpreter,
            "--help" | "-h" => {
                println!("tessera-ecs-smoke [--sequential] [--interpreter]");
                return Ok(());
            }
            _ => return Err(format!("unknown argument {arg}. Use --help.").into()),
        }
    }
    let (mut world, owners) = carrier::load_instance()?;
    carrier::simulate(&mut world, sequential)?;
    let scheduled = State::verify(&world, owners, "scheduled", [22, 0], [None, None])?;

    let script = Script::new(
        include_str!("calibrate.luau"),
        execution,
        ScriptLimits::default(),
    )?;
    let mut scene = script.scene(&world, &owners)?;
    world.begin_undo()?;
    script.call("calibrate", &mut world, &mut scene)?;
    check(world.end_undo()? == 2, "edit must touch both instances")?;
    let tuned = State::verify(&world, owners, "scripted", [30, 3], [Some(8), Some(3)])?;
    check(world.undo()?, "missing undo")?;
    check(
        State::inspect(&world, owners)? == scheduled,
        "undo differs from scheduled state",
    )?;
    scheduled.print("undo");
    check(world.redo()?, "missing redo")?;
    check(
        State::inspect(&world, owners)? == tuned,
        "redo differs from scripted state",
    )?;
    tuned.print("redo");
    carrier::check_hierarchy(&world, owners)?;
    let stats = world.stats();
    let occupied = stats.tables.iter().filter(|t| t.rows != 0).count();
    let calibration = world
        .reflected_component("Calibration")
        .ok_or("missing calibration schema")?;
    let calibrated = stats
        .components
        .iter()
        .find(|c| c.component == calibration)
        .ok_or("missing calibration statistics")?;
    check(
        (stats.entities, stats.partitions, calibrated.rows) == (4, 1, 2),
        "world occupancy",
    )?;
    println!(
        "world entities={} populated_tables={occupied} sections={} calibrated={}",
        stats.entities, stats.partitions, calibrated.rows
    );

    let mut restored = carrier::empty()?;
    restored.load(&world.save()?)?;
    let loaded = carrier::actors(&restored, "carrier")?;
    carrier::check_hierarchy(&restored, loaded)?;
    let replay = State::inspect(&restored, loaded)?;
    check(
        replay == tuned && restored.len() == 4,
        "file reload differs from the edited scene",
    )?;
    replay.print("reloaded");
    Ok(())
}

/// Run the smoke and report its first failure.
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ECS smoke failed: {e}");
            ExitCode::FAILURE
        }
    }
}
