#!/usr/bin/env bash
# Build the lane's Verilator testbench in $OUT (default hw/build), after
# hw/build.sh. Run inside the dev shell.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${OUT:-$here/build}
lib=$(dirname "$(readlink -f "$(which bsc)")")/../lib/Verilog
cd "$out"
verilator --cc --exe --build -O2 -j 8 -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN \
  --top-module mkZScreenLane -y "$lib" -y bsv bsv/mkZScreenLane.v rho/rho_*.sv \
  "$here/tb/lane_tb.cpp" -o lane_tb -Mdir obj_lane > verilator.log 2>&1 \
  || { grep -m10 -E "%Error" verilator.log; exit 1; }
echo "$out/obj_lane/lane_tb"
