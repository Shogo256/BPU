# BPU

```
·─·─·─▶┤ BPU ├▶─·
       └─────┘
```

**BOUNDED PROCESSING UNIT**: the Bounded-State Stream (BSS) model of computation, and a unit that runs it.

It defines a form of computation whose resident memory does not grow as the total input grows, and enforces that form through types and hardware structure.

```
M = D / N + R      D: total input   N: number of bulks   R: resident state (a compile-time constant)
```

## Layout

| Path | Contents |
|---|---|
| [spec/bss.md](spec/bss.md) | The computation model |
| [spec/bpu.md](spec/bpu.md) | The unit: memory model, operation set, invariants, verification, roadmap |
| [spec/open.md](spec/open.md) | Open questions, design issues and the measurement log |
| `src/` | The Rust core (the `Bss` trait and the engine), the CLI, and the four workloads with their fixed-point circuit models |
| `rho/` | The M side of zscreen as a ρ kernel (the `rho` feature) |
| `hw/` | The circuits: Bluespec control (`hw/bsv/`), ρ programs compiled to circuits (`hw/rho/`), Verilator testbenches (`hw/tb/`), and the build, synthesis and place-and-route scripts |
| `tests/` | Rust tests: the BSS invariants, lanes, and software against the circuit models |
| `bench/` | Measurement programs; each one's use is in its header and in the reproduction notes of [spec/open.md](spec/open.md) |
| `rtl/`, `proof/` | Empty: reserved (the circuits are in `hw/`) |

## Development environment

```bash
nix develop        # or nix-shell
```

ρ ([Rho_Lang](https://github.com/Shogo256/Rho_Lang)) is treated as the product of a separate repository.

## Use

```bash
cargo build --release
./target/release/bpu list
./target/release/bpu run zscreen data.txt --bulk 4096 > passed.txt
cargo test
```

To run the M side as the ρ kernel, build with the `rho` feature. `rhoc` is taken from `$RHOC` or PATH.

```bash
RHOC=/path/to/rhoc cargo build --release --features rho
RHOC=/path/to/rhoc cargo test --features rho
```

The circuits are built and simulated in the development shell with `hw/build.sh` and `hw/tb/sim.sh`, and placed on an ECP5 with `hw/pnr.sh`; the steps for each measurement are in [spec/open.md](spec/open.md).

## Status

F-3 (RTL and differential verification): all four workloads (zscreen, tsdetect, topk, aggregate) run end to end as circuits, and each is checked against the software, with what it matched stated per output ([spec/bpu.md](spec/bpu.md) 12).

## License

AGPL-3.0 and a commercial license (dual licensing). See [NOTICE](NOTICE).
