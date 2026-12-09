// SPDX-License-Identifier: AGPL-3.0-only
//! Properties of the BSS core (spec/bpu.md 5.1).

use bpu::driver::{self, TextItem};
use bpu::workloads::zscreen::{self, ZScreen};
use bpu::{lane_m, resident, Bss, Engine, Monoid, StepToken, Verdict};

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    /// Mostly N(0,1)-ish noise, with an occasional large outlier.
    fn sample(&mut self) -> f64 {
        let u = (0..4).map(|_| (self.next() >> 11) as f64 / (1u64 << 53) as f64).sum::<f64>() - 2.0;
        if self.below(50) == 0 {
            u * 20.0
        } else {
            u
        }
    }
}

fn stream(seed: u64, n: usize) -> Vec<f64> {
    let mut r = Rng(seed | 1);
    (0..n).map(|_| r.sample()).collect()
}

/// INV-1: the concrete R of this instantiation (the general formula lives in
/// `ZScreen::RESIDENT`; the number is isolated here as a regression value).
#[test]
fn zscreen_resident_is_fixed() {
    assert_eq!(resident::<ZScreen>(), (3 + zscreen::BINS) * 8 + 32);
    assert_eq!(resident::<ZScreen>(), 312);
}

/// INV-4: split a stream into random lanes, run each lane from the Q the
/// single chain had reached at its start, merge the parts in a random tree,
/// and get the M of the straight sequential run.
#[test]
fn m_is_independent_of_lane_split() {
    let mut r = Rng(0x5eed);
    for case in 0..200 {
        let items = stream(case + 1, 1 + r.below(3000) as usize);

        let mut eng = Engine::<ZScreen>::new();
        for x in &items {
            eng.step(x);
        }

        // random cut points
        let mut cuts: Vec<usize> = (0..r.below(12)).map(|_| r.below(items.len() as u64) as usize).collect();
        cuts.push(0);
        cuts.push(items.len());
        cuts.sort_unstable();
        cuts.dedup();

        let mut parts = Vec::new();
        let mut q = ZScreen::init_q();
        for w in cuts.windows(2) {
            let (m, q_end) = lane_m::<ZScreen>(q, &items[w[0]..w[1]]);
            parts.push(m);
            q = q_end;
        }
        assert_eq!(q, *eng.q(), "case {case}: Q chain differs");

        // merge in a random tree order
        while parts.len() > 1 {
            let i = r.below(parts.len() as u64 - 1) as usize;
            let b = parts.remove(i + 1);
            parts[i] = parts[i].merge(b);
        }
        let m = parts.pop().unwrap_or_else(zscreen::M::empty);
        assert_eq!(m, *eng.m(), "case {case}: {} items, cuts {:?}", items.len(), cuts);
    }
}

/// The unit of the monoid.
#[test]
fn empty_is_unit() {
    let items = stream(7, 500);
    let (m, _) = lane_m::<ZScreen>(ZScreen::init_q(), &items);
    assert_eq!(zscreen::M::empty().merge(m), m);
    assert_eq!(m.merge(zscreen::M::empty()), m);
}

/// OPEN-3 premise: the bulk size changes neither the output nor the state.
#[test]
fn output_is_independent_of_bulk_size() {
    let items = stream(42, 20_000);
    let mut text = Vec::new();
    for x in &items {
        x.write(&mut text).unwrap();
    }

    let mut reference: Option<(Vec<u8>, u64, u64)> = None;
    for bulk in [1, 2, 3, 7, 64, 1000, 4096, 19_999, 20_000, 1 << 20] {
        let mut eng = Engine::<ZScreen>::new();
        let mut out = Vec::new();
        let c = driver::run(&mut eng, &text[..], &mut out, bulk).unwrap();
        assert_eq!(c.items, items.len() as u64);
        assert_eq!(c.bulks, (items.len() as u64).div_ceil(bulk as u64));
        let got = (out, c.passed, eng.m().n);
        match &reference {
            None => reference = Some(got),
            Some(want) => assert_eq!(&got, want, "bulk {bulk}"),
        }
    }
    let (_, passed, _) = reference.unwrap();
    assert!(passed > 0 && passed < items.len() as u64 / 10, "screen should pass a few: {passed}");
}

/// The order of spec/bss.md 2.3: `record` sees Q before `advance`, `decide`
/// sees it after. A probe whose Q counts items makes both visible.
struct Probe;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen(u64);
impl Monoid for Seen {
    fn empty() -> Self {
        Seen(0)
    }
    fn merge(self, o: Self) -> Self {
        Seen(self.0 + o.0)
    }
}

impl Bss for Probe {
    type Item = u64;
    type M = Seen;
    type Q = u64;
    const RESIDENT: usize = 16;
    fn init_q() -> u64 {
        0
    }
    fn contribute(_: &u64) -> Seen {
        Seen(0)
    }
    /// Records, for item i (0-based, carried as the item), whether Q was still i.
    fn record(q: &u64, i: &u64, _: &StepToken) -> Seen {
        Seen(u64::from(*q == *i))
    }
    fn advance(q: u64, _: &u64, _: &StepToken) -> u64 {
        q + 1
    }
    fn decide(_: &Seen, q: &u64, i: &u64) -> Verdict {
        if *q == *i + 1 {
            Verdict::Pass
        } else {
            Verdict::Drop
        }
    }
}

#[test]
fn record_sees_q_before_advance_and_decide_after() {
    let mut eng = Engine::<Probe>::new();
    for i in 0..100u64 {
        assert_eq!(eng.step(&i), Verdict::Pass, "decide saw Q before advance at item {i}");
    }
    assert_eq!(eng.m().0, 100, "record saw Q after advance");
}

#[test]
fn bad_input_names_its_line() {
    let mut eng = Engine::<ZScreen>::new();
    let e = driver::run(&mut eng, &b"1\n2\n\nx\n"[..], &mut Vec::new(), 2).unwrap_err();
    assert!(e.starts_with("line 4:"), "{e}");
    let e = driver::run(&mut Engine::<ZScreen>::new(), &b"inf\n"[..], &mut Vec::new(), 2).unwrap_err();
    assert!(e.contains("not finite"), "{e}");
}
