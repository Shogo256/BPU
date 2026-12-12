// SPDX-License-Identifier: LicenseRef-Proprietary
//! zscreen's M side as a ρ kernel (rho/zscreen.rho): contribute, record and
//! decide over one segment, read from the frozen view. Built and linked by
//! build.rs with the `rho` feature; held to `RustLanes` bit for bit by the
//! differential tests.

/// The most rows one kernel call may take and stay exact.
///
/// The kernel sums whole numbers in f64, which holds every whole number up
/// to 2^53 exactly, so a sum is exact in any order while the sum of the
/// magnitudes of its terms stays within 2^53. With FX = LIMBH·2^16 + LIMBL,
/// |FX| <= 2^31, so −2^15 <= LIMBH <= 2^15 and 0 <= LIMBL <= 2^16 − 1, the
/// largest term of any sum the kernel takes is
///   LIMBL² <= (2^16 − 1)² = 4,294,836,225
/// (against LIMBH² <= 2^30, |LIMBH·LIMBL| < 2^31, |LIMBH|, LIMBL, MASK).
/// So ROWS·(2^16 − 1)² <= 2^53, which holds for ROWS <= ⌊2^53 / (2^16 − 1)²⌋.
pub const RHO_MAX_ROWS: usize = 2_097_216;

/// The largest single term of a kernel sum, (2^16 − 1)².
pub const RHO_MAX_TERM: u64 = 65_535 * 65_535;

#[cfg(feature = "rho")]
pub use kernel::{ZScreenRho, ROWS};

#[cfg(feature = "rho")]
mod kernel {
    use super::RHO_MAX_ROWS;
    use crate::workloads::zscreen::{Sample, View, ZScreen, BINS, BOUNDS, M};
    use crate::{Lanes, Monoid, Verdict};
    use std::ffi::{c_char, c_void, CStr};

    /// Rows per kernel call: the extent declared in rho/zscreen.rho, read by
    /// build.rs.
    pub const ROWS: usize = parse(env!("BPU_ZSCREEN_ROWS"));

    const _: () = assert!(
        ROWS >= 1 && ROWS <= RHO_MAX_ROWS,
        "rho/zscreen.rho declares more rows than its sums can hold exactly (RHO_MAX_ROWS)"
    );

    const fn parse(s: &str) -> usize {
        let b = s.as_bytes();
        let mut n = 0;
        let mut i = 0;
        while i < b.len() {
            assert!(b[i].is_ascii_digit(), "BPU_ZSCREEN_ROWS is not a number");
            n = n * 10 + (b[i] - b'0') as usize;
            i += 1;
        }
        n
    }

    extern "C" {
        fn bpu_zscreen_exec_spaces(spaces: *mut *mut c_void);
        fn bpu_zscreen_metadata() -> *const c_char;
    }

    /// 2^40: what the kernel's extremes read on padded rows, past any FX.
    const PAD_EXTREME: f64 = (1u64 << 40) as f64;

    /// The spaces this side reads or writes; every other space is the
    /// kernel's own (a null pointer), so it may fuse them away.
    const USED: [&str; 20] = [
        "FX", "X", "MASK", "LO", "HI", "MEAN", "INVVAR", "BOUNDS", "NEXT", "CAP", "OUTPUT", "N", "SH", "SL", "QHH",
        "QHL", "QLL", "MAXF", "MINF", "HIST",
    ];

    /// The kernel and its buffers: allocated once, at a size fixed when the
    /// kernel was compiled, so they do not grow with the data.
    pub struct ZScreenRho {
        bufs: Vec<Vec<f64>>,
        ptrs: Vec<*mut c_void>,
        names: Vec<String>,
        /// What padded rows hold in FX and X; tests vary it to show that
        /// the mask, not the padding's content, makes a row the unit.
        pub pad_fx: f64,
        pub pad_x: f64,
    }

    impl ZScreenRho {
        pub fn new() -> Result<ZScreenRho, String> {
            // SAFETY: the kernel returns a static NUL-terminated string.
            let md = unsafe { CStr::from_ptr(bpu_zscreen_metadata()) }.to_string_lossy().into_owned();
            // Lanes may run on threads of their own. A kernel that keeps
            // scratch between calls is shared by every caller, so it is
            // refused: rhoc keeps a materialised intermediate too large for
            // the stack, such as a shifted read that cannot fuse
            // (spec/open.md DESIGN-5).
            match value_of(&md, "reentrant") {
                Some(v) if v.starts_with("true") => {}
                Some(_) => return Err("kernel is not reentrant: it keeps scratch between calls".into()),
                None => return Err("metadata: no `reentrant`".into()),
            }
            let spaces = parse_spaces(&md)?;
            let mut bufs = Vec::new();
            let mut names = Vec::new();
            for (name, shape) in &spaces {
                let used = USED.contains(&name.as_str());
                bufs.push(if used { vec![0.0; shape.iter().product::<usize>().max(1)] } else { Vec::new() });
                names.push(name.clone());
            }
            let mut k = ZScreenRho { bufs, ptrs: Vec::new(), names, pad_fx: 0.0, pad_x: 0.0 };
            for name in USED {
                k.index(name)?;
            }
            for (name, shape) in &spaces {
                let want: &[usize] = match name.as_str() {
                    "FX" | "X" | "MASK" | "PASS" | "OUTPUT" => &[ROWS, 1],
                    "BOUNDS" | "NEXT" => &[1, BINS],
                    "HIST" => &[BINS],
                    _ => continue,
                };
                if shape.as_slice() != want {
                    return Err(format!("kernel space {name} has shape {shape:?}, expected {want:?}"));
                }
            }
            let next: Vec<f64> = BOUNDS[1..].iter().copied().chain([f64::INFINITY]).collect();
            k.buf("BOUNDS").copy_from_slice(&BOUNDS);
            k.buf("NEXT").copy_from_slice(&next);
            k.buf("CAP")[0] = f64::MAX;
            k.ptrs = k
                .bufs
                .iter_mut()
                .map(|b| if b.is_empty() { std::ptr::null_mut() } else { b.as_mut_ptr().cast() })
                .collect();
            Ok(k)
        }

