//! Compile-time checks: only the query module builds a `SliceRef`, so a plain slice cannot claim
//! a component and table rows. Each case in `compile_fail/` must fail to compile with the error
//! recorded next to it.

#[test]
fn wrong_code_does_not_compile() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/compile_fail/*.rs");
}
