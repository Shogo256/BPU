// SPDX-License-Identifier: LicenseRef-Proprietary
//! aggregate: held to a plain per-key reference, independent of lanes and
//! of E, and strict about its key domain.

use bpu::driver::{self, TextItem};
use bpu::workloads::aggregate::{self, Aggregate, Keyed, KEYS};
use bpu::workloads::zscreen::Sample;
use bpu::{chain_q, lane_m, resident, Bss, Engine, Monoid, RustLanes, Verdict};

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
}

/// Keys skewed (a few keys carry most items, some never appear), values
/// across the domain.
fn stream(r: &mut Rng, n: usize) -> Vec<Keyed> {
    (0..n)
        .map(|_| {
            let key = if r.below(4) == 0 { r.below(KEYS as u64 / 2) } else { r.below(4) } as u16;
            let x = (r.below(6_000_000) as f64 - 3e6) / 1000.0;
            Keyed { key, value: Sample::new(x).unwrap() }
        })
        .collect()
}

#[test]
fn aggregate_resident_is_fixed() {
    use core::mem::size_of;
    assert_eq!(size_of::<aggregate::Stats>(), 64);
    assert_eq!(size_of::<aggregate::M>(), 64 * KEYS);
    assert_eq!(resident::<Aggregate>(), 4096);
}

/// Against a plain per-key reference, whatever E: every verdict is Drop and
/// M is the exact per-key statistics.
#[test]
fn matches_a_per_key_reference_at_any_e() {
    let mut r = Rng(0xa99);
    for case in 0..40 {
        let n = r.below(20_000) as usize;
        let items = stream(&mut r, n);
        let mut want = [(0u64, 0i128, 0i128, i64::MAX, i64::MIN); KEYS];
        for x in &items {
            let w = &mut want[x.key as usize];
            let f = x.value.fx;
            *w = (w.0 + 1, w.1 + f as i128, w.2 + (f as i128).pow(2), w.3.min(f), w.4.max(f));
        }
        for e in [1, 37, 4096] {
            let mut eng = Engine::<Aggregate>::with_epoch(e);
            let mut v = Vec::new();
            eng.run(&mut RustLanes { max_rows: 1 + r.below(5000) as usize }, &items, &mut v).unwrap();
            assert!(v.iter().all(|&v| v == Verdict::Drop), "case {case}, E {e}");
            for (k, (st, w)) in eng.m().keys.iter().zip(&want).enumerate() {
                assert_eq!((st.n, st.s, st.ss, st.min, st.max), *w, "case {case}, E {e}, key {k}");
            }
        }
    }
}

/// Lane independence and INV-4: each epoch dealt to random lanes, merged in
/// a random tree, gives the sequential M; the monoid laws hold.
#[test]
fn m_is_independent_of_lanes() {
    let mut r = Rng(0x1a9);
    for case in 0..60u64 {
        let n = 1 + r.below(8000) as usize;
        let items = stream(&mut r, n);
        let e = [1, 64, 4096][case as usize % 3];
        let mut eng = Engine::<Aggregate>::with_epoch(e);
        for x in &items {
            eng.step(x).unwrap();
        }
        let mut m = aggregate::M::empty();
        for (_, epoch) in epochs(&items, e) {
            let lanes = 1 + r.below(8) as usize;
            let mut dealt: Vec<Vec<Keyed>> = vec![Vec::new(); lanes];
            for x in epoch {
                dealt[r.below(lanes as u64) as usize].push(*x);
            }
            let mut parts: Vec<aggregate::M> = dealt.iter().rev().map(|l| lane_m::<Aggregate>(&(), l)).collect();
            while parts.len() > 1 {
                let i = r.below(parts.len() as u64 - 1) as usize;
                let b = parts.remove(i + 1);
                parts[i] = parts[i].merge(b);
            }
            m = m.merge(parts[0]);
            chain_q::<Aggregate>((), epoch);
        }
        assert_eq!(m, *eng.m(), "case {case}");
        let (a, b) = (lane_m::<Aggregate>(&(), &items[..n / 2]), lane_m::<Aggregate>(&(), &items[n / 2..]));
        assert_eq!(a.merge(b), b.merge(a), "case {case}: commutativity");
        assert_eq!(a.merge(aggregate::M::empty()), a, "case {case}: unit");
    }
}

/// The key domain is fixed by the type: a key outside it, or a malformed
/// line, is refused with its line number, and the state never grows.
#[test]
fn refuses_keys_outside_the_domain() {
    assert!(Keyed::parse("63 1.0").is_ok());
    for bad in ["64 1.0", "-1 1.0", "x 1.0", "3", "3 1.0 2.0", "3 inf"] {
        assert!(Keyed::parse(bad).is_err(), "{bad} was accepted");
    }
    let mut eng = Engine::<Aggregate>::new();
    let e = driver::run(&mut eng, &mut RustLanes::default(), &b"1 2\n2 3\n70 1\n"[..], &mut Vec::new(), 2).unwrap_err();
    assert!(e.starts_with("line 3:") && e.contains("outside"), "{e}");
}

/// The report: one line per key seen, mean and sd from the exact sums.
#[test]
fn finalize_reports_each_key_seen() {
    let mut eng = Engine::<Aggregate>::new();
    for (k, x) in [(3, 1.5), (3, 2.5), (0, -1.0), (3, 2.0)] {
        eng.step(&Keyed { key: k, value: Sample::new(x).unwrap() }).unwrap();
    }
    let mut out = Vec::new();
    Aggregate::finalize(eng.m(), eng.q(), &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], "0 1 -1 0 -1 -1");
    let f: Vec<f64> = lines[1].split(' ').map(|t| t.parse().unwrap()).collect();
    assert_eq!(&f[..3], &[3.0, 3.0, 2.0]);
    assert!((f[3] - (1.0f64 / 6.0).sqrt()).abs() < 1e-12);
    assert_eq!(&f[4..], &[1.5, 2.5]);
}

/// `items` cut at the epoch boundaries for epoch length `e` (spec/bss.md
/// 2.3), each with the index of its first item.
fn epochs<T>(items: &[T], e: usize) -> Vec<(usize, &[T])> {
    let mut out = Vec::new();
    let mut at = 0;
    for len in bpu::epoch_lengths(e) {
        if at >= items.len() {
            break;
        }
        let end = (at + len).min(items.len());
        out.push((at, &items[at..end]));
        at = end;
    }
    out
}
