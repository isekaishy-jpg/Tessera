//! `tessera-entropy` tests: the OS source answers, and two draws differ (a false failure has
//! probability `2^-64`).

#[test]
fn two_seeds_succeed_and_differ() {
    let first = tessera_entropy::seed().expect("the OS random source answers");
    let second = tessera_entropy::seed().expect("the OS random source answers");
    assert_ne!(first, second);
}
