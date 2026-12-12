// SPDX-License-Identifier: LicenseRef-Proprietary
//! tsdetect — anomaly detection on a time series (OPEN-1 workload (c),
//! first cut).
//!
//! A standard detector, written as one would without BPU in mind, so that
//! where its parts land in (M, Q, View) is an observation and not a choice:
//!
//! - a slow baseline (mean and variance) of the signal: a running mean and
//!   variance over the first SPAN items, an EWMA after,
//! - a two-sided CUSUM of the deviation from the baseline, with slack K·σ
//!   and a ceiling of CAP·σ,
//! - an alarm state machine with hysteresis: NORMAL → ALARM when either
//!   CUSUM passes H·σ, ALARM → NORMAL when both fall below L·σ,
//! - and the baseline frozen while in ALARM, so an anomaly does not teach
//!   the detector that it is normal.
//!
//! An item passes while the detector is in ALARM: the output is the
//! anomalous stretches. M counts items and keeps exact sums (as zscreen
//! does) and counts the items that arrived in ALARM (through `record`).
//!
//! Where it lands: all of the detector is Q. The EWMA is order dependent;
//! the CUSUM alone would compose (max-plus affine maps form a monoid, but
//! not a commutative one); the alarm alone would compose (maps on a finite
//! set); but the baseline's update is gated by the alarm and feeds the
//! CUSUM, so the whole has no small composable form. Q is 56 bytes.
//!
//! Tier C: none. σ is needed per item and `view` cannot supply it, since
//! `advance` reads no view (INV-5). So Q carries y ≈ 1/σ and takes two
//! Newton steps per item, multiplications only (`newton`); σ = var·y. This
//! is tsdetect's definition (OPEN-2, spec/bpu.md 3.2); it replaced a square
//! root.
//!
//! Why two: after an item moves the variance by a relative δ, one step
//! leaves σ off by |(1 − δ/2)·√(1 + δ) − 1| and each further step squares
//! that (e → 1.5e²). An item enters the baseline only below the alarm,
//! |d| < (H + K)·σ, so δ ≤ ((H + K)² − 1)·α and one step's error stays
//! under about 2.67% after warm-up, two steps' under about 1.07e-3. One
//! step flipped verdicts at the threshold (on data built to graze it, two
//! detections in 1,077 anomalies); two flipped none in 9·10^6 items
//! (spec/open.md, OPEN-2). Two steps are still an approximation: an item
//! within about 1e-3 of a threshold right after a large jump of the
//! variance can flip. During warm-up, α = 1/n, the error has no such
//! bound; no alarm can rise then, and its effect carried past warm-up is
//! bounded only empirically.

use crate::workloads::zscreen::Sample;
use crate::{Breach, Bss, Monoid, StepToken, Verdict};
use core::mem::{align_of, size_of};

/// Baseline decay: α = 1/(n+1) while n < SPAN, a running mean and
/// variance, then 1/SPAN, an EWMA (slow: the baseline is what "normal" is).
/// Without the running start the variance begins at 0 and is still well
/// short of the signal's when the warm-up ends, the detector alarms on
/// noise, and since an alarm freezes the baseline it never recovers.
pub const SPAN: usize = 256;
/// 1/(n+1) for n < SPAN, as a table: a division per item would be a second
/// tier-C operation beside the square root (spec/bpu.md 3.2: a decay over a
/// monotone counter becomes a table).
const RECIP: [f64; SPAN] = {
    let mut t = [0.0; SPAN];
    let mut i = 0;
    while i < SPAN {
        t[i] = 1.0 / (i as f64 + 1.0);
        i += 1;
    }
    t
};
/// CUSUM slack, in σ.
pub const K: f64 = 0.5;
/// Alarm threshold, in σ. With K = 0.5 the textbook h = 5 alarms on pure
/// noise about every 465 items (two-sided); h = 8 makes that rare and
/// costs a couple of items of delay on a shift of a few σ. Measured on
/// Gaussian noise, tsdetect alarms about once in 13,000 items; the textbook
/// CUSUM with the true σ, once in 9,600 (spec/open.md, Measurement 21).
pub const H: f64 = 8.0;
/// Release threshold, in σ (hysteresis: L < H).
pub const L: f64 = 1.0;
/// CUSUM ceiling, in σ: without it a long anomaly piles the sum so high
/// that the alarm outlasts the anomaly by many times its length.
pub const CAP: f64 = 2.0 * H;
/// Items seen before the detector may alarm.
pub const WARMUP: u64 = SPAN as u64;
/// The count tsdetect declares (spec/bpu.md 3.6): its circuit holds M's
/// count, sums and count in alarm at widths that n < 2^31 fills (31, 63
/// and 93 bits), and a run stops at the first boundary past the declared
/// count, at most EPOCH items further, so 2^31 - 1 - EPOCH. A view past it
/// admits no item, in software as in the circuit (hw/bsv/TsDetect.bsv).
pub const MAX_N: u64 = (1 << 31) - 1 - <TsDetect as Bss>::EPOCH as u64;
/// The σ tsdetect declares, σ >= 2^-8 (spec/bpu.md 3.6), as the variance
/// it bounds: what Q keeps is the EWMA's variance, not the input's σ, and
/// a long run of one value takes that variance towards 0 however wide the
/// input is. Below it the fixed point of the circuit no longer gives the
/// alarm f64 gives.
pub const VAR_MIN: f64 = 1.0 / 65536.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct M {
    /// Σ fx, Σ fx², exact (as in zscreen).
    pub s: i128,
    pub ss: i128,
    pub n: u64,
    /// Items that arrived while the frozen state was ALARM.
    pub in_alarm: u64,
}

