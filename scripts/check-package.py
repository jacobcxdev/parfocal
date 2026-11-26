"""Package the crate and run its public wave case from an isolated consumer."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--allow-dirty", action="store_true")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    command = ["cargo", "package", "--locked", "-p", "parfocal"]
    if args.allow_dirty:
        command.append("--allow-dirty")

    with tempfile.TemporaryDirectory(prefix="parfocal-consumer-") as directory:
        consumer = Path(directory)
        target = consumer / "target"
        env = {**os.environ, "CARGO_TARGET_DIR": str(target)}
        subprocess.run(command, cwd=root, env=env, check=True)
        archive_path, = (target / "package").glob("parfocal-*.crate")
        with tarfile.open(archive_path) as archive:
            archive.extractall(consumer, filter="data")
        unpacked = consumer / archive_path.stem
        shutil.copyfile(root / "rust-toolchain.toml", consumer / "rust-toolchain.toml")
        # Seed transitive versions from the package being qualified.
        shutil.copyfile(unpacked / "Cargo.lock", consumer / "Cargo.lock")
        (consumer / "Cargo.toml").write_text(
            '[package]\nname = "parfocal-consumer"\nversion = "0.0.0"\nedition = "2024"\n'
            f'\n[dependencies]\nparfocal = {{ path = "{unpacked.name}" }}\n', encoding="utf-8"
        )
        (consumer / "src").mkdir()
        (consumer / "src/main.rs").write_text(
            "fn main() {\n"
            "    let case = parfocal::wave::WaveCase::seeded(7);\n"
            "    assert_eq!(case.expected(), case.software(false));\n"
            "    assert_ne!(case.expected(), case.software(true));\n"
            "}\n", encoding="utf-8"
        )
        # Cargo reads configuration from the caller, outside the source checkout.
        # Supply the same RCA pin for the isolated consumer until RCA ships.
        override = root / ".cargo/config.toml"
        config = ["--config", str(override)] if override.exists() else []
        cargo_run = ["cargo", *config, "run", "--offline"]
        cli = [
            *cargo_run, "--locked", "--manifest-path", str(unpacked / "Cargo.toml"),
            "--bin", "parfocal", "--", "run", "--seed", "7", "--mode", "corrected",
            "--out", "corrected.json",
        ]
        subprocess.run(cli, cwd=consumer, env=env, check=True)
        subprocess.run(cargo_run, cwd=consumer, env=env, check=True)


if __name__ == "__main__":
    main()
