# What to do next

Written 2026-12-12, at f3edb70. This is a working list, not a record: rewrite it as
items are done. Dated records stay in [spec/bpu.md](spec/bpu.md) and
[spec/open.md](spec/open.md), with dated addenda.

Order: close F-3 on paper (1), then F-4 (2). The rest (3, 4) waits for a reason to start.

---

## 1. Close F-3 on paper (small, do first)

All four workloads are circuits and are checked against the software
([bpu.md](spec/bpu.md) 12, [open.md](spec/open.md) DESIGN-8, Measurements 10–18, 22).
But the spec never says F-3 is finished. The latest status paragraph,
"Where F-3 stands and what remains (2026-12-11)", still opens with "F-3 is not finished".
The README already says "Next is F-4".

- [ ] Add a dated addendum to bpu.md 12: "End of F-3". Go through the completion condition
      in the roadmap table one clause at a time, for each workload:
  - The circuit matches the software on all test vectors. Say per output what it matched:
    the f64 code or the fixed-point model.
  - The FF count in the synthesis report matches the hardware R (3.1).
  - Path storage (pipelines, FIFOs) is in a separate column and does not grow with the
    item count.

  Where a clause was not shown for a workload, say so. Do not count it as met. As at the
  end of F-2, the stage can close without meeting every clause, if the reason is written
  down.
- [ ] **OPEN-4 (lane count).** At the end of F-2 it said "the count is decided in F-3",
      and it has not been decided. Every circuit today has one lane. Either decide it with
      the F-3 numbers, or carry it to F-4 and say why. The likely reason: the count depends
      on where the bottleneck is on a real board, and the host link may be it.
- [ ] Update the README's status line if the wording changes.

## 2. F-4: FPGA demonstration

Completion condition (bpu.md 12): **on real hardware, the reduction rate ("by what
fraction the front end narrowed it") and the throughput come out as numbers.**

### Decisions the user has to make before any work

- **Board.** F-3 placed and routed for ECP5-85k (`hw/pnr.sh` targets the device, not a
  board). An ECP5-85F board keeps the same toolchain, which is fully open (yosys, nextpnr,
  trellis, openFPGALoader), and the same timing numbers. A different device family means
  measuring again (EBR shapes and multiplier widths differ; bpu.md 3.1 and 7).
  Conjecture, not checked: a ULX3S 85F is the common board with this part. Check
  availability and price before deciding.
- **Host link.** This decides what "throughput" can mean.
  - UART: simple, but about 0.3 MB/s at 3 Mbaud. It would cap every workload far below the
    circuit rates (topk alone does about 110 million items/s; bpu.md 3.1 table).
  - A faster link (USB FIFO chip, Ethernet, SDRAM loaded first): more work, closer to the
    circuit rate.
  - Data on the chip (an on-chip generator, or a block loaded into memory first): measures
    the circuit, not the link.

  Proposal: report **two throughputs**, and never merge them into one number:
  1. The circuit's rate, with on-chip or preloaded data, counted in clocks.
  2. End to end through the host link.
- **Which workload first.** Proposal: zscreen. It is the one taken through end to end
  first in F-3, and it has the richest check (3 steps, plus `low`). This follows the F-3
  lesson: go through one workload vertically, then spread.

### Work, once the above is decided

1. **Board top level.** Write a wrapper per workload:
   - clock from the board oscillator (or a PLL), reset, the host link;
   - counters for items in, items passed, and clocks from first to last item;
   - read-back of M, Q and the counts at the end.

   Path storage added for the link goes in its own column again. It must not grow with the
   item count.
2. **Timing at the board clock.** Today's numbers are nextpnr estimates (48.9 MHz zscreen,
   30.1 MHz tsdetect, 113–118 MHz topk, 59.7 MHz aggregate). Set the real clock below each
   estimate, or one clock for all of them, and record which.
