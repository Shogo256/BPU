// SPDX-License-Identifier: LicenseRef-Proprietary
//! topk — the top K of a stream, as a front filter (OPEN-1 workload (d),
//! first cut).
//!
//! Each item is a score. An item passes when it beats the K-th largest
//! score seen so far, so what passes is every candidate for the top K, for
//! a heavier stage behind to rank; once K scores are in, only better ones
//! get through. M is the top K itself.
//!
//! Where it lands: all of it is M. The top K of a multiset of scores is a
//! commutative monoid under "the K largest of the union" (the unit is the
//! empty list), exact on whole numbers, with no tie-breaking needed since
//! only values are kept. The verdict reads one scalar derived from M, the
//! K-th largest. There is nothing order dependent, so Q is empty (`()`).
//!
//! Staleness: the K-th largest only rises as items arrive, so a frozen one
//! is never above the live one. A verdict at any E therefore passes every
//! item E = 1 passes, and possibly more: E costs extra candidates, never a
//! missed one.
//!
//! Tier C: none. A verdict is one comparison; keeping the top K is an
//! insertion into a sorted list of K (K comparisons, in hardware side by
//! side).

use crate::workloads::zscreen::Sample;
use crate::{Bss, Monoid, StepToken, Verdict};
use core::mem::size_of;

/// How many scores the filter keeps.
pub const K: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct M {
    /// The largest scores (fixed-point images), descending; the first
    /// `len` are filled.
    pub top: [i64; K],
    pub len: u64,
    /// Items seen.
    pub n: u64,
}

impl Monoid for M {
    fn empty() -> Self {
        M { top: [i64::MIN; K], len: 0, n: 0 }
    }

    /// The K largest of both lists, merged in one pass.
    fn merge(self, o: Self) -> Self {
        let (a, b) = (&self.top[..self.len as usize], &o.top[..o.len as usize]);
        let mut top = [i64::MIN; K];
        let (mut i, mut j, mut k) = (0, 0, 0);
        while k < K && (i < a.len() || j < b.len()) {
            if j >= b.len() || (i < a.len() && a[i] >= b[j]) {
                top[k] = a[i];
                i += 1;
            } else {
                top[k] = b[j];
                j += 1;
            }
            k += 1;
        }
        M { top, len: k as u64, n: self.n + o.n }
    }
}

/// What the per-item functions read: the K-th largest score, or the
/// lowest i64 while fewer than K are in (then everything passes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub kth: i64,
}

pub struct TopK;

impl Bss for TopK {
    type Item = Sample;
    type M = M;
    type Q = ();
    type View = View;

    // M: top (K × 8) + len + n; Q: nothing; View: kth.
    const RESIDENT: usize = K * size_of::<i64>() + 2 * 8 + 8;

    // Provisional (OPEN-7): the largest measured E that misses no candidate
    // of E = 1 (true at every E, by the staleness property) and adds under
    // 10% more (an arbitrary placeholder: the stage behind decides how much
    // extra it takes), on the harder of the two measured streams (i.i.d.). The
    // first epoch reads view(init()), with no K-th yet, so its E items all
    // pass: most of the extra at large E.
    const EPOCH: usize = 64;

    fn init_q() {}

    fn view(m: &M, _: &()) -> View {
        View { kth: if m.len as usize == K { m.top[K - 1] } else { i64::MIN } }
    }

    fn contribute(_: &View, x: &Sample) -> M {
        let mut top = [i64::MIN; K];
        top[0] = x.fx;
        M { top, len: 1, n: 1 }
    }

    fn record(_: &View, _: &Sample) -> M {
        M::empty()
    }

    fn decide(v: &View, x: &Sample) -> Verdict {
        if x.fx > v.kth {
            Verdict::Pass
        } else {
            Verdict::Drop
        }
    }

    fn advance(_: (), _: &Sample, _: &StepToken) {}
}
