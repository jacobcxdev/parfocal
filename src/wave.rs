//! A logical 64-lane ballot with an execution mask and divergent control flow.

// Rust guideline compliant 2026-06-24

use serde::{Deserialize, Serialize};

const LANES: usize = 64;
// Initial contents of the worker's storage buffer, specified by the case format.
const GUARD: u32 = 0x51a7_c0de;
const UNWRITTEN: u32 = 0xcccc_cccc;

/// Describes the active lanes and branch choices for one logical wave.
///
/// Word zero contains lanes 0 through 31. Lane 32 is bit zero of word one.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WaveCase {
    /// Lanes participating in the operation.
    pub active: [u32; 2],
    /// Lanes taking the true branch when active.
    pub predicate: [u32; 2],
}

impl WaveCase {
    /// Generates masks with active lanes 31 and 32 taking opposite branches.
    ///
    /// Lane 32 takes the true branch. The case records both generated masks for replay.
    #[must_use]
    pub fn seeded(seed: u64) -> Self {
        // SplitMix64 generates the two 64-bit masks from one reproducible state.
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut word = state;
            word = (word ^ (word >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            word = (word ^ (word >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            let word = word ^ (word >> 31);
            [word as u32, (word >> 32) as u32]
        };
        let mut active = next();
        let mut predicate = next();
        active[0] |= 1 << 31;
        active[1] |= 1;
        predicate[0] &= !(1 << 31);
        predicate[1] |= 1;
        Self { active, predicate }
    }

    /// Enumerates each active lane's peers to specify the expected output words.
    ///
    /// Each active lane writes two words identifying every active lane taking its branch.
    /// Inactive lanes retain both initial words. A guard word precedes and follows the lanes.
    #[must_use]
    pub fn expected(&self) -> Vec<u32> {
        let active = u64::from(self.active[0]) | (u64::from(self.active[1]) << 32);
        let predicate = u64::from(self.predicate[0]) | (u64::from(self.predicate[1]) << 32);
        let mut words = Vec::with_capacity(2 * LANES + 2);
        words.push(GUARD);
        for lane in 0..LANES {
            let lane_bit = 1_u64 << lane;
            if active & lane_bit == 0 {
                words.extend([UNWRITTEN; 2]);
                continue;
            }
            let takes_true = predicate & lane_bit != 0;
            let mut peers = [0; 2];
            for other in 0..LANES {
                let other_bit = 1_u64 << other;
                if active & other_bit != 0 && (predicate & other_bit != 0) == takes_true {
                    peers[other / 32] |= 1 << (other % 32);
                }
            }
            words.extend(peers);
        }
        words.push(GUARD);
        words
    }

    /// Executes the two-word software lowering, optionally injecting the upper-word defect.
    ///
    /// The faulty lowering discards the high half of the true-branch ballot.
    #[must_use]
    pub fn software(&self, faulty: bool) -> Vec<u32> {
        let [lo, hi] = self.active;
        let [p_lo, p_hi] = self.predicate;
        let ballots = [
            [lo & !p_lo, hi & !p_hi],
            [lo & p_lo, if faulty { 0 } else { hi & p_hi }],
        ];
        let mut words = vec![UNWRITTEN; 2 * LANES + 2];
        words[0] = GUARD;
        words[2 * LANES + 1] = GUARD;
        for (half, &active) in self.active.iter().enumerate() {
            let mut remaining = active;
            while remaining != 0 {
                let local = remaining.trailing_zeros();
                let branch = ((self.predicate[half] >> local) & 1) as usize;
                let start = 1 + 2 * (32 * half + local as usize);
                words[start..start + 2].copy_from_slice(&ballots[branch]);
                remaining &= remaining - 1;
            }
        }
        words
    }

    /// Clears one input bit to form a candidate for reduction.
    ///
    /// Indices 0 through 63 select active flags, and 64 through 127 select predicates.
    ///
    /// # Panics
    ///
    /// Panics when `bit` is 128 or greater.
    #[must_use]
    pub fn cleared(&self, bit: usize) -> Self {
        assert!(bit < 128, "wave input contains 128 bits");
        let mut candidate = *self;
        let flags = if bit < LANES {
            &mut candidate.active
        } else {
            &mut candidate.predicate
        };
        flags[(bit % LANES) / 32] &= !(1 << (bit % 32));
        candidate
    }
}

#[cfg(test)]
mod tests {
    use super::WaveCase;

    #[test]
    fn all_four_lane_inputs_across_the_two_halves() {
        // Map four compact truth-table bits to the edges of both physical halves.
        const LANES: [usize; 4] = [0, 31, 32, 63];
        fn expand(mask: u32) -> [u32; 2] {
            [
                (mask & 1) | ((mask & 2) << 30),
                ((mask & 4) >> 2) | ((mask & 8) << 28),
            ]
        }
        for active in 0..16_u32 {
            for predicate in 0..16_u32 {
                let case = WaveCase {
                    active: expand(active),
                    predicate: expand(predicate),
                };
                let mut truth = vec![0xcccc_cccc; 130];
                truth[0] = 0x51a7_c0de;
                truth[129] = 0x51a7_c0de;
                for (index, lane) in LANES.into_iter().enumerate() {
                    if active & (1 << index) != 0 {
                        let group = if predicate & (1 << index) != 0 {
                            predicate
                        } else {
                            !predicate
                        };
                        let start = 1 + 2 * lane;
                        truth[start..start + 2].copy_from_slice(&expand(active & group));
                    }
                }
                assert_eq!(case.expected(), truth, "reference for {case:?}");
                assert_eq!(case.software(false), truth, "corrected target for {case:?}");
                // The specific injected fault is observable iff an active upper lane takes true.
                assert_eq!(
                    case.software(true) != truth,
                    active & predicate & 0b1100 != 0
                );
            }
        }
    }

    #[test]
    fn divergent_boundary_reproducer_identifies_exact_word() {
        let case = WaveCase {
            active: [0x8000_0000, 1],
            predicate: [0, 1],
        };
        let expected = case.expected();
        assert_eq!(&expected[63..67], &[0x8000_0000, 0, 0, 1]);
        let mut faulty = case.software(true);
        assert_eq!(faulty[66], 0);
        faulty[66] = 1;
        assert_eq!(faulty, expected);
        assert_eq!(case.software(false), expected);
    }

    #[test]
    fn seed_zero_has_stable_masks() {
        assert_eq!(
            WaveCase::seeded(0),
            WaveCase {
                active: [0xfb1d_cdaf, 0xe220_a839],
                predicate: [0x21b9_65f4, 0x6e78_9e6b],
            }
        );
    }

    #[test]
    fn each_reduction_clears_exactly_one_selected_bit() {
        let case = WaveCase {
            active: [u32::MAX; 2],
            predicate: [u32::MAX; 2],
        };
        for bit in 0..128 {
            let candidate = case.cleared(bit);
            let flags = [candidate.active, candidate.predicate].concat();
            assert_eq!(flags[bit / 32] & (1 << (bit % 32)), 0);
            assert_eq!(flags.iter().map(|w| w.count_zeros()).sum::<u32>(), 1);
        }
    }
}
