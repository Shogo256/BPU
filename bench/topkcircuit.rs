// SPDX-License-Identifier: LicenseRef-Proprietary
//! F-3: topk's circuit test (hw/bsv/TopK.bsv, hw/tb/topk_tb.cpp), from topk
//! itself: its M and verdicts are whole numbers, so there is no model
//! between, and the circuit must put out exactly what Rust's TopK does.
//!
//!   cargo run --release --example topkcircuit -- FILE --trace PREFIX
//!
//! PREFIX.kin: one line per item (`i FX`). PREFIX.kwant:
//!   verdicts <one 0/1 per item>
//!   m LEN N TOP_0 .. TOP_{LEN-1}

use bpu::driver::TextItem;
use bpu::workloads::topk::TopK;
use bpu::workloads::zscreen::Sample;
use bpu::{Engine, RustLanes, Verdict};
use std::fmt::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let prefix = &args[args.iter().position(|a| a == "--trace").expect("--trace PREFIX") + 1];
    let text = std::fs::read_to_string(&args[0]).unwrap();
    let items: Vec<Sample> = text.lines().filter(|l| !l.trim().is_empty()).map(|l| Sample::parse(l).unwrap()).collect();
    let mut eng = Engine::<TopK>::new();
    let mut v = Vec::new();
    eng.run(&mut RustLanes::default(), &items, &mut v).unwrap();
    let mut kin = String::new();
    for x in &items {
        writeln!(kin, "i {}", x.fx).unwrap();
    }
    let m = eng.m();
    let bits: String = v.iter().map(|v| if *v == Verdict::Pass { '1' } else { '0' }).collect();
    let mut want = format!("verdicts {bits}\nm {} {}", m.len, m.n);
    for t in &m.top[..m.len as usize] {
        write!(want, " {t}").unwrap();
    }
    want.push('\n');
    std::fs::write(format!("{prefix}.kin"), kin).unwrap();
    std::fs::write(format!("{prefix}.kwant"), want).unwrap();
    println!("{}: {} items, {} passed", args[0], items.len(), v.iter().filter(|v| **v == Verdict::Pass).count());
}
