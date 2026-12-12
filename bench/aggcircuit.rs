// SPDX-License-Identifier: LicenseRef-Proprietary
//! F-3: aggregate's circuit test (hw/bsv/Aggregate.bsv, hw/tb/agg_tb.cpp),
//! from aggregate itself: its M is whole numbers, and the mean and standard
//! deviation are computed from M only at the end (`finalize`), outside the
//! circuit. So there is no model between: the circuit's M must be exactly
//! Rust's.
//!
//!   cargo run --release --example aggcircuit -- FILE --trace PREFIX
//!
//! FILE: `<key> <value>` lines. PREFIX.ain: one line per item (`i KEY FX`).
//! PREFIX.awant: one line per key, `k KEY N` for a key never seen, else
//! `k KEY N S SS MIN MAX`.

use bpu::driver::TextItem;
use bpu::workloads::aggregate::{Aggregate, Keyed};
use bpu::{Engine, RustLanes, Verdict};
use std::fmt::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let prefix = &args[args.iter().position(|a| a == "--trace").expect("--trace PREFIX") + 1];
    let text = std::fs::read_to_string(&args[0]).unwrap();
    let items: Vec<Keyed> = text.lines().filter(|l| !l.trim().is_empty()).map(|l| Keyed::parse(l).unwrap()).collect();
    let mut eng = Engine::<Aggregate>::new();
    let mut v = Vec::new();
    eng.run(&mut RustLanes::default(), &items, &mut v).unwrap();
    assert!(v.iter().all(|v| *v == Verdict::Drop));
    let mut ain = String::new();
    for x in &items {
        writeln!(ain, "i {} {}", x.key, x.value.fx).unwrap();
    }
    let mut want = String::new();
    for (k, st) in eng.m().keys.iter().enumerate() {
        if st.n == 0 {
            writeln!(want, "k {k} 0").unwrap();
        } else {
            writeln!(want, "k {k} {} {} {} {} {}", st.n, st.s, st.ss, st.min, st.max).unwrap();
        }
    }
    std::fs::write(format!("{prefix}.ain"), ain).unwrap();
    std::fs::write(format!("{prefix}.awant"), want).unwrap();
    let seen = eng.m().keys.iter().filter(|s| s.n > 0).count();
    println!("{}: {} items, {} keys seen", args[0], items.len(), seen);
}
