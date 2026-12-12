// SPDX-License-Identifier: LicenseRef-Proprietary
//! OPEN-7: what the epoch length E does to each workload's verdicts, item
//! by item, against E = 1 (the sequential meaning), and the largest E that
//! meets each workload's declared tolerance (spec/open.md, OPEN-7).
//!
//!   cargo run --release --example epochs
//!
//! Synthetic data, deterministic. For tsdetect it also reports, per
//! injected anomaly, whether it was caught and how late, since that is what
//! a frozen alarm state costs.

use bpu::workloads::topk::TopK;
use bpu::workloads::tsdetect::TsDetect;
use bpu::workloads::zscreen::{Sample, ZScreen};
use bpu::{chain_q, init_view, lane_m, Bss, Engine, Monoid, Verdict};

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
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// sum of four uniforms: mean 0, σ ≈ 0.577
    fn noise(&mut self) -> f64 {
        (0..4).map(|_| self.unit()).sum::<f64>() - 2.0
    }
}

const ES: [usize; 12] = [1, 2, 4, 8, 16, 32, 64, 128, 256, 1024, 4096, 16384];
const N: usize = 1_000_000;

fn verdicts<S: Bss>(items: &[S::Item], e: usize) -> Vec<bool> {
    let mut eng = Engine::<S>::with_epoch(e);
    items.iter().map(|x| eng.step(x).unwrap() == Verdict::Pass).collect()
}

struct Anomaly {
    at: usize,
    len: usize,
}

fn main() {
    // zscreen: noise with 2% outliers 20x wider (as in the earlier runs)
    let mut r = Rng(0x2c);
    let zs: Vec<Sample> = (0..N)
        .map(|_| {
            let w = if r.below(50) == 0 { 20.0 } else { 1.0 };
            Sample::new(r.noise() * w).unwrap()
        })
        .collect();
    let base = verdicts::<ZScreen>(&zs, 1);
    let passed1 = base.iter().filter(|&&p| p).count();
    println!("zscreen: {N} items, {passed1} pass at E=1");
    println!("  tolerance: verdicts differ from E=1 on under 0.01% of items");
    println!("  {:>6}  {:>8}  {:>10}  {:>10}", "E", "passed", "differ", "differ %");
    let mut best = 1;
    for e in ES {
        let v = verdicts::<ZScreen>(&zs, e);
        let differ = v.iter().zip(&base).filter(|(a, b)| a != b).count();
        let passed = v.iter().filter(|&&p| p).count();
        let frac = differ as f64 / N as f64;
        if frac < 1e-4 {
            best = e;
        }
        println!("  {e:>6}  {passed:>8}  {differ:>10}  {:>9.3}%", 100.0 * frac);
    }
    println!("  largest E within tolerance: {best}");

    // tsdetect: noise around 10 with level shifts of 3.5σ or 7σ, either sign,
    // lasting 1, 5, 20, 100 or 400 items, one every 5,000 items on average
    let mut r = Rng(0x75);
    let sigma = 0.577;
    let mut anomalies = Vec::new();
    let mut shift = vec![0.0; N];
    let mut i = 2_000;
    while i < N - 1_000 {
        let len = [1, 5, 20, 100, 400][r.below(5) as usize];
        let mag = [3.5, 7.0][r.below(2) as usize] * sigma * if r.below(2) == 0 { 1.0 } else { -1.0 };
        for s in &mut shift[i..i + len] {
            *s = mag;
        }
        anomalies.push(Anomaly { at: i, len });
        i += len + 2_000 + r.below(6_000) as usize;
    }
    let ts: Vec<Sample> = (0..N).map(|i| Sample::new(10.0 + r.noise() + shift[i]).unwrap()).collect();
    let base = verdicts::<TsDetect>(&ts, 1);
    // an anomaly counts as caught if a verdict passes from its start to
    // `window` items after its end
    let window = 100;
    let onset = |v: &[bool], a: &Anomaly| (a.at..(a.at + a.len + window).min(N)).find(|&i| v[i]).map(|i| i - a.at);
    let caught1: Vec<Option<usize>> = anomalies.iter().map(|a| onset(&base, a)).collect();
    let n_caught1 = caught1.iter().filter(|c| c.is_some()).count();
    println!();
    println!("tsdetect: {N} items, {} anomalies, {} caught at E=1", anomalies.len(), n_caught1);
    for len in [1, 5, 20, 100, 400] {
        let all = anomalies.iter().filter(|a| a.len == len).count();
        let got = anomalies.iter().zip(&caught1).filter(|(a, c)| a.len == len && c.is_some()).count();
        println!("  at E=1, length {len:>3}: {got}/{all} caught");
    }
    println!(
        "  {:>6}  {:>8}  {:>10}  {:>9}  {:>14}  {:>12}  {:>12}",
        "E", "passed", "differ", "differ %", "caught (of E=1)", "extra delay", "max extra"
    );
    let mut best = 1;
    let mut broken = false;
    for e in ES {
        let v = verdicts::<TsDetect>(&ts, e);
        let differ = v.iter().zip(&base).filter(|(a, b)| a != b).count();
        let passed = v.iter().filter(|&&p| p).count();
        let (mut still, mut sum, mut max) = (0, 0usize, 0usize);
        for (a, c1) in anomalies.iter().zip(&caught1) {
            if let (Some(d1), Some(d)) = (c1, onset(&v, a)) {
                still += 1;
                let extra = d.saturating_sub(*d1);
                sum += extra;
                max = max.max(extra);
            }
        }
        let mean = if still > 0 { sum as f64 / still as f64 } else { 0.0 };
        // tolerance: exactly the anomalies E = 1 detects
        let n_caught = anomalies.iter().filter(|a| onset(&v, a).is_some()).count();
        if !broken && still == n_caught1 && n_caught == n_caught1 {
            best = e;
        } else {
            broken = true;
        }
        println!(
            "  {e:>6}  {passed:>8}  {differ:>10}  {:>8.3}%  {:>8}/{:<5}  {mean:>12.1}  {max:>12}",
            100.0 * differ as f64 / N as f64,
            still,
            n_caught1
        );
    }
    println!("  tolerance: detects exactly the anomalies E=1 detects");
    println!("  largest E within tolerance: {best}");

    // topk: scores i.i.d., and scores on a slow upward drift (where the
    // K-th largest keeps rising, so a frozen one lags the most)
    for (name, drift) in [("i.i.d.", 0.0), ("upward drift", 1e-5)] {
        let mut r = Rng(0x7c);
        let tk: Vec<Sample> = (0..N).map(|i| Sample::new(r.noise() + drift * i as f64).unwrap()).collect();
        let base = verdicts::<TopK>(&tk, 1);
        let passed1 = base.iter().filter(|&&p| p).count();
        println!();
        println!("topk, {name}: {N} items, K = {}, {passed1} candidates at E=1", bpu::workloads::topk::K);
        println!("  tolerance: no candidate of E=1 missed, and extra candidates under 10% of E=1's");
        println!("  {:>6}  {:>10}  {:>8}  {:>10}  {:>8}", "E", "candidates", "missed", "extra", "extra %");
        let mut best = 1;
        let mut broken = false;
        for e in ES {
            let v = verdicts::<TopK>(&tk, e);
            let passed = v.iter().filter(|&&p| p).count();
            let missed = v.iter().zip(&base).filter(|(a, b)| !**a && **b).count();
            let extra = v.iter().zip(&base).filter(|(a, b)| **a && !**b).count();
            let frac = extra as f64 / passed1 as f64;
            if !broken && missed == 0 && frac < 0.10 {
                best = e;
            } else {
                broken = true;
            }
            println!("  {e:>6}  {passed:>10}  {missed:>8}  {extra:>10}  {:>7.1}%", 100.0 * frac);
        }
        println!("  largest E within tolerance: {best}");
    }

    first_epoch_breakdown();
    ramp();
}

