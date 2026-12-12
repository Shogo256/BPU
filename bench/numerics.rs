// SPDX-License-Identifier: LicenseRef-Proprietary
//! OPEN-5: which state fields can leave f64, for f32 or fixed point,
//! without changing what the workload decides; and whether tsdetect's
//! square root can become a Newton step (OPEN-2).
//!
//!   cargo run --release --example numerics
//!
//! Only two workloads hold floating-point state: zscreen's Q and view (its
//! verdict reads integer bounds only, so only the histogram `record` writes
//! can move) and tsdetect's Q (which drives its verdict). topk and
//! aggregate hold integers only.
//!
//! The production functions are mirrored here with a format per field.
//! Fixed point is emulated by rounding each stored value to a grid of
//! 2^-F: it measures the precision a field is stored at, not fixed-point
//! arithmetic inside each operation. With every field at f64 the mirrors
//! must give the production results bit for bit; that is checked first.

use bpu::workloads::tsdetect::{self, TsDetect};
use bpu::workloads::zscreen::{self, Sample, ZScreen, BOUNDS};
use bpu::{Engine, Verdict};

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
    fn noise(&mut self) -> f64 {
        (0..4).map(|_| self.unit()).sum::<f64>() - 2.0
    }
}

const N: usize = 1_000_000;
const FS: [u32; 7] = [8, 12, 16, 20, 24, 32, 40];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fmt {
    F64,
    F32,
    Fixed(u32),
}

impl Fmt {
    fn st(self, x: f64) -> f64 {
        match self {
            Fmt::F64 => x,
            Fmt::F32 => x as f32 as f64,
            Fmt::Fixed(f) => {
                let s = (1u64 << f) as f64;
                (x * s).round() / s
            }
        }
    }
    fn name(self) -> String {
        match self {
            Fmt::F64 => "f64".into(),
            Fmt::F32 => "f32".into(),
            Fmt::Fixed(f) => format!("fixed .{f}"),
        }
    }
}

// ---------------------------------------------------------------- tsdetect

#[derive(Clone, Copy)]
struct TsCfg {
    mean: Fmt,
    var: Fmt,
    up: Fmt,
    down: Fmt,
    newton: bool,
    /// Newton steps per item when `newton` (option (3) of OPEN-2 tries 2).
    steps: u8,
}

/// Sets one field's format in a configuration.
type TsSet = fn(TsCfg, Fmt) -> TsCfg;
type ZsSet = fn(ZsCfg, Fmt) -> ZsCfg;

const TS_F64: TsCfg = TsCfg { mean: Fmt::F64, var: Fmt::F64, up: Fmt::F64, down: Fmt::F64, newton: false, steps: 1 };

#[derive(Clone, Copy, Default)]
struct TsQ {
    mean: f64,
    var: f64,
    up: f64,
    down: f64,
    /// ≈ 1/√var, kept only by the Newton variant
    y: f64,
    seen: u64,
    alarm: bool,
}

/// A first guess at 1/√v from the bits of v: integer operations only.
fn seed(v: f64) -> f64 {
    f64::from_bits(0x5FE6_EB50_C7B5_37A9u64.wrapping_sub(v.to_bits() >> 1))
}

/// One Newton step towards 1/√v from y, re-seeding when y is far off; only
/// multiplications, a comparison, and integer operations on the bits.
fn newton(v: f64, y: f64) -> f64 {
    if v <= 0.0 {
        return 0.0;
    }
    let t = v * y * y;
    let (y, t) = if t > 0.25 && t < 2.25 {
        (y, t)
    } else {
        let y = seed(v);
        (y, v * y * y)
    };
    // 0.5·t is ((v·y)·y)/2, bit for bit the 0.5·v·y·y it replaced: halving
    // is exact, so the rounding does not move. Four multiplications, not six.
    y * (1.5 - 0.5 * t)
}

