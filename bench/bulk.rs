// SPDX-License-Identifier: LicenseRef-Proprietary
//! OPEN-3: what the bulk size changes, workload by workload, and what it
//! costs or gains.
//!
//!   cargo run --release --example bulk [-- --time]
//!   cargo run --release --features rho --example bulk -- --breakdown [--only zscreen-rho]
//!
//! The driver reads a bulk of lines into one buffer and hands it to the
//! engine, which cuts it into segments at epoch boundaries and at the
//! lanes' row limit; a segment also ends where the bulk ends. So the bulk
//! size reaches the computation only through where segments end. This
//! counts the segments (through lanes that count what they are given) and,
//! with --time, measures throughput over the whole pipeline (parsing
//! included, from memory, no file I/O), five runs each.

use bpu::driver::{self, TextItem};
use bpu::workloads::aggregate::{Aggregate, Keyed};
use bpu::workloads::topk::TopK;
use bpu::workloads::tsdetect::TsDetect;
use bpu::workloads::zscreen::{Sample, ZScreen};
use bpu::{Bss, Engine, Lanes, RustLanes, Verdict};
use std::time::Instant;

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
    fn noise(&mut self) -> f64 {
        (0..4).map(|_| (self.next() >> 11) as f64 / (1u64 << 53) as f64).sum::<f64>() - 2.0
    }
}

const N: usize = 1_000_000;
const BULKS: [usize; 11] = [1, 4, 16, 64, 256, 1024, 4096, 16384, 65536, 262144, 1048576];

/// The Rust lanes, counting the segments and rows they are given.
struct Counting {
    inner: RustLanes,
    segments: u64,
    rows: u64,
}

impl<S: Bss> Lanes<S> for Counting {
    fn max_rows(&self) -> usize {
        Lanes::<S>::max_rows(&self.inner)
    }
    fn segment(&mut self, view: &S::View, items: &[S::Item], verdicts: &mut Vec<Verdict>) -> S::M {
        self.segments += 1;
        self.rows += items.len() as u64;
        <RustLanes as Lanes<S>>::segment(&mut self.inner, view, items, verdicts)
    }
}

fn text<T: TextItem>(items: &[T]) -> Vec<u8> {
    let mut out = Vec::new();
    for x in items {
        x.write(&mut out).unwrap();
    }
    out
}

fn study<S: Bss>(name: &str, input: &[u8], time: bool)
where
    S::Item: TextItem,
{
    println!();
    println!("{name}: E = {}, {N} items, item {} B", S::EPOCH, core::mem::size_of::<S::Item>());
    if time {
        println!(
            "  {:>8}  {:>9}  {:>12}  {:>10}  {:>10}  {:>10}  {:>12}",
            "bulk", "segments", "mean length", "best (s)", "worst (s)", "Mitems/s", "buffer (B)"
        );
    } else {
        println!("  {:>8}  {:>9}  {:>12}", "bulk", "segments", "mean length");
    }
    let mut reference: Option<Vec<u8>> = None;
    for bulk in BULKS {
        let mut lanes = Counting { inner: RustLanes::default(), segments: 0, rows: 0 };
        let mut out = Vec::new();
        driver::run(&mut Engine::<S>::new(), &mut lanes, input, &mut out, bulk).unwrap();
        // the bulk size must not change the output (OPEN-3's premise)
        match &reference {
            None => reference = Some(out),
            Some(r) => assert_eq!(&out, r, "{name}: bulk {bulk} changed the output"),
        }
        let mean = lanes.rows as f64 / lanes.segments as f64;
        if !time {
            println!("  {bulk:>8}  {:>9}  {mean:>12.1}", lanes.segments);
            continue;
        }
        let mut times = Vec::new();
        for _ in 0..runs() {
            let mut eng = Engine::<S>::new();
            let mut sink = std::io::sink();
            let t = Instant::now();
            driver::run(&mut eng, &mut RustLanes::default(), input, &mut sink, bulk).unwrap();
            times.push(t.elapsed().as_secs_f64());
        }
        let best = times.iter().cloned().fold(f64::INFINITY, f64::min);
        let worst = times.iter().cloned().fold(0.0, f64::max);
        // the D/N term: the bulk buffer and the verdict buffer
        let buffer = bulk * (core::mem::size_of::<S::Item>() + core::mem::size_of::<Verdict>());
        println!(
            "  {bulk:>8}  {:>9}  {mean:>12.1}  {best:>10.3}  {worst:>10.3}  {:>10.2}  {buffer:>12}",
            lanes.segments,
            N as f64 / best / 1e6
        );
    }
}

/// Lanes, timing what they are given.
struct Timed<L> {
    inner: L,
    spent: std::time::Duration,
}

