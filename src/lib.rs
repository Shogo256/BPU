// SPDX-License-Identifier: LicenseRef-Proprietary
//! BSS core: the state split S = (M, Q), the update signatures and the epoch
//! semantics of spec/bss.md 2.3, and the one function (`Engine::step`) that
//! runs the Q chain and places the epoch boundaries.
//!
//! The rule: every per-item function reads the epoch's frozen view; only
//! `advance` sees the live Q.

pub mod banner;
pub mod driver;
pub mod workloads;

use core::mem::size_of;

/// Pass or drop one item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Drop,
}

/// Which of its declarations (spec/bpu.md 3.6) a stream passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Breach {
    /// M counted more items than the workload declares.
    Count,
    /// The variance Q keeps fell below the declared σ's square.
    Sigma,
}

/// The engine took no further item: the view frozen at the last boundary
/// does not admit one (`Bss::admits`), as when the stream has passed a count
/// the workload declares. The verdicts and M of every item before stay as
/// computed; `absorbed` items were taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused {
    pub absorbed: usize,
    pub breach: Breach,
}

impl core::fmt::Display for Refused {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let what = match self.breach {
            Breach::Count => "passed the count the workload declares",
            Breach::Sigma => "fell below the σ the workload declares",
        };
        write!(f, "after {} items the stream {what}; no further item is taken", self.absorbed)
    }
}

/// The M part: a commutative monoid (spec/bss.md 2.2).
///
/// `Copy` is the INV-1 mechanism: a type that owns heap memory (`Vec`, `Box`,
/// `String`, ...) is not `Copy`, so it cannot be a state part.
///
/// ```compile_fail
/// struct Grows(Vec<u64>);
/// impl bpu::Monoid for Grows {
///     fn empty() -> Self { Grows(Vec::new()) }
///     fn merge(self, o: Self) -> Self { o }
/// }
/// ```
pub trait Monoid: Copy + PartialEq {
    /// The unit: `merge(empty(), a) == a`.
    fn empty() -> Self;
    /// Associative and commutative (INV-4, checked by property tests).
    fn merge(self, other: Self) -> Self;
}

/// Proof that the caller is `Engine::step` (or `chain_q`, which runs the
/// same chain). Only this crate can make one, so a driver or a lane cannot
/// call `advance` itself: it cannot skip an item, advance twice, reorder the
/// chain, or freeze a view off an epoch boundary.
pub struct StepToken(());

/// A BSS program (spec/bss.md 2.3).
///
/// INV-5 lives in the signatures: `advance` has neither M nor the view among
/// its arguments, and the per-item functions see only the view.
pub trait Bss {
    type Item;
    /// Monoid part. Value type (INV-1).
    type M: Monoid;
    /// Sequential part. Value type (INV-1).
    type Q: Copy;
    /// What the per-item functions read: a projection of (M, Q), frozen at
    /// each epoch boundary and handed to every lane. Value type (INV-1).
    /// `PartialEq` so that its determinism can be checked.
    type View: Copy + PartialEq;

    /// |M| + |Q| + |View| in bytes, written as a formula of the type
    /// parameters. Checked against the real layout at compile time: adding
    /// a field without updating this fails the build (INV-1).
    const RESIDENT: usize;

    /// The epoch length E in items: the model parameter of spec/bss.md 2.3
    /// (provisional until OPEN-7 decides it per workload).
    const EPOCH: usize;

    fn init_q() -> Self::Q;

    /// `view : &M -> &Q -> View`, computed once per epoch boundary.
    ///
    /// Contract: a pure function of (M, Q). It reads nothing else — no item,
    /// no clock, no randomness, no global or I/O — and has no effect, so
    /// equal (M, Q) give equal views. The signature carries the first half
    /// (no item, no token, no `&mut`, a `Copy` result that can hold no
    /// handle); the engine checks the second in debug builds by computing
    /// it twice, and the tests check it on every boundary. A view that broke
    /// this would make lanes read different values and break lane
    /// independence.
    ///
    /// This is where per-epoch work belongs, such as a reciprocal taken once
    /// per epoch instead of a division per item (spec/bpu.md 3.2).
    fn view(m: &Self::M, q: &Self::Q) -> Self::View;

