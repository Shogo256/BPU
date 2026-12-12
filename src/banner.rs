// SPDX-License-Identifier: LicenseRef-Proprietary
//! The CLI banner of spec/bpu.md 9.2: a start and an end frame of the same
//! shape, Unicode or ASCII by locale, monochrome by default.

use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Mono,
    Phosphor,
    Amber,
}

impl Theme {
    pub fn parse(s: &str) -> Option<Theme> {
        match s {
            "mono" => Some(Theme::Mono),
            "green" | "phosphor" => Some(Theme::Phosphor),
            "amber" => Some(Theme::Amber),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub unicode: bool,
    pub color: bool,
    pub theme: Theme,
}

impl Style {
    /// Unicode when LC_ALL / LANG names UTF-8 and TERM is not `dumb`;
    /// no color when NO_COLOR is set.
    pub fn from_env(theme: Theme) -> Style {
        let var = |k: &str| std::env::var(k).unwrap_or_default();
        let locale = {
            let all = var("LC_ALL");
            if all.is_empty() { var("LANG") } else { all }
        }
        .to_ascii_lowercase();
        let utf8 = locale.contains("utf-8") || locale.contains("utf8");
        let dumb = var("TERM") == "dumb";
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        Style {
            unicode: utf8 && !dumb,
            color: !no_color && !dumb,
            theme: if no_color { Theme::Mono } else { theme },
        }
    }

    fn frame(&self, s: &str) -> String {
        if !self.color {
            return s.to_string();
        }
        match self.theme {
            Theme::Mono => format!("\x1b[2m{s}\x1b[0m"),
            Theme::Phosphor => format!("\x1b[2;32m{s}\x1b[0m"),
            Theme::Amber => format!("\x1b[2;33m{s}\x1b[0m"),
        }
    }

    fn mark(&self) -> String {
        if !self.color {
            return "BPU".to_string();
        }
        match self.theme {
            Theme::Mono => "\x1b[1mBPU\x1b[0m".to_string(),
            Theme::Phosphor => "\x1b[1;32mBPU\x1b[0m".to_string(),
            Theme::Amber => "\x1b[1;33mBPU\x1b[0m".to_string(),
        }
    }

    fn head(&self) -> String {
        let (lead, l, r, tail, under) = if self.unicode {
            ("·─·─·─▶┤ ", "", " ├▶─·", "", "       └─────┘")
        } else {
            (".-.-.->| ", "", " |>-.", "", "       +-----+")
        };
        format!(
            "{}{l}{}{}{tail}\n{}\n",
            self.frame(lead),
            self.mark(),
            self.frame(r),
            self.frame(under)
        )
    }

    /// Start frame: resident state R, epoch length E (semantic) and bulk
    /// size (performance only).
    pub fn start(&self, resident: usize, epoch: usize, bulk: usize) -> String {
        let mut s = self.head();
        let _ = writeln!(s, "       carry  {:>12} B", group(resident as u64));
        let _ = writeln!(s, "       epoch  {:>12} rows", group(epoch as u64));
        let _ = writeln!(s, "       bulk   {:>12} rows", group(bulk as u64));
        s
    }

    /// End frame: items in, items passed, peak resident bytes.
    pub fn end(&self, items: u64, passed: u64, peak: Option<u64>) -> String {
        let mut s = self.head();
        let _ = writeln!(s, "       in     {:>12}", group(items));
        let _ = writeln!(s, "       pass   {:>12}", group(passed));
        match peak {
            Some(p) => {
                let _ = writeln!(s, "       peak   {:>12} B", group(p));
            }
            None => {
                let _ = writeln!(s, "       peak   {:>12}", "-");
            }
        }
        s
    }
}

/// The one-line form, for --quiet, CI and non-interactive runs.
pub fn one_line(resident: usize, epoch: usize, bulk: usize, items: u64, passed: u64, peak: Option<u64>) -> String {
    let peak = peak.map_or_else(|| "-".to_string(), |p| p.to_string());
    format!("bpu: carry={resident}B epoch={epoch} bulk={bulk} in={items} pass={passed} peak={peak}B")
}

/// 1234567 -> "1,234,567"
fn group(n: u64) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_digits() {
        assert_eq!(group(0), "0");
        assert_eq!(group(999), "999");
        assert_eq!(group(1000), "1,000");
        assert_eq!(group(1234567), "1,234,567");
    }

    #[test]
    fn ascii_frame_has_no_ambiguous_width_chars() {
        let s = Style { unicode: false, color: false, theme: Theme::Mono };
        assert!(s.start(688, 1024, 4096).is_ascii());
        assert!(s.end(10, 1, Some(4096)).is_ascii());
    }
}
