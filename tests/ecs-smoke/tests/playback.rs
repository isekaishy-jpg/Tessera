//! Launch the dist consumer's normal entry point and compare deterministic stage output.
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

/// Clean up this test's empty directory on assertion failure as well as success.
struct WorkingDirectory(PathBuf);
impl Drop for WorkingDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

#[test]
fn playback_matches_the_known_scene_in_both_schedulers_and_vms() {
    let timestamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = WorkingDirectory(env::temp_dir().join(format!(
        "ecs-smoke-playback-{}-{timestamp}",
        std::process::id()
    )));
    fs::create_dir(&directory.0).unwrap();

    for flags in [
        &[][..],
        &["--sequential"],
        &["--interpreter"],
        &["--sequential", "--interpreter"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_tessera-ecs-smoke"))
            .current_dir(&directory.0)
            .args(flags)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{flags:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 8);
        assert_eq!(
            lines[0],
            "streamed section=7 prefab_parts=2 instance_parts=2"
        );
        assert_eq!(lines[1], "schedule frames=4 systems=2");
        let scheduled = "distances=[22, 0] offsets=[None, None] checksum=d7d9b37f1735eeeb";
        let edited = "distances=[30, 3] offsets=[Some(8), Some(3)] checksum=16abbb75671041ff";
        for (i, phase, state) in [
            (2, "scheduled", scheduled),
            (3, "scripted", edited),
            (4, "undo", scheduled),
            (5, "redo", edited),
            (7, "reloaded", edited),
        ] {
            assert_eq!(lines[i], format!("{phase} {state}"));
        }
        let tables: usize = lines[6]
            .strip_prefix("world entities=4 populated_tables=")
            .and_then(|s| s.strip_suffix(" sections=1 calibrated=2"))
            .unwrap()
            .parse()
            .unwrap();
        assert!((1..=4).contains(&tables));
    }
    // The runnable fixture is self-contained and leaves no output in its working directory.
    assert!(fs::read_dir(&directory.0).unwrap().next().is_none());
}

#[test]
fn invalid_option_exits_with_a_diagnostic() {
    let out = Command::new(env!("CARGO_BIN_EXE_tessera-ecs-smoke"))
        .arg("--missing")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("unknown argument --missing")
    );
}