    /// Whether items may be read against this view. A workload declares the
    /// range it is exact over (spec/bpu.md 3.6: values, σ, count); a view
    /// built past it admits nothing, and the engine stops there rather than
    /// give verdicts whose meaning has silently changed, saying which
    /// declaration was passed. Every view admits by default.
    fn admits(_v: &Self::View) -> Result<(), Breach> {
        Ok(())
    }

    /// `contribute : &View -> Item -> M`
    fn contribute(v: &Self::View, item: &Self::Item) -> Self::M;

    /// `record : &View -> Item -> M` — the permitted crossing: the frozen
    /// Q, through the view, read into M.
    fn record(v: &Self::View, item: &Self::Item) -> Self::M;

    /// `decide : &View -> Item -> Verdict` — reads only.
    fn decide(v: &Self::View, item: &Self::Item) -> Verdict;

    /// `advance : Q -> Item -> Q` — the sequential core; the only function
    /// that sees the live Q. Touches no M.
    fn advance(q: Self::Q, item: &Self::Item, _: &StepToken) -> Self::Q;

    /// `m ← merge(m, merge(contribute(view, item), record(view, item)))`, in
    /// place: one item's contribution taken into a partial M. That
    /// expression is the definition, and the default. A workload whose M is
    /// large may override it with a cheaper way to the same value (aggregate
    /// updates one key instead of building and merging a whole M per item).
    /// The override may not change the value: debug builds check every call
    /// against the definition (INV-4).
    fn absorb(m: Self::M, view: &Self::View, item: &Self::Item) -> Self::M {
        m.merge(Self::contribute(view, item).merge(Self::record(view, item)))
    }

    /// `finalize(s)` of spec/bss.md 2.1: what the run reports once the
    /// stream ends, written after the items that passed. Reads the live
    /// (M, Q). Nothing by default.
    fn finalize(_m: &Self::M, _q: &Self::Q, _out: &mut dyn std::io::Write) -> std::io::Result<()> {
        Ok(())
    }
}

/// The view the first epoch reads: `view(init())`.
pub fn init_view<S: Bss>() -> S::View {
    S::view(&S::M::empty(), &S::init_q())
}

struct Resident<S: ?Sized>(core::marker::PhantomData<S>);

impl<S: Bss> Resident<S> {
    const BYTES: usize = size_of::<S::M>() + size_of::<S::Q>() + size_of::<S::View>();
    /// Evaluated when `Engine::<S>` is instantiated: a mismatch is a build error.
    const CHECK: () = assert!(
        Self::BYTES == S::RESIDENT,
        "INV-1: |M| + |Q| + |View| differs from the declared Bss::RESIDENT"
    );
}

/// A declared `RESIDENT` that disagrees with the layout fails the build:
///
/// ```compile_fail
/// use bpu::{Bss, Monoid, StepToken, Verdict};
/// #[derive(Clone, Copy)] struct M(u64);
/// impl Monoid for M { fn empty() -> Self { M(0) } fn merge(self, o: Self) -> Self { M(self.0 + o.0) } }
/// struct Wrong;
/// impl Bss for Wrong {
///     type Item = f64; type M = M; type Q = u64; type View = u64;
///     const RESIDENT: usize = 16; // the layout is 24
///     const EPOCH: usize = 4;
///     fn init_q() -> u64 { 0 }
///     fn view(m: &M, _: &u64) -> u64 { m.0 }
///     fn contribute(_: &u64, _: &f64) -> M { M(1) }
///     fn record(_: &u64, _: &f64) -> M { M(0) }
///     fn decide(_: &u64, _: &f64) -> Verdict { Verdict::Drop }
///     fn advance(q: u64, _: &f64, _: &StepToken) -> u64 { q + 1 }
/// }
/// let _ = bpu::resident::<Wrong>();
/// ```
///
/// `advance` cannot be called from outside, since no `StepToken` can be made
/// there:
///
/// ```compile_fail
/// let t = bpu::StepToken(());
/// ```
#[doc(hidden)]
pub const fn _inv_doc() {}

