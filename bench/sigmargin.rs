// SPDX-License-Identifier: LicenseRef-Proprietary
//! How much margin tsdetect's input σ needs over its declared σ >= 2^-8
//! (spec/bpu.md 3.6): the chance that a run of N items stops (Breach::Sigma),
//! for input σ = m·2^-8, predicted and measured.
//!
//!   cargo run --release --example sigmargin -- [--seeds S] [--max N] [--m M,M,...] [--show]
//!   cargo run --release --example sigmargin -- --replay SEED --m M --to N [--from F] [--every K]
//!
//! What stops a run is Q's variance, an EWMA with α = 1/256 (tsdetect's SPAN),
//! falling below 2^-16. Everything here assumes that α: a workload with
//! another α has another table. The prediction assumes Gaussian input and is
//! two parts:
//!
//! - at the first check (the 257th item) the variance is the running
//!   variance of the first 256 items, σ²·χ²(255)/256: it is below
//!   u = σ_min² = σ²/m² with probability P0 (Wilson–Hilferty for χ²);
//! - after, the variance v_t = (1-α)·v_{t-1} + α(1-α)·d_t², d_t = x_t - mean,
//!   is near stationary. With e = E[d²] = σ²·2/(2-α) (the mean is an EWMA
//!   too) and d's taken as independent, v = Σ_j w_j·e·χ²(1) with
//!   w_j = α(1-α)^(j+1): mean (1-α)·e, relative spread about √α = 1/16
//!   (not √(2/256): an EWMA of weight α holds about (2-α)/α ≈ 511 items'
//!   worth of variance). Its law is taken as a shifted gamma matched to
//!   three cumulants, and its motion as the diffusion with drift α(μ - v)
//!   whose stationary law that is (a shifted Feller process); the rate r at
//!   which it first falls below u is 1/T, T the mean first-passage time from
//!   μ to u (Siegert's integral, numerically).
//!
//! P(stop by N) ≈ 1 - (1 - P0)·exp(-r·(N - 256)).
//!
//! Two simpler rates are printed beside it, as they were tried first and
//! measured wrong: the rate of downward crossings of u (Rice's count with
//! the step law), which counts each excursion below u many times, as the
//! variance jitters across u in steps of about α·v, and was 2 to 5 times the
//! measured rate; and the asymptote α·(μ - u)·f(u) with a gamma matched to
//! two cumulants, which gives the left tail too much weight (v is more
//! skewed than that gamma) and was 1.7 to 2.3 times it.
//!
//! Ignored: the transient after the first check (the variance starts from
//! the wider running variance), the correlation of d through the mean, the
//! steps being jumps and not a diffusion, and the alarm (which freezes the
//! variance; Gaussian noise rarely raises it). The measurement is
//! tsdetect's own Q (f64), on Gaussian input from a fixed generator, one
//! stream per seed: the number of seeds stopped by N. 0 stopped is "did not
//! stop in these seeds", not "does not stop".

use bpu::workloads::tsdetect::{self, TsDetect};
use bpu::workloads::zscreen::Sample;
use bpu::{chain_q, Bss};

const ALPHA: f64 = 1.0 / tsdetect::SPAN as f64;

fn erf(x: f64) -> f64 {
    // Abramowitz and Stegun 7.1.26, |error| < 1.5e-7
    let s = x.signum();
    let x = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * x);
    let y = 1.0
        - (((((1.061_405_429 * t - 1.453_152_027) * t) + 1.421_413_741) * t - 0.284_496_736) * t + 0.254_829_592)
            * t
            * (-x * x).exp();
    s * y
}

fn phi_cdf(z: f64) -> f64 {
    0.5 * (1.0 + erf(z / std::f64::consts::SQRT_2))
}

fn ln_gamma(x: f64) -> f64 {
    // Stirling's series, ample for x > 100
    (x - 0.5) * x.ln() - x + 0.5 * (2.0 * std::f64::consts::PI).ln() + 1.0 / (12.0 * x) - 1.0 / (360.0 * x.powi(3))
}

