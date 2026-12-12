# BPU

```
·─·─·─▶┤ BPU ├▶─·
       └─────┘
```

**BOUNDED PROCESSING UNIT**: a stream filter whose memory and worst-case time per item are fixed before it runs.

A BPU reads an unbounded stream one item at a time, decides for each item whether it passes or is dropped, and keeps statistics as it goes. However much data flows through, it holds the same amount of state: a size fixed at compile time, independent of the input. It is meant to stand in front of heavier processing (a GPU, a database, a downlink) and cut down what reaches it.

The form of computation it runs is called **BSS** (Bounded-State Streaming). This repository holds the model's definition, a software implementation in Rust, and circuits for an FPGA.

```
M = D / N + R      D: total input   N: number of bulks   R: resident state (a compile-time constant)
```

Memory is D/N for the bulk being read plus R. Grow D and split it into proportionally more bulks, and memory stays at R. Capacity is planned by arithmetic, not by measurement.

## Shown, not just claimed

**Memory does not grow with the input.** Gaussian noise streamed through the CLI, peak resident set of the process ([spec/open.md](spec/open.md) Measurement 23):

| Items | 10,000 | 1 million | 100 million | 1 billion |
|---|---|---|---|---|
| zscreen | 2.55 MB | 2.56 MB | 2.56 MB | 2.56 MB |
| tsdetect | 2.56 MB | 2.56 MB | 2.56 MB | not run |
| topk | 2.56 MB | 2.56 MB | 2.56 MB | not run |
| aggregate | 2.62 MB | 2.62 MB | 2.62 MB | not run |

A hundred thousand times the input, one more 4 KB page. The 2.5 MB is the program and its read buffer; the workloads' own state is 107 B to 4 KB. Runs of the same size vary by up to about 100 KB, independent of the item count. One of those runs, as the CLI reports it:

```
$ cargo run --release --example noise -- 1000000000 | ./target/release/bpu run zscreen --quiet > passed.txt
bpu: carry=384B epoch=16384 bulk=4096 in=1000000000 pass=63256 peak=2555904B
```

