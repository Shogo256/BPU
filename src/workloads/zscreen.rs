// SPDX-License-Identifier: AGPL-3.0-only
//! zscreen — screening against the distribution seen so far (OPEN-1
//! workload (b), first cut).
//!
//! Each item is one number. M holds the count, sum and sum of squares of
//! everything absorbed, so mean and variance are composable statistics and
//! belong to M. An item passes when, against the snapshot's M, it lies more
//! than `K` standard deviations from the mean.
//!
//! Q is an exponentially weighted mean and variance: decaying, so order
//! dependent, so Q. `record` scores each item against the snapshot's Q and
//! keeps a histogram of that |z| in M (progressive validation of the EWMA
//! detector, at most E items stale).
//!
//! Exactness: M's sums are integers over a fixed-point image of the input,
//! so `merge` is exactly associative and any lane split gives the same bits.
//! No tier-C operation (spec/bpu.md 3.2): every |z| > k test is a product
//! comparison (no division, no square root).

use crate::driver::TextItem;
use crate::{Bss, Monoid, Snapshot, StepToken, Verdict};
use core::mem::{align_of, size_of};
use std::io::{self, Write};

/// Fraction bits of the fixed-point image.
pub const FRAC_BITS: u32 = 16;
/// Inputs must satisfy |x| < LIMIT, so that |fx| < 2^31 and the exact
/// decision fits in i128 for runs up to about 2^30 items (beyond that it
/// falls back to f64 over the same exact sums, still deterministic).
pub const LIMIT: f64 = (1u64 << 15) as f64;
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

const fn round_up(n: usize, align: usize) -> usize {
    n.div_ceil(align) * align
}

pub struct ZScreen;

impl Bss for ZScreen {
    type Item = Sample;
    type M = M;
    type Q = Q;

    // M: s, ss (i128) + n, min, max (8 bytes each) + hist, padded to i128's alignment;
    // Q: mean, var, seen.
    const STATE: usize = round_up(2 * size_of::<i128>() + (3 + BINS) * 8, align_of::<i128>()) + 3 * 8;

    // Provisional (OPEN-7).
    const EPOCH: usize = 1024;

    fn init_q() -> Q {
        Q { mean: 0.0, var: 0.0, seen: 0 }
    }

    fn contribute(_: &Snapshot<Self>, x: &Sample) -> M {
        let f = x.fx as i128;
        M { n: 1, s: f, ss: f * f, min: x.fx, max: x.fx, hist: [0; BINS] }
    }

    fn record(snap: &Snapshot<Self>, x: &Sample) -> M {
        let q = &snap.q;
        if q.seen == 0 {
            // no model yet: nothing to validate
            return M::empty();
        }
        let d = x.x - q.mean;
        let d2 = d * d;
        // the highest i with d² >= (i/4)² v
        let bin = BOUNDS.iter().rposition(|&b| d2 >= b * q.var).unwrap_or(0);
        let mut m = M::empty();
        m.hist[bin] = 1;
        m
    }

    /// |z| > K against the snapshot's M, without division:
    /// (n·x − S)² > K²·(n·SS − S²).
    fn decide(snap: &Snapshot<Self>, x: &Sample) -> Verdict {
        let m = &snap.m;
        let n = m.n as i128;
        let exact = (|| {
            let a = n.checked_mul(x.fx as i128)?.checked_sub(m.s)?;
            let lhs = a.checked_mul(a)?;
            let spread = n.checked_mul(m.ss)?.checked_sub(m.s.checked_mul(m.s)?)?;
            Some(lhs > K2.checked_mul(spread)?)
        })();
        let pass = exact.unwrap_or_else(|| {
            let (nf, sf, ssf) = (m.n as f64, m.s as f64, m.ss as f64);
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