impl<S: Bss, L: Lanes<S>> Lanes<S> for Timed<L> {
    fn max_rows(&self) -> usize {
        self.inner.max_rows()
    }
    fn segment(&mut self, view: &S::View, items: &[S::Item], verdicts: &mut Vec<Verdict>) -> S::M {
        let t = Instant::now();
        let m = self.inner.segment(view, items, verdicts);
        self.spent += t.elapsed();
        m
    }
}

/// Where the time goes at bulk 4096: parsing the text, and the engine on
/// parsed items, split into the lanes (contribute, record, decide and their
/// merges) and the rest (advance, merging into the live M, view). Best of
/// `runs()` for each part.
fn breakdown<S: Bss, L: Lanes<S>>(name: &str, input: &[u8], make: impl Fn() -> L)
where
    S::Item: TextItem,
{
    let text = std::str::from_utf8(input).unwrap();
    let (mut parse, mut engine, mut lanes) = (f64::INFINITY, f64::INFINITY, f64::INFINITY);
    for _ in 0..runs() {
        let t = Instant::now();
        let items: Vec<S::Item> = text.lines().map(|l| S::Item::parse(l).unwrap()).collect();
        parse = parse.min(t.elapsed().as_secs_f64());
        let mut eng = Engine::<S>::new();
        let mut timed = Timed { inner: make(), spent: Default::default() };
        let mut v = Vec::with_capacity(4096);
        let t = Instant::now();
        for bulk in items.chunks(4096) {
            v.clear();
            eng.run(&mut timed, bulk, &mut v).unwrap();
        }
        engine = engine.min(t.elapsed().as_secs_f64());
        lanes = lanes.min(timed.spent.as_secs_f64());
    }
    println!(
        "  {name:>9}: parse {:>6.3} s   engine {:>6.3} s (lanes {:>6.3} s, rest {:>6.3} s)   per item: parse {:>5.0} ns, lanes {:>5.0} ns, rest {:>5.0} ns",
        parse,
        engine,
        lanes,
        engine - lanes,
        parse / N as f64 * 1e9,
        lanes / N as f64 * 1e9,
        (engine - lanes) / N as f64 * 1e9
    );
}

/// `--runs N`, default 5.
fn runs() -> usize {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == "--runs").and_then(|i| a.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(5)
}

/// `--only NAME`: one workload.
fn only(name: &str) -> bool {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == "--only").and_then(|i| a.get(i + 1)).is_none_or(|v| v == name)
}

fn main() {
    let time = std::env::args().any(|a| a == "--time");
    let mut r = Rng(0xb01c);
    let zs: Vec<Sample> = (0..N)
        .map(|_| {
            let w = if r.below(50) == 0 { 20.0 } else { 1.0 };
            Sample::new(r.noise() * w).unwrap()
        })
        .collect();
    let zs = text(&zs);
    let ts: Vec<Sample> = (0..N)
        .map(|i| {
            let on = i % 5000 >= 2000 && i % 5000 < 2400;
            Sample::new(10.0 + r.noise() + if on { 2.0 } else { 0.0 }).unwrap()
        })
        .collect();
    let ts = text(&ts);
    let ag: Vec<Keyed> =
        (0..N).map(|_| Keyed { key: r.below(64) as u16, value: Sample::new(r.noise() * 3.0).unwrap() }).collect();
    let ag = text(&ag);
    if std::env::args().any(|a| a == "--breakdown") {
        println!("time per part, {N} items, bulk 4096, 1 thread (best of {})", runs());
        if only("zscreen") {
            breakdown::<ZScreen, _>("zscreen", &zs, RustLanes::default);
        }
        #[cfg(feature = "rho")]
        if only("zscreen-rho") {
            use bpu::workloads::zscreen_rho::ZScreenRho;
            breakdown::<ZScreen, _>("zscreen-rho", &zs, || ZScreenRho::new().unwrap());
        }
        if only("tsdetect") {
            breakdown::<TsDetect, _>("tsdetect", &ts, RustLanes::default);
        }
        if only("topk") {
            breakdown::<TopK, _>("topk", &zs, RustLanes::default);
        }
        if only("aggregate") {
            breakdown::<Aggregate, _>("aggregate", &ag, RustLanes::default);
        }
        return;
    }
    if only("zscreen") {
        study::<ZScreen>("zscreen", &zs, time);
    }
    if only("tsdetect") {
        study::<TsDetect>("tsdetect", &ts, time);
    }
    if only("topk") {
        study::<TopK>("topk", &zs, time);
    }
    if only("aggregate") {
        study::<Aggregate>("aggregate", &ag, time);
    }
}
