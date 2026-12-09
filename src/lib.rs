// SPDX-License-Identifier: AGPL-3.0-only
//! BSS core: the state split S = (M, Q), the update signatures of spec/bss.md 2.3,
//! and the one function (`Engine::step`) that fixes their per-item order.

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

/// Proof that the caller is `Engine::step`.
///
/// `record` and `advance` take one, and only this crate can make one, so a
/// driver cannot call them on its own or in the wrong order (spec/bss.md 2.3,
/// per-item order).
pub struct StepToken(());

/// A BSS program (spec/bss.md 2.3).
///
/// The signatures are the enforcement of INV-5: `advance` has no M among its
/// arguments, so no path reads M and writes Q.
pub trait Bss {
    type Item;
    /// Monoid part. Value type (INV-1).
    type M: Monoid;
    /// Sequential part. Value type (INV-1).
    type Q: Copy;

    /// |M| + |Q| in bytes, written as a formula of the type parameters.
    /// Checked against the real layout at compile time: adding a field
    /// without updating this fails the build (INV-1).
    const RESIDENT: usize;

    fn init_q() -> Self::Q;

    /// `contribute : Item -> M`
    fn contribute(item: &Self::Item) -> Self::M;

    /// `record : &Q -> Item -> M` — the permitted crossing, Q read into M.
    /// Sees Q *before* this item's `advance`.
    fn record(q: &Self::Q, item: &Self::Item, _: &StepToken) -> Self::M;

    /// `advance : Q -> Item -> Q` — touches no M.
    fn advance(q: Self::Q, item: &Self::Item, _: &StepToken) -> Self::Q;

    /// `decide : &M -> &Q -> Item -> Verdict` — reads only; sees the state
    /// after this item's update.
    fn decide(m: &Self::M, q: &Self::Q, item: &Self::Item) -> Verdict;
}

struct Resident<S: ?Sized>(core::marker::PhantomData<S>);

impl<S: Bss> Resident<S> {
    const BYTES: usize = size_of::<S::M>() + size_of::<S::Q>();
    /// Evaluated when `Engine::<S>` is instantiated: a mismatch is a build error.
    const CHECK: () = assert!(
        Self::BYTES == S::RESIDENT,
        "INV-1: |M| + |Q| differs from the declared Bss::RESIDENT"
    );
}

/// R for a program, from the layout of its state types (a compile-time constant).
///
/// A declared `RESIDENT` that disagrees with the layout fails the build:
///
/// ```compile_fail
/// use bpu::{Bss, Monoid, StepToken, Verdict};
/// #[derive(Clone, Copy)] struct M(u64);
/// impl Monoid for M { fn empty() -> Self { M(0) } fn merge(self, o: Self) -> Self { M(self.0 + o.0) } }
/// struct Wrong;
/// impl Bss for Wrong {
///     type Item = f64; type M = M; type Q = u64;
///     const RESIDENT: usize = 8; // the layout is 16
///     fn init_q() -> u64 { 0 }
///     fn contribute(_: &f64) -> M { M(1) }
///     fn record(_: &u64, _: &f64, _: &StepToken) -> M { M(0) }
///     fn advance(q: u64, _: &f64, _: &StepToken) -> u64 { q + 1 }
///     fn decide(_: &M, _: &u64, _: &f64) -> Verdict { Verdict::Drop }
/// }
/// let _ = bpu::resident::<Wrong>();
/// ```
///
/// `record` and `advance` cannot be called from outside, since no `StepToken`
/// can be made there:
///
/// ```compile_fail
/// let t = bpu::StepToken(());
/// ```
#[doc(hidden)]
pub const fn _resident_doc() {}

/// R for a program, from the layout of its state types (a compile-time constant).
pub const fn resident<S: Bss>() -> usize {
    #[allow(clippy::let_unit_value)]
    let () = Resident::<S>::CHECK;
    Resident::<S>::BYTES
}

/// The resident state of one run: (M, Q).
pub struct Engine<S: Bss> {
    m: S::M,
    q: S::Q,
}

impl<S: Bss> Default for Engine<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: Bss> Engine<S> {
    pub fn new() -> Self {
        #[allow(clippy::let_unit_value)]
        let () = Resident::<S>::CHECK;
        Engine { m: S::M::empty(), q: S::init_q() }
    }

    /// One item, in the order spec/bss.md 2.3 fixes:
    /// ① record with the Q before update, ② advance Q, ③ decide.
    #[inline]
    pub fn step(&mut self, item: &S::Item) -> Verdict {
        let t = StepToken(());
        let r = S::record(&self.q, item, &t);
        self.m = self.m.merge(S::contribute(item).merge(r));
        self.q = S::advance(self.q, item, &t);
        S::decide(&self.m, &self.q, item)
    }

    pub fn m(&self) -> &S::M {
        &self.m
    }

    pub fn q(&self) -> &S::Q {
        &self.q
    }
}

/// The M a run of `items` contributes, starting from Q = `q0`, and the Q it
/// ends at. This is one lane's share: the property tests split a stream into
/// lanes, run each from the Q the single chain reached at its start, `merge`
/// the parts, and compare with `Engine::step` run straight through (INV-4).
pub fn lane_m<S: Bss>(q0: S::Q, items: &[S::Item]) -> (S::M, S::Q) {
    let t = StepToken(());
    let mut m = S::M::empty();
    let mut q = q0;
    for item in items {
        m = m.merge(S::contribute(item).merge(S::record(&q, item, &t)));
        q = S::advance(q, item, &t);
    }
    (m, q)
}