/// tsdetect's advance with a format per field (spec mirror of
/// src/workloads/tsdetect.rs), and the extremes of each field seen.
fn ts_advance(q: TsQ, x: f64, c: TsCfg, range: &mut [f64; 5]) -> TsQ {
    if q.seen == 0 {
        return TsQ { mean: c.mean.st(x), seen: 1, ..q };
    }
    let alpha = 1.0 / ((q.seen as usize).min(tsdetect::SPAN - 1) as f64 + 1.0);
    let d = x - q.mean;
    let sigma = if c.newton { q.var * q.y } else { q.var.sqrt() };
    if c.newton && q.var > 0.0 && q.seen >= tsdetect::WARMUP {
        // measurement only: how far the Newton σ is from the square root
        range[4] = range[4].max((sigma / q.var.sqrt() - 1.0).abs());
    }
    let slack = tsdetect::K * sigma;
    let up = c.up.st((q.up + d - slack).max(0.0).min(tsdetect::CAP * sigma));
    let down = c.down.st((q.down - d - slack).max(0.0).min(tsdetect::CAP * sigma));
    let alarm = if q.alarm {
        !(up < tsdetect::L * sigma && down < tsdetect::L * sigma)
    } else {
        q.seen >= tsdetect::WARMUP && (up > tsdetect::H * sigma || down > tsdetect::H * sigma)
    };
    let (mean, var) = if alarm {
        (q.mean, q.var)
    } else {
        (c.mean.st(q.mean + alpha * d), c.var.st((1.0 - alpha) * (q.var + alpha * d * d)))
    };
    let y = if c.newton { (0..c.steps).fold(q.y, |y, _| newton(var, y)) } else { 0.0 };
    for (r, v) in range.iter_mut().take(4).zip([mean, var, up, down]) {
        *r = r.max(v.abs());
    }
    TsQ { mean, var, up, down, y, seen: q.seen + 1, alarm }
}

fn ts_run(items: &[Sample], c: TsCfg) -> (Vec<bool>, [f64; 5]) {
    let mut q = TsQ::default();
    let mut range = [0.0; 5];
    // E = 1 (the sequential meaning): the verdict reads the alarm just
    // advanced over, as the engine's view does at E = 1
    let v = items
        .iter()
        .map(|x| {
                q = ts_advance(q, x.x, c, &mut range);
            q.alarm
        })
        .collect();
    (v, range)
}

struct Anomaly {
    at: usize,
    len: usize,
}

/// The data of bench/epochs.rs (seed 0x75), scaled: noise of σ ≈ 0.577·scale
/// around 10·scale, level shifts of 3.5σ or 7σ lasting 1 to 400 items.
fn ts_data(scale: f64) -> (Vec<Sample>, Vec<Anomaly>) {
    let mut r = Rng(0x75);
    let mut anomalies = Vec::new();
    let mut shift = vec![0.0; N];
    let mut i = 2_000;
    while i < N - 1_000 {
        let len = [1, 5, 20, 100, 400][r.below(5) as usize];
        let mag = [3.5, 7.0][r.below(2) as usize] * 0.577 * if r.below(2) == 0 { 1.0 } else { -1.0 };
        for s in &mut shift[i..i + len] {
            *s = mag;
        }
        anomalies.push(Anomaly { at: i, len });
        i += len + 2_000 + r.below(6_000) as usize;
    }
    let items = (0..N).map(|i| Sample::new(scale * (10.0 + r.noise() + shift[i])).unwrap()).collect();
    (items, anomalies)
}

fn caught(v: &[bool], an: &[Anomaly]) -> usize {
    an.iter().filter(|a| (a.at..(a.at + a.len + 100).min(N)).any(|i| v[i])).count()
}