        fn index(&self, name: &str) -> Result<usize, String> {
            self.names.iter().position(|n| n == name).ok_or_else(|| format!("kernel has no space {name}"))
        }

        fn buf(&mut self, name: &str) -> &mut [f64] {
            let i = self.index(name).expect("checked in new");
            &mut self.bufs[i]
        }

        fn get(&self, name: &str) -> &[f64] {
            &self.bufs[self.index(name).expect("checked in new")]
        }
    }

    /// A whole number the kernel summed, as an integer; exact by RHO_MAX_ROWS.
    fn whole(v: f64) -> i128 {
        debug_assert!(v == v.trunc() && v.abs() <= (1u64 << 53) as f64, "kernel sum not exact: {v}");
        v as i128
    }

    impl Lanes<ZScreen> for ZScreenRho {
        fn max_rows(&self) -> usize {
            ROWS
        }

        fn segment(&mut self, view: &View, items: &[Sample], verdicts: &mut Vec<Verdict>) -> M {
            let n = items.len();
            assert!(n <= ROWS);
            let (pad_fx, pad_x) = (self.pad_fx, self.pad_x);
            {
                let fx = self.buf("FX");
                for (i, s) in items.iter().enumerate() {
                    fx[i] = s.fx as f64;
                }
                fx[n..].fill(pad_fx);
            }
            {
                let x = self.buf("X");
                for (i, s) in items.iter().enumerate() {
                    x[i] = s.x;
                }
                x[n..].fill(pad_x);
            }
            {
                let mask = self.buf("MASK");
                mask[..n].fill(1.0);
                mask[n..].fill(0.0);
            }
            self.buf("LO")[0] = view.lo as f64;
            self.buf("HI")[0] = view.hi as f64;
            self.buf("MEAN")[0] = view.mean;
            // the kernel reads 1/var unscaled; 4^-k is exact
            self.buf("INVVAR")[0] = view.inv_var * crate::workloads::zscreen::pow2(-2 * view.k as i32);

            // SAFETY: one pointer per space in the metadata's order; every
            // non-null one points at a buffer of that space's full size,
            // which lives as long as self and is not otherwise borrowed.
            unsafe { bpu_zscreen_exec_spaces(self.ptrs.as_mut_ptr()) };

            verdicts.extend(self.get("OUTPUT")[..n].iter().map(|&p| if p != 0.0 { Verdict::Pass } else { Verdict::Drop }));

            let count = whole(self.get("N")[0]);
            if count == 0 {
                return M::empty();
            }
            let s = whole(self.get("SH")[0]) * 65_536 + whole(self.get("SL")[0]);
            let ss = (whole(self.get("QHH")[0]) << 32) + (whole(self.get("QHL")[0]) << 17) + whole(self.get("QLL")[0]);
            let mut hist = [0u64; BINS];
            for (h, v) in hist.iter_mut().zip(self.get("HIST")) {
                *h = whole(*v) as u64;
            }
            let (max, min) = (self.get("MAXF")[0], self.get("MINF")[0]);
            debug_assert!(max < PAD_EXTREME && min > -PAD_EXTREME);
            // the view is the segment's, so every item the kernel recorded
            // was recorded under it: the kernel need not count them
            let low = if view.low { hist.iter().sum() } else { 0 };
            M { n: count as u64, s, ss, min: whole(min) as i64, max: whole(max) as i64, hist, low }
        }
    }

    /// `[(name, shape)]` from the kernel's metadata JSON, in its order.
    fn parse_spaces(md: &str) -> Result<Vec<(String, Vec<usize>)>, String> {
        let mut out = Vec::new();
        let mut rest = md;
        while let Some(after) = value_of(rest, "name") {
            let after = after.strip_prefix('"').ok_or("metadata: name is not a string")?;
            let end = after.find('"').ok_or("metadata: unterminated name")?;
            let name = after[..end].to_string();
            let tail = value_of(&after[end..], "shape").ok_or("metadata: no shape")?;
            let tail = tail.strip_prefix('[').ok_or("metadata: shape is not a list")?;
            let close = tail.find(']').ok_or("metadata: unterminated shape")?;
            let shape = tail[..close]
                .split(',')
                .map(|d| d.trim().parse::<usize>().map_err(|e| format!("metadata: shape of {name}: {e}")))
                .collect::<Result<Vec<_>, _>>()?;
            out.push((name, shape));
            rest = &tail[close..];
        }
        if out.is_empty() {
            return Err("metadata: no spaces".into());
        }
        Ok(out)
    }

    /// What follows `"key":` (whitespace allowed around the colon).
    fn value_of<'a>(s: &'a str, key: &str) -> Option<&'a str> {
        let pat = format!("\"{key}\"");
        let i = s.find(&pat)?;
        let rest = s[i + pat.len()..].trim_start().strip_prefix(':')?;
        Some(rest.trim_start())
    }
}