/// P(χ²(k) < c), Wilson–Hilferty.
fn chi2_cdf(c: f64, k: f64) -> f64 {
    let a = 2.0 / (9.0 * k);
    phi_cdf(((c / k).cbrt() - (1.0 - a)) / a.sqrt())
}

/// E[(a - χ²(1))⁺] = ∫_0^a P(χ²(1) < s) ds, with P(χ²(1) < s) = erf(√(s/2)).
fn shortfall_chi1(a: f64) -> f64 {
    let n = 2000;
    let h = a / n as f64;
    (0..n).map(|i| erf((((i as f64 + 0.5) * h) / 2.0).sqrt()) * h).sum()
}

/// The predicted P0 and rate r, for input σ = m·σ_min (in units of σ²).
fn predict(m: f64) -> (f64, f64, f64, f64) {
    let u = 1.0 / (m * m); // σ_min² / σ²
    let n = tsdetect::WARMUP as f64;
    let p0 = chi2_cdf(u * n, n - 1.0);
    let a = ALPHA;
    let e = 2.0 / (2.0 - a);
    let mu = (1.0 - a) * e;
    let var = 2.0 * a * (1.0 - a) * (1.0 - a) * e * e / (2.0 - a);
    // the stationary variance as a gamma matched to its mean and variance
    let k = mu * mu / var;
    let theta = var / mu;
    let f2 = ((k - 1.0) * u.ln() - u / theta - k * theta.ln() - ln_gamma(k)).exp();
    let crossings = f2 * a * e * shortfall_chi1(u / (1.0 - a) / e);
    // and as a shifted gamma matched to three cumulants: v = Σ w_j·e·χ²(1),
    // w_j = α(1-α)^(j+1), so κ_n = 2^(n-1)(n-1)!·e^n·Σ w^n
    let sw = |n: i32| (a * (1.0 - a)).powi(n) / (1.0 - (1.0 - a).powi(n));
    let (k2, k3) = (2.0 * e * e * sw(2), 8.0 * e.powi(3) * sw(3));
    let th3 = k3 / (2.0 * k2);
    let kk = k2 / (th3 * th3);
    let shift = mu - kk * th3;
    let f3 = |v: f64| {
        if v > shift {
            ((kk - 1.0) * (v - shift).ln() - (v - shift) / th3 - kk * th3.ln() - ln_gamma(kk)).exp()
        } else {
            0.0
        }
    };
    // the diffusion with drift α(μ - v) and that stationary law has
    // D(v) = α·θ·(v - shift); from μ down to u it takes, on average,
    // T = ∫_u^μ dy·P(v > y) / (D(y)·f(y))
    let n = 4000;
    let hi = mu + 12.0 * k2.sqrt();
    let h = (hi - u) / n as f64;
    let ps: Vec<f64> = (0..=n).map(|i| f3(u + h * i as f64)).collect();
    let mut tail = vec![0.0; n + 1];
    for i in (0..n).rev() {
        tail[i] = tail[i + 1] + 0.5 * (ps[i] + ps[i + 1]) * h;
    }
    let mut t = 0.0;
    for i in 0..n {
        let y = u + h * (i as f64 + 0.5);
        if y > mu {
            break;
        }
        t += h * 0.5 * (tail[i] + tail[i + 1]) / (a * th3 * (y - shift) * f3(y));
    }
    (p0, crossings, a * (mu - u) * f2, 1.0 / t)
}

