// SPDX-License-Identifier: LicenseRef-Proprietary
//! topk: held to a plain reference, the core's guarantees, and the
//! property its module claims: a frozen K-th only adds candidates.

use bpu::workloads::topk::{self, TopK, K};
use bpu::workloads::zscreen::Sample;
use bpu::{chain_q, init_view, lane_m, resident, Bss, Engine, Monoid, RustLanes, Verdict};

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

/// Scores: uniform, or (one stream in three) from a handful of values, so
/// that ties are common.
fn stream(r: &mut Rng, n: usize) -> Vec<Sample> {
    let few = r.below(3) == 0;
    (0..n)
        .map(|_| {
            let x = if few { r.below(7) as f64 } else { (r.below(2_000_000) as f64 - 1e6) / 100.0 };
            Sample::new(x).unwrap()
        })
        .collect()
}

#[test]
fn topk_resident_is_fixed() {
    use core::mem::size_of;
    assert_eq!(size_of::<topk::M>(), 272);
    assert_eq!(size_of::<()>(), 0);
    assert_eq!(size_of::<topk::View>(), 8);
    assert_eq!(resident::<TopK>(), 280);
}

/// At E = 1, against a plain reference that sorts everything seen: an item
/// passes iff fewer than K came before it or it beats the K-th largest of
/// them, and M ends as the K largest of all.
#[test]
fn matches_a_sorting_reference_at_e1() {
    let mut r = Rng(0x70b);
    for case in 0..60 {
        let n = 1 + r.below(800) as usize;
        let items = stream(&mut r, n);
        let mut eng = Engine::<TopK>::with_epoch(1);
        let mut seen: Vec<i64> = Vec::new();
        for (i, x) in items.iter().enumerate() {
            let want = if seen.len() < K {
                Verdict::Pass
            } else {
                let mut s = seen.clone();
                s.sort_unstable_by(|a, b| b.cmp(a));
                if x.fx > s[K - 1] {
                    Verdict::Pass
                } else {
                    Verdict::Drop
                }
            };
            assert_eq!(eng.step(x).unwrap(), want, "case {case}, item {i}");
            seen.push(x.fx);
        }
        seen.sort_unstable_by(|a, b| b.cmp(a));
        let m = eng.m();
        let len = seen.len().min(K);
        assert_eq!(m.len as usize, len, "case {case}");
        assert_eq!(&m.top[..len], &seen[..len], "case {case}");
        assert_eq!(m.n as usize, n);
    }
}

/// INV-4 for the top-K monoid: associative, commutative, with the empty
/// list as its unit, on lists with ties.
#[test]
fn merge_is_a_commutative_monoid() {
    let mut r = Rng(0x30d);
    let v = init_view::<TopK>();
    for case in 0..300 {
        let parts: Vec<topk::M> = (0..3)
            .map(|_| {
                let n = r.below(60) as usize;
                let xs = stream(&mut r, n);
                lane_m::<TopK>(&v, &xs)
            })
            .collect();
        let (a, b, c) = (parts[0], parts[1], parts[2]);
        assert_eq!(a.merge(b).merge(c), a.merge(b.merge(c)), "case {case}: associativity");
        assert_eq!(a.merge(b), b.merge(a), "case {case}: commutativity");
        assert_eq!(a.merge(topk::M::empty()), a, "case {case}: unit");
        assert_eq!(topk::M::empty().merge(a), a, "case {case}: unit");
    }
}

/// Lane independence (spec/bpu.md 5.1) for topk.
#[test]
fn result_is_independent_of_lanes() {
    let mut r = Rng(0x1a7e);
    for case in 0..100u64 {
        let n = 1 + r.below(6000) as usize;
        let items = stream(&mut r, n);
        let e = [1, 5, 64, 1024][case as usize % 4];
        let mut eng = Engine::<TopK>::with_epoch(e);
        let seq: Vec<Verdict> = items.iter().map(|x| eng.step(x).unwrap()).collect();

        let mut m = topk::M::empty();
        let mut view = init_view::<TopK>();
        let mut par = vec![Verdict::Drop; n];
        for (start, epoch) in epochs(&items, e) {
            let lanes = 1 + r.below(8) as usize;
            let mut dealt: Vec<Vec<usize>> = vec![Vec::new(); lanes];
            for j in 0..epoch.len() {
                dealt[r.below(lanes as u64) as usize].push(j);
            }
            let mut parts = Vec::new();
            for lane in dealt.iter().rev() {
                let xs: Vec<Sample> = lane.iter().map(|&j| epoch[j]).collect();
                for &j in lane {
                    par[start + j] = TopK::decide(&view, &epoch[j]);
                }
                parts.push(lane_m::<TopK>(&view, &xs));
            }
            while parts.len() > 1 {
                let i = r.below(parts.len() as u64 - 1) as usize;
                let b = parts.remove(i + 1);
                parts[i] = parts[i].merge(b);
            }
            m = m.merge(parts[0]);
            chain_q::<TopK>((), epoch);
            view = TopK::view(&m, &());
        }
        assert_eq!(par, seq, "case {case}: E {e}");
        assert_eq!(m, *eng.m(), "case {case}");
    }
}

/// The staleness property the module claims: at any E, every item that
/// passes at E = 1 passes too. E adds candidates and never loses one.
#[test]
fn a_frozen_kth_only_adds_candidates() {
    let mut r = Rng(0x5b5);
    for case in 0..60 {
        let n = 1 + r.below(20_000) as usize;
        let items = stream(&mut r, n);
        let mut one = Engine::<TopK>::with_epoch(1);
        let base: Vec<Verdict> = items.iter().map(|x| one.step(x).unwrap()).collect();
        for e in [2, 7, 64, 1024, 16384] {
            let mut eng = Engine::<TopK>::with_epoch(e);
            let mut lanes = RustLanes::default();
            let mut v = Vec::new();
            eng.run(&mut lanes, &items, &mut v).unwrap();
            for (i, (a, b)) in base.iter().zip(&v).enumerate() {
                assert!(
                    !(*a == Verdict::Pass && *b == Verdict::Drop),
                    "case {case}, E {e}: item {i} passes at E = 1 but not at E"
                );
            }
            assert_eq!(eng.m(), one.m(), "case {case}, E {e}: M does not depend on E");
        }
    }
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
