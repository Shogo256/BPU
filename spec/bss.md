# BSS — Computation model

> Source: BPU / BSS development specification v0.1 (2026-12-09), chapter 2. This file is the authoritative version; revisions are made here.

## 1. About this document (summary)

This specification makes one central claim. **Define a form of computation whose required resident memory does not grow as the total input data grows, and enforce it through types and hardware structure.**

### Terms

| Abbreviation | Full name | Definition |
|---|---|---|
| BSS | Bounded-State Streaming | The computation model. The form of computation itself that processes a stream with bounded state |
| BPU | Bounded Processing Unit | The unit that executes BSS. Covers both the software implementation and future FPGA / ASIC implementations |
| R | Resident state | Bytes of resident state. A compile-time constant |
| D | Total data | Total input data |
| N | Bulk count | Number of chunks the input is split into |

Naming history (rejected candidates): BSP (collides with Valiant 1990), CMS (collides with Count-Min Sketch), SPU (collides with Cell SPE / Sound Processing Unit), FPU (collides with floating-point unit), Carry Model (does not convey the function; kept as an internal type name).

### Relation to Occam

Occam is a prior implementation that showed stream processing with fixed-size state works for drug-discovery screening. BPU is **a separate repository and a separate implementation**, and inherits no code. It inherits the following four findings.

- The part of the state that satisfies associativity can be separated from the inherently sequential part. The former is overwhelmingly larger.
- Domain-specific information can be pushed outside as values of type parameters. The mechanism itself does not depend on the domain.
- If input-format metadata grows in proportion to data volume, the memory model breaks.
- The dynamic behavior of a general-purpose allocator can fail to remove freed memory from the resident set.

## 2.1 Definition

BSS is a form of computation that holds a state `S` of bounded size, reads the input stream one element at a time, updates the state, and decides by a predicate whether to pass or drop each element. The size of the state does not depend on the total input.

```
BSS = (S, init, absorb, decide)

  S       : state type of bounded size. |S| is a compile-time constant
  init    : () -> S
  absorb  : S -> Item -> S
  decide  : S -> Item -> Verdict        Verdict = Pass | Drop
```

This four-tuple is the form seen from outside. The insides of `absorb` and `decide` are defined in 2.3, split into M and Q.

One pass of execution:

```
s := init()
for item in stream:
    s := absorb(s, item)
    if decide(s, item) == Pass:
        emit(item)
finalize(s)
```

This loop is the form seen from outside. Which `s` `decide` reads is fixed by the epoch semantics in 2.3 (it does not read the latest `s` for each element).

`item` is discarded after `emit` and never referenced again. If past input must be retained, that information must be folded into `s`. Since `s` is bounded, the amount of information that can be folded in also has an upper limit. This limit is the model's constraint, and at the same time the grounds for memory invariance.

## 2.2 Structure of the state

```
S = (M, Q)

  M : Monoid part     — satisfies associativity. Parallelizable, tree-combinable
  Q : Sequential part — depends on arrival order. A single dependency chain
```

Treating M and Q mixed together as one update function is forbidden.

| Part | Property | Typical contents |
|---|---|---|
| M | Commutative monoid. `merge(merge(a,b),c) = merge(a,merge(b,c))`, has an identity element | Histograms, counters, top K items (when defined associatively), max/min, sums |
| Q | Order-dependent. Splitting and combining changes the result | Weights updated online, decaying learning rates, sequential state machines |

Why the separation is the core: if they are mixed, the whole state can only be treated as sequential and the room for parallelization is lost. If they are separated, **the hardware structure follows automatically from the specification** (multiple parallel lanes that process M, and one small sequential core that processes Q).

Rules for crossing over:

- **Read Q, write M**: allowed. Example: compute a score with the current weights and record the result in a histogram (progressive validation). However, what is read is not the live Q but Q through the View frozen at the epoch boundary (2.3).
- **Read M, write Q**: forbidden. If allowed, Q's update would depend on how M is split, and the result of parallel combination would change.

## 2.3 Signatures of the update functions and epoch semantics

### Signatures

