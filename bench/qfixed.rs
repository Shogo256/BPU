// SPDX-License-Identifier: LicenseRef-Proprietary
//! F-3: zscreen's Q in fixed point, as a circuit would update it, against
//! Rust's f64 Q: how many items land in another histogram bin.
//!
//!   cargo run --release --example qfixed -- FILE... [--frac 16,20,24,28,32]
//!   cargo run --release --example qfixed -- FILE... --circuit-view [--frac 40]
//!   cargo run --release --example qfixed -- FILE --trace F PREFIX
//!
//! zscreen's verdict reads only the bounds from M, so Q (the EWMA mean and
//! variance) reaches only `record`, through the view's mean and 1/var. The
//! fixed-point update mirrored here uses shifts and one product, as the
//! circuit will: α = 2^-6, so mean += d >> 6, and with t = var + (d² >> 6),
//! var = t - (t >> 6), which is (1 - α)(var + α·d²). Shifts floor. The item
//! comes in as the lane takes it, x at 28 fraction bits; mean and var keep
//! F fraction bits. The view is built from the fixed Q as the lane reads it:
//! the mean at 28 fraction bits, 1/var from the fixed variance, scaled by
//! 4^k as Rust's view does. Each item's bin is then Rust's own `record`
//! over that view, against the same over the f64 view.
//!
//! The f64 side is checked first against the production engine: its
//! histogram must equal the engine's to the count.
//!
//! `--trace F PREFIX` writes the circuit's test instead (hw/bsv/ZScreenQ.bsv,
//! hw/tb/q_tb.cpp): PREFIX.in holds each item's x at 28 fraction bits
//! (`x X`) and the points to read Q at (`q`), after each of the first 2,000
//! items and at every epoch boundary; PREFIX.want holds Q there, as this
//! mirror computes it at F fraction bits (`q MEAN VAR SEEN`). At F = 40 it
//! also writes the view's test (hw/bsv/ZScreenView.bsv, hw/tb/view_tb.cpp):
//! PREFIX.vin holds M and Q at every epoch boundary (`v N S SS MEAN VAR
//! SEEN`), PREFIX.vwant the view the circuit should build from them (`v LO
//! HI MEAN INVVAR K OVER`, by `view_circuit`). `--view-edges PREFIX` writes the
//! same at the ends of every declared width instead.

use bpu::driver::TextItem;
use bpu::workloads::zscreen::{self, Sample, ZScreen};
use bpu::{epoch_lengths, Bss, Engine, RustLanes};

/// x at the lane's 28 fraction bits, as an integer.
const FX: u32 = 28;

#[derive(Clone, Copy)]
struct QFix {
    mean: i128,
    var: i128,
    seen: u64,
}

fn advance_fixed(q: QFix, x: &Sample, f: u32) -> QFix {
    let x28 = (x.x * (1u64 << FX) as f64).round() as i128;
    let xf = if f >= FX { x28 << (f - FX) } else { x28 >> (FX - f) };
    if q.seen == 0 {
        return QFix { mean: xf, var: 0, seen: 1 };
    }
    let d = xf - q.mean;
    let d2 = (d * d) >> f;
    let t = q.var + (d2 >> 6);
    QFix { mean: q.mean + (d >> 6), var: t - (t >> 6), seen: q.seen + 1 }
}

/// The view's mean and scaled 1/var from a fixed Q, as the lane reads them.
/// With `circuit`, 1/var is the circuit's (`view_circuit`): ⌊2^(e+28)/V⌋,
/// cut to 28 fraction bits; otherwise f64's 1/var, scaled as Rust's view.
fn view_fixed(q: &QFix, f: u32, circuit: bool) -> zscreen::View {
    let mean28 = if f >= FX { q.mean >> (f - FX) } else { q.mean << (FX - f) };
    let mean = mean28 as f64 / (1u64 << FX) as f64;
    if circuit {
        if q.seen == 0 || q.var == 0 {
            return zscreen::View { lo: 0, hi: 0, mean, inv_var: 0.0, k: 0, over: false, low: false };
        }
        let v = q.var as u128;
        let mut e = f % 2;
        while (1u128 << e) < v {
            e += 2;
        }
        let iv = (1u128 << (e + FX)) / v;
        return zscreen::View { lo: 0, hi: 0, mean, inv_var: iv as f64 / (1u64 << FX) as f64, k: ((e as i32 - f as i32) / 2) as i8, over: false, low: false };
    }
    let var = q.var as f64 / 2f64.powi(f as i32);
    let inv = 1.0 / var;
    let (inv_var, k) = if q.seen > 0 && var > 0.0 && inv.is_finite() { zscreen::scale(inv) } else { (0.0, 0) };
    zscreen::View { lo: 0, hi: 0, mean, inv_var, k, over: false, low: false }
}

