// SPDX-License-Identifier: LicenseRef-Proprietary
//! Properties of the BSS core (spec/bpu.md 5.1).

use bpu::driver::{self, TextItem};
use bpu::workloads::zscreen::{self, Sample, ZScreen};
use bpu::workloads::zscreen_rho::{RHO_MAX_ROWS, RHO_MAX_TERM};
use bpu::{chain_q, init_view, lane_m, resident, Bss, Engine, Monoid, RustLanes, StepToken, Verdict};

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
/// lives in `ZScreen::RESIDENT`; the numbers are isolated here as
/// regression values). The breakdown is what OPEN-1 records.
#[test]
fn zscreen_resident_is_fixed() {
    use core::mem::size_of;
    assert_eq!(size_of::<zscreen::M>(), 320);
    assert_eq!(size_of::<zscreen::Q>(), 24);
    assert_eq!(size_of::<zscreen::View>(), 40);
    assert_eq!(resident::<ZScreen>(), 384);
}

/// Runs `items` with epoch `e`, simulating lanes: each epoch's items are
/// dealt to random lanes, each lane's M and verdicts come from the snapshot
/// alone, the parts merge in a random tree, and Q runs as one chain.
fn run_in_lanes(items: &[Sample], e: usize, r: &mut Rng) -> (Vec<Verdict>, zscreen::M, zscreen::Q) {
    let (mut m, mut q) = (zscreen::M::empty(), ZScreen::init_q());
    let mut view = init_view::<ZScreen>();
    let mut verdicts = vec![Verdict::Drop; items.len()];
    for (start, epoch) in epochs(items, e) {
        let lanes = 1 + r.below(8) as usize;
        let mut dealt: Vec<Vec<(usize, Sample)>> = vec![Vec::new(); lanes];
        for (j, x) in epoch.iter().enumerate() {
            dealt[r.below(lanes as u64) as usize].push((start + j, *x));
        }
        // each lane in its own (arbitrary) order: the lane result may not depend on it
        let mut parts = Vec::new();
        for lane in dealt.iter_mut().rev() {
            for (i, x) in lane.iter() {
                verdicts[*i] = ZScreen::decide(&view, x);
            }
            let xs: Vec<Sample> = lane.iter().map(|(_, x)| *x).collect();
            parts.push(lane_m::<ZScreen>(&view, &xs));
        }
        while parts.len() > 1 {
            let i = r.below(parts.len() as u64 - 1) as usize;
            let b = parts.remove(i + 1);
            parts[i] = parts[i].merge(b);
        }
        m = m.merge(parts[0]);
        q = chain_q::<ZScreen>(q, epoch);
        view = ZScreen::view(&m, &q);
    }
    (verdicts, m, q)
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
        let seq: Vec<Verdict> = items.iter().map(|x| eng.step(x).unwrap()).collect();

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
    let m = lane_m::<ZScreen>(&init_view::<ZScreen>(), &items);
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
            let c = driver::run(&mut eng, &mut RustLanes::default(), &text[..], &mut out, bulk).unwrap();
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

/// The epoch semantics: item i reads the view of all epochs before ⌊i/E⌋,
/// and the first epoch reads view(init()). A probe whose Q counts items,
/// whose M counts contributions, and whose view is both, makes this visible.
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

/// The items absorbed at the last boundary at or before item i: the view
/// item i reads was frozen there. Boundaries fall after 1, 2, 4, 8, 16
/// items, then every 10 (spec/bss.md 2.3).
fn last_boundary(i: u64) -> u64 {
    let mut b = 0;
    for len in bpu::epoch_lengths(PROBE_E as usize) {
        if b + len as u64 > i {
            return b;
        }
        b += len as u64;
    }
    unreachable!()
}

impl Bss for Probe {
    type Item = u64;
    type M = Count;
    type Q = u64;
    /// (M's count, Q) as frozen
    type View = (u64, u64);
    const RESIDENT: usize = 32;
    const EPOCH: usize = PROBE_E as usize;
    fn init_q() -> u64 {
        0
    }
    fn view(m: &Count, q: &u64) -> (u64, u64) {
        (m.0, *q)
    }
    fn contribute(v: &(u64, u64), i: &u64) -> Count {
        assert_eq!(v.0, last_boundary(*i), "contribute at {i} saw M off its epoch");
        Count(1)
    }
    fn record(v: &(u64, u64), i: &u64) -> Count {
        assert_eq!(v.1, last_boundary(*i), "record at {i} saw Q off its epoch");
        Count(0)
    }
    fn decide(v: &(u64, u64), i: &u64) -> Verdict {
        if v.1 == last_boundary(*i) && v.0 == v.1 {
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
fn every_per_item_read_is_the_epoch_view() {
    let mut eng = Engine::<Probe>::new();
    for i in 0..105u64 {
        assert_eq!(eng.step(&i).unwrap(), Verdict::Pass, "item {i}");
    }
    // the live state is exact; the view stops at the last boundary, after
    // 1, 2, 4, 8, 16, 26, ..., 96 items
    assert_eq!((eng.m().0, *eng.q()), (105, 105));
    assert_eq!(*eng.view(), (96, 96));
    let lens: Vec<usize> = bpu::epoch_lengths(10).take(8).collect();
    assert_eq!(lens, [1, 1, 2, 4, 8, 10, 10, 10]);
    let lens: Vec<usize> = bpu::epoch_lengths(1).take(4).collect();
    assert_eq!(lens, [1, 1, 1, 1]);
}

/// The view's contract: a pure function of (M, Q). On every boundary of a
/// run, recomputing it from the same (M, Q) gives the same bits, and it
/// equals the view a fresh run reaches at that boundary.
#[test]
fn view_is_a_pure_function_of_m_and_q() {
    let items = stream(11, 10_000);
    let e = 100;
    let mut a = Engine::<ZScreen>::with_epoch(e);
    let mut b = Engine::<ZScreen>::with_epoch(e);
    let mut boundaries = std::collections::BTreeSet::new();
    let mut at = 0;
    for len in bpu::epoch_lengths(e) {
        if at >= items.len() {
            break;
        }
        at += len;
        boundaries.insert(at);
    }
    for (i, x) in items.iter().enumerate() {
        a.step(x).unwrap();
        b.step(x).unwrap();
        if boundaries.contains(&(i + 1)) {
            let again = ZScreen::view(a.m(), a.q());
            assert_eq!(*a.view(), again, "boundary after item {i}");
            assert_eq!(a.view().inv_var.to_bits(), again.inv_var.to_bits());
            assert_eq!(*a.view(), *b.view());
        }
    }
}

/// The first epoch is item 0 alone, and it reads init(), defined with no
/// special case: zscreen drops it (an empty M has no spread to stand out
/// from). The next view is frozen right after it, whatever E.
#[test]
fn first_epoch_reads_init() {
    let items = stream(3, 50);
    for e in [1, 64, 4096] {
        let mut eng = Engine::<ZScreen>::with_epoch(e);
        assert_eq!(*eng.view(), init_view::<ZScreen>());
        assert_eq!(eng.step(&items[0]).unwrap(), Verdict::Drop);
        assert_eq!(*eng.view(), ZScreen::view(eng.m(), eng.q()), "E {e}: no boundary after item 0");
        assert_ne!(*eng.view(), init_view::<ZScreen>());
    }
}

#[test]
fn bad_input_names_its_line() {
    let mut eng = Engine::<ZScreen>::new();
    let e = driver::run(&mut eng, &mut RustLanes::default(), &b"1\n2\n\nx\n"[..], &mut Vec::new(), 2).unwrap_err();
    assert!(e.starts_with("line 4:"), "{e}");
    for bad in ["inf", "NaN", "40000", "-32768"] {
        let e = driver::run(&mut Engine::<ZScreen>::new(), &mut RustLanes::default(), bad.as_bytes(), &mut Vec::new(), 2)
            .unwrap_err();
        assert!(e.contains("not finite") || e.contains("out of range"), "{bad}: {e}");
    }
}

/// A workload that declares a count: its view admits items while M has
/// counted fewer than CAP. Odd items pass.
struct Capped;
const CAP: u64 = 20;

impl Bss for Capped {
    type Item = f64;
    type M = Count;
    type Q = ();
    /// M's count as frozen
    type View = u64;
    const RESIDENT: usize = 16;
    const EPOCH: usize = 4;
    fn init_q() {}
    fn view(m: &Count, _: &()) -> u64 {
        m.0
    }
    fn admits(v: &u64) -> Result<(), bpu::Breach> {
        if *v < CAP {
            Ok(())
        } else {
            Err(bpu::Breach::Count)
        }
    }
    fn contribute(_: &u64, _: &f64) -> Count {
        Count(1)
    }
    fn record(_: &u64, _: &f64) -> Count {
        Count(0)
    }
    fn decide(_: &u64, i: &f64) -> Verdict {
        if *i as u64 % 2 == 1 {
            Verdict::Pass
        } else {
            Verdict::Drop
        }
    }
    fn advance(_: (), _: &f64, _: &StepToken) {}
}

/// Past its declared count a run stops at the boundary whose view does not
/// admit, the same item in `step`, in lanes of any width and in the driver:
/// everything before keeps its verdict and M, nothing after is taken.
/// Boundaries fall after 1, 2, 4, 8, 12, 16, 20 items: the view after 20
/// refuses item 20 (0-based).
#[test]
fn a_run_stops_where_the_view_does_not_admit() {
    let items: Vec<f64> = (0..50).map(|i| i as f64).collect();
    let mut eng = Engine::<Capped>::new();
    for i in 0..CAP {
        assert_eq!(eng.step(&(i as f64)), Ok(if i % 2 == 1 { Verdict::Pass } else { Verdict::Drop }));
    }
    assert_eq!(eng.step(&(CAP as f64)), Err(bpu::Refused { absorbed: CAP as usize, breach: bpu::Breach::Count }));
    assert_eq!(eng.step(&(CAP as f64)), Err(bpu::Refused { absorbed: CAP as usize, breach: bpu::Breach::Count }), "refused again, nothing taken");
    assert_eq!(eng.m().0, CAP);
    for rows in [1, 3, 4, 7, 64] {
        let mut eng = Engine::<Capped>::new();
        let mut v = Vec::new();
        let r = eng.run(&mut RustLanes { max_rows: rows }, &items, &mut v);
        assert_eq!(r, Err(bpu::Refused { absorbed: CAP as usize, breach: bpu::Breach::Count }), "rows {rows}");
        assert_eq!(v.len(), CAP as usize, "rows {rows}: one verdict per item taken");
        assert_eq!(eng.m().0, CAP);
    }
    for bulk in [1, 5, 20, 21, 1000] {
        let text: String = items.iter().map(|i| format!("{i}\n")).collect();
        let mut out = Vec::new();
        let e = driver::run(&mut Engine::<Capped>::new(), &mut RustLanes::default(), text.as_bytes(), &mut out, bulk)
            .unwrap_err();
        assert!(e.contains("after 20 items"), "bulk {bulk}: {e}");
        let want: String = (0..CAP).filter(|i| i % 2 == 1).map(|i| format!("{i}\n")).collect();
        assert_eq!(String::from_utf8(out).unwrap(), want, "bulk {bulk}: the items before pass as decided");
    }
}

/// zscreen's declared count: the view admits at EXACT_MAX_N and not past
/// it, where its bounds are NO_BOUND's and exact_bounds is not called.
#[test]
fn zscreen_admits_up_to_its_declared_count() {
    use zscreen::{EXACT_MAX_N, NO_BOUND};
    let top = 1i128 << 31;
    let q = ZScreen::init_q();
    let at = |n: u64| {
        let n2 = n as i128;
        zscreen::M { n, s: 0, ss: n2 * top * top, ..zscreen::M::empty() }
    };
    let v = ZScreen::view(&at(EXACT_MAX_N), &q);
    assert!(!v.over && ZScreen::admits(&v).is_ok());
    let v = ZScreen::view(&at(EXACT_MAX_N + 1), &q);
    assert!(v.over && ZScreen::admits(&v) == Err(bpu::Breach::Count));
    assert_eq!((v.lo, v.hi), (-NO_BOUND, NO_BOUND));
    let v = ZScreen::view(&at(u64::MAX / 2), &q);
    assert!(v.over && ZScreen::admits(&v) == Err(bpu::Breach::Count));
}

/// The decision as first written: (n·fx − S)² > K²·(n·SS − S²), in i128.
fn reference_pass(n: u64, s: i128, ss: i128, fx: i64) -> bool {
    let n = n as i128;
    let a = n * fx as i128 - s;
    a * a > zscreen::K2 * (n * ss - s * s)
}

/// `exact_bounds` turns the product test into two comparisons without
/// changing a single verdict: on states reached by real streams, on tiny
/// and degenerate states, and on every fx around and at the bounds.
#[test]
fn bounds_agree_with_the_product_test() {
    use zscreen::exact_bounds;
    let mut r = Rng(0xb0b);
    let mut states: Vec<(u64, i128, i128)> = vec![(1, 5, 25), (2, 0, 2), (3, 3, 3), (2, 1, 1)];
    for case in 0..300 {
        let items = stream(case + 100, 1 + r.below(200) as usize);
        let (mut n, mut s, mut ss) = (0u64, 0i128, 0i128);
        for x in &items {
            n += 1;
            s += x.fx as i128;
            ss += (x.fx as i128).pow(2);
        }
        states.push((n, s, ss));
        // all items equal: no spread
        let f = items[0].fx as i128;
        states.push((n, n as i128 * f, n as i128 * f * f));
    }
    for (n, s, ss) in states {
        let (lo, hi) = exact_bounds(n, s, ss).unwrap();
        let mean = s / n as i128;
        let mut probes: Vec<i64> = vec![lo - 1, lo, lo + 1, hi - 1, hi, hi + 1, mean as i64];
        probes.extend((0..20).map(|_| (r.next() as i64) >> 33));
        for fx in probes {
            assert_eq!(fx > hi || fx < lo, reference_pass(n, s, ss, fx), "n {n} s {s} ss {ss} fx {fx}: lo {lo} hi {hi}");
        }
    }
}

/// The exact bounds' overflow bound (zscreen::EXACT_MAX_N), at its
/// extremes: the worst cases at the bound stay exact, the binding one
/// overflows past it, and ⌊2^30.5⌋ is the cut.
#[test]
fn exact_bounds_hold_up_to_their_limit() {
    use zscreen::{exact_bounds, EXACT_MAX_N};
    let top = 1i128 << 31; // the largest |fx| rounding can give
    let n = EXACT_MAX_N as i128;
    let half = n / 2;
    // largest spread: half the items at +2^31, half at −2^31
    assert!(exact_bounds(EXACT_MAX_N, (n - 2 * half) * top, n * top * top).is_some());
    // largest |S|: every item at −2^31 or every item at +2^31
    assert!(exact_bounds(EXACT_MAX_N, -n * top, n * top * top).is_some());
    assert!(exact_bounds(EXACT_MAX_N, n * top, n * top * top).is_some());
    // the binding term overflows past the bound
    let n2 = 2 * n;
    assert!(exact_bounds(2 * EXACT_MAX_N, 0, n2 * top * top).is_none());
    assert!((EXACT_MAX_N as u128).pow(2) <= 1u128 << 61);
    assert!((EXACT_MAX_N as u128 + 1).pow(2) > 1u128 << 61);
}

/// `Engine::run` (segments through lanes) is `Engine::step` (one item at a
/// time), whatever the segment limit and the epoch, and however the items
/// arrive in calls.
#[test]
fn segments_are_steps() {
    let mut r = Rng(0x5e9);
    for case in 0..100u64 {
        let items = stream(case + 900, 1 + r.below(6000) as usize);
        let e = 1 + r.below(3000) as usize;
        let rows = 1 + r.below(5000) as usize;

        let mut one = Engine::<ZScreen>::with_epoch(e);
        let want: Vec<Verdict> = items.iter().map(|x| one.step(x).unwrap()).collect();

        let mut eng = Engine::<ZScreen>::with_epoch(e);
        let mut lanes = RustLanes { max_rows: rows };
        let mut got = Vec::new();
        let mut rest = &items[..];
        while !rest.is_empty() {
            let k = 1 + r.below(rest.len() as u64) as usize;
            eng.run(&mut lanes, &rest[..k], &mut got).unwrap();
            rest = &rest[k..];
        }
        assert_eq!(got, want, "case {case}: E {e}, rows {rows}");
        assert_eq!(eng.m(), one.m(), "case {case}");
        assert_eq!(eng.q(), one.q(), "case {case}");
        assert_eq!(eng.view(), one.view(), "case {case}");
    }
}

/// The ρ kernel's exactness limit (zscreen_rho::RHO_MAX_ROWS): the largest
/// term is (2^16 − 1)², and the limit is the most rows whose sum of such
/// terms stays within 2^53. At the limit an f64 accumulation of the worst
/// term is exact; one more row breaks the condition.
#[test]
fn rho_row_limit_holds_exactly_to_its_bound() {
    // the largest term over the limb range
    let mut worst = 0u64;
    for fx in [-(1i64 << 31), (1i64 << 31), -1, 0, 65_535, -65_536, (1i64 << 31) - 1, -(1i64 << 31) + 65_535] {
        let hi = fx.div_euclid(65_536);
        let lo = fx.rem_euclid(65_536);
        for t in [hi * hi, (hi * lo).abs(), lo * lo, hi.abs(), lo] {
            worst = worst.max(t as u64);
        }
    }
    assert_eq!(worst, RHO_MAX_TERM);

    let rows = RHO_MAX_ROWS as u128;
    let limit = 1u128 << 53;
    assert!(rows * RHO_MAX_TERM as u128 <= limit);
    assert!((rows + 1) * RHO_MAX_TERM as u128 > limit);

    let mut acc = 0.0f64;
    for _ in 0..RHO_MAX_ROWS {
        acc += RHO_MAX_TERM as f64;
    }
    assert_eq!(acc as u128, rows * RHO_MAX_TERM as u128, "f64 sum at the limit is not exact");
}

/// The monoid's unit, where lanes use it: a segment padded with units (an
/// empty M merged in anywhere) gives the M of the segment alone.
#[test]
fn padding_with_the_unit_changes_nothing() {
    let mut r = Rng(0xbad);
    let view = {
        let mut eng = Engine::<ZScreen>::with_epoch(500);
        for x in stream(5, 1000) {
            eng.step(&x).unwrap();
        }
        *eng.view()
    };
    for case in 0..100u64 {
        let items = stream(case + 300, 1 + r.below(300) as usize);
        let alone = lane_m::<ZScreen>(&view, &items);
        let mut padded = zscreen::M::empty();
        for x in &items {
            for _ in 0..r.below(3) {
                padded = padded.merge(zscreen::M::empty());
            }
            padded = padded.merge(lane_m::<ZScreen>(&view, std::slice::from_ref(x)));
        }
        assert_eq!(padded, alone, "case {case}");
    }
}

/// `items` cut at the epoch boundaries for epoch length `e` (spec/bss.md
/// 2.3), each with the index of its first item.
fn epochs<T>(items: &[T], e: usize) -> Vec<(usize, &[T])> {
    let mut out = Vec::new();
    let mut at = 0;
    for len in bpu::epoch_lengths(e) {
        if at >= items.len() {
            break;
        }
        let end = (at + len).min(items.len());
        out.push((at, &items[at..end]));
        at = end;
    }
    out
}

/// The view's scale k moves no item to another bin: over views of every
/// size of variance, record's bin is the one d²/var gives unscaled, which is
/// what record computed before k (spec/open.md DESIGN-8). Powers of two move
/// no rounding, and an item clipped to ±8·2^k is past the top bound either way.
#[test]
fn record_scale_moves_no_bin() {
    let mut r = Rng(0x5ca1e);
    let unit = |r: &mut Rng| r.below(1 << 53) as f64 / (1u64 << 53) as f64;
    for case in 0..300_000 {
        // variances from 2^-90 to 2^60, and the mean across the input range
        let var = 2f64.powf(-90.0 + 150.0 * unit(&mut r)) * (1.0 + unit(&mut r));
        let mean = (unit(&mut r) * 2.0 - 1.0) * 32767.0;
        let q = zscreen::Q { mean, var, seen: 1 };
        let view = ZScreen::view(&<ZScreen as Bss>::M::empty(), &q);
        // items near the mean on the variance's scale, and anywhere in range
        let x = if case % 2 == 0 {
            mean + (unit(&mut r) * 2.0 - 1.0) * 10.0 * var.sqrt()
        } else {
            (unit(&mut r) * 2.0 - 1.0) * 32767.0
        };
        if !(x.abs() < zscreen::LIMIT) {
            continue;
        }
        let item = Sample::new(x).unwrap();
        let d = x - mean;
        let z2 = d * d * (1.0 / var);
        let want = zscreen::BOUNDS.iter().rposition(|&b| z2 >= b).unwrap_or(0);
        let got = ZScreen::record(&view, &item).hist.iter().position(|&c| c == 1).unwrap();
        assert_eq!(got, want, "case {case}: var {var:e}, mean {mean}, x {x}, view {view:?}");
    }
}
