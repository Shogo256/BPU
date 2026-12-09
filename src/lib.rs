// SPDX-License-Identifier: AGPL-3.0-only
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
pub trait Monoid: Copy {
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

/// The sequential reference: the live (M, Q), the frozen view, and the
/// position in the current epoch.
pub struct Engine<S: Bss> {
    m: S::M,
    q: S::Q,
    view: S::View,
    epoch: usize,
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
        Engine { m: S::M::empty(), q: S::init_q(), view: init_view::<S>(), epoch, filled: 0 }
    }

    /// One item (spec/bss.md 2.3): the contribution and the verdict from the
    /// view, the live Q advanced, and a new view every E items.
    #[inline]
    pub fn step(&mut self, item: &S::Item) -> Verdict {
        let c = S::contribute(&self.view, item).merge(S::record(&self.view, item));
        let v = S::decide(&self.view, item);
        self.m = self.m.merge(c);
        self.q = S::advance(self.q, item, &StepToken(()));
        self.filled += 1;
        if self.filled == self.epoch {
            self.view = S::view(&self.m, &self.q);
            debug_assert!(self.view == S::view(&self.m, &self.q), "view is not a pure function of (M, Q)");
            self.filled = 0;
        }
        v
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

/// One lane's share of an epoch: the merged contributions of `items`, all
/// read from `view`. A pure function of its arguments, so any split of an
/// epoch into lanes gives parts whose `merge` is the epoch's M.
pub fn lane_m<S: Bss>(view: &S::View, items: &[S::Item]) -> S::M {
    items
        .iter()
        .fold(S::M::empty(), |m, x| m.merge(S::contribute(view, x).merge(S::record(view, x))))
}

/// The sequential core over `items`, from `q`: what the chain does between
/// two boundaries.
pub fn chain_q<S: Bss>(q: S::Q, items: &[S::Item]) -> S::Q {
    let t = StepToken(());
    items.iter().fold(q, |q, x| S::advance(q, x, &t))
}
