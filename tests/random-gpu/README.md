# tessera-random-gpu

Checks `core/random/shaders/random.slang` against `tessera-random` on the GPU, word for word,
under `VK_LAYER_KHRONOS_validation`.

## Run

`cargo test -p tessera-random-gpu` (part of `cargo test --workspace`, so the commit gate runs it).
It runs in-process under your Vulkan environment: it checks computed words, which no layer
setting changes, and counts the layer's warnings and errors only as a guard.

## Steps

1. Compiles `shaders/check.slang` with the mirror beside it as module `random`, using the SDK's
   `slangc` (`-target spirv -stage compute -entry main -matrix-layout-column-major`) in a temp
   directory removed afterwards. No SPIR-V is committed.
2. Creates a Vulkan 1.4 instance with the validation layer and a messenger counting every
   WARNING and ERROR (one is also chained into instance creation), picks the first GPU with
   `shaderInt64`, `pushDescriptor` and a compute queue, and builds one compute pipeline writing a
   host-visible storage buffer through a push descriptor.
3. KAT mode: three threads compute the three Random123 vectors; the words must equal
   `philox4x32_10` on the CPU.
4. Sweep mode: 1,048,576 threads each write 12 words for key `root.derive(thread)`: the key, its
   block `thread`, then from its stream `unit_f32`, `below(1 + thread % 1000)`, `below(3)`,
   `below(2^31 + 1)` (which rejects often, exercising the rejection loop), `below(u32::MAX)` and
   one more word. Every word must equal `sweep_words` on the CPU.
5. Closes the harness (`Gpu::close`: every object destroyed, the instance last) and requires
   zero validation messages over the whole run, destruction included.

`Gpu` (`src/gpu.rs`) owns every handle from the moment it exists and destroys them in reverse
order of creation after the device is idle, in `close` or its drop; each run's buffer and memory
are owned by its `Output`. When a submit's completion cannot be established, the harness is
marked lost and leaks every handle instead of destroying one the device may still use; `close`
then fails.

## Needs

- The Vulkan SDK (`VULKAN_SDK`) with `Bin/slangc` and a registered `VK_LAYER_KHRONOS_validation`.
- A Vulkan 1.4 GPU with `shaderInt64`, `pushDescriptor`, a compute queue and host-visible
  coherent memory.

A missing piece fails with its name; nothing is skipped. The test has no Miri run: its
`unsafe` blocks are driver calls.

## Layout

| Path | What |
|---|---|
| `src/lib.rs` | The modes, `sweep_words` (the CPU side), `Failure`, `Outcome`, `Context::ctx` |
| `src/gpu.rs` | `Gpu`: instance, messenger, device, pipeline, runs and teardown |
| `src/shader.rs`, `shaders/check.slang` | The check shader and its compilation |
| `tests/gpu.rs` | The test |
