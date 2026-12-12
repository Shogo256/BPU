// SPDX-License-Identifier: LicenseRef-Proprietary
//! With the `rho` feature: compile rho/zscreen.rho with rhoc into a static
//! library, link it, and hand its row count to the crate as
//! BPU_ZSCREEN_ROWS, so the exactness limit on rows is checked at compile
//! time.
//!
//! rhoc is ρ's compiler, a separate repository's artefact (spec/bpu.md 7):
//! it is taken from $RHOC, or from PATH, and refused when older than
//! MIN_RHOC.

use std::env;
use std::path::PathBuf;
use std::process::Command;

/// The oldest rhoc this crate builds with. 1.5.0 fixed a shift read past
/// the kernel's element count, which miscompiled `GE - ▽1 GE` on a
/// stretched comparison (spec/open.md DESIGN-5). Raise it with the commit
/// that first needs a later rhoc (`◐` needs 1.6.0).
const MIN_RHOC: (u32, u32, u32) = (1, 5, 0);

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RHOC");
    if env::var_os("CARGO_FEATURE_RHO").is_none() {
        return;
    }

    let src = PathBuf::from("rho/zscreen.rho");
    println!("cargo:rerun-if-changed={}", src.display());
    let text = std::fs::read_to_string(&src).expect("read rho/zscreen.rho");
    let rows = rows_of(&text, "FX").expect("rho/zscreen.rho: no `FX:◯ □ <rows> 1` declaration");
    println!("cargo:rustc-env=BPU_ZSCREEN_ROWS={rows}");

    let rhoc = env::var("RHOC").unwrap_or_else(|_| "rhoc".to_string());
    check_version(&rhoc);
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let lib = out.join("libbpu_zscreen.a");
    let status = Command::new(&rhoc)
        .arg(env::current_dir().unwrap().join(&src))
        // any x86-64, one thread: the kernel is one lane's worth of work
        .args(["--portable", "--threads", "1"])
        .arg("--emit-static")
        .arg(&lib)
        .args(["--symbol-prefix", "bpu_zscreen"])
        // rhoc also writes libkernel.so into its working directory
        .current_dir(&out)
        .output()
        .unwrap_or_else(|e| panic!("the `rho` feature needs rhoc ($RHOC or PATH): {rhoc}: {e}"));
    if !status.status.success() {
        panic!(
            "rhoc failed on {}:\n{}{}",
            src.display(),
            String::from_utf8_lossy(&status.stdout),
            String::from_utf8_lossy(&status.stderr)
        );
    }
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=bpu_zscreen");
}

/// The first extent of `NAME:◯ □ <rows> ...`.
fn rows_of(text: &str, name: &str) -> Option<usize> {
    let line = text.lines().map(str::trim).find(|l| l.starts_with(&format!("{name}:")))?;
    line.split_whitespace().nth(2)?.parse().ok()
}

/// Refuse an rhoc older than MIN_RHOC. `rhoc --version` prints
/// `rhoc MAJOR.MINOR.PATCH`.
fn check_version(rhoc: &str) {
    let out = Command::new(rhoc)
        .arg("--version")
        .output()
        .unwrap_or_else(|e| panic!("the `rho` feature needs rhoc ($RHOC or PATH): {rhoc}: {e}"));
    let text = String::from_utf8_lossy(&out.stdout);
    let found = parse_version(&text)
        .unwrap_or_else(|| panic!("{rhoc} --version: expected `rhoc MAJOR.MINOR.PATCH`, got {text:?}"));
    let (a, b, c) = MIN_RHOC;
    if found < MIN_RHOC {
        panic!(
            "{rhoc} is rhoc {}.{}.{}; the `rho` feature needs rhoc {a}.{b}.{c} or later",
            found.0, found.1, found.2
        );
    }
}

fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let v = text.trim().strip_prefix("rhoc ")?;
    let mut parts = v.split('.').map(|p| p.parse::<u32>().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}
