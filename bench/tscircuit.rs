// SPDX-License-Identifier: LicenseRef-Proprietary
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
//! declaration σ >= 2^-8 allows (spec/bpu.md 12). Each stops where its own
//! variance falls below 2^-16 (`low`): where that variance lies within its
//! rounding of 2^-16 the two can stop at different boundaries, and the
//! report says where each stopped; verdicts are compared up to the first.
//! It also says how near they came to stopping apart: over the items both
//! took after warm-up, the largest gap between the two variances, and the
//! smallest distance of tsdetect's variance from 2^-16 (where the two
//! compare it). The two can stop apart only where the distance is within
//! the gap.
//!
//! `--trace PREFIX` writes the circuit's test (hw/bsv/TsDetect.bsv,
//! hw/tb/ts_tb.cpp): PREFIX.sin, one line per item (`i FX X28`), and
//! PREFIX.swant, what the circuit must put out, from the model:
//!   verdicts <one 0/1 per item>
//!   refused <0: no, 1: past the count, 2: below the σ>
//!   m N S SS IN_ALARM
//!   q MEAN VAR UP DOWN Y SEEN ALARM LOW
//! `--limit L` stops the model as the circuit stops when built with
//! TS_MAX_N = L: at the first boundary whose M has counted more than L.

use bpu::driver::TextItem;
use bpu::workloads::tsdetect::{self, TsDetect};
use bpu::workloads::tsdetect_circuit::TsDetectCircuit;
use bpu::workloads::zscreen::Sample;
use bpu::workloads::zscreen_circuit::Item;
use bpu::{chain_q, Breach, Bss, Engine, RustLanes, Verdict};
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
        let mut refused: Option<Breach> = None;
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
            if refused.is_some() {
                break;
            }
            got.push(model.step(x).expect("the model refuses only where `refused` is set"));
            if boundaries.contains(&(i + 1)) {
                refused = match (limit, TsDetectCircuit::admits(model.view())) {
                    (Some(l), _) if model.m().n > l => Some(Breach::Count),
                    (Some(_), Err(Breach::Count)) => None,
                    (_, r) => r.err(),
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
                "verdicts {bits}\nrefused {}\nm {} {} {} {}\nq {} {} {} {} {} {} {} {}\n",
                match refused {
                    None => 0,
                    Some(Breach::Count) => 1,
                    Some(Breach::Sigma) => 2,
                },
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
                q.alarm as u8,
                q.low as u8
            );
            std::fs::write(format!("{prefix}.sin"), sin).unwrap();
            std::fs::write(format!("{prefix}.swant"), want).unwrap();
            println!("{file}: {} items", items.len());
            continue;
        }

        let samples: Vec<Sample> = lines.iter().map(|l| Sample::parse(l).unwrap()).collect();
        let mut real = Engine::<TsDetect>::new();
        let mut want = Vec::new();
        let stop = |r: Option<Breach>, n: usize| match r {
            None => "ran to the end".to_string(),
            Some(Breach::Count) => format!("stopped past the count after {n}"),
            Some(Breach::Sigma) => format!("stopped below the σ after {n}"),
        };
        let real_refused = real.run(&mut RustLanes::default(), &samples, &mut want).err().map(|e| e.breach);
        let moved = got.iter().zip(&want).filter(|(a, b)| a != b).count();
        // how near the two came to stopping apart
        let (mut qr, mut qm) = (TsDetect::init_q(), TsDetectCircuit::init_q());
        let (mut gap, mut near) = (0.0f64, f64::INFINITY);
        for (x, s) in items.iter().zip(&samples).take(got.len().min(want.len())) {
            if qr.seen >= tsdetect::WARMUP {
                let vm = qm.var as f64 / (1u64 << 40) as f64;
                gap = gap.max((qr.var - vm).abs());
                near = near.min((qr.var - tsdetect::VAR_MIN).abs());
            }
            qr = chain_q::<TsDetect>(qr, std::slice::from_ref(s));
            qm = chain_q::<TsDetectCircuit>(qm, std::slice::from_ref(x));
        }
        let (a, b) = (real.m(), model.m());
        let m_equal = if got.len() == want.len() {
            if (a.n, a.s, a.ss) == (b.n, b.s, b.ss) { "equal" } else { "DIFFERENT" }
        } else {
            "not compared (stopped apart)"
        };
        println!(
            "{file}: {} items; f64 {}, model {}; M's count and sums {m_equal}; verdicts moved {moved} (over the first {}); detections {} -> {}; in alarm {} -> {}; variance gap {gap:.3e}, nearest 2^-16 by {near:.3e}",
            items.len(),
            stop(real_refused, want.len()),
            stop(refused, got.len()),
            got.len().min(want.len()),
            detections(&want),
            detections(&got),
            a.in_alarm,
            b.in_alarm
        );
    }
}
