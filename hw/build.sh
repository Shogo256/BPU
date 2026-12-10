#!/usr/bin/env bash
# Build zscreen's M lane as a circuit: the ρ programs through rhoc, the
# Bluespec lane through bsc, into hw/build. Run inside the dev shell
# (nix develop); rhoc from $RHOC or PATH, as build.rs takes it.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=$here/build
rhoc=${RHOC:-rhoc}
mkdir -p "$out/rho" "$out/bsv"
# decide and contribute are whole numbers: 16 fraction bits. record needs
# 28 to put every item in Rust's bin (spec/open.md DESIGN-8).
for p in pass limbh limbl qhh qhl qll bin; do
  wf=64.16; [ $p = bin ] && wf=64.28
  "$rhoc" "$here/rho/$p.rho" --emit-sv "$out/rho/$p" --fixed $wf -o "$out/rho/$p.so" > "$out/rho/$p.log" 2>&1 \
    || { cat "$out/rho/$p.log"; exit 1; }
  sed "s/^module rho_kernel (/module rho_$p (/" "$out/rho/$p/rho_kernel.sv" > "$out/rho/rho_$p.sv"
done
bsc -verilog -aggressive-conditions -bdir "$out/bsv" -vdir "$out/bsv" -info-dir "$out/bsv" \
    -u "$here/bsv/ZScreenLane.bsv"