impl Monoid for M {
    fn empty() -> Self {
        M { s: 0, ss: 0, n: 0, in_alarm: 0 }
    }

    fn merge(self, o: Self) -> Self {
        M { s: self.s + o.s, ss: self.ss + o.ss, n: self.n + o.n, in_alarm: self.in_alarm + o.in_alarm }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Q {
    pub mean: f64,
    pub var: f64,
    /// CUSUM of upward and downward deviation, in data units.
    pub up: f64,
    pub down: f64,
    /// ≈ 1/√var, two Newton steps behind the variance (0 while var is 0).
    pub y: f64,
    pub seen: u64,
    pub alarm: bool,
    /// The variance a past item read for σ was below VAR_MIN, after warm-up.
    /// Once set it stays: an item that read such a variance made an alarm
    /// outside the declaration, and that alarm reaches the verdicts only
    /// through the view of the next boundary, which this refuses.
    pub low: bool,
}

/// A first guess at 1/√v from the bits of v: a shift and a subtraction on
/// the integer image, no tier-C operation.
fn seed(v: f64) -> f64 {
    f64::from_bits(0x5FE6_EB50_C7B5_37A9u64.wrapping_sub(v.to_bits() >> 1))
}

/// One Newton step towards 1/√v from y, multiplications only; y is first
/// re-seeded from v's bits when v·y² lies outside (0.25, 2.25), where one
/// step would not bring it close.
fn newton(v: f64, y: f64) -> f64 {
    if v <= 0.0 {
        return 0.0;
    }
    let t = v * y * y;
    let (y, t) = if t > 0.25 && t < 2.25 {
        (y, t)
    } else {
        let y = seed(v);
        (y, v * y * y)
    };
    // 0.5·t is ((v·y)·y)/2, bit for bit the 0.5·v·y·y it replaced: halving
    // is exact, so the rounding does not move. Four multiplications, not six.
    y * (1.5 - 0.5 * t)
}

/// What the per-item functions read: the alarm state at the last boundary,
/// whether M has passed the declared count (the only thing the view reads
/// from M), and whether Q's variance has fallen below the declared σ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub alarm: bool,
    pub over: bool,
    pub low: bool,
}

const fn round_up(n: usize, align: usize) -> usize {
    n.div_ceil(align) * align
}

pub struct TsDetect;

impl Bss for TsDetect {
    type Item = Sample;
    type M = M;
    type Q = Q;
    type View = View;

    // M: s, ss (i128) + n, in_alarm, padded to i128's alignment;
    // Q: mean, var, up, down, y, seen (8 bytes each) + alarm and low,
    // padded to 8; View: alarm, over and low.
    const RESIDENT: usize = round_up(2 * size_of::<i128>() + 2 * 8, align_of::<i128>())
        + round_up(6 * 8 + 2 * size_of::<bool>(), 8)
        + 3 * size_of::<bool>();

    // Provisional (OPEN-7): the largest measured E that detects exactly the
    // anomalies E = 1 detects, tsdetect's declared tolerance. The verdict
    // reads the alarm state, and a frozen one is late by up to E - 1 items
    // (spec/open.md, OPEN-7 log; DESIGN-6).
    const EPOCH: usize = 4;

    fn init_q() -> Q {
        Q { mean: 0.0, var: 0.0, up: 0.0, down: 0.0, y: 0.0, seen: 0, alarm: false, low: false }
    }

    fn view(m: &M, q: &Q) -> View {
        View { alarm: q.alarm, over: m.n > MAX_N, low: q.low }
    }

    fn admits(v: &View) -> Result<(), Breach> {
        if v.over {
            Err(Breach::Count)
        } else if v.low {
            Err(Breach::Sigma)
        } else {
            Ok(())
        }
    }

    fn contribute(_: &View, x: &Sample) -> M {
        let f = x.fx as i128;
        M { s: f, ss: f * f, n: 1, in_alarm: 0 }
    }

    fn record(v: &View, _: &Sample) -> M {
        M { in_alarm: u64::from(v.alarm), ..M::empty() }
    }

    fn decide(v: &View, _: &Sample) -> Verdict {
        if v.alarm {
            Verdict::Pass
        } else {
            Verdict::Drop
        }
    }

    fn advance(q: Q, x: &Sample, _: &StepToken) -> Q {
        if q.seen == 0 {
            return Q { mean: x.x, seen: 1, ..q };
        }
        let alpha = RECIP[(q.seen as usize).min(SPAN - 1)];
        let d = x.x - q.mean;
        let sigma = q.var * q.y; // ≈ √var, without a square root (OPEN-2)
        // warm-up is not counted: its first variances are near 0 whatever
        // the input, and no alarm can rise in it
        let low = q.low || (q.seen >= WARMUP && q.var < VAR_MIN);
        let slack = K * sigma;
        let up = (q.up + d - slack).max(0.0).min(CAP * sigma);
        let down = (q.down - d - slack).max(0.0).min(CAP * sigma);
        let alarm = if q.alarm {
            !(up < L * sigma && down < L * sigma)
        } else {
            q.seen >= WARMUP && (up > H * sigma || down > H * sigma)
        };
        // the baseline learns only from what it calls normal
        let (mean, var) = if alarm {
            (q.mean, q.var)
        } else {
            (q.mean + alpha * d, (1.0 - alpha) * (q.var + alpha * d * d))
        };
        Q { mean, var, up, down, y: newton(var, newton(var, q.y)), seen: q.seen + 1, alarm, low }
    }
}