/// The rate at which the variance first falls below u, from its exact
/// stationary law (in units of σ²): v = Σ c_j·χ²(1), c_j = e·α(1-α)^(j+1),
/// its density by the saddlepoint approximation of that sum (exact
/// cumulant generating function, so the far left tail is not cut off as
/// a shifted gamma cuts it), normalized on the grid. The motion is the
/// diffusion with drift α(μ - v) whose stationary law that is: with no
/// flux, D(y)·f(y) = ∫_0^y α(μ - z)·f(z) dz, and the mean first passage
/// from μ down to u is T = ∫_u^μ P(v > y) / (D(y)·f(y)) dy.
fn saddle_rate(m: f64) -> f64 {
    let a = ALPHA;
    let e = 2.0 / (2.0 - a);
    let mu = (1.0 - a) * e;
    let u = 1.0 / (m * m);
    let c: Vec<f64> = (0..8000).map(|j| e * a * (1.0 - a).powi(j + 1)).collect();
    let density = |v: f64, s0: f64| -> (f64, f64) {
        // solve K'(s) = v by Newton, K'(s) = Σ c/(1-2cs), increasing in s
        let mut s = s0;
        for _ in 0..60 {
            let (mut k1, mut k2) = (0.0, 0.0);
            for &cj in &c {
                let d = 1.0 - 2.0 * cj * s;
                k1 += cj / d;
                k2 += 2.0 * cj * cj / (d * d);
            }
            let mut next = s - (k1 - v) / k2;
            let cap = 0.5 / c[0];
            if next >= cap {
                next = (s + cap) / 2.0;
            }
            let done = (next - s).abs() < 1e-12 * (1.0 + s.abs());
            s = next;
            if done {
                break;
            }
        }
        let (mut k, mut k2) = (0.0, 0.0);
        for &cj in &c {
            let d = 1.0 - 2.0 * cj * s;
            k -= 0.5 * d.ln();
            k2 += 2.0 * cj * cj / (d * d);
        }
        ((k - s * v).exp() / (2.0 * std::f64::consts::PI * k2).sqrt(), s)
    };
    let (lo, hi) = (0.5 * u, mu + 12.0 * (2.0 * a).sqrt());
    let n = 4000;
    let h = (hi - lo) / n as f64;
    let mut f = Vec::with_capacity(n + 1);
    let mut s = 0.0;
    // from the mean outwards, each solve starting from its neighbour's
    let i_mu = ((mu - lo) / h) as usize;
    let mut tmp = vec![0.0; n + 1];
    for i in (0..=i_mu).rev() {
        let (d, s1) = density(lo + h * i as f64, s);
        tmp[i] = d;
        s = s1;
    }
    s = 0.0;
    for (i, slot) in tmp.iter_mut().enumerate().skip(i_mu + 1) {
        let (d, s1) = density(lo + h * i as f64, s);
        *slot = d;
        s = s1;
    }
    f.extend(tmp);
    let total: f64 = f.windows(2).map(|w| 0.5 * (w[0] + w[1]) * h).sum();
    for x in f.iter_mut() {
        *x /= total;
    }
    // G(y) = ∫_lo^y α(μ - z) f(z) dz and P(v > y), on the grid
    let mut g = vec![0.0; n + 1];
    for i in 1..=n {
        let (z0, z1) = (lo + h * (i - 1) as f64, lo + h * i as f64);
        g[i] = g[i - 1] + 0.5 * h * (a * (mu - z0) * f[i - 1] + a * (mu - z1) * f[i]);
    }
    let mut tail = vec![0.0; n + 1];
    for i in (0..n).rev() {
        tail[i] = tail[i + 1] + 0.5 * (f[i] + f[i + 1]) * h;
    }
    let mut t = 0.0;
    for i in 0..n {
        let y = lo + h * (i as f64 + 0.5);
        if y < u {
            continue;
        }
        if y > mu {
            break;
        }
        t += h * 0.5 * (tail[i] + tail[i + 1]) / (0.5 * (g[i] + g[i + 1]));
    }
    1.0 / t
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn unit(&mut self) -> f64 {
        ((self.next() >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    }
    fn gauss(&mut self) -> f64 {
        let (a, b) = (self.unit(), self.unit());
        (-2.0 * a.ln()).sqrt() * (2.0 * std::f64::consts::PI * b).cos()
    }
}

/// The item after which Q first has low (its run stops at the next
/// boundary), or None within `max` items.
fn first_low(m: f64, seed: u64, max: u64) -> Option<u64> {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ seed.wrapping_mul(0xD1B5_4A32_D192_ED03));
    let sigma = m / 256.0;
    let mut q = TsDetect::init_q();
    for i in 0..max {
        let x = [Sample::new(10.0 + sigma * r.gauss()).unwrap()];
        q = chain_q::<TsDetect>(q, &x);
        if q.low {
            return Some(i + 1);
        }
    }
    None
}

/// Replays seed `seed` at margin m and prints Q every `every` items in
/// [from, to]: the variance (over σ_min²), the alarm, the CUSUMs (over σ).
fn replay(m: f64, seed: u64, from: u64, to: u64, every: u64) {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ seed.wrapping_mul(0xD1B5_4A32_D192_ED03));
    let sigma = m / 256.0;
    let mut q = TsDetect::init_q();
    for i in 0..to {
        let x = [Sample::new(10.0 + sigma * r.gauss()).unwrap()];
        let before = q;
        q = chain_q::<TsDetect>(q, &x);
        let n = i + 1;
        if n >= from && ((n - from) % every == 0 || q.alarm != before.alarm || q.low) {
            let s = q.var.sqrt();
            println!(
                "item {n}: x-10 {:+.3}σ var/σmin² {:.4} alarm {} up {:.2} down {:.2} low {}",
                (x[0].x - 10.0) / sigma,
                q.var * 65536.0,
                q.alarm as u8,
                q.up / s,
                q.down / s,
                q.low as u8
            );
            if q.low {
                return;
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let get = |k: &str| args.iter().position(|a| a == k).map(|i| args[i + 1].clone());
    let seeds: u64 = get("--seeds").map_or(100, |s| s.parse().unwrap());
    let show = args.iter().any(|a| a == "--show");
    if let Some(s) = get("--replay") {
        let m: f64 = get("--m").unwrap().parse().unwrap();
        let from: u64 = get("--from").map_or(1, |s| s.parse().unwrap());
        let to: u64 = get("--to").unwrap().parse().unwrap();
        let every: u64 = get("--every").map_or(1000, |s| s.parse().unwrap());
        replay(m, s.parse().unwrap(), from, to, every);
        return;
    }
    let max: u64 = get("--max").map_or(100_000_000, |s| s.parse().unwrap());
    let ms: Vec<f64> = get("--m").map_or(vec![1.0, 1.05, 1.1, 1.15, 1.2, 1.25, 1.3, 1.4, 1.5], |s| {
        s.split(',').map(|x| x.parse().unwrap()).collect()
    });
    let marks: Vec<u64> = [1_000u64, 10_000, 100_000, 1_000_000, 10_000_000, 100_000_000]
        .into_iter()
        .filter(|&n| n <= max)
        .collect();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    println!("α = 1/{}, warm-up {}, {} seeds, up to {} items; P(stop by N): predicted / measured (stopped/seeds)", tsdetect::SPAN, tsdetect::WARMUP, seeds, max);
    for m in ms {
        let (p0, crossings, r2, r3) = predict(m);
        let r = saddle_rate(m);
        let next = std::sync::atomic::AtomicU64::new(0);
        let stops = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| loop {
                    let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if seed >= seeds {
                        break;
                    }
                    let t = first_low(m, seed, max);
                    if show {
                        if let Some(i) = t {
                            println!("  m {m:.2} seed {seed}: low after item {i}");
                        }
                    }
                    stops.lock().unwrap().push(t);
                });
            }
        });
        let stops = stops.into_inner().unwrap();
        let mut line = format!("m {m:.2}: P0 {p0:.3e}, first passage {r:.3e}/item (shifted gamma {r3:.3e}; asymptote, two cumulants {r2:.3e}; crossings {crossings:.3e});");
        for &n in &marks {
            let pred = 1.0 - (1.0 - p0) * (-r * (n.saturating_sub(tsdetect::WARMUP)) as f64).exp();
            let got = stops.iter().filter(|t| t.is_some_and(|t| t <= n)).count();
            line += &format!("  N={n:.0e} {pred:.3} / {got}");
        }
        println!("{line}");
    }
}
