// SPDX-License-Identifier: LicenseRef-Proprietary
//! F-3: tsdetect's Q in fixed point, as a circuit would update it, against
//! Rust's f64 Q: which verdicts and detections move, and how far σ is off.
//!
//!   cargo run --release --example tsfixed -- FILE... [--frac 24,28,32,40]
//!   cargo run --release --example tsfixed -- FILE --trace PREFIX
//!   cargo run --release --example tsfixed -- FILE... --widths
//!   cargo run --release --example tsfixed -- FILE... --frac 40 --mant M
//!
//! tsdetect's verdict reads only the alarm, which Q makes, so here the fixed
//! point reaches the verdicts themselves (zscreen's Q reached only its
//! record). The mirror keeps every Q value at F fraction bits in i128:
//! products shift down by F with the floor, as ρ's fixed point does; the
//! constants K, H, L, CAP are powers of two, so shifts; α is the same table,
//! 1/(n+1) rounded to F bits for n < SPAN and 2^-8 after (exact). x comes
//! at 28 fraction bits, as the circuit takes it.
//!
//! y ≈ 1/√var takes two Newton steps per item, as in f64. The f64 seed
//! comes from the bits of a double; here it is a power of two from the
//! variance's bit length: y0 = 2^-⌈e/2⌉ for var in [2^e, 2^(e+1)), so that
//! var·y0² lies in [0.5, 2). σ's relative error |y·√var − 1| is measured
//! after warm-up (√ in f64, for the measurement only), for f64 and for each
//! F, with the number of reseeds.
//!
//! The f64 mirror is checked first against the production engine: its
//! verdicts must equal the engine's.
//!
//! `--trace PREFIX` writes the circuit's test at 40 fraction bits
//! (hw/bsv/TsQ.bsv, hw/tb/tsq_tb.cpp): PREFIX.tin, each item's x at 28
//! fraction bits (`x X`) and the points to read Q at (`q`: after each of the
//! first 3,000 items, then every 997th, and at the end); PREFIX.twant, Q
//! there (`q MEAN VAR UP DOWN Y SEEN ALARM`, raw, seen counted up to SPAN,
//! all the circuit keeps of it).

use bpu::driver::TextItem;
use bpu::workloads::tsdetect::{self, TsDetect};
use bpu::workloads::zscreen::Sample;
use bpu::{epoch_lengths, Bss, Engine, RustLanes, Verdict};

const FX: u32 = 28;

#[derive(Clone, Copy, Default)]
struct Fix {
    mean: i128,
    var: i128,
    up: i128,
    down: i128,
    y: i128,
    seen: u64,
    alarm: bool,
    /// As tsdetect's: a past item read a variance below 2^-16.
    low: bool,
}

#[derive(Default)]
struct Stats {
    reseeds: u64,
    max_err: f64,
    errs: Vec<f64>,
    /// The most bits each product's operands took (magnitude, without the
    /// sign), by product: σ, α·d, α·d², (1-α)·(var + α·d²), v·y, v·y²,
    /// y·(1.5 - t/2) (the last three for both Newton steps).
    ops: [[u32; 2]; 7],
}

const OPS: [&str; 7] = ["σ = var·y", "α·d", "α·d·d", "(1-α)·(var+α·d²)", "v·y", "v·y·y", "y·(1.5-t/2)"];

/// `--mant M`: each product's operands keep only their top M significant
/// bits (cut toward zero), as a multiplier M bits wide over a mantissa
/// would see them. 0: whole.
/// Measured and not taken: a circuit over 30-bit mantissas fell from 31.4
/// to 13.6 MHz (spec/open.md DESIGN-8 Measurement 15).
static MANT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn cut(v: i128) -> i128 {
    let m = MANT.load(std::sync::atomic::Ordering::Relaxed);
    let bits = 128 - v.unsigned_abs().leading_zeros();
    if m == 0 || bits <= m {
        return v;
    }
    let sh = bits - m;
    let a = (v.unsigned_abs() >> sh << sh) as i128;
    if v < 0 {
        -a
    } else {
        a
    }
}

/// mul, noting the operands' widths under product k.
fn mul_k(a: i128, b: i128, f: u32, st: &mut Stats, k: usize) -> i128 {
    let bits = |v: i128| 128 - v.unsigned_abs().leading_zeros();
    st.ops[k][0] = st.ops[k][0].max(bits(a));
    st.ops[k][1] = st.ops[k][1].max(bits(b));
    mul(cut(a), cut(b), f)
}

/// a·b at f fraction bits, floored. Within the declared widths the
/// product fits i128; past them the mirror stops rather than wrap.
fn mul(a: i128, b: i128, f: u32) -> i128 {
    a.checked_mul(b).expect("a product past i128: the input left the declared widths") >> f
}

