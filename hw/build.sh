#!/usr/bin/env bash
# SPDX-License-Identifier: LicenseRef-Proprietary
# Build zscreen's M lane as a circuit: the ρ programs through rhoc, the
# Bluespec lane through bsc, into hw/build. Run inside the dev shell
# (nix develop); rhoc from $RHOC or PATH, as build.rs takes it.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-$here/build}
rhoc=${RHOC:-rhoc}
rows=${ROWS:-64}      # rows of one frame, for the ρ programs and the lane alike
mkdir -p "$out/rho" "$out/bsv"
# Each program's cell, from its values' range (spec/open.md OPEN-5): decide
# compares whole numbers up to NO_BOUND = 2^40; contribute's limbs and
# products are whole numbers within 2^32; record needs 28 fraction bits to
# put every item in Rust's bin, in two halves: x - mean across the input's
# range at 64.28, then the square of a value within ±8 at 40.28
# (spec/open.md DESIGN-8).
progs="pass limbh limbl qhh qhl qll bina binb"
width() { case $1 in pass) echo 42.0;; bina) echo 64.28;; binb) echo 40.28;; *) echo 34.0;; esac; }
for p in $progs; do
  wf=$(width $p)
  sed "s/□ 64 1$/□ $rows 1/" "$here/rho/$p.rho" > "$out/rho/$p.rho"
  "$rhoc" "$out/rho/$p.rho" --emit-sv "$out/rho/$p" --fixed $wf -o "$out/rho/$p.so" > "$out/rho/$p.log" 2>&1 \
    || { cat "$out/rho/$p.log"; exit 1; }
  sed "s/^module rho_kernel (/module rho_$p (/" "$out/rho/$p/rho_kernel.sv" > "$out/rho/rho_$p.sv"
done
# The lane's FIFOs follow the circuits' latencies, as rhoc reports them:
# OUTQ covers their spread, INFLIGHT the rows fed before outputs return.
lat() { grep -oE 'latency [0-9]+ clocks' "$out/rho/$1.log" | head -1 | grep -oE '[0-9]+'; }
# the record's two halves run one after the other, fed without a register
lats=$({ for p in pass limbh limbl qhh qhl qll; do lat $p; done; echo $(( $(lat bina) + $(lat binb) )); } | sort -n)
lo=$(echo "$lats" | head -1); hi=$(echo "$lats" | tail -1)
pow2() { local n=1; while [ $n -lt "$1" ]; do n=$((n * 2)); done; echo $n; }
outq=${OUTQ:-$(pow2 $((hi - lo + 4)))}; inflight=${INFLIGHT:-$(pow2 $((hi + 4)))}
echo "ρ latencies $lo..$hi clocks: OUTQ $outq, INFLIGHT $inflight" >&2
bsc -verilog -aggressive-conditions -D ROWS=$rows -D OUTQ=$outq -D INFLIGHT=$inflight -bdir "$out/bsv" -vdir "$out/bsv" -info-dir "$out/bsv" \
    -p "$here/bsv:+" -u "$here/bsv/ZScreenLaneTop.bsv"
# zscreen's Q and view: registers and rules, no ρ program (bsv/ZScreenQ.bsv,
# bsv/ZScreenView.bsv), the view also behind 32-bit ports (ZScreenViewTop);
# and zscreen end to end (bsv/ZScreen.bsv, behind 32-bit ports in ZScreenTop);
# tsdetect's Q (bsv/TsQ.bsv, behind 32-bit ports in TsQTop), and tsdetect end
# to end (bsv/TsDetect.bsv, behind 32-bit ports in TsDetectTop); topk end to
# end (bsv/TopK.bsv, behind 32-bit ports in TopKTop); aggregate end to end
# (bsv/Aggregate.bsv, behind 32-bit ports in AggregateTop), its M in block
# RAM, forwarding the row just written (AGG_STALL=1 holds the item instead),
# or in registers with AGG_FF=1. EPOCH and EXACT_MAX_N may be lowered for a test build, to
# reach many boundaries and the refusal.
defs="-D ROWS=$rows -D OUTQ=$outq -D INFLIGHT=$inflight"
[ -n "${EPOCH:-}" ] && defs="$defs -D EPOCH=$EPOCH"
[ -n "${EXACT_MAX_N:-}" ] && defs="$defs -D EXACT_MAX_N=$EXACT_MAX_N"
[ -n "${SEG:-}" ] && defs="$defs -D SEG=$SEG"   # tsdetect's lane segment, lowered for a test
[ -n "${TS_MAX_N:-}" ] && defs="$defs -D TS_MAX_N=$TS_MAX_N"   # tsdetect's count, lowered for a test
[ "${AGG_FF:-0}" = 1 ] && defs="$defs -D AGG_FF"       # aggregate's M in registers
[ "${AGG_STALL:-0}" = 1 ] && defs="$defs -D AGG_STALL" # aggregate holding an item, not forwarding
for top in ZScreenViewTop ZScreenTop TsQTop TsDetectTop TopKTop AggregateTop; do
  bsc -verilog -aggressive-conditions $defs -bdir "$out/bsv" -vdir "$out/bsv" -info-dir "$out/bsv" \
      -p "$here/bsv:+" -u "$here/bsv/$top.bsv"
done