fn tsdetect_study() {
    for scale in [1.0, 100.0] {
        let (items, an) = ts_data(scale);
        // the mirror at f64 is the production workload, bit for bit
        let mut eng = Engine::<TsDetect>::with_epoch(1);
        let prod: Vec<bool> = items.iter().map(|x| eng.step(x).unwrap() == Verdict::Pass).collect();
        // production is two Newton steps (OPEN-2); its mirror must match it.
        // The engine's verdict at E = 1 reads the view frozen after the
        // previous item, so it lags the mirror's by one.
        let (prod_mirror, _) = ts_run(&items, TsCfg { newton: true, steps: 2, ..TS_F64 });
        let lag: Vec<bool> = std::iter::once(false).chain(prod_mirror.iter().copied()).take(N).collect();
        assert_eq!(prod, lag, "the two-step Newton mirror of tsdetect is not the workload");
        // the comparisons below keep the square root as their reference, as
        // when they were first measured
        let (base, range) = ts_run(&items, TS_F64);
        let n1 = caught(&base, &an);
        println!();
        println!("tsdetect, values around {} (σ ≈ {:.3}): {} anomalies caught at f64", 10.0 * scale, 0.577 * scale, n1);
        println!(
            "  largest |value| seen: mean {:.4e}, var {:.4e}, up {:.4e}, down {:.4e}",
            range[0], range[1], range[2], range[3]
        );
        println!("  one field at a time, the rest at f64: verdicts differing / anomalies caught");
        let fields: [(&str, TsSet); 4] = [
            ("mean", |c, f| TsCfg { mean: f, ..c }),
            ("var", |c, f| TsCfg { var: f, ..c }),
            ("up", |c, f| TsCfg { up: f, ..c }),
            ("down", |c, f| TsCfg { down: f, ..c }),
        ];
        let fmts: Vec<Fmt> = std::iter::once(Fmt::F32).chain(FS.iter().map(|&f| Fmt::Fixed(f))).collect();
        print!("  {:>6}", "field");
        for f in &fmts {
            print!("  {:>14}", f.name());
        }
        println!();
        for (name, set) in fields {
            print!("  {name:>6}");
            for f in &fmts {
                let (v, _) = ts_run(&items, set(TS_F64, *f));
                let differ = v.iter().zip(&base).filter(|(a, b)| a != b).count();
                print!("  {:>8} {:>3}/{n1}", differ, caught(&v, &an));
            }
            println!();
        }
        println!("  every field at once:");
        for f in &fmts {
            let c = TsCfg { mean: *f, var: *f, up: *f, down: *f, newton: false, steps: 1 };
            let (v, _) = ts_run(&items, c);
            let differ = v.iter().zip(&base).filter(|(a, b)| a != b).count();
            println!("  {:>14}: {differ:>8} differ, {:>3}/{n1} caught", f.name(), caught(&v, &an));
        }
        println!("  Newton step for 1/σ in place of the square root:");
        for f in std::iter::once(Fmt::F64).chain(fmts.iter().copied()) {
            let c = TsCfg { mean: f, var: f, up: f, down: f, newton: true, steps: 1 };
            let (v, r) = ts_run(&items, c);
            let differ = v.iter().zip(&base).filter(|(a, b)| a != b).count();
            println!(
                "  {:>14}: {differ:>8} differ, {:>3}/{n1} caught, largest |σ_newton/σ − 1| after warm-up {:.2e}",
                f.name(),
                caught(&v, &an),
                r[4]
            );
        }
    }
}

// ---------------------------------------------------------------- zscreen

#[derive(Clone, Copy)]
struct ZsCfg {
    mean: Fmt,
    var: Fmt,
    inv_var: Fmt,
}

/// zscreen's histogram at E = 1 with a format per field: Q's EWMA mean and
/// variance, and the view's reciprocal of the variance.
fn zs_hist(items: &[Sample], c: ZsCfg, range: &mut [f64; 3]) -> Vec<usize> {
    let (mut mean, mut var, mut seen) = (0.0f64, 0.0f64, 0u64);
    let mut bins = Vec::with_capacity(items.len());
    for x in items {
        // view of the state before this item (E = 1)
        let inv = 1.0 / var;
        let inv_var = c.inv_var.st(if seen > 0 && var > 0.0 && inv.is_finite() { inv } else { 0.0 });
        if inv_var != 0.0 {
            let d = x.x - mean;
            let z2 = d * d * inv_var;
            bins.push(BOUNDS.iter().rposition(|&b| z2 >= b).unwrap_or(0));
        } else {
            bins.push(usize::MAX);
        }
        // advance
        if seen == 0 {
            mean = c.mean.st(x.x);
            var = 0.0;
        } else {
            let d = x.x - mean;
            mean = c.mean.st(mean + zscreen::ALPHA * d);
            var = c.var.st((1.0 - zscreen::ALPHA) * (var + zscreen::ALPHA * d * d));
        }
        seen += 1;
        for (r, v) in range.iter_mut().zip([mean, var, inv_var]) {
            *r = r.max(v.abs());
        }
    }
    bins
}

