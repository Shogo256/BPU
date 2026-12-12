// SPDX-License-Identifier: LicenseRef-Proprietary
//! OPEN-3's premise for every workload: the bulk size changes neither the
//! output nor the state (zscreen's own test is in tests/core.rs). Bulk
//! sizes below, at and above each epoch length, and odd ones that cut
//! segments mid-epoch.

use bpu::driver::{self, TextItem};
use bpu::workloads::aggregate::{Aggregate, Keyed};
use bpu::workloads::topk::TopK;
use bpu::workloads::tsdetect::TsDetect;
use bpu::workloads::zscreen::Sample;
use bpu::{Bss, Engine, RustLanes};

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

const BULKS: [usize; 10] = [1, 2, 3, 7, 63, 64, 65, 1000, 4096, 1 << 20];

fn text<T: TextItem>(items: &[T]) -> Vec<u8> {
    let mut out = Vec::new();
    for x in items {
        x.write(&mut out).unwrap();
    }
    out
}

/// Every bulk size, at epochs 1, 5, 64 and the workload's own: the same
/// output, finalize report, M and Q.
fn holds<S: Bss>(name: &str, input: &[u8])
where
    S::Item: TextItem,
    S::M: PartialEq + core::fmt::Debug,
    S::Q: PartialEq + core::fmt::Debug,
{
    for e in [1, 5, 64, S::EPOCH] {
        let mut first: Option<(Vec<u8>, S::M, S::Q)> = None;
        for bulk in BULKS {
            let mut eng = Engine::<S>::with_epoch(e);
            let mut out = Vec::new();
            driver::run(&mut eng, &mut RustLanes::default(), input, &mut out, bulk).unwrap();
            S::finalize(eng.m(), eng.q(), &mut out).unwrap();
            let got = (out, *eng.m(), *eng.q());
            match &first {
                None => first = Some(got),
                Some(f) => assert!(&got == f, "{name}: E {e}, bulk {bulk} changed the result"),
            }
        }
    }
}

#[test]
fn tsdetect_is_independent_of_bulk_size() {
    let mut r = Rng(0xb1);
    let items: Vec<Sample> = (0..20_000)
        .map(|i| Sample::new(10.0 + r.noise() + if i % 3000 >= 2000 && i % 3000 < 2100 { 3.0 } else { 0.0 }).unwrap())
        .collect();
    holds::<TsDetect>("tsdetect", &text(&items));
}

#[test]
fn topk_is_independent_of_bulk_size() {
    let mut r = Rng(0xb2);
    let items: Vec<Sample> = (0..20_000).map(|i| Sample::new(r.noise() + 1e-4 * i as f64).unwrap()).collect();
    holds::<TopK>("topk", &text(&items));
}

#[test]
fn aggregate_is_independent_of_bulk_size() {
    let mut r = Rng(0xb3);
    let items: Vec<Keyed> =
        (0..20_000).map(|_| Keyed { key: r.below(64) as u16, value: Sample::new(r.noise() * 5.0).unwrap() }).collect();
    holds::<Aggregate>("aggregate", &text(&items));
}
