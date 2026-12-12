// SPDX-License-Identifier: LicenseRef-Proprietary
//! The ρ lanes held to the Rust lanes, bit for bit (the M side written
//! twice; spec/bpu.md 5.3). Built with `--features rho`.
#![cfg(feature = "rho")]

use bpu::workloads::zscreen::{Sample, View, ZScreen, LIMIT};
use bpu::workloads::zscreen_rho::{ZScreenRho, ROWS};
use bpu::{Engine, Lanes, RustLanes, Verdict};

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
    /// Mostly N(0,1)-ish noise, some outliers, and now and then the edge of
    /// the domain.
    fn sample(&mut self) -> Sample {
        let x = match self.below(100) {
            0 => (LIMIT - 1e-6) * if self.below(2) == 0 { 1.0 } else { -1.0 },
            1..=3 => (self.unit() * 2.0 - 1.0) * (LIMIT - 1.0),
            4..=6 => ((0..4).map(|_| self.unit()).sum::<f64>() - 2.0) * 20.0,
            _ => (0..4).map(|_| self.unit()).sum::<f64>() - 2.0,
        };
        Sample::new(x).unwrap()
    }
}

fn stream(r: &mut Rng, n: usize) -> Vec<Sample> {
    (0..n).map(|_| r.sample()).collect()
}

/// Views a real run reaches, and the edge ones: no data yet, no spread.
fn views(r: &mut Rng) -> Vec<View> {
    let mut out = vec![bpu::init_view::<ZScreen>()];
    let mut eng = Engine::<ZScreen>::with_epoch(97);
    for x in stream(r, 5000) {
        eng.step(&x).unwrap();
        out.push(*eng.view());
    }
    out.dedup();
    let mut flat = Engine::<ZScreen>::with_epoch(10);
    for _ in 0..20 {
        flat.step(&Sample::new(1.5).unwrap()).unwrap();
    }
    out.push(*flat.view());
    // and one below the declared σ, whose records M counts (M::low)
    let mut quiet = Engine::<ZScreen>::with_epoch(10);
    for i in 0..40 {
        quiet.step(&Sample::new(1.5 + 1e-4 * (i % 3) as f64).unwrap()).unwrap();
    }
    assert!(quiet.view().low);
    out.push(*quiet.view());
    out
}

/// One segment, both lanes: same verdicts, same M.
#[test]
fn rho_segment_is_rust_segment() {
    let mut r = Rng(0xc0ffee);
    let mut rho = ZScreenRho::new().unwrap();
    let vs = views(&mut r);
    let lens = [1, 2, 3, ROWS / 2, ROWS - 1, ROWS];
    for case in 0..300 {
        let view = vs[r.below(vs.len() as u64) as usize];
        let n = if case < lens.len() { lens[case] } else { 1 + r.below(ROWS as u64) as usize };
        let items = stream(&mut r, n);
        let (mut want_v, mut got_v) = (Vec::new(), Vec::new());
        let want = Lanes::<ZScreen>::segment(&mut RustLanes::default(), &view, &items, &mut want_v);
        let got = rho.segment(&view, &items, &mut got_v);
        assert_eq!(got_v, want_v, "case {case}: verdicts, {n} rows, view {view:?}");
        assert_eq!(got, want, "case {case}: M, {n} rows, view {view:?}");
    }
}

/// The mask, not what padded rows hold, makes them the unit: a short
/// segment gives the same M and verdicts whatever the padding contains,
/// across the whole input domain.
#[test]
fn padding_content_does_not_leak() {
    let mut r = Rng(0xfade);
    let mut rho = ZScreenRho::new().unwrap();
    let vs = views(&mut r);
    let top = (1u64 << 31) as f64;
    let pads = [(0.0, 0.0), (top, LIMIT - 1e-6), (-top, -(LIMIT - 1e-6)), (12345.0, 0.2), (-1.0, 1e4)];
    for case in 0..60 {
        let view = vs[r.below(vs.len() as u64) as usize];
        let n = 1 + r.below(ROWS as u64 - 1) as usize;
        let items = stream(&mut r, n);
        let mut first: Option<(bpu::workloads::zscreen::M, Vec<Verdict>)> = None;
        for (fx, x) in pads {
            rho.pad_fx = fx;
            rho.pad_x = x;
            let mut v = Vec::new();
            let m = rho.segment(&view, &items, &mut v);
            match &first {
                None => first = Some((m, v)),
                Some(f) => assert_eq!(&(m, v), f, "case {case}: padding ({fx}, {x}) leaked, {n} rows"),
            }
        }
    }
    rho.pad_fx = 0.0;
    rho.pad_x = 0.0;
}

/// Whole runs: the engine with ρ lanes, fed in random calls, is the engine
/// stepping one item at a time, for epochs shorter and longer than a
/// kernel call.
#[test]
fn rho_run_is_sequential_run() {
    let mut r = Rng(0x1234);
    let mut rho = ZScreenRho::new().unwrap();
    for case in 0..20u64 {
        let n = 1 + r.below(30_000) as usize;
        let items = stream(&mut r, n);
        let e = [1, 7, 100, ROWS - 1, ROWS, ROWS + 1, 3 * ROWS + 5][case as usize % 7];

        let mut one = Engine::<ZScreen>::with_epoch(e);
        let want: Vec<Verdict> = items.iter().map(|x| one.step(x).unwrap()).collect();

        let mut eng = Engine::<ZScreen>::with_epoch(e);
        let mut got = Vec::new();
        let mut rest = &items[..];
        while !rest.is_empty() {
            let k = 1 + r.below(rest.len().min(3 * ROWS) as u64) as usize;
            eng.run(&mut rho, &rest[..k], &mut got).unwrap();
            rest = &rest[k..];
        }
        assert_eq!(got, want, "case {case}: E {e}");
        assert_eq!(eng.m(), one.m(), "case {case}: E {e}");
        assert_eq!(eng.q(), one.q(), "case {case}: E {e}");
    }
}
