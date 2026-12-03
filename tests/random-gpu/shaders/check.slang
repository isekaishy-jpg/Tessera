// The GPU side of tests/random-gpu: runs core/random/shaders/random.slang and writes its words
// for the CPU crate to compare. `src/shader.rs` compiles it with the SDK's slangc at test time.

import random;

// Push constants: which check, how many threads write, and the sweep's root key.
struct Push
{
    // 0: the three Random123 vectors, four words each. 1: the sweep.
    uint mode;
    // Threads that write; the rest return.
    uint count;
    // The sweep's root key.
    uint64_t root;
}

[[vk::push_constant]]
ConstantBuffer<Push> push;

[[vk::binding(0, 0)]]
RWStructuredBuffer<uint> output;

// Words each sweep thread writes (`SWEEP_WORDS` in `src/lib.rs`).
static const uint SWEEP_WORDS = 12;

[shader("compute")]
[numthreads(64, 1, 1)]
void main(uint3 id: SV_DispatchThreadID)
{
    uint i = id.x;
    if (i >= push.count)
    {
        return;
    }
    if (push.mode == 0)
    {
        uint4 counters[3] = {
            uint4(0u, 0u, 0u, 0u),
            uint4(0xFFFFFFFFu, 0xFFFFFFFFu, 0xFFFFFFFFu, 0xFFFFFFFFu),
            uint4(0x243F6A88u, 0x85A308D3u, 0x13198A2Eu, 0x03707344u),
        };
        uint2 keys[3] = {
            uint2(0u, 0u),
            uint2(0xFFFFFFFFu, 0xFFFFFFFFu),
            uint2(0xA4093822u, 0x299F31D0u),
        };
        uint4 words = philox4x32_10(counters[i], keys[i]);
        for (uint w = 0; w < 4; w++)
        {
            output[i * 4 + w] = words[w];
        }
        return;
    }
    uint64_t key = derive(push.root, uint64_t(i));
    uint4 first = block(key, uint64_t(i));
    Stream stream = Stream(key);
    uint base = i * SWEEP_WORDS;
    output[base + 0] = uint(key);
    output[base + 1] = uint(key >> 32);
    output[base + 2] = first.x;
    output[base + 3] = first.y;
    output[base + 4] = first.z;
    output[base + 5] = first.w;
    output[base + 6] = asuint(stream.unit_f32());
    output[base + 7] = stream.below(1 + i % 1000);
    output[base + 8] = stream.below(3);
    output[base + 9] = stream.below(0x80000001u);
    output[base + 10] = stream.below(0xFFFFFFFFu);
    output[base + 11] = stream.next_u32();
}