/// R = |M| + |Q| + |View|: the live state and the frozen view
/// (spec/bpu.md 3.1). A compile-time constant.
pub const fn resident<S: Bss>() -> usize {
    #[allow(clippy::let_unit_value)]
    let () = Resident::<S>::CHECK;
    Resident::<S>::BYTES
}

/// The lengths of the epochs for epoch length `e`, in order (spec/bss.md
/// 2.3): boundaries fall once b_0 = 1, b_{j+1} = b_j + min(b_j, e) items
/// are absorbed, so the lengths are 1, 1, 2, 4, ... while below `e`, and
/// `e` from then on. Endless.
pub fn epoch_lengths(e: usize) -> impl Iterator<Item = usize> {
    assert!(e > 0, "the epoch length must be positive");
    let mut absorbed = 0usize;
    std::iter::from_fn(move || {
        let len = absorbed.clamp(1, e);
        absorbed = absorbed.saturating_add(len);
        Some(len)
    })
}

/// The sequential reference: the live (M, Q), the frozen view, and the
/// position in the current epoch.
pub struct Engine<S: Bss> {
    m: S::M,
    q: S::Q,
    view: S::View,
    epoch: usize,
    /// Items absorbed so far, and the length and fill of the current epoch.
    absorbed: usize,
    len: usize,
    filled: usize,
}

impl<S: Bss> Default for Engine<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: Bss> Engine<S> {
    /// An engine with the program's own epoch length.
    pub fn new() -> Self {
        Self::with_epoch(S::EPOCH)
    }

    /// An engine with epoch length `epoch` (for OPEN-7 measurements and tests).
    pub fn with_epoch(epoch: usize) -> Self {
        #[allow(clippy::let_unit_value)]
        let () = Resident::<S>::CHECK;
        assert!(epoch > 0, "the epoch length must be positive");
        Engine { m: S::M::empty(), q: S::init_q(), view: init_view::<S>(), epoch, absorbed: 0, len: 1, filled: 0 }
    }

    /// One item (spec/bss.md 2.3): the contribution and the verdict from the
    /// view, the live Q advanced, and a new view every E items.
    /// Refused, and nothing changes, when the view does not admit the item.
    #[inline]
    pub fn step(&mut self, item: &S::Item) -> Result<Verdict, Refused> {
        if let Err(breach) = S::admits(&self.view) {
            return Err(Refused { absorbed: self.absorbed, breach });
        }
        let v = S::decide(&self.view, item);
        self.m = absorb::<S>(self.m, &self.view, item);
        self.q = S::advance(self.q, item, &StepToken(()));
        self.filled += 1;
        self.absorbed += 1;
        self.close_epoch_if_full();
        Ok(v)
    }

    /// Items `items`, a segment at a time, through `lanes`: the same result
    /// as `step` on each item in turn (the tests hold it to that), with the
    /// per-item functions computed by the lanes. A segment never crosses an
    /// epoch boundary, so every item of it reads the same view, and never
    /// exceeds `lanes.max_rows()`. Pushes one verdict per item taken: all of
    /// them, or, refused at a boundary whose view does not admit, those
    /// before it.
    pub fn run<L: Lanes<S>>(&mut self, lanes: &mut L, items: &[S::Item], verdicts: &mut Vec<Verdict>) -> Result<(), Refused> {
        let rows = lanes.max_rows();
        assert!(rows > 0, "lanes must take at least one row");
        let t = StepToken(());
        let mut rest = items;
        while !rest.is_empty() {
            if let Err(breach) = S::admits(&self.view) {
                return Err(Refused { absorbed: self.absorbed, breach });
            }
            let k = (self.len - self.filled).min(rows).min(rest.len());
            let (seg, tail) = rest.split_at(k);
            let before = verdicts.len();
            let part = lanes.segment(&self.view, seg, verdicts);
            assert_eq!(verdicts.len(), before + k, "lanes must give one verdict per item");
            self.m = self.m.merge(part);
            for x in seg {
                self.q = S::advance(self.q, x, &t);
            }
            self.filled += k;
            self.absorbed += k;
            self.close_epoch_if_full();
            rest = tail;
        }
        Ok(())
    }