In the circuits the same holds by construction, and the synthesis report shows it: the flip-flops of the stateful modules equal the declared widths of the state bit for bit (zscreen's lane: 1,332 = M 1,026 + View 218 + control 88), and the items a lane holds at once stayed at 74 whether 1,000 or 1 million items were streamed.

**Software and circuits give the same bits.** Each workload's circuit was run in simulation (Verilator) against its software on several datasets: zscreen on 9 (18.4 million items), tsdetect on 44, topk on 7, aggregate on 10. Each check states what the circuit matched: the Rust workload itself, or a fixed-point model written with the circuit's integer formulas (with how far that model stays from the f64 code). Each was also tested by injecting faults into the circuit, and the record lists the faults that were not caught and why.

**Anyone gets the same numbers.** No Rust dependencies beyond the standard library. Synthesis, place and route and simulation use open tools only (yosys, nextpnr, Verilator, Bluespec), pinned by Nix, so a synthesis report can be reproduced by whoever runs it.

**What was not checked is written down as not checked.** The specification separates what was measured, from what is a conjecture, from what was not verified; a zero in a table says "did not happen within what was measured", with how much was measured.

## What kind of unit

Not a general-purpose processor and not an accelerator in the GPU sense. A GPU is made to compute fast and grows its resources with the data; a BPU fixes its resources and is made to be **predictable**.

A BPU program (a *workload*) splits its state in two, and the hardware follows that split:

| Part | What it is | Where it runs |
|---|---|---|
| **M** | The associative part: counts, sums, histograms, top K, min and max. Any split of the stream, merged in any grouping, gives the same bits | Parallel lanes, combined by a merge tree |
| **Q** | The order-dependent part: moving averages, online baselines, state machines | One small sequential core |
| **View** | A small value made from (M, Q) at epoch boundaries (every E items) | Copied to every lane; the per-item verdicts read only this |

Each item passes through four functions: `contribute` and `record` add to M, `decide` gives the verdict, `advance` updates Q. They may only add, subtract, multiply, compare, shift, take min and max. Division, square root, exp and log never run per item; they run once per epoch, in `view`, or at the end, in `finalize`.

The rules are enforced, not trusted: the state's size is a compile-time assertion, no function that writes Q can read M (the types do not allow it), and only one function can advance Q, so no lane can skip, repeat or reorder items. The result does not depend on the number of lanes or the bulk size: same input, same bits.

Each workload also **declares** what it handles (value range, the smallest σ, the largest item count). Outside the declaration it does not go on silently: it stops with an error if a verdict could break, and counts what it recorded outside the declaration if only a record's precision would drop ([spec/bpu.md](spec/bpu.md) 3.6).

## What it can and cannot do

**Can:**

- Pick out of a stream the items that meet a condition, where the condition may depend on everything seen so far (for example: more than K standard deviations from the mean so far).
- Compute statistics over data flowing past: per-key count, mean, standard deviation, min and max; histograms.
- Narrow candidates for heavy downstream work (keep what could be in the top K).
- Detect anomalous stretches in a time series (a CUSUM against an online baseline).
- Run each workload in software and as a circuit and get the same results, checked bit for bit against the software (output by output: the f64 code or a fixed-point model written with the circuit's formulas).

**Cannot:**

- Look back at past items. An item is gone once it is decided; whatever must be remembered has to be folded into the fixed-size state. Anything that needs random access to the past, or memory that grows with the data, is out.
- Train models by backpropagation, or search a whole graph (combinatorial optimization). It can be the stage that narrows candidates for a solver, but not the solver.
- Explain why an item was dropped, unless the workload folds that into its state itself.
- Decide each item against the very latest state. Verdicts read the View frozen at the last epoch boundary, so they can lag by up to E items; each workload declares how much lag it tolerates.
- Be fast for every workload. Memory is fixed for all; time per item depends on how deep the workload's Q is. On an ECP5-85k (from place and route; not yet run on a board):

  | Workload | What it does | Software state | Clocks per item | Items per second |
  |---|---|---|---|---|
  | aggregate | Per-key count, mean, sd, min, max | 4,096 B | 1 | about 60 million |
  | topk | Candidates for the top 32 scores | 280 B | 1.016 | about 110 million |
  | zscreen | Pass items far from the distribution so far | 384 B | 1.34 | about 36.5 million |
  | tsdetect | Anomalous stretches of a time series | 107 B | 11.25 (15 at worst) | about 2.7 million |

## Where it fits

Wherever data keeps arriving and only a fixed amount can be held:

| Area | Use | Why a BPU |
|---|---|---|
| Satellites | Choosing on orbit what to send down | Memory, power and downlink are fixed; the circuit allocates nothing after start-up (the software reuses one bulk buffer, but still allocates a line per item as it reads text); small state is cheap to make redundant |
| Finance | Risk metrics and anomalous orders over trade and order-book streams | The worst-case time is known in advance |
| Telecommunications | Flow analysis, extracting anomalous flows | Where the per-item M side is written in ρ (zscreen's), one source compiles to a CPU kernel and to an FPGA circuit; Q and control are written in Bluespec, and the circuit is checked against the software |
| Manufacturing | Anomaly detection on sensor streams | The circuit fits standards that forbid dynamic allocation (the software does not: it allocates a line per item as it reads text) |
| Observation | Front-end filters for astronomy and particle physics | The decision to discard is made the moment data leaves the instrument |

## Status

F-3 (circuits and differential verification) closed on 2026-12-12: all four workloads run end to end as circuits, and each is checked against the software, with what it matched stated per output and the limits of the check written down. Next is F-4: running on an FPGA board and measuring the reduction ratio and throughput there ([spec/bpu.md](spec/bpu.md) 12).

## Layout

| Path | Contents |
|---|---|
| [spec/bss.md](spec/bss.md) | The computation model |
| [spec/bpu.md](spec/bpu.md) | The unit: memory model, operation set, numeric representation, invariants, verification, roadmap |
| [spec/open.md](spec/open.md) | Open questions, design issues and the measurement log |
| `src/` | The Rust core (the `Bss` trait and the engine), the CLI, and the four workloads with their fixed-point circuit models |
| `rho/` | The M side of zscreen as a ρ kernel (the `rho` feature) |
| `hw/` | The circuits: Bluespec control (`hw/bsv/`), ρ programs compiled to circuits (`hw/rho/`), Verilator testbenches (`hw/tb/`), and the build, synthesis and place-and-route scripts |
| `tests/` | Rust tests: the BSS invariants, lanes, and software against the circuit models |
| `bench/` | Measurement programs; each one's use is in its header and in the reproduction notes of [spec/open.md](spec/open.md) |
| `rtl/`, `proof/` | Empty: reserved (the circuits are in `hw/`) |

## Use

```bash
nix develop        # or nix-shell: Rust, Bluespec, Verilator, yosys, nextpnr
cargo build --release
./target/release/bpu list
./target/release/bpu run zscreen data.txt --bulk 4096 > passed.txt
cargo test
```

`bpu run` reads one item per line and writes the items that pass to stdout. To run the M side as the ρ kernel ([Rho_Lang](https://github.com/Shogo256/Rho_Lang), a separate repository), build with the `rho` feature; `rhoc` is taken from `$RHOC` or PATH:

```bash
RHOC=/path/to/rhoc cargo build --release --features rho
RHOC=/path/to/rhoc cargo test --features rho
```

The circuits are built and simulated with `hw/build.sh` and `hw/tb/sim.sh`, and placed on an ECP5 with `hw/pnr.sh`; the steps for each measurement are in [spec/open.md](spec/open.md).

## License

All rights reserved. The repository is published to be read; using it in any way needs a commercial license from the copyright holder. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
