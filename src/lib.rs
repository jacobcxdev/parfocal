//! Execute small platform-porting cases and retain their observations for replay.

// Rust guideline compliant 2026-06-24

use std::{
    fs::File,
    io::{self, BufReader, Write},
    path::Path,
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tempfile::NamedTempFile;

pub mod lifecycle;
pub mod wave;

/// Retains the concrete input and both observations from one execution.
///
/// The operation identifies the versioned input and output contract. Backend
/// evidence describes which implementation produced the actual observation.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Replay<I, B, O> {
    /// Versioned operation name.
    pub operation: String,
    /// Generator seed before any input reduction.
    pub seed: u64,
    /// Exact input submitted to both implementations.
    pub input: I,
    /// Target implementation and execution environment.
    pub backend: B,
    /// Observation from the independent reference.
    pub expected: O,
    /// Observation from the target.
    pub actual: O,
}

impl<I, B, O> Replay<I, B, O> {
    /// Loads a recorded execution. The operation owns its semantic validation.
    ///
    /// # Errors
    ///
    /// Returns a file or JSON decoding error.
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self>
    where
        Self: DeserializeOwned,
    {
        Ok(serde_json::from_reader(BufReader::new(File::open(path)?))?)
    }

    /// Saves a recording without replacing an existing file.
    ///
    /// # Errors
    ///
    /// Returns an error if encoding, writing, or creating the destination fails.
    pub fn save_new(&self, path: impl AsRef<Path>) -> io::Result<()>
    where
        Self: Serialize,
    {
        let path = path.as_ref();
        let dir = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temp = NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut temp, self)?;
        temp.write_all(b"\n")?;
        temp.persist_noclobber(path)?;
        Ok(())
    }
}

/// Reports each differing element, including missing and additional elements.
pub fn differences<'a, T: PartialEq>(
    expected: &'a [T],
    actual: &'a [T],
) -> impl Iterator<Item = (usize, Option<&'a T>, Option<&'a T>)> {
    (0..expected.len().max(actual.len())).filter_map(|index| {
        let pair = (expected.get(index), actual.get(index));
        (pair.0 != pair.1).then_some((index, pair.0, pair.1))
    })
}

/// Greedily keeps individual simplifications that reproduce the required failure.
///
/// Each step must only remove input. The caller defines the contract and the
/// failure that must survive. A backend error ends the search immediately.
///
/// # Errors
///
/// Returns the first error from evaluating a candidate.
pub fn reduce<I: PartialEq, E>(
    mut input: I,
    steps: usize,
    simplify: impl Fn(&I, usize) -> I,
    mut preserves: impl FnMut(&I) -> Result<bool, E>,
) -> Result<I, E> {
    loop {
        let mut changed = false;
        for step in 0..steps {
            let candidate = simplify(&input, step);
            if candidate != input && preserves(&candidate)? {
                input = candidate;
                changed = true;
            }
        }
        if !changed {
            return Ok(input);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::differences;

    #[test]
    fn reports_changes_and_missing_or_additional_words() {
        assert_eq!(
            differences(&[1, 2, 3], &[1, 4]).collect::<Vec<_>>(),
            [(1, Some(&2), Some(&4)), (2, Some(&3), None)]
        );
        assert_eq!(differences(&[], &[1]).next(), Some((0, None, Some(&1))));
    }
}