fn zscreen_study() {
    let mut r = Rng(0x2c);
    let items: Vec<Sample> = (0..N)
        .map(|_| {
            let w = if r.below(50) == 0 { 20.0 } else { 1.0 };
            Sample::new(r.noise() * w).unwrap()
        })
        .collect();
    let f64s = ZsCfg { mean: Fmt::F64, var: Fmt::F64, inv_var: Fmt::F64 };
    let mut range = [0.0; 3];
    let base = zs_hist(&items, f64s, &mut range);
    // the mirror at f64 is the production workload, bit for bit
    let mut eng = Engine::<ZScreen>::with_epoch(1);
    for x in &items {
        eng.step(x).unwrap();
    }
    let mut hist = [0u64; zscreen::BINS];
    for &b in &base {
        if b != usize::MAX {
            hist[b] += 1;
        }
    }
    assert_eq!(hist, eng.m().hist, "the f64 mirror of zscreen is not the workload");
    println!("zscreen (verdicts read integer bounds only: identical in every format; the histogram can move)");
    println!("  largest |value| seen: mean {:.4e}, var {:.4e}, inv_var {:.4e}", range[0], range[1], range[2]);
    println!("  one field at a time, the rest at f64: items recorded in a different bin");
    let fields: [(&str, ZsSet); 3] = [
        ("mean", |c, f| ZsCfg { mean: f, ..c }),
        ("var", |c, f| ZsCfg { var: f, ..c }),
        ("inv_var", |c, f| ZsCfg { inv_var: f, ..c }),
    ];
    let fmts: Vec<Fmt> = std::iter::once(Fmt::F32).chain(FS.iter().map(|&f| Fmt::Fixed(f))).collect();
    print!("  {:>7}", "field");
    for f in &fmts {
        print!("  {:>9}", f.name());
    }
    println!();
    for (name, set) in fields {
        print!("  {name:>7}");
        for f in &fmts {
            let v = zs_hist(&items, set(f64s, *f), &mut [0.0; 3]);
            let moved = v.iter().zip(&base).filter(|(a, b)| a != b).count();
            print!("  {moved:>9}");
        }
        println!();
    }
}

/// Where the Newton σ strays from the square root: the error's
/// distribution after warm-up, and the items around its largest values,
/// with what the variance did there.
fn newton_trace() {
    let (items, an) = ts_data(1.0);
    let c = TsCfg { mean: Fmt::F64, var: Fmt::F64, up: Fmt::F64, down: Fmt::F64, newton: true, steps: steps() };
    let mut q = TsQ::default();
    let mut range = [0.0; 5];
    // per item: (relative error of the σ it used, var before, var after,
    // d/σ, alarm after)
    let mut rows: Vec<(f64, f64, f64, f64, bool)> = Vec::with_capacity(N);
    for x in &items {
        let before = q;
        q = ts_advance(q, x.x, c, &mut range);
        let (err, z) = if before.var > 0.0 && before.seen >= tsdetect::WARMUP {
            let s = before.var.sqrt();
            ((before.var * before.y / s - 1.0).abs(), (x.x - before.mean) / s)
        } else {
            (0.0, 0.0)
        };
        rows.push((err, before.var, q.var, z, q.alarm));
    }
    let in_anomaly = |i: usize| an.iter().find(|a| i >= a.at && i < a.at + a.len).map(|a| a.len);
    println!();
    println!("tsdetect, Newton σ ({} step(s) per item): where |σ_newton/σ − 1| comes from (values around 10, after warm-up)", steps());
    for t in [1e-2, 1e-3, 1e-4, 1e-6, 1e-9] {
        let n = rows.iter().filter(|r| r.0 > t).count();
        println!("  items with error > {t:.0e}: {n}");
    }
    let mut idx: Vec<usize> = (0..N).collect();
    idx.sort_by(|&a, &b| rows[b].0.total_cmp(&rows[a].0));
    let mut shown: Vec<usize> = Vec::new();
    for &i in idx.iter() {
        if shown.iter().any(|&j| i.abs_diff(j) < 10) {
            continue;
        }
        shown.push(i);
        if shown.len() == 4 {
            break;
        }
    }
    for &i in &shown {
        println!("  around item {i} (largest errors, one per neighbourhood):");
        println!("  {:>8}  {:>9}  {:>11}  {:>11}  {:>9}  {:>6}  {:>10}", "item", "d/σ", "var before", "var after", "var jump", "alarm", "error");
        let lo = i.saturating_sub(3);
        for (j, &(err, vb, va, z, alarm)) in rows.iter().enumerate().skip(lo).take((i + 4).min(N) - lo) {
            let jump = if vb > 0.0 { va / vb - 1.0 } else { 0.0 };
            let tag = match in_anomaly(j) {
                Some(len) => format!("  in a shift of length {len}"),
                None => String::new(),
            };
            println!("  {j:>8}  {z:>9.3}  {vb:>11.5}  {va:>11.5}  {:>8.2}%  {:>6}  {err:>10.2e}{tag}", 100.0 * jump, alarm);
        }
    }
}

