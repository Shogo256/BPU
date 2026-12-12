// SPDX-License-Identifier: LicenseRef-Proprietary
//! How often tsdetect alarms on pure Gaussian noise, and which of its
//! departures from the textbook CUSUM makes that rate what it is.
//!
//!   cargo run --release --example falsealarm -- [--seeds S] [--items N] [--sigma S]
//!
//! Seven detectors read the same streams:
//!
//! - `tsdetect`: tsdetect's own Q (f64), through `chain_q`;
//! - `copy`: a copy of it here, with a square root in place of the Newton
//!   steps, to check the copy before taking it apart;
//! - `true σ`: the copy with the baseline replaced by the true mean and σ
//!   (no EWMA, nothing to freeze);
//! - `mean only`: true σ, the EWMA mean (which still freezes in alarm);
//! - `σ only`: the true mean, the EWMA variance (of d from the true mean);
//! - `reset`: the copy, but an alarm resets both sums to 0 and ends at once
//!   (the textbook's restart), not the hysteresis release below L·σ;
//! - `textbook`: true σ and reset, the CUSUM whose average run length
//!   Siegmund's approximation gives.
//!
//! For each: rises (alarm going from off to on) per 10^6 items after
//! warm-up, the mean items between rises, the mean length of an alarm, and
//! the share of items in alarm. Siegmund's approximation is printed beside:
//! one side, b = h + 1.166, ARL ≈ (e^(2kb) − 1 − 2kb)/(2k²); two sides,
//! about half that.

use bpu::workloads::tsdetect::{self, TsDetect, CAP, H, K, L, SPAN, WARMUP};
use bpu::workloads::zscreen::Sample;
use bpu::{chain_q, Bss};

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

#[derive(Clone, Copy)]
struct Det {
    true_mean: bool,
    true_sigma: bool,
    reset: bool,
    mean: f64,
    var: f64,
    up: f64,
    down: f64,
    seen: u64,
    alarm: bool,
}

impl Det {
    fn new(true_mean: bool, true_sigma: bool, reset: bool) -> Det {
        Det { true_mean, true_sigma, reset, mean: 0.0, var: 0.0, up: 0.0, down: 0.0, seen: 0, alarm: false }
    }

    /// One item, `mu` and `sigma` the truth; returns the alarm after it.
    fn step(&mut self, x: f64, mu: f64, sigma: f64) -> bool {
        if self.seen == 0 && !self.true_mean {
            self.mean = x;
            self.seen = 1;
            return false;
        }
        let mean = if self.true_mean { mu } else { self.mean };
        let s = if self.true_sigma { sigma } else { self.var.sqrt() };
        let alpha = 1.0 / ((self.seen as usize).min(SPAN - 1) as f64 + 1.0);
        let d = x - mean;
        let slack = K * s;
        self.up = (self.up + d - slack).max(0.0).min(CAP * s);
        self.down = (self.down - d - slack).max(0.0).min(CAP * s);
        let armed = self.seen >= WARMUP;
        self.alarm = if self.reset {
            let a = armed && (self.up > H * s || self.down > H * s);
            if a {
                self.up = 0.0;
                self.down = 0.0;
            }
            a
        } else if self.alarm {
            !(self.up < L * s && self.down < L * s)
        } else {
            armed && (self.up > H * s || self.down > H * s)
        };
        if !self.alarm {
            self.mean += alpha * d;
            self.var = (1.0 - alpha) * (self.var + alpha * d * d);
        }
        self.seen += 1;
        self.alarm
    }
}

const NAMES: [&str; 7] = ["tsdetect", "copy", "true σ", "mean only", "σ only", "reset", "textbook"];

#[derive(Clone, Copy, Default)]
struct Count {
    items: u64,
    rises: u64,
    in_alarm: u64,
}

fn run(seed: u64, items: u64, sigma: f64) -> [Count; 7] {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ seed.wrapping_mul(0xD1B5_4A32_D192_ED03));
    let mu = 10.0;
    let mut q = TsDetect::init_q();
    let mut d = [
        Det::new(false, false, false),
        Det::new(true, true, false),
        Det::new(false, true, false),
        Det::new(true, false, false),
        Det::new(false, false, true),
        Det::new(true, true, true),
    ];
    let mut was = [false; 7];
    let mut c = [Count::default(); 7];
    for i in 0..items {
        let x = Sample::new(mu + sigma * r.gauss()).unwrap();
        q = chain_q::<TsDetect>(q, &[x]);
        let mut now = [q.alarm, false, false, false, false, false, false];
        for (k, det) in d.iter_mut().enumerate() {
            now[k + 1] = det.step(x.x, mu, sigma);
        }
        if i >= WARMUP {
            for k in 0..7 {
                c[k].items += 1;
                c[k].in_alarm += now[k] as u64;
                // a reset alarm lasts one item: every alarm item is a rise
                c[k].rises += (now[k] && (!was[k] || k >= 5)) as u64;
            }
        }
        was = now;
    }
    c
}

fn siegmund(h: f64, k: f64) -> f64 {
    let b = h + 1.166;
    ((2.0 * k * b).exp() - 1.0 - 2.0 * k * b) / (2.0 * k * k)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let get = |k: &str| args.iter().position(|a| a == k).map(|i| args[i + 1].clone());
    let seeds: u64 = get("--seeds").map_or(8, |s| s.parse().unwrap());
    let items: u64 = get("--items").map_or(100_000_000, |s| s.parse().unwrap());
    let sigma: f64 = get("--sigma").map_or(1.0 / 16.0, |s| s.parse().unwrap());
    let next = std::sync::atomic::AtomicU64::new(0);
    let all = std::sync::Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if seed >= seeds {
                    break;
                }
                let c = run(seed, items, sigma);
                all.lock().unwrap().push((seed, c));
            });
        }
    });
    let mut all = all.into_inner().unwrap();
    all.sort_by_key(|(s, _)| *s);
    println!(
        "Gaussian noise, σ = {sigma}, {seeds} seeds × {items} items; K = {K}, H = {H}, L = {L}, CAP = {CAP}, α = 1/{}",
        tsdetect::SPAN
    );
    let a1 = siegmund(H, K);
    println!("Siegmund: one side ARL {a1:.0}, two sides about {:.0} items between alarms", a1 / 2.0);
    for k in 0..7 {
        let t = all.iter().fold(Count::default(), |a, (_, c)| Count {
            items: a.items + c[k].items,
            rises: a.rises + c[k].rises,
            in_alarm: a.in_alarm + c[k].in_alarm,
        });
        let per: Vec<String> = all.iter().map(|(_, c)| format!("{}", c[k].rises)).collect();
        println!(
            "{:>9}: {:>8.1} rises/1e6 ({} rises), {:>7.0} items between, alarm length {:>6.1}, in alarm {:.4}%; per seed {}",
            NAMES[k],
            t.rises as f64 * 1e6 / t.items as f64,
            t.rises,
            t.items as f64 / t.rises.max(1) as f64,
            t.in_alarm as f64 / t.rises.max(1) as f64,
            100.0 * t.in_alarm as f64 / t.items as f64,
            per.join(" ")
        );
    }
}
