# Parfocal

Parfocal checks whether a port preserves the behaviour of a small, specified operation. Its first case runs a logical 64-lane wave ballot through a scalar reference and a target, saves the exact disagreement, and replays a correction. The portable target runs headlessly on a CPU. On Windows, a D3D12 worker dispatches an authored HLSL shader and reads back the GPU buffer.

## Reproduce the boundary failure

With rustup installed, run these commands from the checkout. Cargo uses the pinned toolchain. Each output path must be new.

```sh
cargo run --locked -- run --seed 7 --mode faulty --out fault.json
cargo run --locked -- reduce fault.json --out small.json
cargo run --locked -- replay small.json
cargo run --locked -- replay small.json --mode corrected --out fixed.json
```

The first three commands return **1** because the target disagrees with the reference. The corrected run returns **0**. An invalid recording, unavailable worker or write failure returns **2**. Replay compares the fresh target with the reference and also reports whether it reproduced the original target words when using the recorded mode.

Seed 7 exposes 14 incorrect upper words. Reduction keeps lane 31 active on the false branch and lane 32 active on the true branch. In the resulting two-lane case, just one word differs.

```text
lane 32 high, word 66, byte 264: expected 0x00000001, actual 0x00000000
```

## Run the Windows GPU case

Use Windows with a hardware D3D12 adapter supporting Shader Model 6.6 and a wave size of 32. Building requires CMake 3.24+, Visual Studio with the C++ desktop workload, and a Windows SDK with DXC. CMake accepts an explicit compiler path via `-DDXC=...`.

```powershell
cmake -S native -B target/native -A x64
cmake --build target/native --config Release
cargo build --locked --release
$worker = ".\target\native\Release\parfocal-d3d12.exe"
$runner = ".\target\release\parfocal.exe"
& $runner run --backend d3d12 --worker $worker --seed 7 --mode faulty --out gpu.json
& $runner reduce gpu.json --worker $worker --out gpu-small.json
& $runner replay gpu-small.json --worker $worker --mode corrected --out gpu-fixed.json
```

The worker selects the high-performance hardware adapter. Two physical waves of 32 execute `WaveActiveBallot` inside each active branch, share their results, and write one logical 64-bit ballot per participating lane. The worker waits for its queue fence before mapping the readback. The recording includes device, driver, physical wave width, DXC version and SHA-256 digests of the runner, worker and embedded DXIL.

The injected fault discards the high word of the true-branch result. Seed 7 has active lanes taking both paths within each physical wave. The two-lane minimum preserves divergence across the logical wave. A uniform true branch can also expose this particular fault. The hardware result applies to this authored shader on the recorded Windows device. Xbox shader decoding, source-console execution and game compatibility require their own fixtures and observations.

## Case contract and reuse

The versioned operation `wave-ballot/v1` takes two masks, each stored as a pair of 32-bit words, low word first. For each active lane, the scalar reference enumerates every active peer taking the same branch. The target returns 130 little-endian 32-bit words. Each inactive lane retains two `0xcccccccc` words. The first and last words are guards with the value `0x51a7c0de`. Every word participates in comparison. JSON stores the concrete masks and both word arrays, so reduced cases replay independently of the generator.

RCA's Store admits runs and collects role-labelled completions. Each start receives a generation independent of the seed. The reducer compares the first pair of successful observations and retains worker errors. Cancellation closes result collection while native workers own completion and resource release. TestStore tests deliver actual effects in both orders and deliver an old result between the two completions of a same-seed replacement.

A new platform can reuse the Rust library's lifecycle, element comparison, reduction and replay file format. It supplies its own inputs, expected semantics, worker and rules for preserving a failure during reduction. The GPU worker builds separately. The executable is `parfocal`. Users can choose their own shell alias.

Run `cargo test --locked` for the portable cases. The four-lane control exhausts all 256 active/predicate combinations on lanes 0, 31, 32 and 63. The tests also run the command-line reduction and replay loop. [Contributor and package checks](CONTRIBUTING.md)
