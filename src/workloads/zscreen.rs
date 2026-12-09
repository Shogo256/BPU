// SPDX-License-Identifier: AGPL-3.0-only
//! zscreen — screening against the distribution seen so far (OPEN-1
//! workload (b), first cut).
//!
//! Each item is one number. M holds the count, sum and sum of squares of
//! everything absorbed, so mean and variance are composable statistics and
//! belong to M. An item passes when, against the frozen n, S and SS, it lies
//! more than `K` standard deviations from the mean.
//!
//! Q is an exponentially weighted mean and variance: decaying, so order
//! dependent, so Q. `record` scores each item against the frozen EWMA and
//! keeps a histogram of that |z| in M (progressive validation of the EWMA
//! detector, at most E items stale).
//!
//! The view carries only what the per-item functions read: n, S and SS from
//! M, and the EWMA mean and the reciprocal of its variance from Q. The
//! histogram, minimum and maximum stay out of it, so they are never handed
//! to a lane. The reciprocal is the one division, taken once per epoch.
//!
//! Exactness: M's sums are integers over a fixed-point image of the input,
//! so `merge` is exactly associative and any lane split gives the same bits.
//! No tier-C operation per item (spec/bpu.md 3.2): the |z| > K test is a
//! product comparison, and the histogram multiplies by the reciprocal the
//! view took once per epoch.

use crate::driver::TextItem;
use crate::{Bss, Monoid, StepToken, Verdict};
use core::mem::{align_of, size_of};
use std::io::{self, Write};

/// Fraction bits of the fixed-point image.
pub const FRAC_BITS: u32 = 16;
/// Inputs must satisfy |x| < LIMIT, so that |fx| <= 2^31 (rounding may
/// reach 2^31 itself).
pub const LIMIT: f64 = (1u64 << 15) as f64;
/// The largest count n for which the exact decision cannot overflow i128,
/// for any inputs within LIMIT. With |fx| <= 2^31:
///   |S| <= n·2^31,  SS <= n·2^62,
///   |n·x − S| <= n·2^32,          so (n·x − S)²  <= n²·2^64,
///   0 <= n·SS − S² <= n²·2^62,    so K²·(n·SS − S²) <= n²·2^66,
///   n·SS <= n²·2^62.
/// The binding term is K² = 2^4 times the spread: n²·2^66 <= 2^127 − 1
/// holds for n <= ⌊2^30.5⌋. Beyond it the decision falls back to f64 over
/// the same exact sums: still deterministic and lane independent, no longer
/// exact. (The proof obligation for proof/: this bound, as a contract.)
pub const EXACT_MAX_N: u64 = 1_518_500_249;
/// Histogram bins over |z|, each 1/4 wide; the last one is open above.
pub const BINS: usize = 32;
/// Pass threshold in standard deviations, squared.
const K2: i128 = 4 * 4;
const K2F: f64 = 16.0;
/// Decay of the running statistics: α = 1/64, a constant, not a division.
const ALPHA: f64 = 1.0 / 64.0;
const ONE_MINUS_ALPHA: f64 = 1.0 - ALPHA;

/// One input: the value as read, and its fixed-point image (computed once,
/// in the input adapter).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub x: f64,
    pub fx: i64,
}

impl Sample {
    pub fn new(x: f64) -> Result<Sample, String> {
        if !x.is_finite() {
            return Err(format!("not finite: {x}"));
        }
        if x.abs() >= LIMIT {
            return Err(format!("out of range: |{x}| >= {LIMIT}"));
        }
        Ok(Sample { x, fx: (x * (1u64 << FRAC_BITS) as f64).round() as i64 })
    }
}

impl TextItem for Sample {
    fn parse(line: &str) -> Result<Self, String> {
        let x: f64 = line.trim().parse().map_err(|_| format!("not a number: {:?}", line.trim()))?;
        Sample::new(x)
    }

