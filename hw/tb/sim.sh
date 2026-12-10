#!/usr/bin/env bash
# Build the lane's Verilator testbench in $OUT (default hw/build), after
# hw/build.sh. Run inside the dev shell.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${OUT:-$here/build}
lib=$(dirname "$(readlink -f "$(which bsc)")")/../lib/Verilog
cd "$out"
# TOP=1: the lane behind its 32-bit ports (bsv/ZScreenLaneTop.bsv)
# Q=1: zscreen's Q alone (bsv/ZScreenQ.bsv), fed by `qfixed --trace`
if [ "${Q:-0}" = 1 ]; then top=mkZScreenQ; tb=q_tb;
elif [ "${TOP:-0}" = 1 ]; then top=mkZScreenLaneTop; tb=top_tb; else top=mkZScreenLane; tb=lane_tb; fi
verilator --cc --exe --build --no-timing -O2 -j 8 -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN \
  --top-module $top -y "$lib" -y bsv bsv/$top.v rho/rho_*.sv \
  "$here/tb/$tb.cpp" -o $tb -Mdir obj_$tb > verilator.log 2>&1 \
  || { grep -m10 -E "%Error" verilator.log >&2; exit 1; }
echo "$out/obj_$tb/$tb"
