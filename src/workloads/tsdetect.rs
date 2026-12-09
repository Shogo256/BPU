// SPDX-License-Identifier: AGPL-3.0-only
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
//! CUSUM, so the whole has no small composable form. Q is 48 bytes.
//!
//! Tier C: `advance` takes one square root per item (σ from the EWMA
//! variance). `view` cannot take it, because `advance` reads no view, and
//! must not, by INV-5's signature. Since OPEN-2's decision the per-item path
//! of a circuit has no square root (spec/bpu.md 3.2, INV-6); a Newton step
//! for 1/σ changes no verdict and its error is explained (spec/open.md,
//! OPEN-2). This reference keeps the square root until the switch is
//! decided, which must happen before F-3 holds a circuit to it bit for bit.

use crate::workloads::zscreen::Sample;
use crate::{Bss, Monoid, StepToken, Verdict};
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
/// costs a couple of items of delay on a shift of a few σ.
pub const H: f64 = 8.0;
/// Release threshold, in σ (hysteresis: L < H).
pub const L: f64 = 1.0;
/// CUSUM ceiling, in σ: without it a long anomaly piles the sum so high
/// that the alarm outlasts the anomaly by many times its length.
pub const CAP: f64 = 2.0 * H;
/// Items seen before the detector may alarm.
pub const WARMUP: u64 = SPAN as u64;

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
    pub seen: u64,
    pub alarm: bool,
}

/// What the per-item functions read: the alarm state at the last boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub alarm: bool,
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
    // Q: mean, var, up, down, seen (8 bytes each) + alarm, padded to 8;
    // View: alarm.
    const RESIDENT: usize = round_up(2 * size_of::<i128>() + 2 * 8, align_of::<i128>())
        + round_up(5 * 8 + size_of::<bool>(), 8)
        + size_of::<bool>();

    // Provisional (OPEN-7): the largest measured E that detects exactly the
    // anomalies E = 1 detects, tsdetect's declared tolerance. The verdict
    // reads the alarm state, and a frozen one is late by up to E - 1 items
    // (spec/open.md, OPEN-7 log; DESIGN-6).
    const EPOCH: usize = 4;

    fn init_q() -> Q {
        Q { mean: 0.0, var: 0.0, up: 0.0, down: 0.0, seen: 0, alarm: false }
    }

    fn view(_: &M, q: &Q) -> View {
        View { alarm: q.alarm }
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
        let sigma = q.var.sqrt(); // the tier-C operation a circuit replaces (OPEN-2)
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
        Q { mean, var, up, down, seen: q.seen + 1, alarm }
    }
}