```
merge      : M -> M -> M                 -- associative, commutative combination. Has an identity element empty : M
view       : &M -> &Q -> View            -- once per epoch boundary. A pure function of (M, Q)
contribute : &View -> Item -> M          -- the element's contribution
record     : &View -> Item -> M          -- reads the frozen Q (through the View) and contributes to M. The allowed crossing
decide     : &View -> Item -> Verdict    -- read only. Creates no state
advance    : Q -> Item -> Q              -- sequential core only. The only function that sees the live Q. Does not touch M
admits     : &View -> Result<(), Breach> -- whether elements may be read under this View. If not, returns the declaration broken (count or σ). Default: always allowed
```

**Rule: whenever a per-element function reads state, it reads only values frozen at the epoch boundary. Only `advance` sees the live Q.**

The frozen value is not (M, Q) itself but `View`, which `view` projects to just the part the per-element functions actually read. The meaning of the rule is the same as when (M, Q) is frozen whole. What changes is only the resident amount and the size of the value distributed to the lanes.

### The contract of `view`

1. **Pure function** — `view` is determined by (M, Q) alone. It reads no Item, time, random source, global state, or I/O, and has no side effects. For equal (M, Q) it returns equal Views. If this breaks, the values read differ per lane, and lane-count independence breaks.
2. **Value type** — View is a fixed-length value type and holds neither heap references nor handles. `|View|` is a compile-time constant.
3. **Where per-epoch computation goes** — computation that would be tier C if done per element (such as the reciprocal for standardization) is done once per boundary in `view` ([bpu.md](bpu.md) 3.2).
4. **Nothing is accepted outside the declaration (2026-12-11)** — a workload declares the range it handles exactly ([bpu.md](bpu.md) 3.6: value range, σ, item count). When the View made at a boundary is outside the declaration, `admits` returns the declaration broken (`Breach`: item count `Count` or σ `Sigma`), and execution stops at that boundary. The error (`Refused`) carries that reason (2026-12-12, so that when it stops, the user can tell which declaration was broken). The verdicts and M of the elements before it remain as computed, and elements after it are not accepted. Since where it stops is determined by the View alone, the sequential reference implementation, any lane split, and the circuit all stop at the same element. Like `view`, `admits` reads only values that went through a pure function of (M, Q).

Enforcement in the implementation: that the signature takes no Item, no token, and no `&mut`, and that the result is a value type, covers the first half by types. The second half (determinism) is covered by the reference implementation computing `view` twice per boundary and checking that they agree (debug builds), and by tests.

### Epochs

E (epoch length) is a model parameter measured in elements, and is a positive integer. Epoch boundaries are placed at the positions b_0, b_1, … of the number of elements absorbed so far.

```
b_0     = 1
b_{j+1} = b_j + min(b_j, E)
```

That is, boundaries double as 1, 2, 4, 8, …, and once the length reaches E they are placed every E (**the warm-up sequence**). For E=4096: 1, 2, 4, …, 4096, 8192, 12288, …. For E=100: 1, 2, 4, …, 64, 128, 228, 328, …. An epoch's length is always at most E, and with E=1 a boundary is placed at every element. Since boundary positions are determined by element count alone, they depend on neither bulk size nor lane count.

Element i, counted from 0 in arrival order, belongs to the epoch that begins at the last boundary placed by the time i elements have been absorbed. Epoch k consists of elements b_{k−1} .. b_k − 1 (taking b_{−1} = 0).

- `View_0 = view(init()) = view(empty, init_q)`. The first epoch (element 0 only) is also treated as having a previous frozen value, making the semantics total (verdicts are not left undefined as a warm-up period).
- `View_k` (k ≥ 1) = `view` applied to (M, Q) after absorbing the first b_{k−1} elements.

Why the warm-up sequence (DESIGN-7): in workloads where `view(init())` has no meaningful value (a threshold on the distribution so far, the K-th of the top K, etc.), the verdicts of the first epoch are decided without information. With boundaries only every E, that effect spans E elements. With the warm-up sequence, the first epoch is 1 element, and the frozen value is retaken more often early on, when information is scarce. It adds only log₂E boundaries, and no special case for a warm-up period is introduced.

For element i belonging to epoch k:

```
c_i := merge(contribute(&View_k, item_i), record(&View_k, item_i))
v_i := decide(&View_k, item_i)
```

The overall state is determined by the following.

```
M_n := merge(c_0, c_1, …, c_{n-1})                -- associative, so the bracketing does not matter
Q_n := advance(…advance(advance(init_q, item_0), item_1)…, item_{n-1})
```