/// One Newton step towards 1/√v (both at f fraction bits), reseeding from
/// v's bit length when v·y² is outside (0.25, 2.25), as tsdetect's newton.
fn newton(v: i128, y: i128, f: u32, st: &mut Stats) -> i128 {
    if v <= 0 {
        return 0;
    }
    let one = 1i128 << f;
    let t = { let a = mul_k(v, y, f, st, 4); mul_k(a, y, f, st, 5) };
    let (y, t) = if t > one / 4 && t < one * 9 / 4 {
        (y, t)
    } else {
        st.reseeds += 1;
        // v in [2^e, 2^(e+1)) as a real number: e = bit length - 1 - f
        let e = (128 - v.leading_zeros()) as i32 - 1 - f as i32;
        let s = (e + 1).div_euclid(2); // ⌈e/2⌉
        let y = if f as i32 - s >= 0 { one >> s.max(0) << (-s).max(0) } else { 0 };
        let a = mul_k(v, y, f, st, 4);
        (y, mul_k(a, y, f, st, 5))
    };
    // y·(1.5 − t/2)
    mul_k(y, one + one / 2 - t / 2, f, st, 6)
}

fn advance_fixed(q: Fix, x: &Sample, f: u32, recip: &[i128], st: &mut Stats) -> Fix {
    let x28 = (x.x * (1u64 << FX) as f64).round() as i128;
    let xf = if f >= FX { x28 << (f - FX) } else { x28 >> (FX - f) };
    if q.seen == 0 {
        return Fix { mean: xf, seen: 1, ..q };
    }
    let alpha = recip[(q.seen as usize).min(tsdetect::SPAN - 1)];
    let d = xf - q.mean;
    let sigma = mul_k(q.var, q.y, f, st, 0);
    let low = q.low || (q.seen >= tsdetect::WARMUP && q.var < 1i128 << (f - 16));
    let slack = sigma >> 1; // K = 1/2
    let cap = sigma << 4; // CAP = 16
    let up = (q.up + d - slack).max(0).min(cap);
    let down = (q.down - d - slack).max(0).min(cap);
    let alarm = if q.alarm {
        !(up < sigma && down < sigma) // L = 1
    } else {
        q.seen >= tsdetect::WARMUP && (up > sigma << 3 || down > sigma << 3) // H = 8
    };
    let (mean, var) = if alarm {
        (q.mean, q.var)
    } else {
        let ad = mul_k(alpha, d, f, st, 1);
        let one = 1i128 << f;
        let add = mul_k(ad, d, f, st, 2);
        (q.mean + ad, mul_k(one - alpha, q.var + add, f, st, 3))
    };
    let y = newton(var, newton(var, q.y, f, st), f, st);
    if q.seen >= tsdetect::WARMUP && var > 0 {
        let v = var as f64 / 2f64.powi(f as i32);
        let e = (y as f64 / 2f64.powi(f as i32) * v.sqrt() - 1.0).abs();
        st.max_err = st.max_err.max(e);
        st.errs.push(e);
    }
    Fix { mean, var, up, down, y, seen: q.seen + 1, alarm, low }
}

/// tsdetect's advance, as production computes it (the engine keeps it
/// behind its token), with its σ error measured.
fn advance_f64(q: tsdetect::Q, x: &Sample, st: &mut Stats) -> tsdetect::Q {
    let t = bpu::chain_q::<TsDetect>(q, std::slice::from_ref(x));
    if q.seen >= tsdetect::WARMUP && t.var > 0.0 {
        let e = (t.y * t.var.sqrt() - 1.0).abs();
        st.max_err = st.max_err.max(e);
        st.errs.push(e);
    }
    t
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p) as usize]
}

