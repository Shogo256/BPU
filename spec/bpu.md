# BPU — Execution unit specification

> Source: BPU / BSS development specification v0.1 (2026-12-09), chapters 3–5, 7, and 9–13. Decided items are moved here from [open.md](open.md), with the measured values that grounded them alongside.

## 3.1 Memory model

```
M = D / N + R

  D : total input data size
  N : number of bulk partitions
  R : number of bytes of resident state (compile-time constant)
```

Under epoch semantics ([bss.md](bss.md) 2.3), the resident state consists of the live (M, Q) and the View frozen at the epoch boundary, and R = |M| + |Q| + |View|. The View is the value projected from (M, Q) onto only the part that the per-element functions read, and its size is determined by the workload (the breakdown is recorded in OPEN-1).

**The software R and the hardware R are defined as different things** (2026-12-10, F-3). Both are |M| + |Q| + |View|, but they count in different units.

| | Definition | How it is checked |
|---|---|---|
| Software R | Sum of the sizes of the Rust types (bytes). Includes alignment and padding. Declared as `Bss::RESIDENT` and checked against the type sizes at compile time (INV-1) | Compile-time check of `resident::<S>()` |
| Hardware R | Sum of the widths declared in the circuit for each field of M, Q, and View (bits). No padding | Checked against the storage-element count in the synthesis report (5.2) |

The two do not match. For zscreen, the software R is 384 B = 3,072 bits (after the scale k was added to the View; 376 B before), and the hardware R of M and View is 1,243 bits. This is because Rust takes margin with i128 and arrays of u64, while the circuit holds only the widths derived from the value ranges. So that the same name does not refer to different things, each is checked against its own declaration. (2026-12-12 addendum: the 1,243 bits are the lane's M 1,025 + View 218 as of [open.md](open.md) DESIGN-8 Measurement 3. The lane today holds M 1,026 + View 218 = 1,244 bits (section 12, the end of F-3). The whole stream's M in `hw/bsv/ZScreen.bsv` is a separate register of 1,276 bits, 1,245 before `low` was added.)

The circuit also has storage elements that are not state: the pipeline registers of the ρ circuit, the input FIFO, and the FIFO that receives the output, all of which are **paths**. They carry no information across items, and their size is determined by the number of rows in the frame, the latency, and the cell width. They are not included in R but recorded in a separate column, and measurement shows that they do not scale with the number of items streamed ([open.md](open.md) DESIGN-8).

However much D grows, if N is scaled proportionally, M approaches R asymptotically. The operational value is not performance but **predictability**. Because the required memory is fixed in advance, capacity planning can be done by arithmetic rather than by measurement.

**M = D/N + R is a formula for memory and says nothing about time (2026-12-11, F-3).** In the circuit, the number of clocks per item differs by orders of magnitude depending on the workload. What determines it is the depth of the serial dependency of Q. The M side gets faster by placing lanes side by side, but Q is a single chain, and the length of the loop from the previous item's Q to the next Q is the lower bound on the time one item takes.