The sequential reference implementation, one element at a time, combines `c_i` into M, `advance`s Q, returns `v_i`, and freezes `view(M, Q)` each time it reaches a boundary b_j.

### What does not appear in the semantics

Bulk size and lane count are implementation parameters and do not appear in the semantics.

- `c_i` and `v_i` are pure functions of `(View_k, item_i)`. However the elements within an epoch are distributed to lanes, the value each element reads is the same.
- Freeze boundaries are determined by element count, so they fall at the same positions however the input is cut into bulks.
- E and the boundary sequence do appear in the semantics. Changing E can change the verdicts and M. The value of E and how the sequence grows (fixed at doubling for now) are decided in OPEN-7.

History since v0.1: v0.1 had `advance : Q -> Item -> &M -> Q` (a signature that reads M to make Q, violating INV-5; DESIGN-1). It was then found that if `decide` and `record` read the live state per element, the result changes with lane count, so the freeze boundary was made an epoch counted in elements rather than a bulk (DESIGN-3). The frozen value was narrowed from all of (M, Q) to the View that the per-element functions read (DESIGN-4). The boundaries were made the warm-up sequence (DESIGN-7). The history is in [open.md](open.md).

### Cost

`record`'s progressive validation evaluates with "Q lagging by up to E elements", not "Q just before the update". The property of evaluating before learning is kept, but a lag is introduced. The smaller E is, the fresher it is and the lower the parallelism; the larger, the reverse.

The View is added to the resident state. R = |M| + |Q| + |View|. The live M is the receptacle for contributions during the epoch and cannot be dropped, since it makes the next View and the final result. All of these are compile-time constants.

### What can be decided statically

- `contribute`, `record`, `decide` are pure functions of `(View, Item)` and are fully parallelizable.
- Only the View is distributed to the lanes. The parts of M not used for per-element verdicts (histograms, etc.) need not be delivered to the lanes.
- The sequential core does only `advance`. This is what makes 2.2's "Q is small, so it is not the bottleneck" hold.
- That neither M nor View appears among `advance`'s arguments is the type-level enforcement of INV-5.
- The final value of M is obtained by tree-`merge`ing each lane's partial results.

### The contract of `advance` (independent of implementation language)

The specification fixes only the following three points about `advance`, and does not fix which language implements it. The assignment of implementations is in [bpu.md](bpu.md) chapter 7. If ρ later gains sequential constructs, migration amounts to swapping the backend ([open.md](open.md) OPEN-6).

1. **The type of Q** — a product of fixed-length fields. Each field is a number (width a compile-time constant) or a fixed-length array of them. It holds no heap references or variable-length elements. `|Q|` is a compile-time constant, and `|Q| ≪ |M|` is assumed.
2. **Invariants** — `advance` is a total function and reads only Q and Item (reads neither M nor View). It is a deterministic function that does not depend on external state, random sources, or time. It uses no tier C operations (exp, log, sqrt, div). The same holds for `contribute`, `record`, `decide` (INV-6, the decision on OPEN-2 in [bpu.md](bpu.md) 3.2). Per-epoch computation is done in `view` and end-of-run computation in `finalize`; these are exempt.
3. **Order** — elements are `advance`d in arrival order on a single chain, exactly once per element. At an epoch boundary, the Q that has `advance`d through the element just before the boundary is passed to `view`.

## 2.4 Scope

Inference, screening, aggregation:

- From a large number of elements, extract only those that satisfy a condition.
- Compute statistics from data flowing past.
- Narrow down, in a front-end stage, the candidates passed to heavy downstream processing.
- Detect and report anomalous elements.

## 2.5 Out of scope

| Target | Reason |
|---|---|
| Training in machine learning | Backpropagation needs the intermediate values of the forward pass. Online learning that follows the M/Q separation is possible as an exception but is not the main target |
| The search core of combinatorial optimization | Builds and rejects solutions while referring to the whole graph. However, it is suited as a front-end stage that generates candidates, narrows them to the top K items, and passes them to a solver |
| Computation needing random access | Referring to arbitrary past elements requires retention proportional to total data |
| The relaxation frontier of conditions | Requires holding in the state the reason the predicate did not pass. If needed, design it separately as a library on top of BPU |