3. **Correctness on the board.** Feed the same datasets used in F-3. Compare what comes
   back with the software, bit for bit, in the same 3-step form (f64 code vs fixed-point
   model per output). A board run that matches nothing proves nothing about the rate.
4. **Reduction rate.** First define it per workload. It is not the same quantity everywhere:
   - zscreen: items passed / items in.
   - tsdetect: alarmed items / items in.
   - topk: candidates passed / items in.
   - aggregate: no verdicts; the output is a fixed-size table. The rate is table bytes /
     input bytes.

   The rate depends on the data, so record it per dataset and name the dataset.
   Do not pick a "typical" dataset to make the number look good.
5. **Throughput.** Measure the two numbers above. For the end-to-end number, show where
   the time went (link vs circuit).
6. **Record.**
   - Add Measurement 24 onward to open.md.
   - Add a dated F-4 entry to bpu.md 12.
   - Add the numbers to the README's "Shown, not just claimed" section.
   - Make it reproducible from scripts in `hw/` inside `nix develop`, as F-3 is.
7. Then spread to tsdetect, topk and aggregate, in that order or whatever the board makes
   easiest.

### Things F-4 may decide on the way

- OPEN-4 lane count, if it was carried over (see 1).
- Whether tsdetect's 2.7 million items/s matters. Q speed is on hold until a requirement
  appears (open.md DESIGN-8). A demo is not a requirement; a user is.

## 3. On hold, with the condition that restarts each

| Item | Where it is recorded | Restart when |
|---|---|---|
| Q speed for tsdetect; option (c), keeping Q as mantissa and exponent | open.md DESIGN-8 ("Speed ... on hold") | Someone needs a stated rate |
| A dedicated tsdetect M lane (today it borrows zscreen's, and the pass and record circuits idle, wasting area) | open.md DESIGN-8 (tsdetect lane) | Area matters, e.g. several workloads on one device |
| Block floating point for zscreen Q (σ spanning many orders of magnitude) | open.md DESIGN-8 (σ ≥ 2⁻⁸ decision) | A user needs σ below 2⁻⁸ |
| topk tolerance (10% is a placeholder with no grounds); epoch growth of 1.5× instead of 2× is expected to cut the extras, but is not measured | open.md OPEN-7, DESIGN-7 | A downstream states its tolerance. Do not change the 10% to fit the data |
| OPEN-6: whether Q fits ρ's walk; 2 samples so far | open.md OPEN-6 | A 5th workload, preferably one with a Q |
| Remove redundant code | — | Any quiet moment; keep the outputs byte for byte the same |

## 4. Gaps that are recorded as open

These are not tasks. They are things not to claim until they are measured.

- **ρ remainder bug.** Fixed on the ρ side but unreleased (ρ_Lang main 222131e; open.md
  "Requests to ρ"). BPU keeps its workaround. When a rhoc release carries the fix, decide
  whether to drop the workaround, and update the table. Do not edit ρ_Lang from this
  repository.
- **aggregate.** The upper ranges of the sum (96 bits), sum of squares (126 bits) and count
  are untested. Data reached |sum| 2⁴³·¹.
- **tsdetect false alarms.** Not measured:
  - on the fixed-point model or the circuit;
  - for non-normal noise;
  - for autocorrelated noise.
- **Memory at 1 billion items.** Measured for zscreen and aggregate only, on this Linux
  machine only.
- **Other devices.** No FPGA other than ECP5 has been measured.
- **The extra 352 FFs in aggregate.** Attributed to yosys's EBR collision handling.
  Conjecture, not verified.

## Working rules (unchanged)

- Measure before claiming. Label guesses as conjecture.
- Don't adjust a criterion to fit the data.
- Name, per output, what it matched.
- For fault injection, say which mutations were not caught and why.
- Write down untested ranges as untested.
- Dated records stay. Changes go in dated addenda.
- License: all rights reserved, commercial license only (NOTICE, LICENSE). New files carry
  `SPDX-License-Identifier: LicenseRef-Proprietary`.
