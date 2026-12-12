// SPDX-License-Identifier: LicenseRef-Proprietary
//! tsdetect: the core's guarantees hold for it, and it detects what it is
//! built to detect (at E = 1, its sequential meaning).

use bpu::workloads::tsdetect::{self, TsDetect};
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
    fn noise(&mut self) -> f64 {
        (0..4).map(|_| (self.next() >> 11) as f64 / (1u64 << 53) as f64).sum::<f64>() - 2.0
    }
}

/// Noise of σ ≈ 0.58 around 10, with level shifts of `shift` for `len`
/// items starting at each of `at`.
fn signal(r: &mut Rng, n: usize, at: &[usize], len: usize, shift: f64) -> Vec<Sample> {
    (0..n)
        .map(|i| {
            let on = at.iter().any(|&a| i >= a && i < a + len);
            Sample::new(10.0 + r.noise() + if on { shift } else { 0.0 }).unwrap()
        })
        .collect()
}

#[test]
fn tsdetect_resident_is_fixed() {
    use core::mem::size_of;
    assert_eq!(size_of::<tsdetect::M>(), 48);
    assert_eq!(size_of::<tsdetect::Q>(), 56);
    assert_eq!(size_of::<tsdetect::View>(), 3);
    assert_eq!(resident::<TsDetect>(), 107);
}

/// Lane independence (spec/bpu.md 5.1) for tsdetect: each epoch dealt to
/// random lanes, read from the view alone, merged in a random tree.
#[test]
fn result_is_independent_of_lanes() {
    let mut r = Rng(0x7e57);
    for case in 0..100u64 {
        let n = 1 + r.below(8000) as usize;
        let at: Vec<usize> = (0..4).map(|_| r.below(n as u64) as usize).collect();
        let len = 50 + r.below(300) as usize;
        let items = signal(&mut r, n, &at, len, 3.0);
        let e = [1, 3, 64, 1024][case as usize % 4];

        let mut eng = Engine::<TsDetect>::with_epoch(e);
        let seq: Vec<Verdict> = items.iter().map(|x| eng.step(x).unwrap()).collect();

        let (mut m, mut q) = (tsdetect::M::empty(), TsDetect::init_q());
        let mut view = init_view::<TsDetect>();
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
                    par[start + j] = TsDetect::decide(&view, &epoch[j]);
                }
                parts.push(lane_m::<TsDetect>(&view, &xs));
            }
            while parts.len() > 1 {
                let i = r.below(parts.len() as u64 - 1) as usize;
                let b = parts.remove(i + 1);
                parts[i] = parts[i].merge(b);
            }
            m = m.merge(parts[0]);
            q = chain_q::<TsDetect>(q, epoch);
            view = TsDetect::view(&m, &q);
        }
        assert_eq!(par, seq, "case {case}: E {e}");
        assert_eq!(m, *eng.m(), "case {case}");
        assert_eq!(q, *eng.q(), "case {case}");
    }
}

/// Segments through lanes are steps, whatever the row limit and the calls.
#[test]
fn segments_are_steps() {
    let mut r = Rng(0x5e6);
    for case in 0..50u64 {
        let n = 1 + r.below(6000) as usize;
        let items = signal(&mut r, n, &[n / 3, 2 * n / 3], 100, -2.5);
        let e = 1 + r.below(2000) as usize;
        let mut one = Engine::<TsDetect>::with_epoch(e);
        let want: Vec<Verdict> = items.iter().map(|x| one.step(x).unwrap()).collect();
        let mut eng = Engine::<TsDetect>::with_epoch(e);
        let mut lanes = RustLanes { max_rows: 1 + r.below(3000) as usize };
        let mut got = Vec::new();
        let mut rest = &items[..];
        while !rest.is_empty() {
            let k = 1 + r.below(rest.len() as u64) as usize;
            eng.run(&mut lanes, &rest[..k], &mut got).unwrap();
            rest = &rest[k..];
        }
        assert_eq!(got, want, "case {case}");
        assert_eq!(eng.q(), one.q(), "case {case}");
    }
}

