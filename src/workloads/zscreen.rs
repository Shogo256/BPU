// SPDX-License-Identifier: LicenseRef-Proprietary
//! zscreen — screening against the distribution seen so far (OPEN-1
//! workload (b), first cut).
//!
//! Each item is one number. M holds the count, sum and sum of squares of
//! everything absorbed, so mean and variance are composable statistics and
//! belong to M. An item passes when, against the M frozen at the last epoch
//! boundary, it lies more than `K` standard deviations from the mean.
//!
//! Q is an exponentially weighted mean and variance: decaying, so order
//! dependent, so Q. `record` scores each item against the frozen EWMA and
//! keeps a histogram of that |z| in M (progressive validation of the EWMA
//! detector, at most E items stale).
//!
//! The view carries only what the per-item functions read: two integer
//! bounds on the fixed-point image, from M, and the EWMA mean and the
//! reciprocal of its variance, from Q. The histogram, minimum and maximum
//! stay out of it, so they are never handed to a lane.
//!
//! Exactness: M's sums are integers over a fixed-point image of the input,
//! so `merge` is exactly associative and any lane split gives the same bits.
//! The test |z| > K is (n·fx − S)² > K²·(n·SS − S²), which `view` turns,
//! once per epoch and exactly in i128, into `fx > hi || fx < lo` (see
//! `bounds`). Per item that is two comparisons; the square root and the two
//! divisions it takes are per epoch. The histogram multiplies by the
//! reciprocal the view took once per epoch. No tier-C operation per item
//! (spec/bpu.md 3.2).

use crate::driver::TextItem;
use crate::{Breach, Bss, Monoid, StepToken, Verdict};
use core::mem::{align_of, size_of};
use std::io::{self, Write};

/// The σ zscreen declares, σ >= 2^-8 (spec/bpu.md 3.6), as the variance it
/// bounds: Q's EWMA variance, which a long run of one value takes towards 0
/// however wide the input is. Below it the circuit's fixed-point Q no longer
/// gives the record f64 gives; the verdict does not read Q and holds. A run
/// is not stopped there: M counts the items recorded under such a view
/// (`M::low`), beside the records they made.
pub const VAR_MIN: f64 = 1.0 / 65536.0;

/// Fraction bits of the fixed-point image.
pub const FRAC_BITS: u32 = 16;
/// Inputs must satisfy |x| < LIMIT, so that |fx| <= 2^31 (rounding may
/// reach 2^31 itself).
pub const LIMIT: f64 = (1u64 << 15) as f64;
/// The largest count n for which the exact bounds cannot overflow i128, for
/// any inputs within LIMIT. With |fx| <= 2^31:
///   |S| <= n·2^31,  SS <= n·2^62,
///   n·SS <= n²·2^62,
///   0 <= n·SS − S² <= n²·2^62,    so T = K²·(n·SS − S²) <= n²·2^66,
///   r = ⌊√T⌋ <= n·2^33,           so |S ± r| <= n·2^34.
/// The binding term is T: n²·2^66 <= 2^127 − 1 holds for n <= ⌊2^30.5⌋.
/// zscreen declares it as its count (spec/bpu.md 3.6): the view built past
/// it admits no item, and the run stops there, in software as in the
/// circuit (hw/bsv/ZScreenView.bsv). The verdicts before it are exact.
/// (The proof obligation for proof/: this bound, as a contract.)
pub const EXACT_MAX_N: u64 = 1_518_500_249;
/// The bounds while M is empty: past any fixed-point image (|fx| <= 2^31),
/// and exact in f64, so nothing passes and a ρ kernel reads them exactly.
pub const NO_BOUND: i64 = 1 << 40;
/// Histogram bins over |z|, each 1/4 wide; the last one is open above.
pub const BINS: usize = 32;
/// Pass threshold in standard deviations, squared.
pub const K2: i128 = 4 * 4;
/// Decay of the running statistics: α = 1/64, a constant, not a division.
pub const ALPHA: f64 = 1.0 / 64.0;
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
    /// Counts of |z| against the frozen EWMA, in [i/4, (i+1)/4).
    pub hist: [u64; BINS],
    /// Items of `hist` recorded under a view whose EWMA variance was below
    /// VAR_MIN, outside the declaration: their bins may differ from f64's.
    pub low: u64,
}

