//! Module construction and source admission through the public VM API.

use tessera_luau::{Execution, MAX_SOURCE_BYTES, Script, ScriptLimits};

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