/// With BPU_TS_FILE set: run the tsdetect mirror, square root and Newton,
/// over that file at E = 1, and write the items each passes to
/// `<file>.mirror-sqrt` and `<file>.mirror-newton`, in the CLI's format, to
/// be compared with the production binaries' output.
fn mirror_on_file(path: &str) {
    use bpu::driver::TextItem;
    let items: Vec<Sample> =
        std::fs::read_to_string(path).unwrap().lines().filter(|l| !l.trim().is_empty()).map(|l| Sample::parse(l).unwrap()).collect();
    for (name, newton) in [("sqrt", false), ("newton", true)] {
        let c = TsCfg { newton, steps: steps(), ..TS_F64 };
        let (alarm, _) = ts_run(&items, c);
        // the engine's verdict at E = 1 is the alarm after the previous item
        let mut out = Vec::new();
        for (i, x) in items.iter().enumerate() {
            if i > 0 && alarm[i - 1] {
                x.write(&mut out).unwrap();
            }
        }
        std::fs::write(format!("{path}.mirror-{name}"), out).unwrap();
    }
}

/// One labeled anomaly: where, how long, how large (in σ), and whether it
/// was built to graze the alarm threshold.
struct Labeled {
    at: usize,
    len: usize,
    size: f64,
    grazing: bool,
}

/// Data built to put anomalies right at the alarm threshold. For a shift of
/// s·σ lasting n items the CUSUM peaks near n·(s − K)·σ, so a grazing
/// anomaly takes s = K + t/n with t drawn evenly from [6, 10]: its peak
/// falls on either side of H = 8. Lengths 1 to 20 for those; the rest are
/// ordinary shifts, s in [2, 9], 20 to 400 long. Either sign.
fn ts_labeled(seed: u64, n: usize) -> (Vec<Sample>, Vec<Labeled>) {
    let sigma = 0.577;
    let mut r = Rng(seed);
    let mut shift = vec![0.0; n];
    let mut labels = Vec::new();
    let mut i = 2_000;
    while i < n - 1_000 {
        let sign = if r.below(2) == 0 { 1.0 } else { -1.0 };
        let (len, size, grazing) = if r.below(10) < 7 {
            let len = [1, 2, 3, 4, 5, 8, 10, 15, 20][r.below(9) as usize];
            let target = 6.0 + 4.0 * r.unit();
            (len, tsdetect::K + target / len as f64, true)
        } else {
            ([20, 100, 400][r.below(3) as usize], 2.0 + 7.0 * r.unit(), false)
        };
        for s in &mut shift[i..(i + len).min(n)] {
            *s = sign * size * sigma;
        }
        labels.push(Labeled { at: i, len, size, grazing });
        i += len + 3_000 + r.below(5_000) as usize;
    }
    let items = (0..n).map(|i| Sample::new(10.0 + r.noise() + shift[i]).unwrap()).collect();
    (items, labels)
}

/// The alarm after each item, and the CUSUM peak max(up, down)/σ it reached
/// at each item (σ as the item used it).
fn ts_trace(items: &[Sample], c: TsCfg) -> (Vec<bool>, Vec<f64>) {
    let mut q = TsQ::default();
    let mut range = [0.0; 5];
    let mut alarm = Vec::with_capacity(items.len());
    let mut peak = Vec::with_capacity(items.len());
    for x in items {
        let sigma = if c.newton { q.var * q.y } else { q.var.sqrt() };
        q = ts_advance(q, x.x, c, &mut range);
        alarm.push(q.alarm);
        peak.push(if sigma > 0.0 { q.up.max(q.down) / sigma } else { 0.0 });
    }
    (alarm, peak)
}

/// Verdicts at epoch length e from the alarm after each item: tsdetect's
/// view is the alarm, frozen at the boundaries of spec/bss.md 2.3.
fn ts_verdicts_at(alarm: &[bool], e: usize) -> Vec<bool> {
    let mut v = Vec::with_capacity(alarm.len());
    let mut frozen = false;
    let mut at = 0;
    for len in bpu::epoch_lengths(e) {
        if at >= alarm.len() {
            break;
        }
        let end = (at + len).min(alarm.len());
        v.extend(std::iter::repeat_n(frozen, end - at));
        frozen = alarm[end - 1];
        at = end;
    }
    v
}

/// OPEN-2, option (1): does the Newton step detect the same anomalies as
/// the square root, on data that grazes the threshold on purpose?
/// Newton steps per item for the threshold study (`--steps N`, default 1).
fn steps() -> u8 {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == "--steps").and_then(|i| a.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(1)
}

