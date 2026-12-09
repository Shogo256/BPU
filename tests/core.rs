// SPDX-License-Identifier: AGPL-3.0-only
//! Properties of the BSS core (spec/bpu.md 5.1).

use bpu::driver::{self, TextItem};
use bpu::workloads::zscreen::{self, Sample, ZScreen};
use bpu::{chain_q, lane_m, resident, Bss, Engine, Monoid, Snapshot, StepToken, Verdict};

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

fn stream(seed: u64, n: usize) -> Vec<Sample> {
    let mut r = Rng(seed | 1);
    (0..n).map(|_| Sample::new(r.sample()).unwrap()).collect()
}

/// INV-1: the concrete sizes of this instantiation (the general formula
/// lives in `ZScreen::STATE`; the numbers are isolated here as regression
/// values).
#[test]
fn zscreen_state_is_fixed() {
    assert_eq!(ZScreen::STATE, 344);
    assert_eq!(resident::<ZScreen>(), 2 * 344);
}

/// Runs `items` with epoch `e`, simulating lanes: each epoch's items are
/// dealt to random lanes, each lane's M and verdicts come from the snapshot
/// alone, the parts merge in a random tree, and Q runs as one chain.
fn run_in_lanes(items: &[Sample], e: usize, r: &mut Rng) -> (Vec<Verdict>, zscreen::M, zscreen::Q) {
    let mut snap = Snapshot::<ZScreen>::init();
    let mut verdicts = vec![Verdict::Drop; items.len()];
    for (k, epoch) in items.chunks(e).enumerate() {
        let lanes = 1 + r.below(8) as usize;
        let mut dealt: Vec<Vec<(usize, Sample)>> = vec![Vec::new(); lanes];
        for (j, x) in epoch.iter().enumerate() {
            dealt[r.below(lanes as u64) as usize].push((k * e + j, *x));
        }
        // each lane in its own (arbitrary) order: the lane result may not depend on it
        let mut parts = Vec::new();
        for lane in dealt.iter_mut().rev() {
            for (i, x) in lane.iter() {
                verdicts[*i] = ZScreen::decide(&snap, x);
            }
            let xs: Vec<Sample> = lane.iter().map(|(_, x)| *x).collect();
            parts.push(lane_m::<ZScreen>(&snap, &xs));
        }
        while parts.len() > 1 {
            let i = r.below(parts.len() as u64 - 1) as usize;
            let b = parts.remove(i + 1);
            parts[i] = parts[i].merge(b);
        }
        snap = Snapshot { m: snap.m.merge(parts[0]), q: chain_q::<ZScreen>(snap.q, epoch) };
    }
    (verdicts, snap.m, snap.q)
}

/// Lane-count independence (spec/bpu.md 5.1), and with it INV-4: with E
/// fixed, any dealing of each epoch into lanes gives the verdicts, M and Q
/// of the sequential engine, bit for bit.
#[test]
fn result_is_independent_of_lanes() {
    let mut r = Rng(0x5eed);
    for case in 0..200u64 {
        let items = stream(case + 1, 1 + r.below(5000) as usize);
        let e = [1, 2, 7, 64, 1024, 4096][case as usize % 6];

        let mut eng = Engine::<ZScreen>::with_epoch(e);
        let seq: Vec<Verdict> = items.iter().map(|x| eng.step(x)).collect();

        let (par, m, q) = run_in_lanes(&items, e, &mut r);
        assert_eq!(par, seq, "case {case}: verdicts, E = {e}");
        assert_eq!(m, *eng.m(), "case {case}: M, E = {e}");
        assert_eq!(q, *eng.q(), "case {case}: Q, E = {e}");
    }
}

