// SPDX-License-Identifier: LicenseRef-Proprietary
//! Gaussian noise (mean 10, sd 1) as lines for `bpu run`, written to stdout
//! so that any number of items can be streamed without storing them
//! (spec/open.md, Measurement 23).
//!
//!   cargo run --release --example noise -- N [num|keyed] [SEED] | bpu run zscreen --quiet
//!
//! `num` writes one value a line (zscreen, tsdetect, topk); `keyed` writes
//! `<key 0..63> <value>` (aggregate).

use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let n: u64 = args.first().expect("usage: noise N [num|keyed] [SEED]").parse().unwrap();
    let keyed = args.get(1).is_some_and(|k| k == "keyed");
    let seed: u64 = args.get(2).map_or(1, |s| s.parse().unwrap());
    let mut s = 0x9E37_79B9_7F4A_7C15u64 ^ seed;
    let mut next = move || {
        s ^= s >> 12;
        s ^= s << 25;
        s ^= s >> 27;
        s.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    let mut out = std::io::BufWriter::with_capacity(1 << 20, std::io::stdout().lock());
    for _ in 0..n {
        let u = ((next() >> 11) as f64 + 0.5) / (1u64 << 53) as f64;
        let v = ((next() >> 11) as f64 + 0.5) / (1u64 << 53) as f64;
        let g = (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos();
        let r = if keyed { writeln!(out, "{} {:.6}", next() % 64, 10.0 + g) } else { writeln!(out, "{:.6}", 10.0 + g) };
        if r.is_err() {
            return; // the reader closed the pipe
        }
    }
}
