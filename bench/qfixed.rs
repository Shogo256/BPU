// SPDX-License-Identifier: AGPL-3.0-only
//! F-3: zscreen's Q in fixed point, as a circuit would update it, against
//! Rust's f64 Q: how many items land in another histogram bin.
//!
//!   cargo run --release --example qfixed -- FILE... [--frac 16,20,24,28,32]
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
fn view_fixed(q: &QFix, f: u32) -> zscreen::View {
    let mean28 = if f >= FX { q.mean >> (f - FX) } else { q.mean << (FX - f) };
    let mean = mean28 as f64 / (1u64 << FX) as f64;
    let var = q.var as f64 / 2f64.powi(f as i32);
    let inv = 1.0 / var;
    let (inv_var, k) = if q.seen > 0 && var > 0.0 && inv.is_finite() { zscreen::scale(inv) } else { (0.0, 0) };
    zscreen::View { lo: 0, hi: 0, mean, inv_var, k }
}

fn view_f64(q: &zscreen::Q) -> zscreen::View {
    let inv = 1.0 / q.var;
    let (inv_var, k) = if q.seen > 0 && q.var > 0.0 && inv.is_finite() { zscreen::scale(inv) } else { (0.0, 0) };
    zscreen::View { lo: 0, hi: 0, mean: q.mean, inv_var, k }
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
    let show: Option<u32> = args.iter().position(|a| a == "--show").map(|i| args[i + 1].parse().unwrap());
    let files: Vec<&String> =
        args.iter().enumerate().filter(|(i, a)| !a.starts_with("--") && (*i == 0 || (args[i - 1] != "--frac" && args[i - 1] != "--show"))).map(|(_, a)| a).collect();
    for file in files {
        let text = std::fs::read_to_string(file).unwrap();
        let items: Vec<Sample> = text.lines().map(|l| Sample::parse(l).unwrap()).collect();

        // the production engine's histogram, to check the f64 mirror against
        let mut eng = Engine::<ZScreen>::new();
        let mut v = Vec::new();
        eng.run(&mut RustLanes::default(), &items, &mut v);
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
            let vf: Vec<zscreen::View> = qf.iter().zip(&fracs).map(|(q, &f)| view_fixed(q, f)).collect();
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

/// zscreen's advance, as production computes it (the engine keeps
/// `advance` behind its token, so it is mirrored here and checked above).
fn mirror_advance(q: zscreen::Q, x: &Sample) -> zscreen::Q {
    if q.seen == 0 {
        return zscreen::Q { mean: x.x, var: 0.0, seen: 1 };
    }
    let d = x.x - q.mean;
    zscreen::Q { mean: q.mean + zscreen::ALPHA * d, var: (1.0 - zscreen::ALPHA) * (q.var + zscreen::ALPHA * d * d), seen: q.seen + 1 }
}