/// Rising edges of the verdicts: detections.
fn detections(v: &[bool]) -> usize {
    v.iter().zip(std::iter::once(&false).chain(v.iter())).filter(|(a, b)| **a && !**b).count()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fracs: Vec<u32> = args
        .iter()
        .position(|a| a == "--frac")
        .map(|i| args[i + 1].split(',').map(|v| v.parse().unwrap()).collect())
        .unwrap_or_else(|| vec![24, 28, 32, 40]);
    // whole operands, as the circuit takes them, unless told otherwise
    let mant = args.iter().position(|a| a == "--mant").map(|i| args[i + 1].parse().unwrap());
    MANT.store(mant.unwrap_or(0), std::sync::atomic::Ordering::Relaxed);
    if args.iter().any(|a| a == "--widths") {
        let f = 40;
        let recip: Vec<i128> = (0..tsdetect::SPAN).map(|i| ((1u128 << f) as f64 / (i as f64 + 1.0)).round() as i128).collect();
        let mut all = [[0u32; 2]; 7];
        for file in args.iter().filter(|a| !a.starts_with("--")) {
            let text = std::fs::read_to_string(file).unwrap();
            let mut st = Stats::default();
            let mut q = Fix::default();
            for l in text.lines().filter(|l| !l.trim().is_empty()) {
                q = advance_fixed(q, &Sample::parse(l).unwrap(), f, &recip, &mut st);
            }
            let row: Vec<String> = st.ops.iter().map(|o| format!("{}×{}", o[0], o[1])).collect();
            println!("{file}: {}", row.join("  "));
            for (a, o) in all.iter_mut().zip(st.ops) {
                a[0] = a[0].max(o[0]);
                a[1] = a[1].max(o[1]);
            }
        }
        for (name, o) in OPS.iter().zip(all) {
            println!("  {name:>18}: {} × {} bits", o[0], o[1]);
        }
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--trace") {
        trace(&args[0], &args[i + 1]);
        return;
    }
    let files: Vec<&String> =
        args.iter().enumerate().filter(|(i, a)| !a.starts_with("--") && (*i == 0 || (args[i - 1] != "--frac" && args[i - 1] != "--mant"))).map(|(_, a)| a).collect();
    for file in files {
        let text = std::fs::read_to_string(file).unwrap();
        let items: Vec<Sample> = text.lines().filter(|l| !l.trim().is_empty()).map(|l| Sample::parse(l).unwrap()).collect();

        let mut eng = Engine::<TsDetect>::new();
        let mut want = Vec::new();
        eng.run(&mut RustLanes::default(), &items, &mut want).unwrap();

        // the view at each item: the alarm at the last boundary before it
        let mut boundary = vec![false; items.len() + 1];
        let mut at = 0;
        for len in epoch_lengths(TsDetect::EPOCH) {
            if at > items.len() {
                break;
            }
            boundary[at.min(items.len())] = true;
            at += len;
        }
        let verdicts = |alarms: &[bool]| -> Vec<bool> {
            let mut frozen = false;
            (0..items.len())
                .map(|i| {
                    if boundary[i] && i > 0 {
                        frozen = alarms[i - 1];
                    }
                    frozen
                })
                .collect()
        };

        let mut st64 = Stats::default();
        let mut q = TsDetect::init_q();
        let mut a64 = Vec::with_capacity(items.len());
        for x in &items {
            q = advance_f64(q, x, &mut st64);
            a64.push(q.alarm);
        }
        let v64 = verdicts(&a64);
        let prod: Vec<bool> = want.iter().map(|v| *v == Verdict::Pass).collect();
        assert_eq!(v64, prod, "{file}: the f64 mirror's verdicts are not the engine's");
        let d64 = detections(&v64);
        println!(
            "{file}: {} items, f64: {} detections, {} passed; σ error max {:.2e}, 99.9% {:.2e}",
            items.len(),
            d64,
            v64.iter().filter(|v| **v).count(),
            st64.max_err,
            pct(&mut st64.errs, 0.999)
        );
        for &f in &fracs {
            let recip: Vec<i128> = (0..tsdetect::SPAN).map(|i| ((1u128 << f) as f64 / (i as f64 + 1.0)).round() as i128).collect();
            let mut st = Stats::default();
            let mut q = Fix::default();
            let mut af = Vec::with_capacity(items.len());
            for x in &items {
                q = advance_fixed(q, x, f, &recip, &mut st);
                af.push(q.alarm);
            }
            let vf = verdicts(&af);
            let moved = vf.iter().zip(&v64).filter(|(a, b)| a != b).count();
            println!(
                "  .{f}: verdicts moved {moved}, detections {} ({:+}); σ error max {:.2e}, 99.9% {:.2e}; reseeds {}",
                detections(&vf),
                detections(&vf) as i64 - d64 as i64,
                st.max_err,
                pct(&mut st.errs, 0.999),
                st.reseeds
            );
        }
    }
}

/// The circuit's test, at 40 fraction bits.
fn trace(file: &str, prefix: &str) {
    use std::fmt::Write;
    let f = 40;
    let text = std::fs::read_to_string(file).unwrap();
    let items: Vec<Sample> = text.lines().filter(|l| !l.trim().is_empty()).map(|l| Sample::parse(l).unwrap()).collect();
    let recip: Vec<i128> = (0..tsdetect::SPAN).map(|i| ((1u128 << f) as f64 / (i as f64 + 1.0)).round() as i128).collect();
    let mut st = Stats::default();
    let (mut tin, mut twant) = (String::new(), String::new());
    let mut q = Fix::default();
    for (i, x) in items.iter().enumerate() {
        writeln!(tin, "x {}", (x.x * (1u64 << FX) as f64).round() as i128).unwrap();
        q = advance_fixed(q, x, f, &recip, &mut st);
        if i < 3000 || i % 997 == 0 || i + 1 == items.len() {
            tin.push_str("q\n");
            let seen = q.seen.min(tsdetect::SPAN as u64);
            writeln!(twant, "q {} {} {} {} {} {} {} {}", q.mean, q.var, q.up, q.down, q.y, seen, q.alarm as u8, q.low as u8).unwrap();
        }
    }
    std::fs::write(format!("{prefix}.tin"), tin).unwrap();
    std::fs::write(format!("{prefix}.twant"), twant).unwrap();
    println!("{file}: {} items, {} reseeds", items.len(), st.reseeds);
}