| | What sits in the Q loop | Per item | Speed on ECP5-85k |
|---|---|---|---|
| zscreen | Subtracting the mean, shift, add (the square is outside the loop) | 1.34 clocks (including the lanes' frame breaks) | 48.9 MHz overall, about 36.5 million items/s |
| tsdetect | σ = var·y, CUSUM and alarm, baseline update, 2 Newton steps (10 products in series) | 11.25 clocks (11 for Q and 1 for the boundary every 4 items. Rebuilding the estimate of y takes 2 clocks each time, up to 2 times per item, so Q is 15 at worst) | 30.1 MHz overall, about 2.7 million items/s |
| topk | None (Q is empty). The M lane inserts in 1 clock | 1.016 clocks (including the 1 for the boundary every 64 items) | 113–118 MHz overall, about 110 million items/s |
| aggregate | None (Q is empty). Reads and writes one row of the M table (EBR, forwarding the row written just before) | 1 clock (no stall at boundaries) | 59.7 MHz overall, about 60 million items/s |

tsdetect is about 1/40 the speed of topk and about 1/14 that of zscreen (with the circuits as of 2026-12-11). This gap comes from tsdetect's definition (2 Newton steps per item, a baseline that stops on alarm), and does not disappear through the language it is written in or circuit tricks ([open.md](open.md) OPEN-6). The only ways to make it faster are to narrow the products inside the loop or to pack the steps tighter; the depth of the loop itself is determined by the workload's definition. Capacity is determined by arithmetic regardless of the workload, but time is determined by the shape of the workload's Q. Even so, since the number of clocks per item has an upper bound (15 at worst for tsdetect), the worst-case time is determined by the item count. Not fast, but predictable.

**No upper limit is placed on R. What determines the number of block RAMs is the row width of the M table (2026-12-11, F-3. [open.md](open.md) OPEN-1).** aggregate's M is 64 rows × 352 bits = 2,816 B, which fits in 2 ECP5 EBRs if counted by capacity. In practice it used 10. One EBR is at most 36 bits wide, and a 64-row table uses only 64 of the 512 rows of depth. So the count was determined by ⌈352 / 36⌉ = 10 (on ECP5, ⌈row width / 36⌉ × ⌈row count / 512⌉ per table). Placing an upper limit on R in bytes does not tell you the number of block RAMs. The framing of 3.1, that capacity planning is done by arithmetic, does not change, but that arithmetic is done not with R's byte count but with the shape of the table (row width and row count) and the shape of the device's block RAM. Devices other than ECP5 have not been measured. Small M that are not tables (zscreen, tsdetect, topk) are placed in registers. Placing a table in registers did not converge in routing at aggregate's size, in 3 attempts that varied the placer and router (this is not a proof that it cannot be done. [open.md](open.md) DESIGN-8 Measurement 18).

## 3.2 Operation set

| Tier | Operations | Frequency | Policy |
|---|---|---|---|
| A — cheap | add, sub, mul, cmp, shift, min, max | Many per element | Unrestricted. Implemented directly in DSP slices or logic |
| B — medium | Type conversion (int ↔ float) | Several per element | Allowed. Consider converting to fixed point; remove if unnecessary |
| C — expensive | exp, log, sqrt, div | **0 times on the per-element path** (decision of OPEN-2) | Not placed on the per-element path (lanes and sequential core). Used only in `view` and `finalize` at epoch boundaries (below). Whatever is needed per element is reduced to moving into `view`, tabulation, or incremental update |

**Decided (OPEN-2, 2026-12-09): No high-cost arithmetic units on the per-element path.**

- Grounds: In the 4 workloads ([open.md](open.md) OPEN-1), all tier C operations appearing in the per-element functions and loops could be eliminated. Division was replaced by `view` (the reciprocal of zscreen's variance) and a constant table (tsdetect's 1/(n+1)), and exp and log appeared nowhere. Square root (tsdetect's `advance`) was replaced by **2 steps of Newton iteration** (multiplication only). With 1 step, verdicts changed near the threshold (2 more detections among 1,077 anomalies built to graze the threshold), but with 2 steps, on data of 9 million items including 737 threshold-grazing anomalies, the verdicts did not differ from the square-root version in a single element ([open.md](open.md) OPEN-2 Measurement log). The 2-step Newton iteration is tsdetect's definition, and the reference implementation and the circuit compute the same iteration.
- **Limitation (do not misread)**: What becomes unnecessary is not the arithmetic units themselves but **arithmetic units running at element rate**. `view` at epoch boundaries still uses square root and division (zscreen does 1 integer square root and 3 divisions per boundary). `finalize` also uses them (aggregate's mean and standard deviation). Since these are per epoch or per run, any of the following suffices: a slow iterative arithmetic unit that does not stall the element stream, idle time of the sequential core, or the host side. In F-3, do not read this as "square root is not needed".
- **Limits of being an approximation**: 2 steps is also an approximation, and if an element within about 1e-3 of σ from the threshold comes right after a large jump in variance, the verdict can flip. All that can be said is that it did not happen in the measured data; it is not a proof. Since tsdetect's definition was placed on the 2-step iteration, the circuit is checked against this iteration, not against the f64 square root.

Design principle — hold scaling constants as reciprocals. Do not divide at run time; precompute the reciprocal and reduce to multiplication. Reciprocals that depend on state (such as the reciprocal of the variance) are computed only once, in `view` at the epoch boundary ([bss.md](bss.md) 2.3). Standardization denominators, normalization coefficients, and decay rates all get this treatment. Decay coefficients such as `1/sqrt(n)` over a monotonically increasing integer counter are also replaced by table lookup or incremental update.

```
// Bad: division per element
x_norm = (x - mean) / std

// Good: take the reciprocal at load time, multiplication only
inv_std = 1.0 / std        // only once, at initialization
x_norm  = (x - mean) * inv_std
```

## 3.3 Input constraints

> **Constraint I-1** The amount of metadata in an input container must be constant relative to the amount of data the container holds.

Inputs that do not satisfy this are rejected at run time. Grounds: if metadata is proportional to data size, `M = D/N + R` breaks (example: the footer of a columnar format grows in proportion to the number of row groups). The constraint is written in the spec in abstract form, and the concrete conditions (example: "one row group per file") are written in each input adapter. Violations are rejected with `Err`.

## 3.4 Execution environment requirements

> **Requirement E-1** The allocator must remove freed bulks from the process's resident set.

This is not essential to the model but a correction to make the model hold on top of a general-purpose allocator. On Linux / glibc it is met by making large blocks always go through mmap with `mallopt(M_MMAP_THRESHOLD, ...)`. In a hardware implementation the requirement disappears (because the storage for bulks is statically allocated).

**How the software meets E-1 (2026-12-12 addendum).** Not with `mallopt`: no code calls it. The CLI's driver (`src/driver.rs`) allocates one bulk buffer and one verdict buffer of the bulk's capacity before the first bulk, and clears and refills them for every bulk, so no bulk is ever freed while the run goes on. Debug builds assert that neither buffer grows past the bulk. The ρ lanes allocate their kernel's spaces once, when the kernel is loaded. What remains per item is the line the text reader reads, a small allocation, not a bulk. So E-1 is met by never freeing a bulk, not by how the allocator returns freed memory; an input path that frees bulks (another adapter, a different driver) would need E-1 again. The memory measurements of [open.md](open.md) Measurement 23 ran on this driver.

## 3.5 Hardware structure

```
Input ──▶ [bulk buffer] ── single port; ownership held by the state machine
              │
     ┌────────┼────────┐
     ▼        ▼        ▼
 [lane 0] [lane 1] … [lane n-1]      run contribute / record / decide in parallel. Read only the View. Each lane holds a partial state of M
     └────────┼────────┘
              ▼
         [merge tree]                composition of M (by associativity)
              ▼
         [sequential core Q]         advance only. The only place that sees the live Q. Small register file
              ▼
         [view]                      at epoch boundaries (after 1, 2, 4, …, E, then every E), computes the View from (M, Q) and distributes it to all lanes
              ▼
          verdict / output
```

- The total amount of storage elements is fixed at synthesis time. There is no way for it to grow at run time.
- Because Q is small, the sequential core fits near the register file. No external memory accesses occur.
- The number of lanes is a performance parameter and does not affect correctness.
- Only the View is delivered to the lanes. Because the View reaches all lanes through wiring or replicated registers, |View| directly affects area and timing. Parts of M not used for verdicts (such as histograms) are not distributed to the lanes.
- If a radiation environment is assumed, small state means that redundancy by replication is cheap.

## 3.6 Numeric representation

**Decided (OPEN-5, 2026-12-09): BPU can handle fixed point, but the bit widths are declared by the workload from the value range of its input and its assumption about σ.**

- This is not a decision of the form "BPU adopts fixed point", because the required bit width depends on the scale of the data and is not a value BPU can decide uniformly.
- Grounds ([open.md](open.md) OPEN-5 Measurement log): Only tsdetect holds floating-point state that determines verdicts, and with all fields in fixed point with 16 fraction bits, verdicts matched exactly over 1 million items. At a scale with the same data multiplied by 100, 12 bits sufficed. What is sensitive to precision is the baseline's mean and variance; CUSUM is fine with 12 bits. zscreen's verdicts are determined by integer paths alone and do not change under any numeric format. topk and aggregate hold only integer state.
- Therefore each workload declares the format of the fields it holds in fixed point (the number of bits in the integer part and the fraction part) as type parameters derived from the input's value range and the σ assumption. The measurements grounding the declaration follow the method of `bench/numerics.rs`.
- The precision of records (the values `record` writes to M) is separate from verdicts and is determined by downstream requirements (chapter 10). To make zscreen's histogram match f64 exactly, 32 bits are needed for the mean, and 24 bits for the variance and its reciprocal.
- The measurement simulates only the rounding on storage and does not include rounding inside operations. When the circuit's arithmetic widths are decided in F-3, this is to be verified by differential testing that includes the inside of operations.
- **The circuit has no floating-point option** (2026-12-10, F-3). In rhoc's circuits, `real` is simulation-only, and synthesizing with yosys needs `--fixed W.F`. So in the parts made into circuits, the bit widths the workload declares become the circuit's widths as they are. A wrong declaration changes verdicts. Making zscreen 32.16 overflowed the integer part and changed the verdicts of 1,243 of 4096 items ([open.md](open.md) DESIGN-8). The current rhoc circuit can have only one width for the whole circuit, not one per space. However, each program can have a different width, and the widths of M's fields are declared in Bluespec registers (the division of work in DESIGN-8).
- **In the circuit, width determines frequency** (2026-12-11, F-3). The ρ circuit builds a product in a single stage, so the speed of a product is determined by the cell width. One zscreen product on ECP5 was 59.1 MHz at 64.16 and 89.9 MHz at 34.0. Declaring the needed width is not only for correctness but also for speed ([open.md](open.md) OPEN-5).
- **zscreen's declaration: σ ≥ 2⁻⁸ (2026-12-11).** This is the first time the σ assumption in OPEN-5's "bit widths are declared by the workload from the input's value range and its assumption about σ" became a number.
  - **Grounds**: The verdict side already makes this assumption. fx has 16 fraction bits (step size 1.5×10⁻⁵), so when σ gets to around 10⁻⁴, the verdict boundary itself becomes coarse. Raising only Q's precision would leave the verdict unable to keep up. The lower bound that had been implicit was made explicit as the grounds for Q's width.
  - **Q's width**: The circuit's Q is fixed point, with 40 fraction bits for the mean and the variance. This is because holding the variance with about 24 significant bits needs about 2·log₂(1/σ) + 24 fraction bits. The integer part is signed 17 bits for the mean (|x| < 2¹⁵, but rounding x to 28 fraction bits can reach exactly 2¹⁵) and 31 bits for the variance (≤ 2³⁰). The update can be written with a shift and 1 multiplication (α = 2⁻⁶).
  - **Measurement** (`bench/qfixed.rs`. It mirrors in Rust the same fixed-point update as the circuit and compares each item's record bin against Rust's f64 Q. Verdicts do not read Q, so they do not change): On data within the declaration (8 million items with σ ≈ 1, 2 million items with σ ≈ 3000, 2 million items with a step between σ of 0.01 and 100), with 36 or more fraction bits, 0 items differed. With 32 bits, 1, 0, and 7 items respectively, all of them items within ±10⁻⁵ of a bin boundary.
  - **At σ smaller than the declaration, record precision drops. Verdicts do not change.** On data with σ ≈ 10⁻⁴ (2 million items), 700,000 records differed with 32 fraction bits, 403 with 40 bits, and 115 with 44 bits. The ones remaining at 40 bits are items near a boundary, and the main cause is that record receives x with 28 fraction bits. How much record precision to require is decided downstream (chapter 10).
  - **What the declaration constrains is the EWMA's σ (2026-12-11).** Even if the σ of the whole input is large, when the same value continues for a long time the EWMA variance drops nearly to 0 and goes outside the declaration. On data that sticks to both ends of the value range for 5,000 items each (300,000 items), 7,831 records differed. The cause was entirely Q's fixed point; the record's integer computation and the circuit's View added 0 differing items. The fixed-point variance stops decreasing where t ≫ 6 in t − (t ≫ 6) becomes 0 (63·2⁻⁴⁰ ≈ 5.7×10⁻¹¹), and diverges from the f64 variance (which falls to around 10⁻¹⁹). Verdicts do not change.
  - **Detecting a broken declaration (undecided, proposal)**: Currently nothing is reported, and record precision drops silently. From the user's side, there is no way to tell why the records are wrong. The proposal is for the View to hold in 1 bit that "σ falls below the declaration", and for record to count in M the number of items recorded under that View. Because it adds into M, it can be counted exactly regardless of the number of lanes, and the CLI or `finalize` can report "N items were recorded with σ smaller than the declaration". In the circuit, one more counting register is added to M (22 bits for a segment of at most 2²¹ items). Alternatively, the CLI could look at each epoch's View and issue a warning, but since the View is a pure function, a separate path would be needed to issue the warning.
  - **Handling a broken declaration (decided, 2026-12-12): do not stop; count and report.** Done as in the proposal above. The reason the handling differs from tsdetect is written under "where the line is drawn" below.
    - **Form**: The View holds `low` (Q's variance is below 2⁻¹⁶ and not 0). Items that record records under that View are counted in M's `low`. Because it adds into M, the count is the same regardless of the number of lanes or how segments are cut. What is counted is "records made outside the declaration", not "records that differed from f64". On data with σ exactly 2⁻⁸ (300,000 items), 236,382 items were counted, but 0 records differed.
    - **The reporting path is M**: The current CLI does not output the histogram (the records), so whoever reads the records reads them from M. Placing the count next to the histogram means it arrives together with the records wherever they go. The CLI's output has not been changed.
    - **Warm-up is counted too**: zscreen has no warm-up exclusion like tsdetect's. The variance at the first boundaries (items 1, 2, 4, …) is small regardless of input, so the few items recorded there are counted too (2 items on the data with a step between σ of 0.01 and 100). This is because those records were also made with a variance smaller than the declaration.
    - **Circuit**: When building the View, the control looks at the 47 bits of Q's variance at 2⁻¹⁶ and above with a NOR and holds the result in a 1-bit register. When combining M, it adds that segment's item count to the count. The View and the lanes (ρ) were not touched. FFs +32 (31 bits of count and 1 bit); not a single clock changed ([open.md](open.md) DESIGN-8 Measurement 22).
    - **Even within the declaration, records very close to a bin boundary can differ**: The lanes receive the mean and x with 28 fraction bits, so when σ is close to 2⁻⁸, an error of about 10⁻⁶ enters z². On constructed data, 1 item, with View variance 1.024 times 2⁻¹⁶ (within the declaration) and z² = 0.99999922 (relative 7.8×10⁻⁷ from the boundary 1), differed without being counted. What `low` reports is records made outside the declaration; it does not report the precision of records very close to a boundary.
- **tsdetect's declaration: σ ≥ 2⁻⁸, 40 fraction bits for Q (2026-12-11).** The same declaration and width as zscreen.
  - **Grounds**: The fraction bits needed for verdicts to match f64 were about 2·log₂(1/σ) + 22 bits ([open.md](open.md) DESIGN-8 Measurement 14). This is nearly the same form as zscreen's Q (about 2·log₂(1/σ) + 24). Since the same formula came out of two workloads, this is read not as a property of the workload but as a general property of holding an EWMA variance in fixed point. The reasoning for Q's width is unified into one: the lower bound on σ and 40 fraction bits.
  - **Measurement**: Threshold-grazing data (2 million items, 392 detections in f64) was shrunk and stretched. At σ ≈ 2.2×10⁻³ (2⁻⁸·⁸), with 40 fraction bits, 0 verdicts differed. The maximum σ error was the same as f64 (9.6×10⁻⁴ to 1.04×10⁻³), inside the derived upper bound 1.07×10⁻³. Newton's error does not come from fixed point. Making the initial estimate a power of 2 built from the variance's bit length did not change convergence either.
  - **The consequence of breaking the declaration is heavier than for zscreen.** In zscreen only records differ and verdicts do not change. tsdetect's verdicts read the alarm that Q produces, so the verdicts themselves change. On data with σ ≈ 1.4×10⁻⁴, at 40 fraction bits, 300 verdicts differed and there were 17 more detections. Even with the same declaration, how heavy breaking it is differs by workload. Users need to know this.
  - **Not yet tested**: The path where the same value continues for a long time and the EWMA variance falls toward 0 (the path that went outside the declaration in zscreen) has not been tested for tsdetect. In the constructed data, the alarm went up in the first segment and never came back down (the same in f64), and baseline updates stop during an alarm, so it never got there. It is known that this is hard to reach, but it cannot be said that no input reaches it. This is an unmeasured range; do not read this as safe.
    - Later (2026-12-12): One of the datasets used in the checks of Measurement 16 (runs, which includes a segment where the same value continues for 2,582 items) did reach this path. Even in f64 the variance falls below 2⁻¹⁶. In the checks before the detection below was added, verdicts matched the model all the way to the end as is. This only means that on this data they matched even outside the declaration. After the detection was added, it stops at the boundary at item 12,192.
  - **Detecting a broken declaration (decided, 2026-12-12): stop and return Err.**
    - **What is observed**: Not the input's σ but the EWMA variance held by Q (as in the zscreen item above, what the declaration constrains is the EWMA variance). When the variance that `advance` reads to produce σ falls below 2⁻¹⁶, Q's `low` is set and never cleared. The first 256 items (the warm-up) are not checked, because the initial variance is close to 0 regardless of the input and no alarm goes up during that time. The View copies `low`, `admits` returns `Breach::Sigma`, and the run stops at that boundary ([bss.md](bss.md) 2.3).
    - **Every verdict output was made within the declaration**: What verdicts read is the alarm frozen at the previous boundary. An alarm made from a variance that fell below appears in the View at the next boundary, and the run stops there. The freeze semantics (DESIGN-3) works structurally here. The mark is never cleared so as not to miss a case where the variance falls below and recovers in the middle of an epoch.
    - **The form of marking and passing through is not adopted**: If downstream does not look at the mark, it would silently use broken verdicts. This is the same reason the form of stopping at the item count limit was chosen.
    - **Circuit**: A NOR checking whether the 47 bits of the variance (31.40) at 2⁻¹⁶ and above are all 0; no comparator, no carry. It is a branch not on the Q loop, so it stays at 11.25 clocks per item (22,500,206 clocks for 2 million items. [open.md](open.md) DESIGN-8 Measurement 19).
    - **The input's σ needs a margin**: With input σ exactly 2⁻⁸, and also at 1.02, 1.05, and 1.1 times, the EWMA variance fluctuated and fell below partway through 1 million items, and the run stopped (5 runs each, all of them; at 1.1 times, at items 956 to 28,540). At 1.2 and 1.5 times, all 5 runs went through to the end. Since what the declaration constrains is the EWMA variance, estimating the input's σ at exactly the declaration is not enough. What was measured is only the single point of 1.2 times at 1 million items. With more items, more margin may be needed.
    - **Margin table (2026-12-12, [open.md](open.md) DESIGN-8 Measurement 20)**: By what multiple of 2⁻⁸ must the input's σ be estimated so that the run does not stop within N items? Normally distributed input was fed to tsdetect's Q (f64), with 400 runs per multiple (seeds 0–399), and the number of runs that stopped by N items was counted.
      - **Assumptions**: α = 1/256 (tsdetect's SPAN). This is part of tsdetect's definition, and the table cannot be used as is for workloads with a different α. The input is normally distributed noise. With heavy-tailed distributions, the variance fluctuates more, and more margin may be needed (not measured).
      - **0 means "did not fall below in the 400 runs measured".** It depends on the realization of the random numbers, so even at the same multiple, a run with a different seed may stop.

      | Input σ / 2⁻⁸ | Probability of stopping right after warm-up (formula) | 10,000 items | 1 million items | 10 million items | 100 million items |
      |---|---|---|---|---|---|
      | 1.00 | 0.53 | 400 | 400 | 400 | 400 |
      | 1.05 | 0.16 | 400 | 400 | 400 | 400 |
      | 1.10 | 0.022 | 142 | 400 | 400 | 400 |
      | 1.15 | 1.6×10⁻³ | 4 | 139 | 392 | 400 |
      | 1.20 | 7.0×10⁻⁵ | 0 | 0 | 6 | 25 |
      | 1.25 | 2.0×10⁻⁶ | 0 | 0 | 0 | 1 |
      | 1.30 | 4.0×10⁻⁸ | 0 | 0 | 0 | 0 |
      | 1.40 | 7.9×10⁻¹² | 0 | 0 | 0 | 0 |
      | 1.50 | 8.9×10⁻¹⁶ | 0 | 0 | 0 | 0 |

      (Each cell is the number of runs out of 400 that stopped by N items)
      - **There are two ways to stop.** The single check right after warm-up, and the per-item checks after that. The variance right after warm-up is an ordinary variance over 256 items, with a large relative fluctuation of √(2/255) ≈ 0.089, so as a single check this is where stopping is most likely. The EWMA variance after that holds roughly (2−α)/α ≈ 511 items' worth, so its fluctuation is small, √α = 1/16 ≈ 0.0625. On the other hand, it is checked every item, so the probability of stopping accumulates with the item count. At σ 1.1 times, about 2% stop right after warm-up, but by 100,000 items, 393 of 400 runs had stopped.
      - **How to read it**: If running up to 100 million items, the smallest multiple at which not a single run stopped within what was measured is 1.3 times. At 1.25 times, 1 run stopped within 100 million items (at item 89,762,091. Neither at warm-up nor from an alarm: the input was skewed near the mean for about 200 items, and the variance dropped to 0.64 times its mean). It has not been shown that 1.3 times does not stop.
      - **Formula**: From the probability P0 of stopping right after warm-up and the rate r per item of first falling below thereafter, P(stop by N items) ≈ 1 − (1 − P0)·exp(−r·(N − 256)) (`bench/sigmargin.rs`). r is derived from the stationary distribution of the variance (saddle-point approximation) and the mean time until first falling below for a diffusion that has it as its stationary distribution. Compared with the measurements, the formula came out on the more-likely-to-stop side, by 1.27 times at 1.10 times, 1.34 times at 1.15 times, and 1.7 times at 1.20 times. The ratio varies with the multiple, and the 1 run at 1.25 times would happen only about 2% of the time according to the formula. **Because the ratio is not constant, the formula must not be extended outside the table (to larger item counts or multiples).** The table's cells are filled by measurement; the formula is an aid that gives the same order of magnitude as the measurements in the range 1.05 to 1.20 times.
    - **The stopping boundary can differ between the model and f64**: The two variances were up to 2.5×10⁻¹⁰ apart near the edge of the declaration. If the variance enters within that width, the stopping boundary can shift. In the 44 measured datasets, the closest the f64 variance came to 2⁻¹⁶ was 1.1×10⁻⁹; it did not enter that width, and the stopping boundaries all matched. This is not a proof that they do not differ.
    - **Not added to zscreen**: In zscreen verdicts do not change; only record precision drops. Moreover, it goes outside the declaration on ordinary, plausible inputs, such as data sticking to the ends of the value range. Stopping would produce runs that "stop even though the verdicts are correct". This will be decided separately, together with who guarantees record precision (the agreement with downstream in chapter 10) (the zscreen proposal above remains undecided).
      - Later (2026-12-12): It was decided not to stop, but to count in M the number of records made outside the declaration and report it (the zscreen item above).
    - **Software R**: Q stays at 56 B (the bool goes into padding), the View went from 2 → 3 B, and R went from 106 → 107 B.
    - **The carry-over of precision lost during warm-up** is bounded only empirically (as stated at the top of `tsdetect.rs`). This detection makes it neither worse nor better.
- **Where the line is drawn when a declaration is broken (decided, 2026-12-12): if verdicts break, stop. If only record precision drops, do not stop; report.**
  - tsdetect stops when the σ declaration is broken; zscreen does not. The handling differs under the same declaration because what breaks is different.
  - tsdetect's verdicts read the alarm that Q produces, so breaking the declaration can change the verdicts themselves. If marked and passed through, downstream would silently use broken verdicts whenever it did not look at the mark. So it stops (the same reason as stopping at the item count limit).
  - zscreen's verdicts read only the bounds built from M and do not change when the declaration is broken. Only record precision drops. Moreover, it goes outside the declaration on ordinary, plausible inputs, such as input sticking to the ends of the value range. Stopping would produce runs that stop even though they could output correct verdicts. So instead of stopping, the number of records made outside the declaration is counted in M. By looking at that count, downstream can tell how many of the records were made outside the declaration.
  - Both satisfy "do not pass silently". The difference is whether to stop or to report.
- **zscreen's declaration: item count n ≤ EXACT_MAX_N = 1,518,500,249 (2026-12-11).** In the same way that a workload declares its value range and σ, it also declares an upper limit on the item count. The limit differs per workload and is not a BPU-wide value.
  - **Grounds for the value**: It is the largest item count for which the bounds lo and hi can be computed exactly in i128 (T = 16·(n·SS − S²) ≤ n²·2⁶⁶ fits in i128). The circuit computes the same formula at the same width (`hw/bsv/ZScreenView.bsv`).
  - **When exceeded**: The View built at a boundary where n exceeds the limit has `over` and does not admit elements ([bss.md](bss.md) 2.3 `admits`). The run stops at that boundary with an error. All verdicts and M output before that remain correct. Since n is the item count of the whole stream, there is only one boundary where it is exceeded. It does not break partway; it stops accepting from a certain point onward.
  - **The software stops at the same place too.** The earlier Rust approximated the bounds in f64 beyond the limit and continued. That was removed. Keeping it would split the meaning of the software and the circuit beyond the limit, and an exception would have to be written into F-3's check conditions.
  - **The form of continuing to use the last bounds is not adopted.** Verdicts would keep coming out, but their meaning would silently drift. It is the same form as records silently going wrong when the σ declaration is broken, and downstream cannot tell the cause.
  - **The form of widening the limit (for example, computing exactly up to 2⁴⁰) is not adopted either.** It only pushes the edge back; the limit itself remains. Moreover, it would mean writing integer arithmetic beyond i128 by hand in Rust, making the software implementation heavier. The reason to draw the line beyond the range that can be written naturally in a 64-bit environment is weak.
  - **The limit is low.** If the circuit does 1 item per clock at 62 MHz, it is reached in about 25 seconds. If that is not enough, it is better to consider a design that folds n on zscreen's side (such as folding n every epoch). That is a change to zscreen's meaning, so it will be decided when it becomes necessary.
- **tsdetect's declaration: item count n ≤ MAX_N = 2³¹ − 1 − E = 2,147,483,643 (2026-12-11).** As with zscreen, the workload declares an upper limit on the item count. The value differs per workload (about 1.5 billion for zscreen, about 2.1 billion for tsdetect), but the form is the same.
  - **Grounds for the value**: The circuit holds M's item count, sum, and count of items during alarm in widths that fit n < 2³¹ (31, 63, 93 bits). The run stops at the first boundary past the limit, so n at that time is at most the limit + E. 2³¹ − 1 − E was chosen as the largest value for which that fits in 31 bits.
  - **When exceeded**: Same as zscreen. The View built at a boundary past the limit has `over` and does not admit elements. Both the software and the circuit stop there. Verdicts and M before that remain. Previously, Rust's tsdetect had no limit, and only the circuit had one. Beyond the limit, the software and the circuit would differ in meaning and an exception would have to be written into F-3's check, so they were aligned.
  - **The View now reads M's item count**: `admits` looks only at the View, so having exceeded the limit is held in the View. For this reason, tsdetect's View reads only the item count from M (1 comparison). In the circuit, n at a boundary equals the count of items fed in that the control itself counts, so there is no need to drain the lanes at the boundary, and the lightness of the boundary (1 clock every 4 items) does not change. The View went from 1 → 2 bytes, and the software R went from 105 → 106 B.
- **Checkpoints when declaring widths (2026-12-11)**: The ends of a value range can land exactly on a power of 2. Signed n bits represent [−2ⁿ⁻¹, 2ⁿ⁻¹) and unsigned n bits [0, 2ⁿ), so if an end reaches exactly a power of 2, you are 1 bit short. Overflow produces no error; it silently wraps around, so the build does not catch it. It happened 3 times in F-3.
  - View's lo and hi: the sentinel NO_BOUND = 2⁴⁰ did not fit in `Int#(41)`, hi wrapped around to −2⁴⁰, and every item passed (caught by tests. [open.md](open.md) DESIGN-8).
  - Q's mean: the input is the half-open interval |x| < 2¹⁵, but rounding x to 28 fraction bits gives exactly 2¹⁵. On data sticking to the ends of the value range, the mean actually reached 2¹⁵ (DESIGN-8 Measurement 10).
  - View's 1/var scale: for the variance's maximum 2⁷¹ − 1, the e with 2ᵉ ≥ V is 72, and since 2⁷² was being built in 72 bits, it wrapped around to 0 and the loop never terminated (caught by edge tests. DESIGN-8 Measurement 11).
  - When declaring widths, count the end values as a closed interval. Include where rounding lands, sentinels, and where saturation lands. Then test with data sticking to the ends, and record the maximum value actually used (Q's variance reached 99.995% of 31.40).

## 3.7 Bulk size

**Decided (OPEN-3, 2026-12-10): when the ρ lane is used, the bulk size is a multiple of the kernel's row count. The default 4096 is set to match the current kernel's row count; if the row count changes, the default changes to match.** The user can override it with `--bulk`.

- Bulk size does not affect correctness (verified by tests). The only thing that reaches the computation is where segments are cut, and the segment length is about min(bulk, E).
- This condition does not concern the Rust lane. Throughput plateaus at 16–64 for all 4 workloads, and 4096 is within that range (except for topk's 10%).
- The ρ kernel always computes the declared row count in one call and fills the leftover rows with the identity element. For zscreen, bulk 1024 took about 1.7× the time, and multiples of 4096 were on par with the Rust lane. The 1.7× is a number specific to zscreen's kernel, determined by the ratio of the part proportional to the row count (for zscreen, the comparison grid is about 60%) to the fixed cost of a call.
- When built with the `rho` feature, `src/main.rs` checks at compile time that the default is a multiple of the kernel row count.
- The supporting numbers are in [open.md](open.md) OPEN-3.

## 4. Invariants and enforcement

The target is the level of "break it and the build fails".

| ID | Invariant | Enforcement |
|---|---|---|
| INV-1 | The size of the state S (M, Q, View) is a constant independent of the input | Define the state types as value types (types that cannot hold heap references), structurally excluding types that allocate dynamically. Place a compile-time assertion on the size alongside, so growth from added fields fails the build |
| INV-2 | The metadata volume of the input container is constant relative to the data volume | Checked by the input adapter at open time; violations are rejected with `Err` |
| INV-3 | Only one bulk is alive at a time | Software: single ownership. Hardware: formally verify that two buffer-valid signals are never asserted at the same time |
| INV-4 | Updates to M are associative and have an identity element | Contributions to M are possible only through the `contribute` / `merge` signatures, and property tests check associativity and the identity element. The identity element is actually used when a lane implementation fills a partial segment with a mask. A differential test checks that changing the contents of the filled rows does not change the result (checking associativity alone cannot catch errors in handling the identity element). For the absorption of one element, `absorb` (m ← merge(m, merge(contribute, record))), that expression is the definition and the default implementation. Workloads with a large M may override it with an implementation that produces the same value more cheaply (aggregate updates only 1 key), but debug builds compare against the defining expression every time and fail on a mismatch |
| INV-5 | There is no path that reads M and writes Q | (1) Neither M nor View appears among the arguments of `advance : Q -> Item -> Q`, so no path by which the function that produces Q reads M exists in the types. (2) The arguments of the per-element functions (`contribute` / `record` / `decide`) are only `&View` and Item; they have no type that touches the live Q. The error of progressive validation reading "a Q that includes the element's own contribution" is excluded by signatures, not by ordering discipline. (3) `advance` requires as an argument a value `StepToken` that cannot be constructed outside the crate. Only the one-element function `Engine::step` can make the token, so a driver or lane implementation cannot call `advance` directly to skip an element, advance twice, reorder arrivals, or freeze the View anywhere other than at a boundary. The Q chain and the positions of epoch boundaries are enclosed and fixed inside `step` ([bss.md](bss.md) 2.3) |
| INV-6 | No high-cost operations on the per-element path (the OPEN-2 decision; in v0.1, "no more than 1 per element") | In software, a counting test (`tests/inv6.rs`): it scans the source of each workload's per-element functions (`contribute` / `record` / `decide` / `advance` / `merge`, and functions in the same file called from them) and of the ρ kernels, and the test fails if there is a division, square root, exponential, logarithm, or similar. Exceptions are enumerated by hand (currently empty; all 4 have no high-cost operations on the per-element path), and the test also fails if an enumerated exception disappears from the source. It is a scan of the source, not a proof. In hardware, it is ensured by the count of the corresponding operators in the synthesis report (0 on the per-element path). Operations in `view` and `finalize` are out of scope |

**Where `StepToken` is made (2026-12-12 addendum to INV-5 (3)).** The row above says that only `Engine::step` can make the token. In the code three places make it: `Engine::step`, `Engine::run` (a segment at a time, the same chain as `step` on each item; the tests hold it to that), and the public function `chain_q` (`src/lib.rs`), which returns the Q that `advance` makes from a given Q over a given list of items. `chain_q` lets a caller advance a Q of its own over any items in any order, so the sentence "a driver cannot call `advance` to skip an element, advance twice or reorder arrivals" holds for the Q an `Engine` holds, not for every Q. An `Engine`'s Q, its view and its boundary positions are private fields, and only `step` and `run` change them. `chain_q` is used by the measurements in `bench/` and by the tests, as the reference chain to compare against. The code is unchanged; whether to narrow `chain_q` (for example out of the public API) is not decided.

Transition to static guarantees: INV-3 is a run-time check in software but becomes a structural fact in hardware. The more static the assertions become, the more important a mechanism that detects changes removing them becomes. A mechanism that checks whether pairs of invariant-stating comments and code have been altered is placed on the design-review side.

## 5. Verification

### 5.1 Software side

| Item | Method |
|---|---|
| Fixed state size (R is respected) | Compile-time assertion. Written as a general formula derived from the type parameters, with concrete numbers isolated in regression tests for each instantiation. In hardware, the storage element count in the synthesis report (5.2) carries over the same claim |
| Memory flatness (resident volume not proportional to data volume) | Scale the input 1x / 10x / 100x and read the peak resident volume reported by the kernel. Flat and proportional can be distinguished only under conditions where the total data volume exceeds the peak resident volume by an order of magnitude or more. Define this ratio as a constant, and make tests on inputs that do not satisfy it fail |
| Bulk-size independence | Property test sweeping the bulk size over a wide range |
| Lane-count independence | Fix E, distribute the elements within an epoch to random lanes, compute `contribute` / `record` / `decide` from the View, and combine the partial Ms with a random tree. Confirm that the verdicts, M, and Q match sequential execution |
| Associativity | Property test on M. Combine over random partitions and confirm the result matches sequential execution |
| Identity padding | Pad a lane implementation's segment with the identity element (rows with mask 0), and confirm that M and the verdicts do not change even when the contents of the padded rows are varied across the full value range of the input |
| Upper limit on segment exactness | Make the upper limit on the number of rows a lane implementation receives at once (for ρ, determined by the range in which f64 can hold integers exactly) a named constant; test that it is exact at exactly the limit and that the condition breaks beyond it; fail the build if the declared value exceeds the limit |
| Contracts | Formally prove absence of overflow in state updates, array bounds, and pre- and postconditions. Limited to INV-1 and M updates |

The first two rows of the table (fixed state size and memory flatness) are separate claims and cannot substitute for each other. The scale test can say only "it is flat", not "R is respected". This is because most of the peak resident volume is the process's baseline (runtime libraries, stack, I/O buffers), and R (a few hundred bytes) is buried in its error. The guarantee that R is respected is carried by the compile-time assertion in software and by the storage element count in the synthesis report in hardware. This is why 5.4 says the scale test disappears in hardware (if the storage element count is fixed, flatness becomes a structural fact).

### 5.2 Hardware side

| Item | Method |
|---|---|
| Total storage elements | Extract the FF and BRAM bit counts from the synthesis report and check them against the hardware R (3.1) (a stronger guarantee than the software measurement). Synthesize without flattening modules, and count stateful modules and paths (pipelines, FIFOs) separately. Record paths in a separate column and show that they are not proportional to the item count streamed. In zscreen's M lane, the FFs of the stateful modules were, at a 64-row frame, 1,332 bits = M 1,026 + View 218 + control 88, matching the declared widths (the 2026-12-11 version). The path storage elements do not change when the item count streamed is varied from 1,000 to 1,000,000 items ([open.md](open.md) DESIGN-8) |
| Maximum buffer occupancy | During simulation, track bulk buffer usage every cycle and take the maximum |
| External memory traffic | Measure the total and confirm that the D/N term scales with N. A separate axis from the resident volume |
| Single ownership | Confirm by bounded model checking that two buffer-valid signals are never asserted at the same time |

### 5.3 Differential testing

The M side (`contribute` / `record` / `decide`) is written twice. The Rust lane implementation (`RustLanes`) is the reference, and the ρ kernel's lane implementation is checked against it bit for bit on all test vectors (both per segment and for the whole engine). The ρ kernel reads the View frozen per segment and returns a partial M and verdicts. `merge` across bulks and segments, `advance`, and `view` are done by Rust.

The CPU implementation generated from ρ is the golden model, and the RTL output is checked against it on all test vectors. Bluespec's BDPI mechanism lets code with a C ABI be called from inside the circuit, so reference values can be obtained during simulation.

For the Q side (`advance`), the Rust implementation is the golden model, and the Bluespec implementation is checked against it on all test vectors. The Rust implementation is exposed through a C ABI and called from inside the circuit via the same BDPI path. This differential test directly serves as the check for writing Q twice.

### 5.4 Scaffolding that disappears when ported

| Software side | Treatment in hardware |
|---|---|
| 1x / 10x / 100x scale tests | Disappear |
| Lower bound on the ratio of data volume to resident volume | Disappears |
| Tolerance band for measurement error | Disappears |
| Requirements on the allocator (E-1) | Disappear |
| Property tests for associativity | Remain |
| Differential tests | Remain (and become central) |
| Single-ownership checks | Remain in a different form (from run-time checks to formal verification) |

## 7. Language structure and development environment

| Language | Role | Reason |
|---|---|---|
| ρ | The core. Source of the M side (`contribute` / `record` / `decide`). Written as a kernel for one segment | Compiles from a single source to CPU and FPGA. Array shapes appear in the types, so if state is written with fixed lengths only, no heap appears. Numbers are f64 only, so M's integer sums are kept within f64's exact range by splitting into 16-bit pieces, and Rust widens them to i128 and combines them (DESIGN-5). This split fits the input width of multipliers and maps directly onto the multiplier allocation in F-3. The input width differs by device (ECP5's sysDSP is 18×18, Xilinx 7-series DSP48E1 is 25×18, UltraScale's DSP48E2 is 27×18; all are datasheet nominal values). A 16-bit split that fits in signed 18 bits fits all of them |
| Bluespec | RTL. Hardware implementation and control of the Q side (`advance`) | The control side that ρ's datapath does not handle (branches, state machines). Bluesim generates a native simulator directly. BDPI lets C ABI code be called from inside the circuit |
| SPARK Ada or Z3 | Proofs | SPARK for code contracts; SMT for equivalence of RTL and the reference implementation or bit-level properties. **Limited to INV-1 and M updates** |
| Rust | CLI, input adapters, software implementation of the Q side (`advance`), fixing the order in `step` | What ρ does not reach. Also where heap exclusion by value types is needed. Rust's `advance` doubles as the golden model for Bluespec's `advance` |
| Python | Local | Tests, property tests, extracting storage element counts from synthesis reports and checking them |

M / Q assignment (the DESIGN-2 decision): M = datapath = ρ, Q = control = Rust (software) and Bluespec (RTL). This maps directly onto the division of labor in which the development shell (`shell.nix`) places Bluespec as "the control side that ρ's datapath does not handle". Q ends up written twice, but Q is small, and since the Rust side is the golden model for the Bluespec side, the differential test of 5.3 directly works as the consistency check of the dual implementation. The contract of `advance` is placed in a language-independent form in [bss.md](bss.md) 2.3, and if ρ gains sequential syntax (OPEN-6), migration is possible by swapping the backend.

**To decide in F-3: the division between ρ and Bluespec (outlook as of 2026-12-10, not measured).** In rhoc 1.6.0, walk (`⍀`) and grade (`⍋` `⍒`) gained circuit support, and in 1.7.0 the all-pairs table also went into circuits. As a result, both M and Q can now be emitted as circuits from ρ. In that case, Bluespec's role narrows to the following 2.

1. **Parts that ρ does not emit.** Bulk intake, epoch boundary control, distribution to lanes, and assembly of the merge tree. These are control, not computation, and are outside ρ's scope.
2. **Parts where the circuit ρ emits is too slow.** The circuit grade does 1 comparison per clock, and ranking a row of length n takes around n² clocks. If topk is put into a circuit, writing it in Bluespec as a tree of comparators is likely faster (conjecture).

The quality of the circuits ρ emits has not been measured yet. In F-3, first synthesize a circuit ρ emits once, look at the storage element count and clock count, and then decide. If ρ's output suffices, Bluespec handles only control. If not, the M lane is also rewritten in Bluespec, and ρ becomes the golden model.

The same structure exists on the Q side. As written in OPEN-6, the remaining question is "whether to write BPU's Q with walk", and the deciding factor there is also speed (the circuit walk takes 1 round per item). The DESIGN-2 assignment above is the state of the implementation as of F-2 and may change depending on the outcome of this decision.

Development shell: use this repository's nix development shell (`shell.nix` / `flake.nix`). It is a general-purpose development environment, not specific to BPU, and needed tools are added here. ρ is an artifact of a separate repository, so pull it in as a flake input or put it on PATH.

Not adopted: Coq / Lean (SPARK and bounded model checking reach far enough), specification in BQN (the reference implementation is small enough), Fortran numeric kernels (high-cost operations are limited to 1 per element), Chisel (goes through the JVM and FIRRTL).

## 9. Identifiers

### 9.1 Wordmark

Monospaced typeface, uppercase `BPU`, wide letter spacing, expansion `BOUNDED PROCESSING UNIT` (small size, wide letter spacing), single color (inherits the foreground color). No graphic mark.

### 9.2 CLI banner

Printed at start and at completion, as a pair in the same frame.

```
At start                        At end
·─·─·─▶┤ BPU ├▶─·              ·─·─·─▶┤ BPU ├▶─·
       └─────┘                        └─────┘
       carry  <R> B                   in     <count>
       epoch  <E> rows                pass   <count>
       bulk   <n> rows                peak   <bytes> B
```

`epoch` is a parameter that appears in the semantics ([bss.md](bss.md) 2.3), so it is shown at start as a value that can change the result for the same input. `bulk` is a performance parameter and does not change the result.

Output conditions:

- **Output goes to standard error. Standard output is for data only; neither the banner nor the summary is written there.** The only things written to standard output are the passing data (elements with a Pass verdict) and the report that `finalize` writes at the end of the stream (for aggregate-only workloads, this is the entire output).
- The banner is printed only when standard output is a terminal (the destination is stderr, but the decision is made by whether stdout is a terminal). When stdout is a pipe or redirect, someone else is reading the passing data, so no frame is printed.
- With `--quiet`, and in non-interactive runs (when stdout is not a terminal), the frame is suppressed and the one-line form is printed to stderr.
- If `NO_COLOR` is set, the uncolored monochrome version is used.

Character set: the box-drawing characters and arrows have East Asian Width Ambiguous and are 1 or 2 columns depending on the locale. Therefore there are 2 variants.

```
Unicode version (UTF-8 and a terminal where the width works)
·─·─·─▶┤ BPU ├▶─·
       └─────┘

ASCII version (fallback)
.-.-.->| BPU |>-.
       +-----+
```

The decision is made by whether `LANG` / `LC_ALL` contains UTF-8 and whether `TERM` is not `dumb`.

Source of the numbers: the state size shown in the banner is not a fixed string; it is **generated from INV-1's compile-time constant**. Digit grouping is right-aligned at a fixed width.

| Theme | Use |
|---|---|
| Monochrome | Default. Frame dimmed, only `BPU` in bold. Also used under `NO_COLOR` |
| Phosphor green | Selected with `--theme`. Matches the family when placed alongside ρ and COBOL Neo |
| Amber | Selected with `--theme`. For financial contexts |
| One-line form | `--quiet`, CI, log output |

## 10. Positioning

BPU is not a competitor to GPUs / TPUs but **a filter that stands in front of them**. What to claim is not speed but predictability and reduction.

Being a front-end filter has one more structural consequence. **The precision of the front end is decided by the downstream.** How far what BPU outputs (verdicts, and the records that `record` / `finalize` write) may deviate from the sequential semantics or the f64 results is determined by the properties of the downstream that receives it, and cannot be decided by BPU alone. In F-2 this appeared in two places, and in F-3 a third appeared.

- **Deviation of verdicts (epoch length E)**: raising E makes the verdicts deviate from E=1 (the sequential semantics). How much deviation is acceptable is determined by downstream properties: how many extra candidates it can accept and how many misses it can tolerate. topk's "less than 10% extra" is a placeholder value without grounds and remains undecided until the downstream decides ([open.md](open.md) OPEN-7).
- **Deviation of records (numeric representation)**: zscreen's verdicts do not depend on the numeric format, but in the histogram, elements near a boundary move to the adjacent bin depending on the storage precision. How closely to match (whether to pay 32 bits for the mean) is determined by how the downstream uses the histogram (3.6, OPEN-5).

- **Data outside the declaration (lower bound on σ)**: zscreen declares σ ≥ 2⁻⁸ (3.6). For data with smaller σ, the fixed-point step size of Q and record becomes coarse relative to σ, and records deviate near boundaries. The verdicts are determined only by M's integer bounds, so they do not change. On data with σ ≈ 10⁻⁴, with 40 fraction bits for Q, 403 of 2,000,000 records deviated. How far records outside the declaration are acceptable is also decided by the downstream. This is an example that appeared in F-3.

Therefore each workload's E and record precision are determined with the agreement with the downstream (the declaration of tolerance) as input. What the BPU spec defines extends only to the form for declaring tolerance and the method for measuring whether it is met (the measurements in `bench/`).

| | GPU / TPU | BPU |
|---|---|---|
| Optimization target | Compute throughput | Reducing the volume of data fed in |
| Direction of resources | Add more | Do not add (fix the state) |
| Nature of performance | Depends on input size and memory bandwidth | Worst-case execution time and memory volume are fixed in advance |
| Claim | Fast | Predictable |
| Cost structure | Grows in proportion to data volume | Independent of data volume |

## 11. Application areas

Common condition: "data flows in without end, yet the amount that can be held is finite".

| Area | Use | Why BPU helps |
|---|---|---|
| Satellites (strongest candidate) | On-orbit data selection | Memory, power, and downlink bandwidth are constrained. The ban on dynamic allocation after initialization fits directly. Small state makes multiplexed redundancy cheap |
| Finance | Computing risk metrics over trade and order-book streams, detecting anomalous orders | The property that worst-case execution time is fixed in advance applies directly |
| Telecommunications | Flow analysis, extracting anomalous flows | Meshes with the property of compiling from ρ to FPGA |
| Manufacturing | Anomaly detection on sensor streams | Passes directly under industrial standards that forbid dynamic allocation |
| Observational data | Front-end filters for astronomy and particle physics experiments | Requires the decision to discard the instant data leaves the instrument |

## 12. Development roadmap

The ordering principle is "software first, hardware after".

| Phase | Content | Completion condition |
|---|---|---|
| F-0 | Documenting the spec | This document is placed in `spec/` |
| F-1 | Defining the ρ subset and the software implementation | The bounded-state constraint can be expressed in ρ's types. INV-1 is enforced at compile time. The CLI works. **At this point it already stands as a product** |
| F-2 | Implementing and measuring the 4 workloads | OPEN-1–5 are all decided and recorded in `bpu.md` with the supporting numbers |
| F-3 | RTL implementation and differential verification | The circuit (ρ's output combined with Bluespec's control) matches the software implementation on all test vectors. The storage element count in the synthesis report matches the hardware R (3.1). Path storage elements (pipelines, FIFOs) are recorded in a separate column and shown not to be proportional to the item count streamed |
| F-4 | FPGA demonstration | On real hardware, the reduction rate ("by what fraction the front end narrowed it") and the throughput come out as numbers |
| F-5 | PCIe card | Prototype on an MPW shuttle ride-share |
| F-6 | ASIC / chiplet | Only once sales prospects are established in numbers |

**End of F-2 (2026-12-10).** The completion condition (OPEN-1–5 all decided) was closed without being met. This is because the condition included items that could not be decided without information from F-3.

| Item | Status at the end of F-2 |
|---|---|
| OPEN-1 Upper limit on R | **Carry over to F-3.** The maximum R is set by a placeholder value decided by the use (aggregate's KEYS = 64). The criterion, too — what fits in 1 block RAM — needs synthesis results |
| OPEN-2 Range of operations | Decided (3.2) |
| OPEN-3 Bulk size | Decided (3.7) |
| OPEN-4 Lane count | **Measurement in software is complete. The count is decided in F-3.** Because it is determined within area and clock frequency constraints. (2026-12-12 addendum: not decided in F-3 either; carried over to F-4, see the end of F-3 below) |
| OPEN-5 Numeric representation | Decided (3.6) |
| OPEN-6 Expressiveness of Q | Carry over. Only 2 workloads have a Q. Since ρ added walk, the question became "whether to write Q with walk" (Section 7) |
| OPEN-7 Epoch length | Rewritten as a criterion based on tolerance. Each workload's E is provisional. topk's 10% remains a placeholder value without grounds |

F-3 starts by synthesizing a circuit ρ emits once and looking at the storage element count and clock count (Section 7).

**The first target of F-3 is ECP5 (2026-12-10).** Synthesis (yosys), place and route (nextpnr), the device database and bitstream (trellis), and programming (openFPGALoader) all go through with open tools, and they are in the development shell (`shell.nix`, pinned by the flake). Anyone who runs it gets the same result. The claim "the synthesis report shows that the state does not grow" is stronger when anyone can reproduce that synthesis. In a flow that needs Vivado, the reproducibility of verification is bound by the tool's license. F-3's completion condition is storage element count and clock count, not absolute performance, so if ECP5 produces the numbers, the condition can be met. For Xilinx, resource counts can be compared with `synth_xilinx` in the same shell. When frequency is needed, `nextpnr-xilinx` will be considered.

**Where F-3 stands and what remains (2026-12-11).** F-3 is not finished. The completion condition "the circuit matches the software implementation on all test vectors" is not yet met.

- **Reached**: demonstrated on zscreen that when the M lane is built with ρ and Bluespec, the storage elements match the declaration and are not proportional to the item count streamed ([open.md](open.md) DESIGN-8).
  - ρ handles the computation for 1 item (decide, contribute, record), and Bluespec handles the FIFOs and backpressure, frame assembly, M's registers, and output.
  - The FFs of the stateful modules matched the declared widths of M and View bit for bit (at 64 rows, 1,332 = M 1,026 + View 218 + control 88). Changing the row count to 32, 64, 128 changes only the width of the counter that counts rows.
  - Streaming from 1,000 to 1,000,000 items, the items a lane holds at once stay at a maximum of 74. The clock count is linear in the item count (about 1.2 per item).
  - Went through place and route on ECP5-85k (pins 42%, FF 7%, logic 10%, multipliers 14%, 62.3 MHz; after narrowing widths per program and putting at most one heavy operation per line).
- **Remaining (zscreen end to end)**: take one workload through end to end, then spread to the remaining workloads. Spreading horizontally first and then going through vertically would mean hitting the same problems in several workloads.
  1. **View**: per-epoch bounds lo and hi (integer square root and division of i128), 1/var, and the scale k. **Became a circuit on its own (2026-12-11).** Since it runs once per epoch, it was written in a sequential form that advances 1 bit per clock (`hw/bsv/ZScreenView.bsv`, 192 clocks). The bounds matched Rust's `exact_bounds`, and 1/var and k matched a copy written with the same integer expressions as the circuit (`view_circuit` in `bench/qfixed.rs`), bit for bit at 4,367 places. With the circuit's 1/var (truncated to 28 fraction bits), the record deviation is no different from that with f64 1/var. On ECP5-85k it was 47.6 MHz on its own, and fixing the extraction of square-root digits and the cleanup after division brought it to 66.4 MHz (193 clocks). The upper limit on the item count n ≤ EXACT_MAX_N (about 1.5 billion items) is zscreen's declaration; a View at a boundary beyond it accepts no elements, and both software and circuit stop there (3.6; [open.md](open.md) DESIGN-8 Measurement 11). Rust's `view` now computes k (2026-12-11). The record expression is also the same as the circuit's, (d·2⁻ᵏ)²·(1/var·4ᵏ), including the truncation of d. Tests verified that the CLI output is unchanged byte for byte on 6 datasets and 2 lanes, and that no bin moves ([open.md](open.md) DESIGN-8).
  2. **Q**: the EWMA update (`advance`). **Became a circuit on its own (2026-12-11).** Written with Bluespec registers and rules (`hw/bsv/ZScreenQ.bsv`; per the DESIGN-2 assignment, Q is Bluespec; no comparison was made with the proposal of writing it with walk; OPEN-6). With 40 fraction bits (3.6), the mean is 17.40 (because rounding x to 28 fraction bits reaches exactly 2¹⁵) and the variance is 31.40. It matched the Rust fixed-point copy (`bench/qfixed.rs`) bit for bit at 2,022 places across 4 datasets. This includes the edges of the input value range (data where the mean reaches 2¹⁵ and the variance uses up to 99.995% of 31.40). There are 255 FFs, matching the declared widths (Q 129 bits, squaring pipeline 126 bits). 1 item per clock. On ECP5-85k it is 54.6 MHz on its own, and the slowest path is the 57×57 square built in one stage. It is not yet connected to the lane ([open.md](open.md) DESIGN-8 Measurement 10).
  3. **Epoch control**: **Became a circuit (2026-12-11).** `hw/bsv/ZScreen.bsv` connects the lane, Q, and View, and holds the whole stream's M (1,245 bits) in registers. At each boundary 1, 2, 4, …, E, it empties the lane and merges M, builds the View once Q is empty, and starts the next epoch. It stops at a boundary beyond the upper limit. One boundary takes about 280 clocks ([open.md](open.md) DESIGN-7, DESIGN-8 Measurement 12).
  4. **Differential test against Rust** (5.3): **The connected whole matched (2026-12-11).** There are 2 counterparts for the check, and which software implementation it matched is written separately.
     - **zscreen itself (`src/workloads/zscreen.rs`, f64 Q and View)**: the verdicts and the parts of M other than the histogram (n, S, SS, min, max) do not read Q. The circuit's verdicts and M match zscreen itself item by item and bit for bit, via the circuit model (below) (`tests/circuit.rs`, `bench/zcircuit.rs`).
     - **The circuit model (`src/workloads/zscreen_circuit.rs`)**: a BSS program in its own right, writing Q (40 fraction bits), View (integer 1/var), and the lane's records (28 fraction bits, floor of the product) with the same integer expressions as the circuit. The histogram and Q match this model bit for bit, not zscreen itself. The histogram deviation between the model and zscreen itself is 0 items on data within the declaration and arises outside the declaration (3.6).
     - On 9 datasets (18.4 million items in total), a build with E = 64, and a build with the upper limit lowered to 1,000 items, the verdicts, M, and Q all matched.
     - **Relation to F-3's completion condition (decided, 2026-12-11): read zscreen as having met it.** What it matched is written in the following 3 steps.
       1. The verdicts and M (other than the histogram) matched the f64 implementation (zscreen itself).
       2. The histogram and Q matched the fixed-point model (`zscreen_circuit`).
       3. The deviation between the model and the f64 implementation was 0 items on data within the declaration (3.6).
       (2026-12-12 addendum) M's `low` (the count of records made outside the declaration; it reads Q) was added to step 2. The circuit and the model match, and the counts from the model and f64 also all matched on the data measured (10 datasets). The count is determined by whether the variance falls below 2⁻¹⁶, so if the 2 variances straddle 2⁻¹⁶, the counts can differ. This is the same form as tsdetect's step 4, and it is not a proof that they do not differ. An exception to step 3 was found: on constructed data, 1 record very near a bin edge within the declaration (σ = exactly 2⁻⁸) deviated (3.6). The "0 items" of step 3 is about the data that was measured.
       The reason to read it as met is that the model is not a separate thing tailored to the circuit's convenience. The model is a BSS program written with the same integer expressions as the circuit, and the definition of the computation is the same as zscreen. The only difference is the result of choosing the fixed-point representation. Writing simply "matched the software implementation" would make it impossible to read what is guaranteed, so it is not written that way.
- **Remaining (later)**: tsdetect, topk, aggregate (all 4 became circuits; 2026-12-11).
  - **tsdetect**: **Became a circuit end to end and was checked (2026-12-11, `hw/bsv/TsDetect.bsv`; [open.md](open.md) DESIGN-8 Measurement 15, 16).** The View consists of the 1-bit alarm and whether the upper limit was exceeded (reads only M's item count; 3.6). The control counts items itself, so a boundary does not empty the lane and takes only 1 clock per 4 items. It stops at a boundary beyond the item-count upper limit. It also stops at a boundary after Q's variance falls below the σ declaration (2026-12-12, 3.6). The M lane is borrowed from zscreen (the pass-verdict and record circuits idle). On 9 datasets the verdicts, M, and Q matched the model bit for bit, and the verdicts of the model and the f64 tsdetect matched on the same 9 datasets.
  - **tsdetect's check is written in the same 3-step form as zscreen's, but what belongs to which side differs.** zscreen's verdicts read only the bounds built from M, so they could be compared directly with the f64 implementation. tsdetect's verdicts read the alarm that Q produces, so the verdicts also go on the fixed-point model's side.
    1. M (n, S, SS) matches the f64 implementation (does not read Q).
    2. The verdicts, the item count during alarm, and Q match the fixed-point model.
    3. The verdict deviation between the model and the f64 implementation is 0 items on 9 datasets within the declaration (DESIGN-8 Measurement 14; measured with 40 fraction bits without operand truncation, the same as the current circuit). (2026-12-12 addendum: not all 9 are within the declaration. The runs data, with a stretch of 2,582 equal values, falls below the σ declaration in f64 too and has stopped at item 12,192 since the declaration was added (Measurement 19). The threshold-grazing data shrunk by 2⁻⁸ has an input σ of about 2.2×10⁻³, below 2⁻⁸ ≈ 3.9×10⁻³; whether its EWMA variance stops the run was not checked here. Read the 0 as "0 on these 9 data sets", two of which are outside the declaration.)
    4. (2026-12-12) The stopping boundary can differ between the model and the f64 implementation when the variance is within the rounding width of 2⁻¹⁶. On the 44 datasets measured, all stopped at the same boundary (against a possible deviation width of 2.5×10⁻¹⁰, the closest approach was 1.1×10⁻⁹; 3.6).
    The verdicts that were in zscreen's step 1 move to step 2 in tsdetect. So that the content of the guarantee is not misread, this difference is written per workload.
  - **topk**: **Became a circuit end to end and was checked (2026-12-11, `hw/bsv/TopK.bsv`; [open.md](open.md) DESIGN-8 Measurement 17).** M and the verdicts are all integers, so the check is 1 step, and the circuit matched topk itself in Rust bit for bit (7 datasets). The M lane inserts in 1 clock, so even though the View reads M's contents, a boundary takes only 1 clock.
  - **aggregate**: **Became a circuit end to end and was checked (2026-12-11, `hw/bsv/Aggregate.bsv`; [open.md](open.md) DESIGN-8 Measurement 18).** Q and View are empty and there are no verdicts, so the circuit is only the M lane, with no epoch control. M is all integers, and the mean and standard deviation are computed by finalize outside the circuit, so the check is 1 step, and the circuit's M matched the M of aggregate in Rust bit for bit (10 datasets). M's table is placed in EBR, and the row written just before is forwarded, giving 1 item per clock. It turned out that the width of a table row determines the number of EBRs, and this decided OPEN-1 (3.1).

**Rewriting F-3's completion condition (2026-12-10).** The original wording "the Bluespec implementation matches the software implementation on all test vectors" assumed that the circuit is written entirely in Bluespec. With rhoc 1.7.0, both M and Q can be emitted as circuits from ρ, and that assumption changed. What is checked for a match is the whole synthesized circuit, regardless of which language it was written in. The division between ρ and Bluespec is an implementation matter decided within F-3, so it is not written into the completion condition. The storage element count condition was language-independent from the start, so it is unchanged.

**End of F-3 (2026-12-12).** F-3 is closed. The paragraph "Where F-3 stands and what remains (2026-12-11)" above is the record of that day and stays as written. The completion condition has three clauses (the roadmap table). Each workload against each:

| Clause | zscreen | tsdetect | topk | aggregate |
|---|---|---|---|---|
| 1. The circuit matches the software on all test vectors | Met in 3 steps (above): verdicts and M other than the histogram against f64; histogram, Q and `low` against the fixed-point model; model against f64 0 items on data within the declaration, with the one record near a bin edge (3.6) | Met in 4 steps (above): M against f64; verdicts, alarmed-item count and Q against the model; model against f64 0 verdicts on 9 data sets; the stopping boundary the same on 44 | Met in 1 step: against Rust's topk, 7 data sets | Met in 1 step: against Rust's aggregate, 10 data sets |
| 2. The storage elements in the synthesis report match the hardware R (3.1) | Lane bit for bit (1,332 = M 1,026 + View 218 + control 88). Q 255, as declared. View 1,433 of 1,454 declared (taken to be bits removed as constants, [open.md](open.md) Measurement 11). Control 1,315 against 1,310 declared; the 5 bits are not verified | At most the declared widths: 1,071 of 1,184. Every difference is explained but 4 bits of the control ([open.md](open.md) Measurement 24) | Bit for bit: 1,192 | Bit for bit with modules kept apart (567 forwarding, 208 waiting). Flattened adds 712, of which 352 are taken to be yosys's handling of block RAM collisions (not verified) |
| 3. Path storage in a column of its own, not growing with the item count | Measured: the lane held at most 74 items from 1,000 to 1,000,000 items streamed; FIFOs and ρ pipelines in their own column ([open.md](open.md) Measurement 4) | Not measured on its own. It uses zscreen's lane, whose path was measured, and Q takes one item at a time by construction | Nothing to put in the column: the 1,192 FFs are all declared registers | The path registers (two steps and the forwarded row) are among the declared registers of clause 2 |

- **Read as met, with these limits.** Each is stated so that it is not read as more than it is.
  - Clause 2 is bit for bit for topk, aggregate (modules kept apart), and zscreen's lane and Q. Elsewhere it is "no more than declared, with the differences explained", except 5 bits in zscreen's control and 4 in tsdetect's, which are not verified.
  - Clause 3 was measured on zscreen only. For the others it rests on zscreen's lane (tsdetect) or on construction (topk, aggregate). In a synthesized circuit the number of storage elements is fixed; what the clause guards against is a design that would need more of them for more items. Each workload processed its data with the storage it was synthesized with and matched the software (tsdetect 13.18 million items over 9 data sets, topk 1 million in its largest, aggregate 507,611 over 10).
- **OPEN-4 (lane count) is carried over to F-4.** It was to be decided in F-3 within area and frequency. Every circuit has one lane. In F-3 the clocks per item were set by Q (zscreen, tsdetect) or were 1 (topk, aggregate), not by the lane's width, and on a board the host link may be what limits the rate. The count is decided once the board and its link are measured.
- **Not part of F-3, still open**: devices other than ECP5, the untested upper ranges of aggregate's sums ([open.md](open.md) Measurement 18), and what Measurements 19 to 23 list as not measured.

## 13. License and commercial offering

Dual license: AGPL-3.0 + commercial. The commercial contact is Ackermann Computing (the same contact as for Occam, ρ, and Basis). The public scope is the spec, the ρ subset, and the software implementation. The public scope of the RTL will be decided at the time of F-3.

**The RTL is public (decided, 2026-12-12).** The circuits in `hw/` (the Bluespec control, the ρ programs compiled to circuits, the testbenches, and the build, synthesis and place-and-route scripts) are published under the same dual license, AGPL-3.0 and commercial, as the rest. `rtl/` was the place reserved for the RTL; the circuits were built in `hw/` during F-3, and `rtl/` stays empty. The repository went public on GitHub (Shogo256/BPU) the same day.

**All rights reserved; commercial license only (decided, 2026-12-12).** The AGPL-3.0 half of the dual license is dropped: from the commit that made this change on, the repository is published to be read, and any use needs a commercial license from Shogo Toda (Ackermann Computing). The reason is that nobody should use BPU without permission; a source-available license (PolyForm and the like) would still allow some use, so none is given. What was published under AGPL-3.0 (up to commit 202cd6d; public from 11:42 JST on the same day until this change) stays usable under AGPL-3.0 by whoever obtained it: a license once granted cannot be taken back. GitHub's traffic record showed 0 clones, 0 views and 0 forks when the change was made; the view and clone counts lag, and an archive crawling public repositories may have taken a copy, so this is not proof that nobody obtained it. The ρ subset is covered by the same notice (`rho/`, `hw/rho/`); ρ itself (Rho_Lang) is a separate repository with its own license.