    fn write(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(out, "{}", self.x)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct M {
    pub n: u64,
    /// Σ fx
    pub s: i128,
    /// Σ fx²
    pub ss: i128,
    pub min: i64,
    pub max: i64,
    /// Counts of |z| against the snapshot's EWMA, in [i/4, (i+1)/4).
    pub hist: [u64; BINS],
}

impl Monoid for M {
    fn empty() -> Self {
        M { n: 0, s: 0, ss: 0, min: i64::MAX, max: i64::MIN, hist: [0; BINS] }
    }

    fn merge(self, o: Self) -> Self {
        let mut hist = self.hist;
        for (h, x) in hist.iter_mut().zip(o.hist) {
            *h += x;
        }
        M {
            n: self.n + o.n,
            s: self.s + o.s,
            ss: self.ss + o.ss,
            min: self.min.min(o.min),
            max: self.max.max(o.max),
            hist,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Q {
    pub mean: f64,
    pub var: f64,
    pub seen: u64,
}

/// What the per-item functions read, frozen at each epoch boundary.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Σ fx, Σ fx² and the count, from M.
    pub s: i128,
    pub ss: i128,
    pub n: u64,
    /// The EWMA mean, from Q.
    pub mean: f64,
    /// 1 / the EWMA variance, from Q; 0 while there is no spread yet.
    pub inv_var: f64,
}

/// (i/4)², the z² bounds of the histogram bins, built at compile time.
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

/// The decision in exact integers, or None where i128 would overflow
/// (never for v.n <= EXACT_MAX_N and inputs within LIMIT).
pub fn exact_pass(v: &View, fx: i64) -> Option<bool> {
    let n = v.n as i128;
    let a = n.checked_mul(fx as i128)?.checked_sub(v.s)?;
    let lhs = a.checked_mul(a)?;
    let spread = n.checked_mul(v.ss)?.checked_sub(v.s.checked_mul(v.s)?)?;
    Some(lhs > K2.checked_mul(spread)?)
}

const fn round_up(n: usize, align: usize) -> usize {
    n.div_ceil(align) * align
}

pub struct ZScreen;

impl Bss for ZScreen {
    type Item = Sample;
    type M = M;
    type Q = Q;
    type View = View;

    // M: s, ss (i128) + n, min, max (8 bytes each) + hist, padded to i128's alignment;
    // Q: mean, var, seen;
    // View: s, ss (i128) + n, mean, inv_var (8 bytes each), padded likewise.
    const RESIDENT: usize = round_up(2 * size_of::<i128>() + (3 + BINS) * 8, align_of::<i128>())
        + 3 * 8
        + round_up(2 * size_of::<i128>() + 3 * 8, align_of::<i128>());

    // Provisional (OPEN-7).
    const EPOCH: usize = 1024;

    fn init_q() -> Q {
        Q { mean: 0.0, var: 0.0, seen: 0 }
    }

    fn view(m: &M, q: &Q) -> View {
        let inv_var = if q.seen > 0 && q.var > 0.0 { 1.0 / q.var } else { 0.0 };
        View { s: m.s, ss: m.ss, n: m.n, mean: q.mean, inv_var }
    }

    fn contribute(_: &View, x: &Sample) -> M {
        let f = x.fx as i128;
        M { n: 1, s: f, ss: f * f, min: x.fx, max: x.fx, hist: [0; BINS] }
    }

    fn record(v: &View, x: &Sample) -> M {
        if v.inv_var == 0.0 {
            // no spread yet: nothing to validate
            return M::empty();
        }
        let d = x.x - v.mean;
        let z2 = d * d * v.inv_var;
        // the highest i with z² >= (i/4)²
        let bin = BOUNDS.iter().rposition(|&b| z2 >= b).unwrap_or(0);
        let mut m = M::empty();
        m.hist[bin] = 1;
        m
    }

    /// |z| > K against the snapshot's M, without division:
    /// (n·x − S)² > K²·(n·SS − S²).
    fn decide(v: &View, x: &Sample) -> Verdict {
        let pass = exact_pass(v, x.fx).unwrap_or_else(|| {
            let (nf, sf, ssf) = (v.n as f64, v.s as f64, v.ss as f64);
            let a = nf * x.fx as f64 - sf;
            a * a > K2F * (nf * ssf - sf * sf)
        });
        if pass {
            Verdict::Pass
        } else {
            Verdict::Drop
        }
    }

    fn advance(q: Q, x: &Sample, _: &StepToken) -> Q {
        if q.seen == 0 {
            return Q { mean: x.x, var: 0.0, seen: 1 };
        }
        let d = x.x - q.mean;
        Q { mean: q.mean + ALPHA * d, var: ONE_MINUS_ALPHA * (q.var + ALPHA * d * d), seen: q.seen + 1 }
    }
}