fn ts_threshold_study() {
    println!();
    println!(
        "tsdetect, square root against Newton ({} step(s) per item), on data built to graze the alarm threshold",
        steps()
    );
    let n = 2_000_000;
    let window = 100;
    let mut total = [0usize; 4]; // anomalies, caught by sqrt, caught by newton, caught by one only
    for seed in [0x1d1, 0x2e2, 0x3f3] {
        let (items, labels) = ts_labeled(seed, n);
        let (a_sqrt, peak) = ts_trace(&items, TS_F64);
        let (a_newt, _) = ts_trace(&items, TsCfg { newton: true, steps: steps(), ..TS_F64 });
        // how close each anomaly's CUSUM came to H under the square root
        let mut bands = [0usize; 7];
        let edges = [6.0, 7.5, 7.9, 8.1, 8.5, 10.0];
        for l in labels.iter().filter(|l| l.grazing) {
            let p = peak[l.at..(l.at + l.len + 5).min(n)].iter().cloned().fold(0.0, f64::max);
            let b = edges.iter().position(|&e| p < e).unwrap_or(edges.len());
            bands[b] += 1;
        }
        println!("  seed {seed:#x}: {} anomalies ({} grazing)", labels.len(), labels.iter().filter(|l| l.grazing).count());
        println!(
            "    grazing anomalies by CUSUM peak / σ (sqrt): <6: {}, 6-7.5: {}, 7.5-7.9: {}, 7.9-8.1: {}, 8.1-8.5: {}, 8.5-10: {}, >=10: {}",
            bands[0], bands[1], bands[2], bands[3], bands[4], bands[5], bands[6]
        );
        for e in [1usize, 4] {
            let vs = ts_verdicts_at(&a_sqrt, e);
            let vn = ts_verdicts_at(&a_newt, e);
            let caught = |v: &[bool], l: &Labeled| (l.at..(l.at + l.len + window).min(n)).any(|i| v[i]);
            let (mut cs, mut cn, mut one) = (0, 0, Vec::new());
            for l in &labels {
                let (a, b) = (caught(&vs, l), caught(&vn, l));
                cs += a as usize;
                cn += b as usize;
                if a != b {
                    one.push(l);
                }
            }
            let differ = vs.iter().zip(&vn).filter(|(a, b)| a != b).count();
            let outside = |v: &[bool]| {
                (1..n)
                    .filter(|&i| v[i] && !v[i - 1] && !labels.iter().any(|l| i >= l.at && i < l.at + l.len + window))
                    .count()
            };
            println!(
                "    E={e}: caught sqrt {cs}, newton {cn}; caught by one only {}; false-alarm onsets sqrt {}, newton {}; verdicts differing {differ}",
                one.len(),
                outside(&vs),
                outside(&vn)
            );
            for l in one.iter().take(5) {
                let p = peak[l.at..(l.at + l.len + 5).min(n)].iter().cloned().fold(0.0, f64::max);
                println!(
                    "      at {}: length {}, size {:.3}σ, grazing {}, sqrt CUSUM peak {:.4}σ, caught by {}",
                    l.at,
                    l.len,
                    l.size,
                    l.grazing,
                    p,
                    if caught(&vs, l) { "sqrt" } else { "newton" }
                );
            }
            if e == 1 {
                total[0] += labels.len();
                total[1] += cs;
                total[2] += cn;
                total[3] += one.len();
            }
        }
    }
    println!(
        "  total at E=1: {} anomalies, caught sqrt {}, newton {}, caught by one only {}",
        total[0], total[1], total[2], total[3]
    );
}

fn main() {
    // --dump-labeled SEED PATH: write ts_labeled(SEED) as CLI input
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--dump-labeled") {
        use bpu::driver::TextItem;
        let seed = u64::from_str_radix(args[i + 1].trim_start_matches("0x"), 16).unwrap();
        let (items, _) = ts_labeled(seed, 2_000_000);
        let mut out = Vec::new();
        for x in &items {
            x.write(&mut out).unwrap();
        }
        std::fs::write(&args[i + 2], out).unwrap();
        return;
    }
    if std::env::args().any(|a| a == "--trace") {
        newton_trace();
        return;
    }
    if std::env::args().any(|a| a == "--threshold") {
        ts_threshold_study();
        return;
    }
    if let Ok(path) = std::env::var("BPU_TS_FILE") {
        mirror_on_file(&path);
        return;
    }
    zscreen_study();
    tsdetect_study();
    newton_trace();
}
