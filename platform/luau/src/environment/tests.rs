//! Inspect the final guest environment through the same constructor used by gameplay.
use std::collections::BTreeSet;

use super::{GLOBALS, LIBRARIES};
use crate::{Execution, Script, ScriptLimits};
use mlua::{Table, Value};

/// Collect actual table keys without following the guest's global fallback.
fn names(table: &Table) -> BTreeSet<String> {
    table
        .clone()
        .pairs::<String, Value>()
        .map(|entry| entry.unwrap().0)
        .collect()
}

#[test]
fn guest_root_and_shared_libraries_match_the_allowlist() {
    let script = Script::new("return {}", Execution::Interpreter, ScriptLimits::default()).unwrap();
    let root: Table = script
        .lua
        .globals()
        .metatable()
        .unwrap()
        .raw_get("__index")
        .unwrap();
    assert!(root.is_readonly());
    let expected = GLOBALS
        .split_whitespace()
        .chain(LIBRARIES.iter().map(|&(name, _)| name))
        .map(str::to_owned)
        .collect();
    assert_eq!(names(&root), expected);
    for &(name, members) in LIBRARIES {
        let library: Table = root.raw_get(name).unwrap();
        assert!(library.is_readonly(), "{name}");
        assert_eq!(
            names(&library),
            members.split_whitespace().map(str::to_owned).collect(),
            "{name}"
        );
    }
}
