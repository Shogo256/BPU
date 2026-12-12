// SPDX-License-Identifier: LicenseRef-Proprietary
//! zscreen's circuit model (src/workloads/zscreen_circuit.rs) against
//! zscreen: what does not read Q must be equal, item for item.

use bpu::workloads::zscreen::{self, Sample, ZScreen};
use bpu::workloads::zscreen_circuit::{self, Item, ZScreenCircuit};
use bpu::{resident, Bss, Engine, Monoid, RustLanes, Verdict};

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn gauss(&mut self) -> f64 {
        let (u, v) = (self.unit().max(1e-300), self.unit());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }
}

/// Values of several spreads and centres, with outliers and steps.
fn stream(seed: u64, n: usize) -> Vec<f64> {
    let mut r = Rng(seed);
    (0..n)
        .map(|i| {
            let scale = [0.01, 1.0, 100.0, 3000.0][(i / 5000) % 4];
            let x = 7.0 + r.gauss() * scale * if r.unit() < 0.02 { 20.0 } else { 1.0 };
            x.clamp(-32767.0, 32767.0)
        })
        .collect()
}

#[test]
fn circuit_model_resident_is_fixed() {
    assert_eq!(resident::<ZScreenCircuit>(), 392);
}

/// decide and contribute read only M's bounds, never Q, so the verdicts and
/// M but its histogram are zscreen's, item for item and to the bit.
#[test]
fn what_does_not_read_q_is_zscreens() {
    for seed in [1, 2, 3] {
        let xs = stream(seed, 60_000);
        let mut a = Engine::<ZScreen>::new();
        let mut b = Engine::<ZScreenCircuit>::new();
        for (i, &x) in xs.iter().enumerate() {
            let va = a.step(&Sample::new(x).unwrap()).unwrap();
            let vb = b.step(&Item::new(x).unwrap()).unwrap();
            assert_eq!(va, vb, "seed {seed}, item {i}");
        }
        let (ma, mb) = (a.m(), b.m());
        assert_eq!((ma.n, ma.s, ma.ss, ma.min, ma.max), (mb.n, mb.s, mb.ss, mb.min, mb.max));
        assert_eq!(ma.hist.iter().sum::<u64>(), mb.hist.iter().sum::<u64>(), "the same items are recorded");
    }
}

/// Below the declared σ (an EWMA variance under 2^-16) zscreen does not stop:
/// M counts the items recorded there. f64 and the model count the same
/// items here. An item whose bin differs between them is counted, or else
/// its z² lies within 2·10^-5 of a bin's bound: inside the declaration the
/// lane still reads the mean and x at 28 fraction bits, about 10^-6 of z²
/// at σ = 2^-8, and an item that close to a bound can move uncounted (one
/// does here, z² = 0.99999922, under a variance 2.4% above 2^-16). The
/// data: runs at the range's edges, which take the EWMA variance towards 0,
/// and σ = 2^-8 and 10^-4 stretches; the start of each stream also counts,
/// as its first variances are small.
#[test]
fn every_record_that_moves_is_counted_below_the_declared_sigma() {
    let big = 32768.0 - 2f64.powi(-37);
    for seed in [4, 5] {
        let mut r = Rng(seed);
        let xs: Vec<f64> = (0..400_000)
            .map(|i| match ((i / 5000) % 4, i < 300_000) {
                (0, true) => -32768.0 + 2f64.powi(-37),
                (1, true) => big,
                (2, true) => if r.unit() < 0.5 { -32768.0 + 2f64.powi(-37) } else { big },
                (_, true) => (r.unit() - 0.5) * 65534.0,
                (0 | 1, false) => 3.0 + r.gauss() * 2f64.powi(-8),
                _ => -5.0 + r.gauss() * 1e-4,
            })
            .collect();
        let mut a = Engine::<ZScreen>::new();
        let mut b = Engine::<ZScreenCircuit>::new();
        let (mut moved, mut near) = (0, 0);
        for (i, &x) in xs.iter().enumerate() {
            let (ha, hb, la, lb) = (a.m().hist, b.m().hist, a.m().low, b.m().low);
            let v = *a.view();
            a.step(&Sample::new(x).unwrap()).unwrap();
            b.step(&Item::new(x).unwrap()).unwrap();
            let bin = |now: &[u64], before: &[u64]| now.iter().zip(before).position(|(p, q)| p != q);
            if bin(&a.m().hist, &ha) != bin(&b.m().hist, &hb) {
                moved += 1;
                let counted = a.m().low > la && b.m().low > lb;
                if !counted {
                    let d = x - v.mean;
                    let z2 = d * d * v.inv_var * zscreen::pow2(-2 * v.k as i32);
                    let close = zscreen::BOUNDS[1..].iter().any(|&b| (z2 - b).abs() <= 2e-5 * b);
                    assert!(close, "seed {seed}, item {i}: its bin moved, not counted, z² {z2} not near a bound");
                    near += 1;
                }
            }
        }
        assert_eq!(a.m().low, b.m().low, "seed {seed}");
        assert!(moved > near && a.m().low > 0, "seed {seed}: the data leaves the declaration ({moved} moved, {near} near a bound, {} counted)", a.m().low);
    }
}

