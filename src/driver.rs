// SPDX-License-Identifier: LicenseRef-Proprietary
//! Bulk driver: reads the input a bulk at a time into one buffer, runs it
//! through the engine and its lanes, and writes the items that pass.
//!
//! INV-3 (one bulk alive at a time): the driver owns a single buffer and
//! clears it before refilling, so the D/N term of M = D/N + R is that buffer.
//! INV-2 / I-1: the text adapter reads one item per line and keeps no
//! per-file metadata, so its metadata does not grow with the data.

use crate::{Bss, Engine, Lanes, Verdict};
use std::io::{self, BufRead, Write};

/// How items are read from and written to text, one per line.
pub trait TextItem: Sized {
    fn parse(line: &str) -> Result<Self, String>;
    fn write(&self, out: &mut dyn Write) -> io::Result<()>;
}

impl TextItem for f64 {
    fn parse(line: &str) -> Result<Self, String> {
        let x: f64 = line.trim().parse().map_err(|_| format!("not a number: {:?}", line.trim()))?;
        if !x.is_finite() {
            return Err(format!("not finite: {}", line.trim()));
        }
        Ok(x)
    }

    fn write(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(out, "{}", self)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub items: u64,
    pub passed: u64,
    pub bulks: u64,
}

/// Run `S` over `input`, `bulk` items at a time, the per-item functions in
/// `lanes`. Blank lines are skipped; a line that does not parse stops the
/// run with its line number.
pub fn run<S, L, R, W>(
    engine: &mut Engine<S>,
    lanes: &mut L,
    input: R,
    out: &mut W,
    bulk: usize,
) -> Result<Counts, String>
where
    S: Bss,
    S::Item: TextItem,
    L: Lanes<S>,
    R: BufRead,
    W: Write,
{
    assert!(bulk > 0, "bulk must be positive");
    let mut buf: Vec<S::Item> = Vec::with_capacity(bulk);
    let mut verdicts: Vec<Verdict> = Vec::with_capacity(bulk);
    let mut counts = Counts::default();
    let mut lines = input.lines();
    let mut lineno = 0u64;
    loop {
        buf.clear();
        while buf.len() < bulk {
            let Some(line) = lines.next() else { break };
            lineno += 1;
            let line = line.map_err(|e| format!("line {lineno}: {e}"))?;
            if line.trim().is_empty() {
                continue;
            }
            buf.push(S::Item::parse(&line).map_err(|e| format!("line {lineno}: {e}"))?);
        }
        if buf.is_empty() {
            break;
        }
        debug_assert!(buf.capacity() == bulk, "the bulk buffer must not grow");
        counts.bulks += 1;
        verdicts.clear();
        let taken = engine.run(lanes, &buf, &mut verdicts);
        debug_assert!(verdicts.capacity() == bulk, "the verdict buffer must not grow");
        // the items before a refusal keep their verdicts, and are written
        for (item, v) in buf.iter().zip(&verdicts) {
            counts.items += 1;
            if *v == Verdict::Pass {
                counts.passed += 1;
                item.write(out).map_err(|e| e.to_string())?;
            }
        }
        if let Err(r) = taken {
            out.flush().map_err(|e| e.to_string())?;
            return Err(r.to_string());
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    Ok(counts)
}

/// Peak resident set size of this process in bytes (Linux: VmHWM), if known.
pub fn peak_rss() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = s.lines().find(|l| l.starts_with("VmHWM:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}
