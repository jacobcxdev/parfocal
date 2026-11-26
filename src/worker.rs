//! Execution and provenance for the portable target and Windows compute worker.

// Rust guideline compliant 2026-06-24

use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;
use parfocal::wave::WaveCase;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Software,
    D3d12,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    Corrected,
    Faulty,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Hardware {
    pub device: String,
    pub driver: String,
    compiler: String,
    shader_sha256: String,
    pub wave_width: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Backend {
    pub kind: Kind,
    pub mode: Mode,
    runner_version: String,
    runner_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    worker_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hardware: Option<Hardware>,
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Backend {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.runner_version.is_empty() && is_sha256(&self.runner_sha256),
            "invalid Parfocal build identity"
        );
        match (self.kind, &self.hardware, &self.worker_sha256) {
            (Kind::Software, None, None) => Ok(()),
            (Kind::D3d12, Some(hw), Some(digest))
                if is_sha256(digest)
                    && !hw.device.is_empty()
                    && !hw.driver.is_empty()
                    && !hw.compiler.is_empty()
                    && hw.wave_width == 32
                    && is_sha256(&hw.shader_sha256) =>
            {
                Ok(())
            }
            _ => bail!("inconsistent backend evidence"),
        }
    }
}

fn sha256(mut file: &File) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash).context("hash executable")?;
    Ok(format!("{:x}", hash.finalize()))
}

#[derive(Debug)]
struct NativeProgram {
    path: PathBuf,
    // Keep the Windows sharing restriction in force across all reduction candidates.
    executable: File,
}

impl NativeProgram {
    fn open(path: &Path) -> Result<Self> {
        ensure!(cfg!(windows), "the D3D12 worker requires Windows");
        let path = path
            .canonicalize()
            .with_context(|| format!("locate D3D12 worker {}", path.display()))?;
        let mut options = File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1); // FILE_SHARE_READ excludes writes and replacement.
        }
        let executable = options
            .open(&path)
            .with_context(|| format!("open D3D12 worker {}", path.display()))?;
        Ok(Self { path, executable })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Target {
    program: Option<Arc<NativeProgram>>,
    evidence: Backend,
}

impl Target {
    pub fn new(kind: Kind, mode: Mode, worker: Option<&Path>) -> Result<Self> {
        let program = match (kind, worker) {
            (Kind::Software, None) => None,
            (Kind::D3d12, Some(path)) => Some(Arc::new(NativeProgram::open(path)?)),
            (Kind::D3d12, None) => bail!("D3D12 execution requires --worker PATH"),
            (Kind::Software, Some(_)) => bail!("--worker requires a D3D12 case"),
        };
        let evidence = Backend {
            kind,
            mode,
            runner_version: env!("CARGO_PKG_VERSION").into(),
            runner_sha256: sha256(&File::open(std::env::current_exe()?)?)?,
            worker_sha256: program
                .as_ref()
                .map(|p| sha256(&p.executable))
                .transpose()?,
            hardware: None,
        };
        Ok(Self { program, evidence })
    }

    pub fn execute(self, input: WaveCase) -> Result<(Vec<u32>, Backend)> {
        let mut evidence = self.evidence;
        let Some(program) = self.program else {
            return Ok((input.software(evidence.mode == Mode::Faulty), evidence));
        };
        let mode = match evidence.mode {
            Mode::Corrected => "corrected",
            Mode::Faulty => "faulty",
        };
        let result = Command::new(&program.path)
            .arg(mode)
            .args(
                input
                    .active
                    .into_iter()
                    .chain(input.predicate)
                    .map(|word| word.to_string()),
            )
            .output()
            .with_context(|| format!("start D3D12 worker {}", program.path.display()))?;
        ensure!(
            result.status.success(),
            "D3D12 worker {}: {}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        );
        #[derive(Deserialize)]
        struct Readback {
            backend: Kind,
            words: Vec<u32>,
            #[serde(flatten)]
            hardware: Hardware,
        }
        let readback: Readback =
            serde_json::from_slice(&result.stdout).context("decode D3D12 readback")?;
        ensure!(
            readback.backend == Kind::D3d12 && readback.words.len() == 130,
            "invalid D3D12 readback header or word count"
        );
        evidence.hardware = Some(readback.hardware);
        evidence.validate()?;
        Ok((readback.words, evidence))
    }
}

#[cfg(all(windows, test))]
mod tests {
    use super::NativeProgram;

    #[test]
    fn a_worker_cannot_be_rebuilt_while_its_recorded_identity_is_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("worker.exe");
        std::fs::write(&path, b"first build").unwrap();
        let program = NativeProgram::open(&path).unwrap();
        assert!(std::fs::write(&path, b"second build").is_err());
        assert!(std::fs::rename(&path, dir.path().join("old.exe")).is_err());
        drop(program);
        std::fs::write(path, b"second build").unwrap();
    }
}