impl Monoid for M {
    fn empty() -> Self {
        M { n: 0, s: 0, ss: 0, min: i64::MAX, max: i64::MIN, hist: [0; BINS], low: 0 }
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
            low: self.low + o.low,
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
    /// An item passes when fx < lo or fx > hi; from M (see `bounds`).
    pub lo: i64,
    pub hi: i64,
    /// The EWMA mean, from Q.
    pub mean: f64,
    /// 1 / the EWMA variance, from Q, times 4^k: in [1, 4) whenever |k| < K_MAX;
    /// 0 while there is no spread yet.
    pub inv_var: f64,
    /// The scale of `inv_var`: the record reads (d·2^-k)²·inv_var, the same z²
    /// as d²/var, so that a fixed-point circuit keeps z²'s significant bits
    /// however large or small the variance (spec/open.md DESIGN-8).
    pub k: i8,
    /// M has passed the declared count EXACT_MAX_N: the view admits no item
    /// (`Bss::admits`), and its bounds are NO_BOUND's.
    pub over: bool,
    /// The record reads a variance below VAR_MIN (and above 0: with none
    /// there is no record).
    pub low: bool,
}

/// The largest |k| the view takes: the circuit's 64.28 cells hold 2^±31.
pub const K_MAX: i32 = 31;

/// 1/var as (1/var · 4^k, k), the first in [1, 4) unless |k| would pass
/// K_MAX. Each step multiplies by 4 or 1/4, so the scaled value is exact.
/// Once per epoch, in the view.
pub fn scale(inv: f64) -> (f64, i8) {
    let (mut s, mut k) = (inv, 0i32);
    while s < 1.0 && k < K_MAX {
        s *= 4.0;
        k += 1;
    }
    while s >= 4.0 && k > -K_MAX {
        s *= 0.25;
        k -= 1;
    }
    (s, k as i8)
}

/// 2^e for -1022 <= e <= 1023, built from its exponent bits: exact, and no
/// tier-C operation on the per-item path (spec/bpu.md 3.2).
pub fn pow2(e: i32) -> f64 {
    f64::from_bits(((1023 + e) as u64) << 52)
}

/// (i/4)², the z² bounds of the histogram bins, built at compile time.
pub const BOUNDS: [f64; BINS] = {
    let mut b = [0.0; BINS];
    let mut i = 0;
    while i < BINS {
        let z = i as f64 / 4.0;
        b[i] = z * z;
        i += 1;
    }
    b
};

/// (lo, hi) such that, for every whole fx,
///   (n·fx − S)² > K²·(n·SS − S²)   ⇔   fx < lo  ∨  fx > hi.
///
/// With a = n·fx − S, T = K²·(n·SS − S²) >= 0 and r = ⌊√T⌋, for whole a:
///   a² > T  ⇔  |a| > r                      (|a| <= r gives a² <= r² <= T)
///   a > r   ⇔  fx > (S + r)/n  ⇔  fx > ⌊(S + r)/n⌋        (fx whole, n > 0)
///   a < −r  ⇔  fx < (S − r)/n  ⇔  fx < ⌈(S − r)/n⌉
/// Exact in i128, or None where it would overflow (never for
/// n <= EXACT_MAX_N and inputs within LIMIT). For n = 0 nothing passes.
pub fn exact_bounds(n: u64, s: i128, ss: i128) -> Option<(i64, i64)> {
    if n == 0 {
        return Some((-NO_BOUND, NO_BOUND));
    }
    let n = n as i128;
    let spread = n.checked_mul(ss)?.checked_sub(s.checked_mul(s)?)?;
    let t = K2.checked_mul(spread)?;
    let r = (t.max(0) as u128).isqrt() as i128;
    let hi = s.checked_add(r)?.div_euclid(n);
    let lo = -(r.checked_sub(s)?.div_euclid(n));
    Some((i64::try_from(lo).ok()?, i64::try_from(hi).ok()?))
}

/// The bounds, exact within the declared count; past it (`View::over`) no
/// item is read against them, and they are NO_BOUND's.
pub fn bounds(m: &M) -> (i64, i64) {
    if m.n > EXACT_MAX_N {
        return (-NO_BOUND, NO_BOUND);
    }
    exact_bounds(m.n, m.s, m.ss).expect("exact_bounds holds within EXACT_MAX_N for inputs within LIMIT")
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

    // M: s, ss (i128) + n, min, max, low (8 bytes each) + hist, padded to i128's alignment;
    // Q: mean, var, seen;
    // View: lo, hi, mean, inv_var, and k, over and low padded to 8.
    const RESIDENT: usize =
        round_up(2 * size_of::<i128>() + (4 + BINS) * 8, align_of::<i128>()) + 3 * 8 + 5 * 8;

    // Provisional (OPEN-7): the largest measured E whose verdicts differ from
    // E = 1 on under 0.01% of items, zscreen's declared tolerance, with the
    // ramp-up boundaries of DESIGN-7. 16384 is the top of the measured range.
    const EPOCH: usize = 16384;

    fn init_q() -> Q {
        Q { mean: 0.0, var: 0.0, seen: 0 }
    }

    fn view(m: &M, q: &Q) -> View {
        let (lo, hi) = bounds(m);
        let inv = 1.0 / q.var;
        let (inv_var, k) = if q.seen > 0 && q.var > 0.0 && inv.is_finite() { scale(inv) } else { (0.0, 0) };
        let low = inv_var != 0.0 && q.var < VAR_MIN;
        View { lo, hi, mean: q.mean, inv_var, k, over: m.n > EXACT_MAX_N, low }
    }

    fn admits(v: &View) -> Result<(), Breach> {
        if v.over {
            Err(Breach::Count)
        } else {
            Ok(())
        }
    }

    fn contribute(_: &View, x: &Sample) -> M {
        let f = x.fx as i128;
        M { n: 1, s: f, ss: f * f, min: x.fx, max: x.fx, hist: [0; BINS], low: 0 }
    }

    fn record(v: &View, x: &Sample) -> M {
        if v.inv_var == 0.0 {
            // no spread yet: nothing to validate
            return M::empty();
        }
        let d = x.x - v.mean;
        // (d·2^-k)²·(1/var·4^k): powers of two move no rounding, so z² is d²/var
        // to the bit. d is clipped to ±8·2^k first, as the circuit does to stay
        // within its cells: a clipped item has z² >= 64, past the top bound
        // (31/4)², where its true z² also is, so its bin does not change.
        let k = v.k as i32;
        let lim = pow2(3 + k);
        let ds = d.clamp(-lim, lim) * pow2(-k);
        let z2 = ds * ds * v.inv_var;
        // the highest i with z² >= (i/4)²
        let bin = BOUNDS.iter().rposition(|&b| z2 >= b).unwrap_or(0);
        let mut m = M::empty();
        m.hist[bin] = 1;
        m.low = u64::from(v.low);
        m
    }

    /// |z| > K against the frozen M: two comparisons (see `bounds`).
    fn decide(v: &View, x: &Sample) -> Verdict {
        if x.fx > v.hi || x.fx < v.lo {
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