/// The semantics before DESIGN-7, simulated outside the engine for
/// comparison: boundaries every E items from the start. Each item reads the
/// view of the last boundary, as in the engine; only the positions differ.
fn verdicts_fixed<S: Bss>(items: &[S::Item], e: usize) -> Vec<bool> {
    let (mut m, mut q, mut view) = (S::M::empty(), S::init_q(), init_view::<S>());
    let mut next = e; // the item count at which the next boundary falls
    let mut out = Vec::with_capacity(items.len());
    for (i, x) in items.iter().enumerate() {
        out.push(S::decide(&view, x) == Verdict::Pass);
        let one = std::slice::from_ref(x);
        m = m.merge(lane_m::<S>(&view, one));
        q = chain_q::<S>(q, one);
        if i + 1 == next {
            view = S::view(&m, &q);
            next += e;
        }
    }
    out
}

/// The engine's ramp-up boundaries (DESIGN-7) against the earlier fixed
/// ones: total difference from E = 1, and the boundaries the ramp adds.
fn ramp() {
    println!();
    println!("DESIGN-7: ramp-up boundaries (the engine: 1, 2, 4, ..., E, then every E) versus fixed E (before)");
    let mut r = Rng(0x2c);
    let zs: Vec<Sample> = (0..N)
        .map(|_| {
            let w = if r.below(50) == 0 { 20.0 } else { 1.0 };
            Sample::new(r.noise() * w).unwrap()
        })
        .collect();
    let base = verdicts::<ZScreen>(&zs, 1);
    println!("  zscreen: verdicts differing from E=1");
    println!("  {:>6}  {:>8}  {:>8}  {:>18}", "E", "fixed", "ramp", "boundaries added");
    for e in ES {
        let fixed = verdicts_fixed::<ZScreen>(&zs, e).iter().zip(&base).filter(|(a, b)| a != b).count();
        let ramp = verdicts::<ZScreen>(&zs, e).iter().zip(&base).filter(|(a, b)| a != b).count();
        println!("  {e:>6}  {fixed:>8}  {ramp:>8}  {:>18}", e.trailing_zeros());
    }
    for (name, drift) in [("i.i.d.", 0.0), ("upward drift", 1e-5)] {
        let mut r = Rng(0x7c);
        let tk: Vec<Sample> = (0..N).map(|i| Sample::new(r.noise() + drift * i as f64).unwrap()).collect();
        let base = verdicts::<TopK>(&tk, 1);
        let n1 = base.iter().filter(|&&p| p).count();
        println!("  topk, {name}: extra candidates ({n1} at E=1); missed");
        println!("  {:>6}  {:>8}  {:>8}  {:>8}  {:>8}", "E", "fixed", "ramp", "ramp %", "missed");
        for e in ES {
            let fixed = verdicts_fixed::<TopK>(&tk, e).iter().zip(&base).filter(|(a, b)| **a && !**b).count();
            let v = verdicts::<TopK>(&tk, e);
            let extra = v.iter().zip(&base).filter(|(a, b)| **a && !**b).count();
            let missed = v.iter().zip(&base).filter(|(a, b)| !**a && **b).count();
            println!("  {e:>6}  {fixed:>8}  {extra:>8}  {:>7.1}%  {missed:>8}", 100.0 * extra as f64 / n1 as f64);
        }
    }
}

