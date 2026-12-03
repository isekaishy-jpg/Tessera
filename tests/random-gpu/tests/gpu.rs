//! `core/random/shaders/random.slang` on the GPU against `tessera-random`: the Random123
//! vectors, then 1,048,576 threads compared word for word, with no validation message through
//! teardown.

use tessera_random::{Key, label, philox4x32_10};
use tessera_random_gpu::gpu::Gpu;
use tessera_random_gpu::{KAT_MODE, SWEEP_MODE, SWEEP_WORDS, shader, sweep_words};

/// Threads in the sweep.
const THREADS: u32 = 1 << 20;

#[test]
fn the_slang_mirror_matches_the_crate_word_for_word() {
    let spirv = shader::compile().unwrap_or_else(|e| panic!("{e}"));
    // SAFETY: loading the Vulkan library runs its initialization code, which the test accepts;
    // `spirv` is `check.slang`, compiled by slangc for the layout `Gpu::new` builds.
    let gpu = unsafe { Gpu::new(&spirv) }.unwrap_or_else(|e| panic!("{e}"));

    let kat = gpu
        .run([KAT_MODE, 3, 0, 0], 3, 12)
        .unwrap_or_else(|e| panic!("{e}"));
    let expected: Vec<u32> = [
        ([0; 4], [0; 2]),
        ([u32::MAX; 4], [u32::MAX; 2]),
        (
            [0x243f_6a88, 0x85a3_08d3, 0x1319_8a2e, 0x0370_7344],
            [0xa409_3822, 0x299f_31d0],
        ),
    ]
    .into_iter()
    .flat_map(|(counter, key)| philox4x32_10(counter, key))
    .collect();
    assert_eq!(kat, expected, "the Random123 vectors on the GPU");

    let root = Key::new(label("random-gpu"));
    let push = [
        SWEEP_MODE,
        THREADS,
        root.value() as u32,
        (root.value() >> 32) as u32,
    ];
    let words = gpu
        .run(push, THREADS, THREADS as usize * SWEEP_WORDS)
        .unwrap_or_else(|e| panic!("{e}"));
    for (thread, got) in (0..THREADS).zip(words.chunks_exact(SWEEP_WORDS)) {
        assert_eq!(got, sweep_words(root, thread), "thread {thread}");
    }
    // Counted through teardown: destroying every object and the instance is checked too.
    let messages = gpu.close().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(messages, 0, "validation messages (printed above)");
}