    /// At a boundary (the current epoch full): freeze the view, and start the
    /// next epoch, min(absorbed, E) long.
    fn close_epoch_if_full(&mut self) {
        if self.filled == self.len {
            self.view = S::view(&self.m, &self.q);
            debug_assert!(self.view == S::view(&self.m, &self.q), "view is not a pure function of (M, Q)");
            self.filled = 0;
            self.len = self.absorbed.clamp(1, self.epoch);
        }
    }

    pub fn m(&self) -> &S::M {
        &self.m
    }

    pub fn q(&self) -> &S::Q {
        &self.q
    }

    pub fn view(&self) -> &S::View {
        &self.view
    }

    pub fn epoch(&self) -> usize {
        self.epoch
    }
}

/// Where the per-item functions run: one segment at a time, a segment being
/// up to `max_rows()` items of one epoch that all read the same view.
///
/// `RustLanes` is the reference. Another implementation (a ρ kernel, later
/// a circuit) must give the same M and verdicts, bit for bit: the M side is
/// written twice, and the differential tests hold the copies together.
pub trait Lanes<S: Bss> {
    /// The most items one call takes. A performance and exactness limit of
    /// the implementation, never part of the semantics.
    fn max_rows(&self) -> usize;

    /// The merged contributions of `items`, all read from `view`; pushes
    /// each item's verdict onto `verdicts`, in order.
    fn segment(&mut self, view: &S::View, items: &[S::Item], verdicts: &mut Vec<Verdict>) -> S::M;
}

/// The per-item functions run in Rust, as written in the program.
#[derive(Clone, Copy, Debug)]
pub struct RustLanes {
    /// The most items per segment; `usize::MAX` for no limit.
    pub max_rows: usize,
}

impl Default for RustLanes {
    fn default() -> Self {
        RustLanes { max_rows: usize::MAX }
    }
}

impl<S: Bss> Lanes<S> for RustLanes {
    fn max_rows(&self) -> usize {
        self.max_rows
    }

    fn segment(&mut self, view: &S::View, items: &[S::Item], verdicts: &mut Vec<Verdict>) -> S::M {
        verdicts.extend(items.iter().map(|x| S::decide(view, x)));
        lane_m::<S>(view, items)
    }
}

/// `S::absorb`, held to its definition in debug builds.
#[inline]
fn absorb<S: Bss>(m: S::M, view: &S::View, item: &S::Item) -> S::M {
    let got = S::absorb(m, view, item);
    #[cfg(debug_assertions)]
    assert!(
        got == m.merge(S::contribute(view, item).merge(S::record(view, item))),
        "Bss::absorb differs from merge(m, merge(contribute, record)) (INV-4)"
    );
    got
}

/// One lane's share of an epoch: the merged contributions of `items`, all
/// read from `view`. A pure function of its arguments, so any split of an
/// epoch into lanes gives parts whose `merge` is the epoch's M.
pub fn lane_m<S: Bss>(view: &S::View, items: &[S::Item]) -> S::M {
    items
        .iter()
        .fold(S::M::empty(), |m, x| absorb::<S>(m, view, x))
}

/// The sequential core over `items`, from `q`: what the chain does between
/// two boundaries.
pub fn chain_q<S: Bss>(q: S::Q, items: &[S::Item]) -> S::Q {
    let t = StepToken(());
    items.iter().fold(q, |q, x| S::advance(q, x, &t))
}
