// SPDX-License-Identifier: AGPL-3.0-only
//! zscreen — screening with running statistics (OPEN-1 workload (b), first cut).
//!
//! Each item is one number. Q tracks an exponentially weighted mean and
//! variance; an item passes when it lies more than `K` standard deviations
//! from the mean as it stood *before* the item. M counts items, keeps the
//! minimum and maximum, and a histogram of the pre-update |z| (progressive
//! validation, through `record`).
//!
//! No tier-C operation (spec/bpu.md 3.2): |z| > k is tested as d² > k²·v,
//! and the histogram bin is found by comparing d² against fixed multiples of v.

use crate::{Bss, Monoid, StepToken, Verdict};
use core::mem::size_of;

/// Histogram bins over |z|, each 1/4 wide; the last one is open above.
pub const BINS: usize = 32;
/// Decay of the running statistics: α = 1/64, kept as a constant, not a division.
const ALPHA: f64 = 1.0 / 64.0;
const ONE_MINUS_ALPHA: f64 = 1.0 - ALPHA;
/// Items seen before anything may pass or be recorded.
const WARMUP: u64 = 64;
/// Pass threshold in standard deviations, squared.
const K2: f64 = 4.0 * 4.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct M {
    pub n: u64,
    pub min: f64,
    pub max: f64,
    /// Counts of pre-update |z| in [i/4, (i+1)/4).
    pub hist: [u64; BINS],
}

impl Monoid for M {
    fn empty() -> Self {
        M { n: 0, min: f64::INFINITY, max: f64::NEG_INFINITY, hist: [0; BINS] }
    }

    fn merge(self, o: Self) -> Self {
        let mut hist = self.hist;
        for (h, x) in hist.iter_mut().zip(o.hist) {
            *h += x;
        }
        M { n: self.n + o.n, min: self.min.min(o.min), max: self.max.max(o.max), hist }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Q {
    pub mean: f64,
    pub var: f64,
    pub seen: u64,
    /// The verdict for the item just advanced over, against the pre-update state.
    pub flag: bool,
}

/// (i/4)², the d²/v bounds of the histogram bins, built at compile time.
const BOUNDS: [f64; BINS] = {
    let mut b = [0.0; BINS];
    let mut i = 0;
    while i < BINS {
        let z = i as f64 / 4.0;
        b[i] = z * z;
        i += 1;
    }
    b
};

pub struct ZScreen;

impl Bss for ZScreen {
    type Item = f64;
    type M = M;
    type Q = Q;

    // n, min, max, hist  +  mean, var, seen, flag (padded to 8)
    const RESIDENT: usize = (3 + BINS) * size_of::<u64>() + 4 * size_of::<u64>();

    fn init_q() -> Q {
        Q { mean: 0.0, var: 0.0, seen: 0, flag: false }
    }

    fn contribute(x: &f64) -> M {
        M { n: 1, min: *x, max: *x, ..M::empty() }
    }

    fn record(q: &Q, x: &f64, _: &StepToken) -> M {
        if q.seen < WARMUP {
            return M::empty();
        }
        let d = x - q.mean;
        let d2 = d * d;
        // the highest i with d² >= (i/4)² v
        let bin = BOUNDS.iter().rposition(|&b| d2 >= b * q.var).unwrap_or(0);
        let mut m = M::empty();
        m.hist[bin] = 1;
        m
    }

    fn advance(q: Q, x: &f64, _: &StepToken) -> Q {
        if q.seen == 0 {
            return Q { mean: *x, var: 0.0, seen: 1, flag: false };
        }
        let d = x - q.mean;
        let flag = q.seen >= WARMUP && d * d > K2 * q.var;
        Q {
            mean: q.mean + ALPHA * d,
            var: ONE_MINUS_ALPHA * (q.var + ALPHA * d * d),
            seen: q.seen + 1,
            flag,
        }
    }

    fn decide(_: &M, q: &Q, _: &f64) -> Verdict {
        if q.flag {
            Verdict::Pass
        } else {
            Verdict::Drop
        }
    }
}