/// At E = 1 the detector finds every level shift of 3.5σ and more within a
/// few items, releases within about (CAP − L)/K items after it ends, and
/// stays quiet on noise.
#[test]
fn detects_level_shifts_at_e1() {
    let mut r = Rng(0xa1a);
    let at = [3000, 6000, 9000, 12000];
    let len = 400;
    let mut false_onsets = 0;
    for shift in [2.0, -2.0, 4.0, -4.0] {
        // σ of the noise is about 0.58: 2.0 is about 3.5σ
        let items = signal(&mut r, 15_000, &at, len, shift);
        let mut eng = Engine::<TsDetect>::with_epoch(1);
        let v: Vec<bool> = items.iter().map(|x| eng.step(x).unwrap() == Verdict::Pass).collect();
        for &a in &at {
            let onset = (a..a + len).find(|&i| v[i]).unwrap_or_else(|| panic!("shift {shift} at {a} missed"));
            assert!(onset - a <= 8, "shift {shift} at {a}: onset {} items late", onset - a);
            let release = (a + len..a + 2 * len).find(|&i| !v[i]).unwrap();
            // from the CUSUM ceiling down to the release level at K·σ per item, twice over for noise
            let nominal = ((tsdetect::CAP - tsdetect::L) / tsdetect::K) as usize;
            assert!(release - (a + len) <= 2 * nominal, "shift {shift} at {a}: released {} items late", release - (a + len));
        }
        let noise = |i: usize| !at.iter().any(|&a| i >= a && i < a + 2 * len);
        false_onsets += (1..15_000).filter(|&i| v[i] && !v[i - 1] && noise(i)).count();
    }
    // Measured on pure noise (three seeds of 10^6 items): 64-75 false-alarm
    // onsets per 10^6 items, an average run length near 14,000. Over these
    // 60,000 items that is about 4; allow three times as many.
    assert!(false_onsets <= 13, "{false_onsets} false-alarm onsets on noise");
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

/// tsdetect's declared count: the view admits at MAX_N and not past it.
#[test]
fn tsdetect_admits_up_to_its_declared_count() {
    use bpu::Monoid;
    let q = TsDetect::init_q();
    let mut m = tsdetect::M::empty();
    m.n = tsdetect::MAX_N;
    assert_eq!(TsDetect::admits(&TsDetect::view(&m, &q)), Ok(()));
    m.n += 1;
    assert_eq!(TsDetect::admits(&TsDetect::view(&m, &q)), Err(bpu::Breach::Count));
    assert_eq!(tsdetect::MAX_N + TsDetect::EPOCH as u64, (1 << 31) - 1, "n where a run stops fits 31 bits");
}

/// tsdetect's declared σ: a long run of one value takes the EWMA's variance
/// below VAR_MIN, however wide the input was before. The first item to read
/// such a variance sets Q's low, the next boundary's view carries it, and
/// the run stops there with Breach::Sigma, the same item in `step` and in
/// lanes of any width; every verdict before reads an alarm made from a
/// variance at or above VAR_MIN.
#[test]
fn a_run_stops_where_the_variance_falls_below_the_declared_sigma() {
    let mut r = Rng(7);
    let mut items = signal(&mut r, 1000, &[], 0, 0.0);
    items.extend((0..5000).map(|_| Sample::new(10.0).unwrap()));

    let mut eng = Engine::<TsDetect>::new();
    let mut first_low = None;
    let mut stopped = None;
    for (i, x) in items.iter().enumerate() {
        let before = eng.q().var;
        match eng.step(x) {
            Ok(_) => {
                if first_low.is_none() && eng.q().low {
                    assert!(before < tsdetect::VAR_MIN && i as u64 >= tsdetect::WARMUP);
                    first_low = Some(i);
                }
            }
            Err(e) => {
                assert_eq!(e, bpu::Refused { absorbed: i, breach: bpu::Breach::Sigma });
                stopped = Some(i);
                break;
            }
        }
    }
    let (low, stop) = (first_low.expect("the variance falls below VAR_MIN"), stopped.expect("the run stops"));
    assert!(low > 1000, "not while the input is noise");
    assert!(stop > low && stop - low <= TsDetect::EPOCH, "stopped at the next boundary: {low} -> {stop}");

    for rows in [1, 3, 4, 7, 64] {
        let mut e2 = Engine::<TsDetect>::new();
        let mut v = Vec::new();
        let got = e2.run(&mut RustLanes { max_rows: rows }, &items, &mut v);
        assert_eq!(got, Err(bpu::Refused { absorbed: stop, breach: bpu::Breach::Sigma }), "rows {rows}");
        assert_eq!(e2.m(), eng.m(), "rows {rows}");
    }
}

/// Warm-up is not counted: the first variances are near 0 whatever the
/// input, and a run of one value from the start stops only after WARMUP.
#[test]
fn warm_up_does_not_set_low() {
    let mut q = TsDetect::init_q();
    let x = [Sample::new(3.0).unwrap()];
    for _ in 0..tsdetect::WARMUP {
        q = chain_q::<TsDetect>(q, &x);
        assert!(!q.low);
    }
    q = chain_q::<TsDetect>(q, &x);
    assert!(q.low);
}
