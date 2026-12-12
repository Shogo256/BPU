// SPDX-License-Identifier: LicenseRef-Proprietary
//! tsdetect as its circuit computes it (hw/bsv/TsDetect.bsv): the reference
//! the circuit is checked against, bit for bit, as a BSS program of its own.
//!
//! It is not tsdetect itself. tsdetect keeps Q in f64; the circuit keeps it
//! in fixed point at 40 fraction bits (spec/bpu.md 3.6, σ >= 2^-8), and so
//! does this program (hw/bsv/TsQ.bsv, bench/tsfixed.rs): products floor, α
//! is the table 1/(n+1) rounded to 40 bits, K, H, L and CAP are shifts, and
//! y ≈ 1/√var takes tsdetect's two Newton steps, reseeded from the
//! variance's bit length by a power of two.
//!
//! Everything else is tsdetect's own: M, contribute, record, decide, the
//! view (the alarm, whether M has passed the declared count, and whether
//! Q's variance has fallen below the declared σ) and the declarations. The
//! variance compared is this program's, at 40 fraction bits: where it lies
//! within its rounding of 2^-16 the boundary where a run stops can differ
//! from tsdetect's. Unlike zscreen's, the verdicts read Q's
//! alarm, so they belong with the model, not with tsdetect: M equals
//! tsdetect's exactly; the verdicts, the count in alarm and Q are this
//! program's, and differ from tsdetect's only as the declaration allows
//! (spec/bpu.md 12; bench/tscircuit.rs counts how far).

use crate::workloads::tsdetect::{self, M, SPAN, WARMUP};
use crate::workloads::zscreen_circuit::Item;
use crate::{Breach, Bss, Monoid, StepToken, Verdict};

/// Q's fraction bits.
pub const QF: u32 = 40;
const ONE: i128 = 1 << QF;
/// tsdetect::VAR_MIN, 2^-16, at QF fraction bits: the variance is below it
/// when its bits from 2^-16 up are all 0.
const VAR_MIN: i128 = 1 << (QF - 16);

/// 1/(n+1) at QF fraction bits, rounded half up, for n < SPAN; SPAN = 256,
/// so the last is 2^-8, exact.
const RECIP: [i128; SPAN] = {
    let mut t = [0i128; SPAN];
    let mut i = 0;
    while i < SPAN {
        let n = i as i128 + 1;
        t[i] = (ONE + n / 2) / n;
        i += 1;
    }
    t
};

/// The baseline, the CUSUMs, y and the alarm, at QF fraction bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Q {
    pub mean: i128,
    pub var: i128,
    pub up: i128,
    pub down: i128,
    pub y: i128,
    /// Items seen, counted up to SPAN: all Q reads of it.
    pub seen: u32,
    pub alarm: bool,
    /// As tsdetect's: a past item read a variance below VAR_MIN.
    pub low: bool,
}

pub struct TsDetectCircuit;

fn mul(a: i128, b: i128) -> i128 {
    a.checked_mul(b).expect("a product past i128: the input left the declared widths") >> QF
}

/// One Newton step towards 1/√v, reseeding from v's bit length when v·y²
/// is outside (0.25, 2.25): y0 = 2^-⌈e/2⌉ for v in [2^e, 2^(e+1)).
fn newton(v: i128, y: i128) -> i128 {
    if v <= 0 {
        return 0;
    }
    let t = mul(mul(v, y), y);
    // the window (0.25, 2.25) and the halving as shifts: no division on the
    // per-item path (INV-6); t >= 0, so t >> 1 is t/2
    let (y, t) = if t > ONE >> 2 && t < (ONE * 9) >> 2 {
        (y, t)
    } else {
        let e = (128 - v.leading_zeros()) as i32 - 1 - QF as i32;
        let s = (e + 1) >> 1; // ⌈e/2⌉, an arithmetic shift
        let y = if s >= 0 { ONE >> s } else { ONE << -s };
        (y, mul(mul(v, y), y))
    };
    mul(y, ONE + (ONE >> 1) - (t >> 1))
}

impl Bss for TsDetectCircuit {
    type Item = Item;
    type M = M;
    type Q = Q;
    type View = tsdetect::View;

    // M as tsdetect's (48); Q: five i128 and seen, alarm and low, padded
    // to 16; View: the alarm, over and low.
    const RESIDENT: usize = 48 + 6 * 16 + 3;

    const EPOCH: usize = tsdetect::TsDetect::EPOCH;

    fn init_q() -> Q {
        Q::default()
    }

    fn view(m: &M, q: &Q) -> tsdetect::View {
        tsdetect::View { alarm: q.alarm, over: m.n > tsdetect::MAX_N, low: q.low }
    }

    fn admits(v: &tsdetect::View) -> Result<(), Breach> {
        tsdetect::TsDetect::admits(v)
    }

    fn contribute(_: &tsdetect::View, x: &Item) -> M {
        let f = x.fx as i128;
        M { s: f, ss: f * f, n: 1, in_alarm: 0 }
    }

    fn record(v: &tsdetect::View, _: &Item) -> M {
        M { in_alarm: u64::from(v.alarm), ..M::empty() }
    }

    fn decide(v: &tsdetect::View, _: &Item) -> Verdict {
        if v.alarm {
            Verdict::Pass
        } else {
            Verdict::Drop
        }
    }

    fn advance(q: Q, x: &Item, _: &StepToken) -> Q {
        let xf = (x.x28 as i128) << (QF - 28);
        if q.seen == 0 {
            return Q { mean: xf, seen: 1, ..q };
        }
        let alpha = RECIP[(q.seen as usize).min(SPAN - 1)];
        let d = xf - q.mean;
        let sigma = mul(q.var, q.y);
        let low = q.low || (q.seen as u64 >= WARMUP && q.var < VAR_MIN);
        let slack = sigma >> 1; // K = 1/2
        let cap = sigma << 4; // CAP = 16
        let up = (q.up + d - slack).max(0).min(cap);
        let down = (q.down - d - slack).max(0).min(cap);
        let alarm = if q.alarm {
            !(up < sigma && down < sigma) // L = 1
        } else {
            q.seen as u64 >= WARMUP && (up > sigma << 3 || down > sigma << 3) // H = 8
        };
        // the baseline learns only from what it calls normal
        let (mean, var) = if alarm {
            (q.mean, q.var)
        } else {
            let ad = mul(alpha, d);
            (q.mean + ad, mul(ONE - alpha, q.var + mul(ad, d)))
        };
        let y = newton(var, newton(var, q.y));
        Q { mean, var, up, down, y, seen: (q.seen + 1).min(SPAN as u32), alarm, low }
    }
}
