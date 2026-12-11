// SPDX-License-Identifier: AGPL-3.0-only
//! F-3: zscreen end to end, the circuit's model against zscreen itself, and
//! the circuit's test.
//!
//!   cargo run --release --example zcircuit -- FILE... [--epoch E]
//!   cargo run --release --example zcircuit -- FILE --trace PREFIX [--epoch E] [--limit L]
//!
//! For each file, runs zscreen (f64 Q and view) and its circuit model
//! (src/workloads/zscreen_circuit.rs: Q at 40 fraction bits, the integer
//! view, the lane's record in integers), and reports what differs: the
//! verdicts and M but its histogram, which do not read Q, must not differ
//! at all; the histogram may, as far as the declaration σ >= 2^-8 allows.
//!
//! `--trace PREFIX` writes the circuit's test (hw/bsv/ZScreen.bsv,
//! hw/tb/zs_tb.cpp): PREFIX.zin, one line per item (`i FX X28`), and
//! PREFIX.zwant, what the circuit must put out (verdicts, refused, the
//! stream's M, Q), from the model. `--limit L` stops the model as the
//! circuit stops when built with EXACT_MAX_N = L (hw/bsv/ZScreenView.bsv):
//! at the first boundary whose M has counted more than L items.

use bpu::driver::TextItem;
use bpu::workloads::zscreen::{Sample, ZScreen};
use bpu::workloads::zscreen_circuit::{Item, ZScreenCircuit};
use bpu::{epoch_lengths, Bss, Engine, Verdict};
use std::fmt::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opt = |name: &str| args.iter().position(|a| a == name).map(|i| args[i + 1].clone());
    let epoch: usize = opt("--epoch").map(|v| v.parse().unwrap()).unwrap_or(ZScreen::EPOCH);
    let limit: Option<u64> = opt("--limit").map(|v| v.parse().unwrap());
    let trace = opt("--trace");
    let files: Vec<&String> = args
        .iter()
        .enumerate()
        .filter(|(i, a)| !a.starts_with("--") && (*i == 0 || !args[i - 1].starts_with("--")))
        .map(|(_, a)| a)
        .collect();
    for file in files {
        let text = std::fs::read_to_string(file).unwrap();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let items: Vec<Item> = lines.iter().map(|l| Item::parse(l).unwrap()).collect();

        // the model, stopping where the circuit would
        let mut model = Engine::<ZScreenCircuit>::with_epoch(epoch);
        let mut bounds = std::collections::HashSet::new();
        let mut at = 0;
        for len in epoch_lengths(epoch) {
            if at >= items.len() {
                break;
            }
            at += len;
            bounds.insert(at);
        }
        // refused: the view frozen at the last boundary admits no item, as
        // the circuit's `refused` says once it has built that view
        let mut verdicts = String::new();
        let mut refused = false;
        for (i, x) in items.iter().enumerate() {
            if refused {
                break;
            }
            let v = model.step(x).expect("the model refuses only where `refused` is set");
            verdicts.push(if v == Verdict::Pass { '1' } else { '0' });
            if bounds.contains(&(i + 1)) {
                refused = match limit {
                    Some(l) => model.m().n > l,
                    None => ZScreenCircuit::admits(model.view()).is_err(),
                };
            }
        }

        if let Some(prefix) = &trace {
            let mut zin = String::new();
            for x in &items {
                writeln!(zin, "i {} {}", x.fx, x.x28).unwrap();
            }
            let (m, q) = (model.m(), model.q());
            let mut want = format!("verdicts {verdicts}\nrefused {}\n", refused as u8);
            write!(want, "m {} {} {} {} {}", m.n, m.s, m.ss, m.min, m.max).unwrap();
            for h in m.hist {
                write!(want, " {h}").unwrap();
            }
            writeln!(want, "\nq {} {} {}", q.mean, q.var, q.seen as u8).unwrap();
            std::fs::write(format!("{prefix}.zin"), zin).unwrap();
            std::fs::write(format!("{prefix}.zwant"), want).unwrap();
            println!("{file}: {} items, {} taken, refused {refused}", items.len(), verdicts.len());
            continue;
        }

        // zscreen itself, on the same items
        let mut real = Engine::<ZScreen>::with_epoch(epoch);
        let mut differ = 0;
        for (l, c) in lines.iter().zip(verdicts.chars()) {
            let v = real.step(&Sample::parse(l).unwrap()).unwrap();
            if (v == Verdict::Pass) != (c == '1') {
                differ += 1;
            }
        }
        let (a, b) = (real.m(), model.m());
        let same_m = (a.n, a.s, a.ss, a.min, a.max) == (b.n, b.s, b.ss, b.min, b.max);
        let moved: u64 = a.hist.iter().zip(&b.hist).map(|(x, y)| x.abs_diff(*y)).sum::<u64>() / 2;
        println!(
            "{file}: {} items; verdicts differing {differ}; M but the histogram {}; histogram: at least {moved} items in another bin",
            verdicts.len(),
            if same_m { "equal" } else { "DIFFERENT" }
        );
    }
}