fn view_f64(q: &zscreen::Q) -> zscreen::View {
    let inv = 1.0 / q.var;
    let (inv_var, k) = if q.seen > 0 && q.var > 0.0 && inv.is_finite() { zscreen::scale(inv) } else { (0.0, 0) };
    zscreen::View { lo: 0, hi: 0, mean: q.mean, inv_var, k, over: false, low: false }
}

fn bin(v: &zscreen::View, x: &Sample) -> Option<usize> {
    ZScreen::record(v, x).hist.iter().position(|&c| c == 1)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fracs: Vec<u32> = args
        .iter()
        .position(|a| a == "--frac")
        .map(|i| args[i + 1].split(',').map(|v| v.parse().unwrap()).collect())
        .unwrap_or_else(|| vec![16, 20, 24, 28, 32]);
    // --show F: print the first moved items at F fraction bits
    // --circuit-view: 1/var as the circuit cuts it (view_circuit), not f64's
    let circuit = args.iter().any(|a| a == "--circuit-view");
    let show: Option<u32> = args.iter().position(|a| a == "--show").map(|i| args[i + 1].parse().unwrap());
    if let Some(i) = args.iter().position(|a| a == "--view-edges") {
        view_edges(&args[i + 1]);
        return;
    }
        if let Some(i) = args.iter().position(|a| a == "--trace") {
        trace(&args[0], args[i + 1].parse().unwrap(), &args[i + 2]);
        return;
    }
    let files: Vec<&String> =
        args.iter().enumerate().filter(|(i, a)| !a.starts_with("--") && (*i == 0 || (args[i - 1] != "--frac" && args[i - 1] != "--show"))).map(|(_, a)| a).collect();
    for file in files {
        let text = std::fs::read_to_string(file).unwrap();
        let items: Vec<Sample> = text.lines().map(|l| Sample::parse(l).unwrap()).collect();

        // the production engine's histogram, to check the f64 mirror against
        let mut eng = Engine::<ZScreen>::new();
        let mut v = Vec::new();
        eng.run(&mut RustLanes::default(), &items, &mut v).unwrap();
        let want = eng.m().hist;

        let mut misses = vec![0usize; fracs.len()];
        let mut hist = [0u64; zscreen::BINS];
        let mut q = ZScreen::init_q();
        let mut qf: Vec<QFix> = fracs.iter().map(|_| QFix { mean: 0, var: 0, seen: 0 }).collect();
        let mut at = 0;
        for len in epoch_lengths(ZScreen::EPOCH) {
            if at == items.len() {
                break;
            }
            let end = (at + len).min(items.len());
            let vr = view_f64(&q);
            let vf: Vec<zscreen::View> = qf.iter().zip(&fracs).map(|(q, &f)| view_fixed(q, f, circuit)).collect();
            for x in &items[at..end] {
                let b = bin(&vr, x);
                if let Some(b) = b {
                    hist[b] += 1;
                }
                for (i, v) in vf.iter().enumerate() {
                    if bin(v, x) != b {
                        misses[i] += 1;
                        if show == Some(fracs[i]) && misses[i] <= 5 {
                            let z2 = |v: &zscreen::View| (x.x - v.mean) * (x.x - v.mean) * v.inv_var * zscreen::pow2(-2 * v.k as i32);
                            println!(
                                "  .{}: x {} z² f64 {:.9} (bin {:?}) fixed {:.9} (bin {:?}); var f64 {:e} fixed {:e}",
                                fracs[i], x.x, z2(&vr), b, z2(v), bin(v, x), q.var, qf[i].var as f64 / 2f64.powi(fracs[i] as i32)
                            );
                        }
                    }
                }
                q = mirror_advance(q, x);
                for (qq, &f) in qf.iter_mut().zip(&fracs) {
                    *qq = advance_fixed(*qq, x, f);
                }
            }
            at = end;
        }
        assert_eq!(hist, want, "{file}: the f64 mirror's histogram is not the engine's");
        let row: Vec<String> = fracs.iter().zip(&misses).map(|(f, m)| format!(".{f}: {m}")).collect();
        println!("{file}: {} items, bins moved by fixed Q  {}", items.len(), row.join("  "));
    }
}

