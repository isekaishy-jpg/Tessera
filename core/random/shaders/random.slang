// tessera-random's GPU mirror, ALGORITHM 1: philox4x32_10, mix64, derive and a stream with
// unit_f32 and below, word for word with the Rust crate (`core/random/src`). 64-bit integers:
// a pipeline using this module needs the shaderInt64 feature. tests/random-gpu checks it
// against the crate on the GPU.

// The odd 64-bit golden-ratio constant (`GOLDEN`).
static const uint64_t GOLDEN = 0x9E3779B97F4A7C15ULL;

// Philox4x32-10 (Random123 `philox4x32_R(10, ...)`).
uint4 philox4x32_10(uint4 counter, uint2 key)
{
    uint4 c = counter;
    uint2 k = key;
    for (uint round = 0; round < 10; round++)
    {
        if (round > 0)
        {
            k.x += 0x9E3779B9u;
            k.y += 0xBB67AE85u;
        }
        uint64_t p0 = uint64_t(0xD2511F53u) * uint64_t(c.x);
        uint64_t p1 = uint64_t(0xCD9E8D57u) * uint64_t(c.z);
        c = uint4(uint(p1 >> 32) ^ c.y ^ k.x, uint(p1), uint(p0 >> 32) ^ c.w ^ k.y, uint(p0));
    }
    return c;
}

// The SplitMix64 finalizer (Stafford variant 13).
uint64_t mix64(uint64_t z)
{
    z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ULL;
    z = (z ^ (z >> 27)) * 0x94D049BB133111EBULL;
    return z ^ (z >> 31);
}

// `Key::derive`: the child key of `parent` for `label`.
uint64_t derive(uint64_t parent, uint64_t label)
{
    return mix64(parent ^ mix64(label + GOLDEN));
}

// `Philox::block`: block `counter` of the stream named by `key`.
uint4 block(uint64_t key, uint64_t counter)
{
    return philox4x32_10(
        uint4(uint(counter), uint(counter >> 32), 0u, 0u),
        uint2(uint(key), uint(key >> 32)));
}

// `Stream`: the words of one key in order, one block buffered.
struct Stream
{
    // The stream's key.
    uint64_t key;
    // The counter of the next block to generate.
    uint64_t next;
    // The current block.
    uint4 words;
    // Words of `words` already drawn; 4 when it is spent.
    uint used;

    __init(uint64_t key)
    {
        this.key = key;
        next = 0;
        words = uint4(0u);
        used = 4;
    }

    [mutating]
    uint next_u32()
    {
        if (used == 4)
        {
            words = block(key, next);
            next += 1;
            used = 0;
        }
        uint word = words[used];
        used += 1;
        return word;
    }

    // `Source::unit_f32`: the top 24 bits of one word times 2^-24.
    [mutating]
    float unit_f32()
    {
        return float(next_u32() >> 8) * 5.9604644775390625e-8;
    }

    // `Source::below`: Lemire's unbiased range 0..n (n is not 0).
    [mutating]
    uint below(uint n)
    {
        uint64_t m = uint64_t(next_u32()) * uint64_t(n);
        if (uint(m) < n)
        {
            uint threshold = (0u - n) % n;
            while (uint(m) < threshold)
            {
                m = uint64_t(next_u32()) * uint64_t(n);
            }
        }
        return uint(m >> 32);
    }
}
