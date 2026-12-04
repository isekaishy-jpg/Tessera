//! Compile-time checks. Only the query module builds a `SliceRef`, so a plain slice cannot claim
//! a component and table rows. The `Reflect` derive, used here through `tessera_ecs`, refuses
//! unknown and repeated reflect flags, incomplete or reversed ranges, and `default` on a field
//! whose type has no `Default`. Each case in `compile_fail/` must fail to compile with the error
//! recorded next to it.

#[test]
fn wrong_code_does_not_compile() {
    let cases = trybuild::TestCases::new();
    cases.compile_fail("tests/compile_fail/*.rs");
}
