//! Inspect the final guest environment through the same constructor used by gameplay.
use std::collections::BTreeSet;

use super::{GLOBALS, LIBRARIES};
use crate::{Execution, Script, ScriptLimits};
use mlua::{Table, Value};

#[test]
fn expression_modules_preserve_directives_and_source_lines() {
    let fresh = mlua::Lua::new_with(super::libraries(), mlua::LuaOptions::default()).unwrap();
    let watchdog = super::Watchdog::new(&fresh).unwrap();
    let compiler = super::configure(&fresh, &watchdog)
        .unwrap()
        .set_debug_level(0);
    let body = "{ calc = function(x) local a = 5 + 12; return a * x end }";
    let header = "\x0b \t--[==[notes\nwith ]=] inside]==]\r\n--!strict\n--!optimize 0\n  ";
    let expression = super::expression(&format!("{header}{body}"));
    let statement = format!("{header}return {body}");
    assert_eq!(expression, statement);
    let directed = compiler.compile(&expression).unwrap();
    assert_eq!(directed, compiler.compile(&statement).unwrap());
    assert_ne!(
        directed,
        compiler
            .compile(statement.replace("optimize 0", "optimize 2"))
            .unwrap()
    );
    assert!(fresh.load(&directed).eval::<Table>().is_ok());
}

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