/// The circuit's test: items in, Q read after the first 2,000 items one by
/// one and at every epoch boundary, as `advance_fixed` leaves it.
fn trace(file: &str, f: u32, prefix: &str) {
    use std::fmt::Write;
    let text = std::fs::read_to_string(file).unwrap();
    let items: Vec<Sample> = text.lines().map(|l| Sample::parse(l).unwrap()).collect();
    let mut bounds = std::collections::HashSet::new();
    let mut at = 0;
    for len in epoch_lengths(ZScreen::EPOCH) {
        if at >= items.len() {
            break;
        }
        at += len;
        bounds.insert(at.min(items.len()));
    }
    let (mut inp, mut want) = (String::new(), String::new());
    let (mut vin, mut vwant) = (String::new(), String::new());
    let mut q = QFix { mean: 0, var: 0, seen: 0 };
    let (mut n, mut sum, mut sq) = (0u64, 0i128, 0i128);
    view_line(&mut vin, &mut vwant, n, sum, sq, &q);
    for (i, x) in items.iter().enumerate() {
        n += 1;
        sum += x.fx as i128;
        sq += x.fx as i128 * x.fx as i128;
        writeln!(inp, "x {}", (x.x * (1u64 << FX) as f64).round() as i128).unwrap();
        q = advance_fixed(q, x, f);
        if i < 2000 || bounds.contains(&(i + 1)) {
            inp.push_str("q\n");
            writeln!(want, "q {} {} {}", q.mean, q.var, (q.seen > 0) as u8).unwrap();
        }
        if bounds.contains(&(i + 1)) && f == QF {
            view_line(&mut vin, &mut vwant, n, sum, sq, &q);
        }
    }
    if f == QF {
        std::fs::write(format!("{prefix}.vin"), vin).unwrap();
        std::fs::write(format!("{prefix}.vwant"), vwant).unwrap();
    }
    std::fs::write(format!("{prefix}.in"), inp).unwrap();
    std::fs::write(format!("{prefix}.want"), want).unwrap();
}

/// Q's fraction bits in the circuit (spec/bpu.md 3.6).
const QF: u32 = 40;

/// The view as the circuit builds it (hw/bsv/ZScreenView.bsv) from the
/// stream's M and the fixed Q at QF fraction bits: the bounds by
/// zscreen::exact_bounds; the mean at 28 fraction bits by a shift that
/// floors; 1/var as ⌊2^(e+28)/V⌋, with V the variance at QF fraction bits
/// and e = QF + 2k the least even e with 2^e >= V, so that 2^e/V is in
/// [1, 4) and k is zscreen::scale's. Past EXACT_MAX_N the view is over,
/// its bounds ±NO_BOUND, as zscreen::bounds. (lo, hi, mean, invVar, k, over).
fn view_circuit(n: u64, s: i128, ss: i128, q: &QFix) -> (i64, i64, i128, u128, i8, bool) {
    let over = n > zscreen::EXACT_MAX_N;
    let m = zscreen::M { n, s, ss, ..<zscreen::M as bpu::Monoid>::empty() };
    let (lo, hi) = zscreen::bounds(&m);
    let mean = q.mean >> (QF - FX);
    if q.seen == 0 || q.var == 0 {
        return (lo, hi, mean, 0, 0, over);
    }
    let v = q.var as u128;
    let mut e = 0u32;
    while (1u128 << e) < v {
        e += 2;
    }
    (lo, hi, mean, (1u128 << (e + FX)) / v, ((e as i32 - QF as i32) / 2) as i8, over)
}

fn view_line(inp: &mut String, want: &mut String, n: u64, s: i128, ss: i128, q: &QFix) {
    use std::fmt::Write;
    writeln!(inp, "v {n} {s} {ss} {} {} {}", q.mean, q.var, (q.seen > 0) as u8).unwrap();
    let (lo, hi, mean, iv, k, over) = view_circuit(n, s, ss, q);
    writeln!(want, "v {lo} {hi} {mean} {iv} {k} {}", over as u8).unwrap();
}

