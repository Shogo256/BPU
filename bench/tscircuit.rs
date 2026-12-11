// SPDX-License-Identifier: AGPL-3.0-only
//! F-3: tsdetect end to end, the circuit's model against tsdetect itself,
//! and the circuit's test.
//!
//!   cargo run --release --example tscircuit -- FILE...
//!   cargo run --release --example tscircuit -- FILE --trace PREFIX [--limit L]
//!
//! For each file, runs tsdetect (f64 Q) and its circuit model
//! (src/workloads/tsdetect_circuit.rs: Q at 40 fraction bits) and reports
//! what differs. M's count and sums do not read Q and must not differ; the
//! verdicts and the count in alarm read Q's alarm and may, as far as the
//! declaration σ >= 2^-8 allows (spec/bpu.md 12).
//!
//! `--trace PREFIX` writes the circuit's test (hw/bsv/TsDetect.bsv,
//! hw/tb/ts_tb.cpp): PREFIX.sin, one line per item (`i FX X28`), and
//! PREFIX.swant, what the circuit must put out, from the model:
//!   verdicts <one 0/1 per item>
//!   refused <0/1>
//!   m N S SS IN_ALARM
//!   q MEAN VAR UP DOWN Y SEEN ALARM
//! `--limit L` stops the model as the circuit stops when built with
//! TS_MAX_N = L: at the first boundary whose M has counted more than L.

use bpu::driver::TextItem;
use bpu::workloads::tsdetect::TsDetect;
use bpu::workloads::tsdetect_circuit::TsDetectCircuit;
use bpu::workloads::zscreen::Sample;
use bpu::workloads::zscreen_circuit::Item;
use bpu::{Bss, Engine, RustLanes, Verdict};
use std::fmt::Write;

/// Rising edges of the verdicts: detections.
fn detections(v: &[Verdict]) -> usize {
    let mut last = Verdict::Drop;
    v.iter()
        .filter(|&&x| {
            let up = x == Verdict::Pass && last == Verdict::Drop;
            last = x;
            up
        })
        .count()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let trace = args.iter().position(|a| a == "--trace").map(|i| args[i + 1].clone());
    let limit: Option<u64> = args.iter().position(|a| a == "--limit").map(|i| args[i + 1].parse().unwrap());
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
        // the model, stopping where the circuit would: refused once the view
        // frozen at the last boundary admits no item
        let mut model = Engine::<TsDetectCircuit>::new();
        let mut got = Vec::new();
        let mut refused = false;
        let mut at = 0;
        let mut boundaries = std::collections::HashSet::new();
        for len in bpu::epoch_lengths(TsDetectCircuit::EPOCH) {
            if at >= items.len() {
                break;
            }
            at += len;
            boundaries.insert(at);
        }
        for (i, x) in items.iter().enumerate() {
            if refused {
                break;
            }
            got.push(model.step(x).expect("the model refuses only where `refused` is set"));
            if boundaries.contains(&(i + 1)) {
                refused = match limit {
                    Some(l) => model.m().n > l,
                    None => !TsDetectCircuit::admits(model.view()),
                };
            }
        }

        if let Some(prefix) = &trace {
            let mut sin = String::new();
            for x in &items {
                writeln!(sin, "i {} {}", x.fx, x.x28).unwrap();
            }
            let (m, q) = (model.m(), model.q());
            let bits: String = got.iter().map(|v| if *v == Verdict::Pass { '1' } else { '0' }).collect();
            let want = format!(
                "verdicts {bits}\nrefused {}\nm {} {} {} {}\nq {} {} {} {} {} {} {}\n",
                refused as u8,
                m.n,
                m.s,
                m.ss,
                m.in_alarm,
                q.mean,
                q.var,
                q.up,
                q.down,
                q.y,
                q.seen,
                q.alarm as u8
            );
            std::fs::write(format!("{prefix}.sin"), sin).unwrap();
            std::fs::write(format!("{prefix}.swant"), want).unwrap();
            println!("{file}: {} items", items.len());
            continue;
        }

        let samples: Vec<Sample> = lines.iter().map(|l| Sample::parse(l).unwrap()).collect();
        let mut real = Engine::<TsDetect>::new();
        let mut want = Vec::new();
        real.run(&mut RustLanes::default(), &samples, &mut want).unwrap();
        let moved = got.iter().zip(&want).filter(|(a, b)| a != b).count();
        let (a, b) = (real.m(), model.m());
        println!(
            "{file}: {} items; M's count and sums {}; verdicts moved {moved}; detections {} -> {}; in alarm {} -> {}",
            items.len(),
            if (a.n, a.s, a.ss) == (b.n, b.s, b.ss) { "equal" } else { "DIFFERENT" },
            detections(&want),
            detections(&got),
            a.in_alarm,
            b.in_alarm
        );
    }
}
