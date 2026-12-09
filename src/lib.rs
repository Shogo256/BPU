// SPDX-License-Identifier: AGPL-3.0-only
//! BSS core: the state split S = (M, Q), the update signatures and the epoch
//! semantics of spec/bss.md 2.3, and the one function (`Engine::step`) that
//! runs the Q chain and places the epoch boundaries.
//!
//! The rule: every per-item function reads the epoch's snapshot; only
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
/// chain, or take a snapshot off an epoch boundary.
pub struct StepToken(());

/// A BSS program (spec/bss.md 2.3).
///
/// INV-5 lives in the signatures: `advance` has neither M nor a snapshot
/// among its arguments, and the per-item functions see only the snapshot.
pub trait Bss {
    type Item;
    /// Monoid part. Value type (INV-1).
    type M: Monoid;
    /// Sequential part. Value type (INV-1).
    type Q: Copy;

    /// |M| + |Q| in bytes, written as a formula of the type parameters.
    /// Checked against the real layout at compile time: adding a field
    /// without updating this fails the build (INV-1).
    const STATE: usize;

    /// The epoch length E in items: the model parameter of spec/bss.md 2.3
    /// (provisional until OPEN-7 decides it per workload).
    const EPOCH: usize;

    fn init_q() -> Self::Q;

    /// `contribute : &Snapshot -> Item -> M`
    fn contribute(s: &Snapshot<Self>, item: &Self::Item) -> Self::M;

    /// `record : &Snapshot -> Item -> M` — the permitted crossing: the
    /// snapshot's Q read into M.
    fn record(s: &Snapshot<Self>, item: &Self::Item) -> Self::M;

    /// `decide : &Snapshot -> Item -> Verdict` — reads only.
    fn decide(s: &Snapshot<Self>, item: &Self::Item) -> Verdict;

    /// `advance : Q -> Item -> Q` — the sequential core; the only function
    /// that sees the live Q. Touches no M.
    fn advance(q: Self::Q, item: &Self::Item, _: &StepToken) -> Self::Q;
}

/// (M, Q) as it stood at the last epoch boundary; `init()` before the first.
pub struct Snapshot<S: Bss + ?Sized> {
    pub m: S::M,
    pub q: S::Q,
}

impl<S: Bss + ?Sized> Clone for Snapshot<S> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<S: Bss + ?Sized> Copy for Snapshot<S> {}

impl<S: Bss + ?Sized> Snapshot<S> {
    /// `init()`: the snapshot the first epoch reads.
    pub fn init() -> Self {
        Snapshot { m: S::M::empty(), q: S::init_q() }
    }
}

struct Resident<S: ?Sized>(core::marker::PhantomData<S>);

impl<S: Bss> Resident<S> {
    const STATE: usize = size_of::<S::M>() + size_of::<S::Q>();
    /// Evaluated when `Engine::<S>` is instantiated: a mismatch is a build error.
    const CHECK: () = assert!(
        Self::STATE == S::STATE,
        "INV-1: |M| + |Q| differs from the declared Bss::STATE"
    );
}

/// A declared `STATE` that disagrees with the layout fails the build:
///
/// ```compile_fail
/// use bpu::{Bss, Monoid, Snapshot, StepToken, Verdict};
/// #[derive(Clone, Copy)] struct M(u64);
/// impl Monoid for M { fn empty() -> Self { M(0) } fn merge(self, o: Self) -> Self { M(self.0 + o.0) } }
/// struct Wrong;
/// impl Bss for Wrong {
///     type Item = f64; type M = M; type Q = u64;
///     const STATE: usize = 8; // the layout is 16
///     const EPOCH: usize = 4;
///     fn init_q() -> u64 { 0 }
///     fn contribute(_: &Snapshot<Self>, _: &f64) -> M { M(1) }
///     fn record(_: &Snapshot<Self>, _: &f64) -> M { M(0) }
///     fn decide(_: &Snapshot<Self>, _: &f64) -> Verdict { Verdict::Drop }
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

/// R = 2(|M| + |Q|): the live state and the snapshot (spec/bpu.md 3.1).
/// A compile-time constant.
pub const fn resident<S: Bss>() -> usize {
    #[allow(clippy::let_unit_value)]
    let () = Resident::<S>::CHECK;
    2 * Resident::<S>::STATE
}

/// The sequential reference: the live (M, Q), the snapshot, and the position
/// in the current epoch.
pub struct Engine<S: Bss> {
    m: S::M,
    q: S::Q,
    snap: Snapshot<S>,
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
        let snap = Snapshot::init();
        Engine { m: snap.m, q: snap.q, snap, epoch, filled: 0 }
    }

    /// One item (spec/bss.md 2.3): the contribution and the verdict from the
    /// snapshot, the live Q advanced, and a new snapshot every E items.
    #[inline]
    pub fn step(&mut self, item: &S::Item) -> Verdict {
        let c = S::contribute(&self.snap, item).merge(S::record(&self.snap, item));
        let v = S::decide(&self.snap, item);
        self.m = self.m.merge(c);
        self.q = S::advance(self.q, item, &StepToken(()));
        self.filled += 1;
        if self.filled == self.epoch {
            self.snap = Snapshot { m: self.m, q: self.q };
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

    pub fn snapshot(&self) -> &Snapshot<S> {
        &self.snap
    }

    pub fn epoch(&self) -> usize {
        self.epoch
    }
}

/// One lane's share of an epoch: the merged contributions of `items`, all
/// read from `snap`. A pure function of its arguments, so any split of an
/// epoch into lanes gives parts whose `merge` is the epoch's M.
pub fn lane_m<S: Bss>(snap: &Snapshot<S>, items: &[S::Item]) -> S::M {
    items
        .iter()
        .fold(S::M::empty(), |m, x| m.merge(S::contribute(snap, x).merge(S::record(snap, x))))
}

/// The sequential core over `items`, from `q`: what the chain does between
/// two snapshots.
pub fn chain_q<S: Bss>(q: S::Q, items: &[S::Item]) -> S::Q {
    let t = StepToken(());
    items.iter().fold(q, |q, x| S::advance(q, x, &t))
}
