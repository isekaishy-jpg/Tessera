//! Native SDK and filesystem checks for per-invocation compiler work.

use super::{SPIRV_MAGIC, compile_in, slangc};
use std::fs;
use std::sync::Barrier;

#[test]
fn simultaneous_compiles_and_failed_start_leave_only_preexisting_files() {
    let root = tempfile::tempdir().unwrap();
    let sentinel = root
        .path()
        .join(format!("tessera-vk-smoke-{}", std::process::id()));
    fs::create_dir(&sentinel).unwrap();
    fs::write(sentinel.join("marker"), b"owned by caller").unwrap();
    let compiler = slangc().unwrap();
    let start = Barrier::new(3);
    std::thread::scope(|s| {
        let compile = || {
            start.wait();
            let result = compile_in(&compiler, root.path()).unwrap();
            assert_eq!(result.vertex()[0], SPIRV_MAGIC);
            assert_eq!(result.fragment()[0], SPIRV_MAGIC);
        };
        let first = s.spawn(compile);
        let second = s.spawn(compile);
        start.wait();
        assert!(compile_in(&root.path().join("missing-compiler"), root.path()).is_err());
        first.join().unwrap();
        second.join().unwrap();
    });
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    assert_eq!(
        fs::read(sentinel.join("marker")).unwrap(),
        b"owned by caller"
    );
}
