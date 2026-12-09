// SPDX-License-Identifier: AGPL-3.0-only
//! INV-6 as a count (spec/bpu.md 3.2, 4): no tier-C operation (division,
//! square root, exponential, logarithm, ...) on the per-item path.
//!
//! The per-item path is every function a workload runs once per item:
//! `contribute`, `record`, `decide`, `advance`, the monoid's `merge`, and
//! any function of the same file they call. `view` (per epoch) and
//! `finalize` (per run) are outside it. The ρ kernel is checked too.
//!
//! This reads the source: it is a guard against someone adding a square
//! root to a per-item function, not a proof. Exceptions are listed by hand
//! and must still be present, so the list cannot go stale.

use std::collections::BTreeSet;

/// Per-item entry points.
const PER_ITEM: [&str; 5] = ["contribute", "record", "decide", "advance", "merge"];

/// Tier-C operations, as they are spelled in Rust.
const TIER_C: [&str; 18] = [
    ".sqrt(", ".isqrt(", ".cbrt(", ".exp(", ".exp2(", ".exp_m1(", ".ln(", ".ln_1p(", ".log(", ".log2(", ".log10(",
    ".powf(", ".powi(", ".recip(", ".div_euclid(", ".rem_euclid(", ".div_ceil(", ".hypot(",
];

/// (file, function, operation) known to be on the per-item path today, each
/// with the reason it is allowed to stay for now.
const EXCEPTIONS: [(&str, &str, &str); 1] = [
    // OPEN-2: the Newton step changes verdicts at thresholds; undecided
    // (spec/bpu.md 3.2, spec/open.md OPEN-2).
    ("tsdetect.rs", "advance", ".sqrt("),
];

/// `src` without `//` comments, string literals untouched (none matter here).
fn strip_comments(src: &str) -> String {
    src.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n")
}

/// The body of every `fn name` in `src` (several impls may define one).
fn bodies<'a>(src: &'a str, name: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let pat = format!("fn {name}");
    let mut from = 0;
    while let Some(i) = src[from..].find(&pat) {
        let at = from + i;
        from = at + pat.len();
        // a whole name: `fn decide(` or `fn decide<`
        if !matches!(src[from..].chars().next(), Some('(') | Some('<')) {
            continue;
        }
        let Some(open) = src[from..].find('{') else { break };
        let start = from + open;
        let mut depth = 0;
        for (k, c) in src[start..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        out.push(&src[start..=start + k]);
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Names of functions defined in `src`.
fn defined(src: &str) -> BTreeSet<String> {
    src.split("fn ")
        .skip(1)
        .filter_map(|t| {
            let name: String = t.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            (!name.is_empty()).then_some(name)
        })
        .collect()
}

/// Tier-C operations in `body`, by spelling; `/` and `%` count as division.
fn tier_c(body: &str) -> Vec<String> {
    let mut found: Vec<String> = TIER_C.iter().filter(|op| body.contains(*op)).map(|s| s.to_string()).collect();
    if body.contains(" / ") || body.contains("/=") {
        found.push("/".into());
    }
    if body.contains(" % ") || body.contains("%=") {
        found.push("%".into());
    }
    found
}

#[test]
fn per_item_paths_have_no_tier_c_operation() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/workloads");
    let mut seen_exceptions = BTreeSet::new();
    let mut violations = Vec::new();
    let mut scanned = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let file = path.file_name().unwrap().to_string_lossy().to_string();
        if !file.ends_with(".rs") || file == "mod.rs" {
            continue;
        }
        let src = strip_comments(&std::fs::read_to_string(&path).unwrap());
        let fns = defined(&src);
        // the per-item functions, and the same file's functions they call, transitively
        let mut todo: Vec<String> = PER_ITEM.iter().map(|s| s.to_string()).collect();
        let mut done = BTreeSet::new();
        while let Some(name) = todo.pop() {
            if !done.insert(name.clone()) {
                continue;
            }
            for body in bodies(&src, &name) {
                scanned += 1;
                for op in tier_c(body) {
                    let entry = (file.clone(), name.clone(), op.clone());
                    if EXCEPTIONS.iter().any(|(f, n, o)| (*f, *n, *o) == (entry.0.as_str(), entry.1.as_str(), entry.2.as_str())) {
                        seen_exceptions.insert(entry);
                    } else {
                        violations.push(entry);
                    }
                }
                for f in &fns {
                    if f != "view" && f != "finalize" && body.contains(&format!("{f}(")) {
                        todo.push(f.clone());
                    }
                }
            }
        }
    }
    assert!(scanned >= 16, "the scan found only {scanned} per-item functions: is it reading the right files?");
    assert!(violations.is_empty(), "tier-C operations on the per-item path (INV-6): {violations:?}");
    for (f, n, o) in EXCEPTIONS {
        assert!(
            seen_exceptions.contains(&(f.to_string(), n.to_string(), o.to_string())),
            "exception ({f}, {n}, {o}) is no longer in the source: remove it from EXCEPTIONS"
        );
    }
}

/// The ρ kernel: no exp, log, sqrt, sin, cos or power, and division only by
/// a power of two (a shift).
#[test]
fn rho_kernel_has_no_tier_c_operation() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/rho/zscreen.rho");
    let src = std::fs::read_to_string(path).unwrap();
    // drop /* ... */ comments
    let mut code = String::new();
    let mut rest = src.as_str();
    while let Some(i) = rest.find("/*") {
        code.push_str(&rest[..i]);
        rest = &rest[i + 2..];
        rest = &rest[rest.find("*/").map_or(rest.len(), |j| j + 2)..];
    }
    code.push_str(rest);
    for word in ["exp", "log", "sqrt", "sin", "cos", "^"] {
        assert!(!code.contains(word), "rho/zscreen.rho uses `{word}` (INV-6)");
    }
    for (i, _) in code.match_indices('/') {
        let divisor: String = code[i + 1..].trim_start().chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let v: f64 = divisor.parse().unwrap_or(f64::NAN);
        assert!(
            v > 0.0 && v.fract() == 0.0 && (v as u64).is_power_of_two(),
            "rho/zscreen.rho divides by `{divisor}`, not a power of two (INV-6)"
        );
    }
}
