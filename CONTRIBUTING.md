# Contributing to Parfocal

Each case needs redistributable inputs, an independently specified result and a target whose output can be inspected. Document the input contract and how to reproduce a disagreement. Identify the backend, device and evidence for each hardware result. Keep proprietary binaries, SDK files and private captures out of commits, issues and test artifacts. Contributions are licensed under MIT OR Apache-2.0.

## Running checks

From the repository root, run the following commands with rustup and Python 3.12 or later. Cargo uses the pinned Rust toolchain. Use `python3` on systems where that is the Python 3 command.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-features
python scripts/check-package.py
```

While testing an uncommitted change, pass `--allow-dirty` to the package check. It builds a Cargo archive, extracts it outside the checkout, runs its `parfocal` executable, and builds a downstream library client against the extracted crate. The client checks the expected outcome and a deliberately faulty target.

The development build resolves its RCA dependency using the immutable Git revision in [.cargo/config.toml](.cargo/config.toml). The packaged manifest requests RCA 0.1.0 from the registry. Until RCA is published, the package check supplies the same Git revision to the isolated client. Registry-only installation remains a release check.

CI runs the portable tests on Linux and Windows, and compiles the D3D12 worker and shader on Windows. A native qualification run must report its device, driver and measured result separately.

## Review and releases

Sign commits and preserve published history. Submit changes to protected `main` through a pull request assigned to `jacobcxdev`. Include the cases executed, any remaining gaps and the commands needed to replay a mismatch. Resolve outstanding review threads and require both CI jobs to pass.

Before a release, verify the published RCA version, remove the development source override, update the lockfile and repeat the package check using registry dependencies alone. Review the entire diff from the previous release. Fetch `origin/main` immediately before tagging, confirm the reviewed merge is its current tip and publish versions in order. Release tags and assets are immutable. Tagging and publishing require explicit maintainer approval.
