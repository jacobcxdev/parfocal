//! Command-line runner for the authored wave ballot case.

// Rust guideline compliant 2026-06-24

mod worker;

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result, anyhow, ensure};
use clap::{Parser, Subcommand};
use parfocal::{Replay, differences, lifecycle, reduce, wave::WaveCase};
use worker::{Backend, Kind, Mode, Target};

const OPERATION: &str = "wave-ballot/v1";
type BallotReplay = Replay<WaveCase, Backend, Vec<u32>>;

#[derive(Parser)]
#[command(version, about = "Compare and replay an authored 64-lane wave ballot")]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Generate a case and execute the reference and selected target.
    Run {
        #[arg(long, default_value_t = 0)]
        seed: u64,
        #[arg(long, value_enum, default_value = "software")]
        backend: Kind,
        #[arg(long, value_enum, default_value = "corrected")]
        mode: Mode,
        /// Path to the native executable for D3D12 cases.
        #[arg(long)]
        worker: Option<PathBuf>,
        /// Save the exact case and its observations to a new JSON file.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Execute a recorded input again, optionally switching the lowering.
    Replay {
        file: PathBuf,
        #[arg(long, value_enum)]
        mode: Option<Mode>,
        #[arg(long)]
        worker: Option<PathBuf>,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Minimize a reproduced upper-ballot failure across lanes 31 and 32.
    Reduce {
        file: PathBuf,
        #[arg(long)]
        worker: Option<PathBuf>,
        #[arg(long)]
        out: PathBuf,
    },
}

struct Execution {
    replay: BallotReplay,
    matched: bool,
}

fn execute(seed: u64, input: WaveCase, target: &Target) -> Result<Execution> {
    let target = target.clone();
    let (expected, (actual, backend), matched) = lifecycle::run(
        seed,
        move || Ok(input.expected()),
        move || target.execute(input).map_err(|e| format!("{e:#}")),
        |expected, (actual, _)| expected == actual,
    )
    .map_err(|error| anyhow!(error))?;
    Ok(Execution {
        replay: Replay {
            operation: OPERATION.into(),
            seed,
            input,
            backend,
            expected,
            actual,
        },
        matched,
    })
}

fn read(path: &Path) -> Result<BallotReplay> {
    let recording =
        BallotReplay::load(path).with_context(|| format!("read recording {}", path.display()))?;
    ensure!(
        recording.operation == OPERATION,
        "unsupported operation {}",
        recording.operation
    );
    recording.backend.validate()?;
    ensure!(
        recording.expected == recording.input.expected(),
        "recorded expected words disagree with the specified input"
    );
    ensure!(
        recording.actual.len() == 130,
        "recorded target must contain 130 words"
    );
    Ok(recording)
}

fn report(result: &Execution) {
    let recording = &result.replay;
    let changed: Vec<_> = differences(&recording.expected, &recording.actual).collect();
    let backend = &recording.backend;
    println!(
        "{} {} seed={} backend={:?} mode={:?} words={} differences={}",
        if result.matched { "PASS" } else { "MISMATCH" },
        recording.operation,
        recording.seed,
        backend.kind,
        backend.mode,
        recording.actual.len(),
        changed.len()
    );
    if let Some(hw) = &backend.hardware {
        println!(
            "{} | driver {} | physical wave {}",
            hw.device, hw.driver, hw.wave_width
        );
    }
    for &(word, expected, actual) in &changed {
        let location = match word {
            0 => "leading guard".into(),
            129 => "trailing guard".into(),
            _ => format!(
                "lane {} {}",
                (word - 1) / 2,
                if word % 2 == 1 { "low" } else { "high" }
            ),
        };
        if let (Some(expected), Some(actual)) = (expected, actual) {
            println!(
                "  {location}, word {word}, byte {}: expected 0x{expected:08x}, actual 0x{actual:08x}",
                word * 4
            );
        }
    }
}

fn crosses_boundary(input: &WaveCase) -> bool {
    input.active[0] >> 31 == 1
        && input.active[1] & 1 == 1
        && input.predicate[0] >> 31 == 0
        && input.predicate[1] & 1 == 1
}

// Keep the lane-32 failure and allow only the same lost high word on peer lanes.
// Guard corruption, a different failure, and an unavailable worker are separate outcomes.
fn upper_ballot_failure(result: &BallotReplay) -> bool {
    result.expected[66] != 0
        && result.actual[66] == 0
        && differences(&result.expected, &result.actual).all(|(word, expected, actual)| {
            if !(2..129).contains(&word) || word % 2 != 0 {
                return false;
            }
            let lane = (word - 1) / 2;
            (result.input.active[lane / 32] & result.input.predicate[lane / 32])
                & (1 << (lane % 32))
                != 0
                && expected.is_some_and(|v| *v != 0)
                && actual == Some(&0)
        })
}

fn run(cli: Cli) -> Result<bool> {
    let (result, out) = match cli.command {
        Action::Run {
            seed,
            backend,
            mode,
            worker,
            out,
        } => {
            let target = Target::new(backend, mode, worker.as_deref())?;
            (execute(seed, WaveCase::seeded(seed), &target)?, out)
        }
        Action::Replay {
            file,
            mode,
            worker,
            out,
        } => {
            let saved = read(&file)?;
            let mode = mode.unwrap_or(saved.backend.mode);
            let target = Target::new(saved.backend.kind, mode, worker.as_deref())?;
            let fresh = execute(saved.seed, saved.input, &target)?;
            if mode == saved.backend.mode {
                println!(
                    "Target words {} the recording.",
                    if fresh.replay.actual == saved.actual {
                        "match"
                    } else {
                        "differ from"
                    }
                );
            }
            let mut previous = saved.backend;
            previous.mode = mode;
            if previous != fresh.replay.backend {
                println!("Build or hardware identity changed since recording.");
            }
            (fresh, out)
        }
        Action::Reduce { file, worker, out } => {
            let saved = read(&file)?;
            ensure!(
                crosses_boundary(&saved.input) && upper_ballot_failure(&saved),
                "recording lacks the divergent lane-32 upper-ballot failure"
            );
            let target = Target::new(saved.backend.kind, saved.backend.mode, worker.as_deref())?;
            let original = execute(saved.seed, saved.input, &target)?;
            ensure!(
                original.replay.actual == saved.actual,
                "target did not reproduce the recorded failure"
            );
            let small = reduce(saved.input, 128, WaveCase::cleared, |candidate| {
                if !crosses_boundary(candidate) {
                    return Ok(false);
                }
                Ok::<_, anyhow::Error>(upper_ballot_failure(
                    &execute(saved.seed, *candidate, &target)?.replay,
                ))
            })?;
            let fresh = execute(saved.seed, small, &target)?;
            ensure!(
                upper_ballot_failure(&fresh.replay),
                "reduced case did not reproduce on its final execution"
            );
            (fresh, Some(out))
        }
    };
    report(&result);
    if let Some(path) = out {
        result
            .replay
            .save_new(&path)
            .with_context(|| format!("save new recording {}", path.display()))?;
        println!("Saved {}", path.display());
    }
    Ok(result.matched)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("parfocal: {error:#}");
            ExitCode::from(2)
        }
    }
}
