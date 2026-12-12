// SPDX-License-Identifier: LicenseRef-Proprietary
//! aggregate — per-key statistics of a stream, and nothing else (OPEN-1
//! workload (a), first cut).
//!
//! Each item is a key in 0..KEYS and a value. The run keeps, per key, the
//! count, the exact sum and sum of squares of the value's fixed-point image,
//! and the minimum and maximum, and reports them when the stream ends
//! (`finalize`). No item passes: the output is the aggregate.
//!
//! Where it lands: all of it is M, a product of per-key commutative
//! monoids. Q is empty. Nothing is read per item, so the view is empty too:
//! `contribute` reads neither the view nor anything but the item, and every
//! verdict is Drop. E changes neither the verdicts nor M; it only sets how
//! often lanes merge.
//!
//! The key domain is a type-level constant: R grows with KEYS, and a key
//! outside it is refused by the input adapter (an item, unlike a container,
//! cannot grow the state: INV-1).
//!
//! Tier C: none.

use crate::driver::TextItem;
use crate::workloads::zscreen::Sample;
use crate::{Bss, Monoid, StepToken, Verdict};
use core::mem::{align_of, size_of};
use std::io::{self, Write};

/// Keys are 0..KEYS. 64 is an arbitrary first value (e.g. sensors on a bus).
pub const KEYS: usize = 64;

/// One input: a key and a value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keyed {
    pub key: u16,
    pub value: Sample,
}

impl TextItem for Keyed {
    /// `<key> <value>`
    fn parse(line: &str) -> Result<Self, String> {
        let mut it = line.split_whitespace();
        let (Some(k), Some(v), None) = (it.next(), it.next(), it.next()) else {
            return Err(format!("expected `<key> <value>`: {:?}", line.trim()));
        };
        let key: u16 = k.parse().map_err(|_| format!("not a key: {k:?}"))?;
        if key as usize >= KEYS {
            return Err(format!("key {key} outside 0..{KEYS}"));
        }
        let x: f64 = v.parse().map_err(|_| format!("not a number: {v:?}"))?;
        Ok(Keyed { key, value: Sample::new(x)? })
    }

    fn write(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(out, "{} {}", self.key, self.value.x)
    }
}

/// The statistics of one key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stats {
    /// Σ fx, Σ fx², exact.
    pub s: i128,
    pub ss: i128,
    pub n: u64,
    pub min: i64,
    pub max: i64,
}

impl Stats {
    const EMPTY: Stats = Stats { s: 0, ss: 0, n: 0, min: i64::MAX, max: i64::MIN };

    fn merge(self, o: Stats) -> Stats {
        Stats { s: self.s + o.s, ss: self.ss + o.ss, n: self.n + o.n, min: self.min.min(o.min), max: self.max.max(o.max) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct M {
    pub keys: [Stats; KEYS],
}

impl Monoid for M {
    fn empty() -> Self {
        M { keys: [Stats::EMPTY; KEYS] }
    }

    fn merge(self, o: Self) -> Self {
        let mut keys = self.keys;
        for (a, b) in keys.iter_mut().zip(o.keys) {
            *a = a.merge(b);
        }
        M { keys }
    }
}

pub struct Aggregate;

const SCALE: f64 = (1u64 << crate::workloads::zscreen::FRAC_BITS) as f64;

const fn round_up(n: usize, align: usize) -> usize {
    n.div_ceil(align) * align
}

impl Bss for Aggregate {
    type Item = Keyed;
    type M = M;
    type Q = ();
    type View = ();

    // M: per key s, ss (i128) + n, min, max (8 bytes each), padded to i128's
    // alignment; Q and View: nothing.
    const RESIDENT: usize = KEYS * round_up(2 * size_of::<i128>() + 3 * 8, align_of::<i128>());

    // Any E gives the same result here; it only sets how often lanes merge.
    const EPOCH: usize = 4096;

    fn init_q() {}

    fn view(_: &M, _: &()) {}

    fn contribute(_: &(), x: &Keyed) -> M {
        let f = x.value.fx;
        let mut m = M::empty();
        m.keys[x.key as usize] = Stats { s: f as i128, ss: (f as i128) * (f as i128), n: 1, min: f, max: f };
        m
    }

    fn record(_: &(), _: &Keyed) -> M {
        M::empty()
    }

    /// The definition builds a whole M (64 keys) per item and merges it;
    /// this updates the one key the item names. Merging the other keys with
    /// the empty statistics leaves them as they were, so the value is the
    /// same (checked against the definition in debug builds).
    fn absorb(mut m: M, _: &(), x: &Keyed) -> M {
        let f = x.value.fx;
        let k = &mut m.keys[x.key as usize];
        *k = k.merge(Stats { s: f as i128, ss: (f as i128) * (f as i128), n: 1, min: f, max: f });
        m
    }

    fn decide(_: &(), _: &Keyed) -> Verdict {
        Verdict::Drop
    }

    fn advance(_: (), _: &Keyed, _: &StepToken) {}

    /// One line per key seen: `key n mean sd min max`, the mean and standard
    /// deviation from the exact sums (computed once, at the end).
    fn finalize(m: &M, _: &(), out: &mut dyn Write) -> io::Result<()> {
        for (k, st) in m.keys.iter().enumerate() {
            if st.n == 0 {
                continue;
            }
            let n = st.n as f64;
            let mean = st.s as f64 / n / SCALE;
            let var = ((st.n as i128 * st.ss - st.s * st.s) as f64 / (n * n)).max(0.0) / (SCALE * SCALE);
            writeln!(
                out,
                "{k} {} {mean} {} {} {}",
                st.n,
                var.sqrt(),
                st.min as f64 / SCALE,
                st.max as f64 / SCALE
            )?;
        }
        Ok(())
    }
}