/// Lanes of any width give the model's own result: it is a BSS program.
#[test]
fn circuit_model_is_independent_of_lanes() {
    let xs: Vec<Item> = stream(9, 40_000).iter().map(|&x| Item::new(x).unwrap()).collect();
    let mut one = Engine::<ZScreenCircuit>::new();
    let want: Vec<Verdict> = xs.iter().map(|x| one.step(x).unwrap()).collect();
    for rows in [1, 7, 64, 4096] {
        let mut eng = Engine::<ZScreenCircuit>::new();
        let mut got = Vec::new();
        eng.run(&mut RustLanes { max_rows: rows }, &xs, &mut got).unwrap();
        assert_eq!(got, want, "rows {rows}");
        assert_eq!(eng.m(), one.m(), "rows {rows}");
        assert_eq!(eng.q(), one.q(), "rows {rows}");
    }
}

/// The lane's record in integers puts each item in zscreen's bin wherever z²
/// is not within the 28-fraction-bit steps of a bin's bound.
#[test]
fn record_bin_is_zscreens_off_the_bounds() {
    let mut r = Rng(5);
    let mut checked = 0;
    for _ in 0..200_000 {
        let var = 2f64.powf(r.unit() * 40.0 - 16.0);
        let mean = (r.unit() - 0.5) * 1000.0;
        let x = (mean + r.gauss() * var.sqrt() * 4.0).clamp(-32767.0, 32767.0);
        // the f64 view, and the circuit's from the same mean and variance at
        // its widths
        let (inv_var, k) = zscreen::scale(1.0 / var);
        let fv = zscreen::View { lo: 0, hi: 0, mean, inv_var, k, over: false, low: false };
        let cv = zscreen_circuit::View {
            lo: 0,
            hi: 0,
            mean: (mean * (1u64 << 28) as f64).floor() as i64,
            inv_var: (inv_var * (1u64 << 28) as f64).floor() as i64,
            k,
            over: false,
            low: false,
        };
        let z2 = (x - mean) * (x - mean) / var;
        let near = (0..zscreen::BINS).any(|i| {
            let b = (i * i) as f64 / 16.0;
            (z2 - b).abs() <= 1e-6 * b.max(1.0)
        });
        if near || z2 > 60.0 {
            continue;
        }
        let want = ZScreen::record(&fv, &Sample::new(x).unwrap()).hist.iter().position(|&c| c == 1);
        let got = zscreen_circuit::bin(&cv, Item::new(x).unwrap().x28);
        assert_eq!(Some(got), want, "x {x}, mean {mean}, var {var}");
        checked += 1;
    }
    assert!(checked > 150_000, "{checked}");
}

#[test]
fn circuit_model_admits_up_to_zscreens_count() {
    let q = ZScreenCircuit::init_q();
    let mut m = zscreen::M::empty();
    m.n = zscreen::EXACT_MAX_N;
    assert!(ZScreenCircuit::admits(&ZScreenCircuit::view(&m, &q)).is_ok());
    m.n += 1;
    assert_eq!(ZScreenCircuit::admits(&ZScreenCircuit::view(&m, &q)), Err(bpu::Breach::Count));
}

// ---- tsdetect's circuit model (src/workloads/tsdetect_circuit.rs)

use bpu::workloads::tsdetect::TsDetect;
use bpu::workloads::tsdetect_circuit::TsDetectCircuit;

#[test]
fn tsdetect_circuit_model_resident_is_fixed() {
    assert_eq!(resident::<TsDetectCircuit>(), 147);
}

/// contribute reads no Q, so M's sums and count are tsdetect's; the count
/// in alarm reads the view, which is Q's, so it is the model's own.
#[test]
fn tsdetect_m_but_the_alarm_count_is_tsdetects() {
    for seed in [4, 5] {
        let xs = stream(seed, 30_000);
        let mut a = Engine::<TsDetect>::new();
        let mut b = Engine::<TsDetectCircuit>::new();
        for &x in &xs {
            a.step(&Sample::new(x).unwrap()).unwrap();
            b.step(&Item::new(x).unwrap()).unwrap();
        }
        let (ma, mb) = (a.m(), b.m());
        assert_eq!((ma.n, ma.s, ma.ss), (mb.n, mb.s, mb.ss), "seed {seed}");
    }
}

#[test]
fn tsdetect_circuit_model_is_independent_of_lanes() {
    let xs: Vec<Item> = stream(8, 20_000).iter().map(|&x| Item::new(x).unwrap()).collect();
    let mut one = Engine::<TsDetectCircuit>::new();
    let want: Vec<Verdict> = xs.iter().map(|x| one.step(x).unwrap()).collect();
    for rows in [1, 3, 64] {
        let mut eng = Engine::<TsDetectCircuit>::new();
        let mut got = Vec::new();
        eng.run(&mut RustLanes { max_rows: rows }, &xs, &mut got).unwrap();
        assert_eq!(got, want, "rows {rows}");
        assert_eq!(eng.m(), one.m(), "rows {rows}");
        assert_eq!(eng.q(), one.q(), "rows {rows}");
    }
}
