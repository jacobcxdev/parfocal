//! End-to-end checks for execution, mismatch preservation, and replay.

// Rust guideline compliant 2026-06-24

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use tempfile::tempdir;

fn invoke(dir: &Path, args: &str, exit: i32) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_parfocal"))
        .current_dir(dir)
        .args(args.split_ascii_whitespace())
        .output()
        .expect("launch parfocal");
    assert_eq!(
        output.status.code(),
        Some(exit),
        "parfocal {args}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn artifact(dir: &Path, file: &str) -> Value {
    serde_json::from_slice(&fs::read(dir.join(file)).unwrap()).unwrap()
}

#[test]
fn reduce_and_replay_the_same_divergent_boundary_failure() {
    let scratch = tempdir().unwrap();
    let dir = scratch.path();
    invoke(dir, "run --seed 7 --mode faulty --out original.json", 1);
    let original = artifact(dir, "original.json");
    assert_eq!(original["seed"], 7);
    assert!(original["operation"].is_string());
    assert_eq!(original["backend"]["kind"], "software");
    assert_eq!(original["backend"]["mode"], "faulty");
    assert_ne!(original["expected"], original["actual"]);

    invoke(dir, "replay original.json --out repeat.json", 1);
    let repeat = artifact(dir, "repeat.json");
    for field in ["operation", "seed", "input", "expected", "actual"] {
        assert_eq!(original[field], repeat[field], "replay field {field}");
    }

    let report = invoke(dir, "reduce original.json --out small.json", 1);
    assert!(report.contains("differences=1"));
    assert!(
        report.contains("lane 32 high, word 66, byte 264: expected 0x00000001, actual 0x00000000")
    );
    let small = artifact(dir, "small.json");
    assert_eq!(small["operation"], original["operation"]);
    assert_eq!(small["seed"], original["seed"]);
    assert_ne!(small["input"], original["input"]);
    assert_eq!(
        small["input"],
        json!({ "active": [0x8000_0000_u32, 1], "predicate": [0, 1] })
    );
    let mut words = vec![0xcccc_cccc_u32; 130];
    words[0] = 0x51a7_c0de;
    words[129] = 0x51a7_c0de;
    words[63..67].copy_from_slice(&[0x8000_0000, 0, 0, 1]);
    assert_eq!(small["expected"], json!(words));
    words[66] = 0;
    assert_eq!(small["actual"], json!(words));

    invoke(
        dir,
        "replay small.json --mode corrected --out fixed.json",
        0,
    );
    let fixed = artifact(dir, "fixed.json");
    assert_eq!(fixed["input"], small["input"]);
    assert_eq!(fixed["seed"], small["seed"]);
    assert_eq!(fixed["expected"], small["expected"]);
    assert_eq!(fixed["actual"], small["expected"]);
    assert_eq!(fixed["backend"]["kind"], small["backend"]["kind"]);
    assert_eq!(fixed["backend"]["mode"], "corrected");
}

#[test]
fn rejects_invalid_artifacts_without_creating_new_evidence() {
    let scratch = tempdir().unwrap();
    let dir = scratch.path();
    invoke(dir, "run --seed 7 --mode corrected --out valid.json", 0);
    let valid = artifact(dir, "valid.json");
    let mut wrong_operation = valid.clone();
    wrong_operation["operation"] = json!("unknown.operation.v99");
    let mut wrong_expected = valid.clone();
    wrong_expected["expected"][0] = json!(0);
    let mut wrong_inputs = valid;
    wrong_inputs["input"]["extra"] = json!(true);
    for invalid in [wrong_operation, wrong_expected, wrong_inputs] {
        fs::write(
            dir.join("invalid.json"),
            serde_json::to_vec(&invalid).unwrap(),
        )
        .unwrap();
        invoke(dir, "replay invalid.json --out new.json", 2);
        assert!(!dir.join("new.json").exists());
    }
    fs::write(dir.join("invalid.json"), b"{").unwrap();
    invoke(dir, "replay invalid.json --out new.json", 2);
    assert!(!dir.join("new.json").exists());
}

#[test]
fn preserves_an_existing_output_and_reports_an_unavailable_worker() {
    let scratch = tempdir().unwrap();
    let dir = scratch.path();
    fs::write(dir.join("existing.json"), b"keep this output").unwrap();
    invoke(dir, "run --seed 7 --mode corrected --out existing.json", 2);
    assert_eq!(
        fs::read(dir.join("existing.json")).unwrap(),
        b"keep this output"
    );
    invoke(
        dir,
        "run --seed 7 --mode corrected --backend d3d12 --worker ./missing-worker.exe --out native.json",
        2,
    );
    assert!(!dir.join("native.json").exists());
}