/// The view's test at the ends of every declared width: PREFIX.vin and
/// PREFIX.vwant, as `--trace` writes them from data.
fn view_edges(prefix: &str) {
    let (mut inp, mut want) = (String::new(), String::new());
    let top: i128 = 1 << 31; // |fx| <= 2^31
    let nmax = zscreen::EXACT_MAX_N;
    let q0 = QFix { mean: 0, var: 0, seen: 0 };
    // M: n items of value a and m of value b
    let mut ms: Vec<(u64, i128, i128)> = vec![(0, 0, 0)];
    for &(n, a, m, b) in &[
        (1u64, top, 0u64, 0i128),
        (1, -top, 0, 0),
        (nmax, top, 0, 0),
        (nmax, -top, 0, 0),
        (nmax / 2, top, nmax - nmax / 2, -top), // the widest spread: T near 2^127
        (nmax / 2 + 1, top, nmax - nmax / 2 - 1, -top),
        (nmax - 1, top, 1, -top),
        (1, top, 1, -top),
        (3, 5, 4, -7),
        (1000, -1, 1, 2),
        (nmax, 0, 0, 0),
        // past the declared count, as far as a run reaches (EXACT_MAX_N + E)
        (nmax + 1, top, 0, 0),
        (nmax / 2 + 1, top, nmax - nmax / 2, -top),
        (nmax + ZScreen::EPOCH as u64, -top, 0, 0),
    ] {
        let (n, m) = (n as i128, m as i128);
        ms.push(((n + m) as u64, n * a + m * b, n * a * a + m * b * b));
    }
    let mut rng = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    for _ in 0..2000 {
        // random items' sums: n items around a centre with some spread
        let n = 1 + next() % nmax;
        let c = (next() % (2 * top as u64)) as i128 - top;
        let w = (next() % (1 << (next() % 32))) as i128;
        let lo = (c - w).max(-top);
        let hi = (c + w).min(top);
        let (a, b) = (lo, hi);
        let na = next() % (n + 1);
        let (na, nb) = (na as i128, (n - na) as i128);
        ms.push((n, na * a + nb * b, na * a * a + nb * b * b));
    }
    // Q: the variance at the ends of 31.40 and either side of powers of two
    let qmax_mean: i128 = 1 << 55;
    let mut qs = vec![q0, QFix { mean: -5, var: 0, seen: 1 }, QFix { mean: qmax_mean, var: 1, seen: 1 }, QFix { mean: -qmax_mean, var: (1 << 71) - 1, seen: 1 }];
    for p in 0..71 {
        for d in [-1i128, 0, 1] {
            let v = (1i128 << p) + d;
            if v > 0 && v < (1 << 71) {
                qs.push(QFix { mean: -((1 << (p % 56)) + d), var: v, seen: 1 });
            }
        }
    }
    for _ in 0..2000 {
        let v = ((next() as u128) << 64 | next() as u128) >> (57 + next() % 71);
        let mean = ((next() as i64) >> 7) as i128; // |mean| <= 2^56, past the declared 2^55 too
        qs.push(QFix { mean: mean.clamp(-qmax_mean, qmax_mean), var: v.max(1) as i128, seen: 1 });
    }
    for (i, &(n, s, ss)) in ms.iter().enumerate() {
        view_line(&mut inp, &mut want, n, s, ss, &qs[i % qs.len()]);
    }
    for (i, q) in qs.iter().enumerate() {
        let (n, s, ss) = ms[i % ms.len()];
        view_line(&mut inp, &mut want, n, s, ss, q);
    }
    std::fs::write(format!("{prefix}.vin"), inp).unwrap();
    std::fs::write(format!("{prefix}.vwant"), want).unwrap();
}

/// zscreen's advance, as production computes it (the engine keeps
/// `advance` behind its token, so it is mirrored here and checked above).
fn mirror_advance(q: zscreen::Q, x: &Sample) -> zscreen::Q {
    if q.seen == 0 {
        return zscreen::Q { mean: x.x, var: 0.0, seen: 1 };
    }
    let d = x.x - q.mean;
    zscreen::Q { mean: q.mean + zscreen::ALPHA * d, var: (1.0 - zscreen::ALPHA) * (q.var + zscreen::ALPHA * d * d), seen: q.seen + 1 }
}
