// SPDX-License-Identifier: LicenseRef-Proprietary
//! `bpu` — run a BSS workload over a stream, one item per line.

use bpu::banner::{one_line, Style, Theme};
use bpu::driver::{self, peak_rss, TextItem};
use bpu::workloads::aggregate::Aggregate;
use bpu::workloads::topk::TopK;
use bpu::workloads::tsdetect::TsDetect;
use bpu::workloads::zscreen::ZScreen;
use bpu::{resident, Bss, Engine, Lanes, RustLanes};
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::process::ExitCode;

/// OPEN-3: a multiple of the ρ kernel's rows, since a short call pads the
/// rest of the kernel's rows with the unit. It follows the kernel when the
/// kernel's rows change; the assertion below holds it to them.
const DEFAULT_BULK: usize = 4096;

#[cfg(feature = "rho")]
const _: () = assert!(
    DEFAULT_BULK % bpu::workloads::zscreen_rho::ROWS == 0,
    "DEFAULT_BULK must be a multiple of the ρ kernel's rows (spec/open.md OPEN-3)"
);

const USAGE: &str = "\
usage: bpu run <workload> [FILE] [--epoch E] [--bulk N] [--lanes rust|rho] [--quiet] [--theme mono|green|amber]
       bpu list

Reads one item per line from FILE (or stdin) and writes the items that pass
to stdout. --epoch sets the epoch length E, which can change the result;
--bulk only changes performance. --lanes picks where contribute, record and
decide run: in Rust, or as the ρ kernel (the default when built with the
`rho` feature); both give the same bits. The banner goes to stderr, and only when stdout is a terminal;
otherwise, or with --quiet, a one-line summary goes to stderr.";

struct Opts {
    workload: String,
    file: Option<String>,
    bulk: usize,
    epoch: Option<usize>,
    lanes: Option<String>,
    quiet: bool,
    theme: Theme,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut it = args.iter();
    let workload = it.next().ok_or("missing workload")?.clone();
    let mut o = Opts { workload, file: None, bulk: DEFAULT_BULK, epoch: None, lanes: None, quiet: false, theme: Theme::Mono };
    while let Some(a) = it.next() {
        match a.as_str() {
            "--bulk" => {
                let v = it.next().ok_or("--bulk needs a value")?;
                o.bulk = v.parse().ok().filter(|&n| n > 0).ok_or("--bulk must be a positive integer")?;
            }
            "--epoch" => {
                let v = it.next().ok_or("--epoch needs a value")?;
                o.epoch = Some(v.parse().ok().filter(|&n| n > 0).ok_or("--epoch must be a positive integer")?);
            }
            "--lanes" => o.lanes = Some(it.next().ok_or("--lanes needs a value")?.clone()),
            "--quiet" | "-q" => o.quiet = true,
            "--theme" => {
                let v = it.next().ok_or("--theme needs a value")?;
                o.theme = Theme::parse(v).ok_or_else(|| format!("unknown theme: {v}"))?;
            }
            s if s.starts_with('-') && s != "-" => return Err(format!("unknown option: {s}")),
            s => {
                if o.file.replace(s.to_string()).is_some() {
                    return Err("more than one input file".into());
                }
            }
        }
    }
    Ok(o)
}

fn run_workload<S: Bss, L: Lanes<S>>(o: &Opts, lanes: &mut L) -> Result<(), String>
where
    S::Item: TextItem,
{
    let r = resident::<S>();
    let epoch = o.epoch.unwrap_or(S::EPOCH);
    let input: Box<dyn BufRead> = match o.file.as_deref() {
        None | Some("-") => Box::new(io::stdin().lock()),
        Some(p) => Box::new(BufReader::new(std::fs::File::open(p).map_err(|e| format!("{p}: {e}"))?)),
    };
    let banner = !o.quiet && io::stdout().is_terminal();
    let style = Style::from_env(o.theme);
    if banner {
        eprint!("{}", style.start(r, epoch, o.bulk));
    }
    let mut engine = Engine::<S>::with_epoch(epoch);
    let mut out = io::BufWriter::new(io::stdout().lock());
    let counts = driver::run(&mut engine, lanes, input, &mut out, o.bulk)?;
    S::finalize(engine.m(), engine.q(), &mut out).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    let peak = peak_rss();
    if banner {
        eprint!("{}", style.end(counts.items, counts.passed, peak));
    } else {
        eprintln!("{}", one_line(r, epoch, o.bulk, counts.items, counts.passed, peak));
    }
    Ok(())
}

fn run_zscreen(o: &Opts) -> Result<(), String> {
    let default = if cfg!(feature = "rho") { "rho" } else { "rust" };
    match o.lanes.as_deref().unwrap_or(default) {
        "rust" => run_workload::<ZScreen, _>(o, &mut RustLanes::default()),
        #[cfg(feature = "rho")]
        "rho" => run_workload::<ZScreen, _>(o, &mut bpu::workloads::zscreen_rho::ZScreenRho::new()?),
        #[cfg(not(feature = "rho"))]
        "rho" => Err("this bpu was built without the `rho` feature".into()),
        l => Err(format!("unknown lanes: {l} (rust or rho)")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("list") => {
            println!(
                "aggregate per-key count, mean, sd, min, max of `<key> <value>` lines (carry {} B, epoch {})",
                resident::<Aggregate>(),
                Aggregate::EPOCH
            );
            println!(
                "zscreen  screening against the distribution seen so far (carry {} B, epoch {})",
                resident::<ZScreen>(),
                ZScreen::EPOCH
            );
            println!(
                "tsdetect anomalous stretches of a time series, CUSUM with hysteresis (carry {} B, epoch {})",
                resident::<TsDetect>(),
                TsDetect::EPOCH
            );
            println!(
                "topk     candidates for the top {} scores, one comparison each (carry {} B, epoch {})",
                bpu::workloads::topk::K,
                resident::<TopK>(),
                TopK::EPOCH
            );
            Ok(())
        }
        Some("run") => parse(&args[1..]).and_then(|o| match o.workload.as_str() {
            "zscreen" => run_zscreen(&o),
            "tsdetect" => match o.lanes.as_deref().unwrap_or("rust") {
                "rust" => run_workload::<TsDetect, _>(&o, &mut RustLanes::default()),
                l => Err(format!("tsdetect has no {l} lanes yet (rust only)")),
            },
            "aggregate" => match o.lanes.as_deref().unwrap_or("rust") {
                "rust" => run_workload::<Aggregate, _>(&o, &mut RustLanes::default()),
                l => Err(format!("aggregate has no {l} lanes yet (rust only)")),
            },
            "topk" => match o.lanes.as_deref().unwrap_or("rust") {
                "rust" => run_workload::<TopK, _>(&o, &mut RustLanes::default()),
                l => Err(format!("topk has no {l} lanes yet (rust only)")),
            },
            w => Err(format!("unknown workload: {w} (see `bpu list`)")),
        }),
        Some("-h" | "--help" | "help") => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = io::stdout().flush();
            eprintln!("bpu: {e}");
            ExitCode::FAILURE
        }
    }
}