/// How much of each difference from E = 1 lies in the first epoch, whose
/// items read view(init()), and how much after it: initialisation versus
/// the cost of freezing proper.
fn first_epoch_breakdown() {
    println!();
    println!("items 0..E (the ramp-up, epochs shorter than E) versus after:");

    let mut r = Rng(0x2c);
    let zs: Vec<Sample> = (0..N)
        .map(|_| {
            let w = if r.below(50) == 0 { 20.0 } else { 1.0 };
            Sample::new(r.noise() * w).unwrap()
        })
        .collect();
    let base = verdicts::<ZScreen>(&zs, 1);
    println!("  zscreen: verdicts differing from E=1");
    println!("  {:>6}  {:>8}  {:>12}  {:>8}  {:>12}", "E", "total", "ramp-up", "after", "after %");
    for e in ES {
        let v = verdicts::<ZScreen>(&zs, e);
        let (first, after) = split(&v, &base, e, |a, b| a != b);
        println!("  {e:>6}  {:>8}  {first:>12}  {after:>8}  {:>11.4}%", first + after, 100.0 * after as f64 / (N - e.min(N)) as f64);
    }

    // tsdetect, with the same data as above (regenerated from the same seed)
    let mut r = Rng(0x75);
    let mut shift = vec![0.0; N];
    let mut i = 2_000;
    while i < N - 1_000 {
        let len = [1, 5, 20, 100, 400][r.below(5) as usize];
        let mag = [3.5, 7.0][r.below(2) as usize] * 0.577 * if r.below(2) == 0 { 1.0 } else { -1.0 };
        for s in &mut shift[i..i + len] {
            *s = mag;
        }
        i += len + 2_000 + r.below(6_000) as usize;
    }
    let ts: Vec<Sample> = (0..N).map(|i| Sample::new(10.0 + r.noise() + shift[i]).unwrap()).collect();
    let base = verdicts::<TsDetect>(&ts, 1);
    println!("  tsdetect: verdicts differing from E=1 (the first anomaly starts at item 2000)");
    println!("  {:>6}  {:>8}  {:>12}  {:>8}", "E", "total", "ramp-up", "after");
    for e in ES {
        let v = verdicts::<TsDetect>(&ts, e);
        let (first, after) = split(&v, &base, e, |a, b| a != b);
        println!("  {e:>6}  {:>8}  {first:>12}  {after:>8}", first + after);
    }

    for (name, drift) in [("i.i.d.", 0.0), ("upward drift", 1e-5)] {
        let mut r = Rng(0x7c);
        let tk: Vec<Sample> = (0..N).map(|i| Sample::new(r.noise() + drift * i as f64).unwrap()).collect();
        let base = verdicts::<TopK>(&tk, 1);
        let passed1 = base.iter().filter(|&&p| p).count();
        println!("  topk, {name}: extra candidates ({passed1} at E=1)");
        println!("  {:>6}  {:>8}  {:>12}  {:>8}  {:>12}", "E", "total", "ramp-up", "after", "after % of E=1");
        for e in ES {
            let v = verdicts::<TopK>(&tk, e);
            let (first, after) = split(&v, &base, e, |a, b| a && !b);
            println!("  {e:>6}  {:>8}  {first:>12}  {after:>8}  {:>13.1}%", first + after, 100.0 * after as f64 / passed1 as f64);
        }
    }
}

/// (count in items 0..e, count in items e..) of positions where `pick` holds.
fn split(v: &[bool], base: &[bool], e: usize, pick: impl Fn(bool, bool) -> bool) -> (usize, usize) {
    let mut first = 0;
    let mut after = 0;
    for (i, (&a, &b)) in v.iter().zip(base).enumerate() {
        if pick(a, b) {
            if i < e {
                first += 1;
            } else {
                after += 1;
            }
        }
    }
    (first, after)
}
