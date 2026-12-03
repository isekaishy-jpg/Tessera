//! Published known-answer vectors: Random123's Philox4x32-10 (`kat_vectors`), SplitMix64's
//! sequence for seed 1234567 and the xoshiro256++ reference outputs for state 1, 2, 3, 4.

use tessera_random::{GOLDEN, Source, Xoshiro256, mix64, philox4x32_10};

#[test]
fn philox_matches_the_random123_vectors() {
    assert_eq!(
        philox4x32_10([0; 4], [0; 2]),
        [0x6627_e8d5, 0xe169_c58d, 0xbc57_ac4c, 0x9b00_dbd8]
    );
    assert_eq!(
        philox4x32_10([u32::MAX; 4], [u32::MAX; 2]),
        [0x408f_276d, 0x41c8_3b0e, 0xa20b_c7c6, 0x6d54_51fd]
    );
    assert_eq!(
        philox4x32_10(
            [0x243f_6a88, 0x85a3_08d3, 0x1319_8a2e, 0x0370_7344],
            [0xa409_3822, 0x299f_31d0]
        ),
        [0xd16c_fe09, 0x94fd_cceb, 0x5001_e420, 0x2412_6ea1]
    );
}

#[test]
fn mix64_reproduces_splitmix64() {
    let mut state: u64 = 1_234_567;
    let outputs: Vec<u64> = (0..5)
        .map(|_| {
            state = state.wrapping_add(GOLDEN);
            mix64(state)
        })
        .collect();
    assert_eq!(
        outputs,
        [
            6_457_827_717_110_365_317,
            3_203_168_211_198_807_973,
            9_817_491_932_198_370_423,
            4_593_380_528_125_082_431,
            16_408_922_859_458_223_821,
        ]
    );
}

#[test]
fn xoshiro256_matches_the_reference_outputs() {
    let mut rng = Xoshiro256::from_state([1, 2, 3, 4]).expect("the state is not zero");
    let outputs: Vec<u64> = (0..10).map(|_| rng.next_u64()).collect();
    assert_eq!(
        outputs,
        [
            41_943_041,
            58_720_359,
            3_588_806_011_781_223,
            3_591_011_842_654_386,
            9_228_616_714_210_784_205,
            9_973_669_472_204_895_162,
            14_011_001_112_246_962_877,
            12_406_186_145_184_390_807,
            15_849_039_046_786_891_736,
            10_450_023_813_501_588_000,
        ]
    );
}

#[test]
fn xoshiro256_refuses_the_zero_state() {
    assert!(Xoshiro256::from_state([0; 4]).is_none());
}
