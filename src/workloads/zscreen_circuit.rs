// SPDX-License-Identifier: LicenseRef-Proprietary
//! zscreen as its circuit computes it (hw/bsv/ZScreen.bsv): the reference
//! the circuit is checked against, bit for bit, as a BSS program of its own.
//!
//! It is not zscreen itself. zscreen keeps Q and the view's mean and 1/var
//! in f64; the circuit keeps them in fixed point, and so does this program:
//!   - Q: the EWMA at 40 fraction bits (spec/bpu.md 3.6, σ >= 2^-8), updated
//!     with shifts that floor (hw/bsv/ZScreenQ.bsv);
//!   - the view: zscreen's exact bounds, the mean at 28 fraction bits, and
//!     1/var as ⌊2^(e+28)/V⌋ (hw/bsv/ZScreenView.bsv);
//!   - record: the lane's two ρ programs at 64.28 and 40.28, whose products
//!     floor (hw/rho/bina.rho, binb.rho).
//!
//! Everything else is zscreen's own: the item's fixed-point image, M,
//! contribute, decide, and the declared count. So the verdicts and M but
//! its histogram do not read Q, and equal zscreen's exactly; the histogram
//! and Q are this program's, and differ from zscreen's only as the
//! declaration allows (bench/zcircuit.rs counts how far).

use crate::driver::TextItem;
use crate::workloads::zscreen::{self, Sample, BINS, EXACT_MAX_N, M};
use crate::{Breach, Bss, Monoid, StepToken, Verdict};
use std::io::{self, Write};

/// Q's fraction bits (spec/bpu.md 3.6).
pub const QF: u32 = 40;
/// The fraction bits the lane carries x, the mean and 1/var in.
pub const FB: u32 = 28;

/// One item as the circuit takes it: zscreen's fixed-point image, and x at
/// FB fraction bits, both made once, in the input adapter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Item {
    pub fx: i64,
    pub x28: i64,
}

impl Item {
    pub fn new(x: f64) -> Result<Item, String> {
        let s = Sample::new(x)?;
        Ok(Item { fx: s.fx, x28: (x * (1u64 << FB) as f64).round() as i64 })
    }
}

impl TextItem for Item {
    fn parse(line: &str) -> Result<Self, String> {
        let x: f64 = line.trim().parse().map_err(|_| format!("not a number: {:?}", line.trim()))?;
        Item::new(x)
    }

    fn write(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(out, "{}", self.x28 as f64 / (1u64 << FB) as f64)
    }
}

/// The EWMA in fixed point: mean at 17.40, variance at 31.40.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Q {
    pub mean: i64,
    pub var: u128,
    pub seen: bool,
}

/// What the lane reads, as the circuit's view builds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub lo: i64,
    pub hi: i64,
    /// Q's mean at FB fraction bits.
    pub mean: i64,
    /// 1/var · 4^k at FB fraction bits, in [2^FB, 2^(FB+2)); 0 while Q has
    /// no spread.
    pub inv_var: i64,
    pub k: i8,
    /// Past the declared count: no item is admitted.
    pub over: bool,
    /// Q's variance is below the declared σ's, 2^-16 (and above 0).
    pub low: bool,
}

pub struct ZScreenCircuit;

/// The lane's record: the bin of z² = ((x - mean)·2^-k)² · (1/var · 4^k),
/// with x - mean clipped to ±8·2^k, in the lane's integers.
pub fn bin(v: &View, x28: i64) -> usize {
    let fb = FB as i32;
    let k = v.k as i32;
    // bina, 64.28: x - mean, clipped to ±LIM
    let lim: i64 = if k >= 0 { (8i64 << fb) << k } else { (8i64 << fb) >> -k };
    let dc = (x28 - v.mean).clamp(-lim, lim);
    // the shift by 2^-k in Bluespec, then binb, 40.28: two products that floor
    let ds = if k >= 0 { dc >> k } else { dc << -k } as i128;
    let s2 = (ds * ds) >> FB;
    let z2 = (s2 * v.inv_var as i128) >> FB;
    // the bounds (i/4)² = i²/16 are exact at FB fraction bits
    (1..BINS as i128).filter(|&i| z2 >= (i * i) << (FB - 4)).count()
}

impl Bss for ZScreenCircuit {
    type Item = Item;
    type M = M;
    type Q = Q;
    type View = View;

    // M as zscreen's (320); Q: var (u128), mean and seen padded to 16; View: four
    // i64, and k and over padded to 8.
    const RESIDENT: usize = 320 + 2 * 16 + 5 * 8;

    const EPOCH: usize = zscreen::ZScreen::EPOCH;

    fn init_q() -> Q {
        Q { mean: 0, var: 0, seen: false }
    }

    fn view(m: &M, q: &Q) -> View {
        let (lo, hi) = zscreen::bounds(m);
        let over = m.n > EXACT_MAX_N;
        let mean = q.mean >> (QF - FB);
        if !q.seen || q.var == 0 {
            return View { lo, hi, mean, inv_var: 0, k: 0, over, low: false };
        }
        // the least even e with 2^e >= V: 2^e/V in [1, 4)
        let mut e = 0u32;
        while (1u128 << e) < q.var {
            e += 2;
        }
        let inv_var = ((1u128 << (e + FB)) / q.var) as i64;
        // the bits of the variance from 2^-16 up are all 0: a NOR in the circuit
        let low = q.var >> (QF - 16) == 0;
        View { lo, hi, mean, inv_var, k: ((e as i32 - QF as i32) / 2) as i8, over, low }
    }

    fn admits(v: &View) -> Result<(), Breach> {
        if v.over {
            Err(Breach::Count)
        } else {
            Ok(())
        }
    }

    fn contribute(_: &View, x: &Item) -> M {
        let f = x.fx as i128;
        M { n: 1, s: f, ss: f * f, min: x.fx, max: x.fx, hist: [0; BINS], low: 0 }
    }

    fn record(v: &View, x: &Item) -> M {
        let mut m = M::empty();
        if v.inv_var != 0 {
            m.hist[bin(v, x.x28)] = 1;
            m.low = u64::from(v.low);
        }
        m
    }

    fn decide(v: &View, x: &Item) -> Verdict {
        if x.fx > v.hi || x.fx < v.lo {
            Verdict::Pass
        } else {
            Verdict::Drop
        }
    }

    fn advance(q: Q, x: &Item, _: &StepToken) -> Q {
        let xf = x.x28 << (QF - FB);
        if !q.seen {
            return Q { mean: xf, var: 0, seen: true };
        }
        let d = (xf - q.mean) as i128;
        let t = q.var + (((d * d) >> QF) >> 6) as u128;
        Q { mean: q.mean + (d >> 6) as i64, var: t - (t >> 6), seen: true }
    }
}