/// The unit of the monoid.
#[test]
fn empty_is_unit() {
    let items = stream(7, 500);
    let m = lane_m::<ZScreen>(&Snapshot::init(), &items);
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

    for e in [1, 100, 1024] {
        let mut reference: Option<(Vec<u8>, u64, zscreen::M)> = None;
        for bulk in [1, 2, 3, 7, 64, 1000, 1024, 4096, 19_999, 20_000, 1 << 20] {
            let mut eng = Engine::<ZScreen>::with_epoch(e);
            let mut out = Vec::new();
            let c = driver::run(&mut eng, &text[..], &mut out, bulk).unwrap();
            assert_eq!(c.items, items.len() as u64);
            assert_eq!(c.bulks, (items.len() as u64).div_ceil(bulk as u64));
            let got = (out, c.passed, *eng.m());
            match &reference {
                None => reference = Some(got),
                Some(want) => assert_eq!(&got, want, "E = {e}, bulk {bulk}"),
            }
        }
        let (_, passed, _) = reference.unwrap();
        assert!(passed > 0 && passed < items.len() as u64 / 10, "E = {e}: should pass a few, passed {passed}");
    }
}

/// The epoch semantics: item i reads the snapshot of all epochs before
/// ⌊i/E⌋, and the first epoch reads init(). A probe whose Q counts items
/// and whose M counts contributions makes both visible.
struct Probe;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Count(u64);
impl Monoid for Count {
    fn empty() -> Self {
        Count(0)
    }
    fn merge(self, o: Self) -> Self {
        Count(self.0 + o.0)
    }
}

/// The probe checks every read against the epoch it expects (the item is
/// its own index i), and fails loudly on a mismatch.
const PROBE_E: u64 = 10;

impl Bss for Probe {
    type Item = u64;
    type M = Count;
    type Q = u64;
    const STATE: usize = 16;
    const EPOCH: usize = PROBE_E as usize;
    fn init_q() -> u64 {
        0
    }
    fn contribute(s: &Snapshot<Self>, i: &u64) -> Count {
        assert_eq!(s.m.0, i / PROBE_E * PROBE_E, "contribute at {i} saw M off its epoch");
        Count(1)
    }
    fn record(s: &Snapshot<Self>, i: &u64) -> Count {
        assert_eq!(s.q, i / PROBE_E * PROBE_E, "record at {i} saw Q off its epoch");
        Count(0)
    }
    fn decide(s: &Snapshot<Self>, i: &u64) -> Verdict {
        if s.q == i / PROBE_E * PROBE_E && s.m.0 == s.q {
            Verdict::Pass
        } else {
            Verdict::Drop
        }
    }
    fn advance(q: u64, _: &u64, _: &StepToken) -> u64 {
        q + 1
    }
}

#[test]
fn every_per_item_read_is_the_epoch_snapshot() {
    let mut eng = Engine::<Probe>::new();
    for i in 0..105u64 {
        assert_eq!(eng.step(&i), Verdict::Pass, "item {i}");
    }
    // the live state is exact; the snapshot stops at the last boundary
    assert_eq!((eng.m().0, *eng.q()), (105, 105));
    assert_eq!((eng.snapshot().m.0, eng.snapshot().q), (100, 100));
}

/// The first epoch reads init() and is defined: zscreen drops everything
/// there (an empty M has no spread to stand out from), with no special case.
#[test]
fn first_epoch_reads_init() {
    let items = stream(3, 50);
    let mut eng = Engine::<ZScreen>::with_epoch(64);
    assert!(items.iter().all(|x| eng.step(x) == Verdict::Drop));
    assert_eq!(eng.snapshot().m, zscreen::M::empty());
}

#[test]
fn bad_input_names_its_line() {
    let mut eng = Engine::<ZScreen>::new();
    let e = driver::run(&mut eng, &b"1\n2\n\nx\n"[..], &mut Vec::new(), 2).unwrap_err();
    assert!(e.starts_with("line 4:"), "{e}");
    for bad in ["inf", "NaN", "40000", "-32768"] {
        let e = driver::run(&mut Engine::<ZScreen>::new(), bad.as_bytes(), &mut Vec::new(), 2).unwrap_err();
        assert!(e.contains("not finite") || e.contains("out of range"), "{bad}: {e}");
    }
}
