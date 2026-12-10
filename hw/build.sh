#!/usr/bin/env bash
# Build zscreen's M lane as a circuit: the ρ programs through rhoc, the
# Bluespec lane through bsc, into hw/build. Run inside the dev shell
# (nix develop); rhoc from $RHOC or PATH, as build.rs takes it.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-$here/build}
rhoc=${RHOC:-rhoc}
rows=${ROWS:-64}      # rows of one frame, for the ρ programs and the lane alike
mkdir -p "$out/rho" "$out/bsv"
# decide and contribute are whole numbers: 16 fraction bits. record needs
# 28 to put every item in Rust's bin (spec/open.md DESIGN-8).
for p in pass limbh limbl qhh qhl qll bin; do
  wf=64.16; [ $p = bin ] && wf=64.28
  sed "s/□ 64 1$/□ $rows 1/" "$here/rho/$p.rho" > "$out/rho/$p.rho"
  "$rhoc" "$out/rho/$p.rho" --emit-sv "$out/rho/$p" --fixed $wf -o "$out/rho/$p.so" > "$out/rho/$p.log" 2>&1 \
    || { cat "$out/rho/$p.log"; exit 1; }
  sed "s/^module rho_kernel (/module rho_$p (/" "$out/rho/$p/rho_kernel.sv" > "$out/rho/rho_$p.sv"
done
# The lane's FIFOs follow the circuits' latencies, as rhoc reports them:
# OUTQ covers their spread, INFLIGHT the rows fed before outputs return.
lats=$(for p in pass limbh limbl qhh qhl qll bin; do grep -oE 'latency [0-9]+ clocks' "$out/rho/$p.log" | head -1 | grep -oE '[0-9]+'; done | sort -n)
lo=$(echo "$lats" | head -1); hi=$(echo "$lats" | tail -1)
pow2() { local n=1; while [ $n -lt "$1" ]; do n=$((n * 2)); done; echo $n; }
outq=${OUTQ:-$(pow2 $((hi - lo + 4)))}; inflight=${INFLIGHT:-$(pow2 $((hi + 4)))}
echo "ρ latencies $lo..$hi clocks: OUTQ $outq, INFLIGHT $inflight" >&2
bsc -verilog -aggressive-conditions -D ROWS=$rows -D OUTQ=$outq -D INFLIGHT=$inflight -bdir "$out/bsv" -vdir "$out/bsv" -info-dir "$out/bsv" \
    -p "$here/bsv:+" -u "$here/bsv/ZScreenLaneTop.bsv"
