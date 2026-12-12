#!/usr/bin/env bash
# SPDX-License-Identifier: LicenseRef-Proprietary
# Build the lane's Verilator testbench in $OUT (default hw/build), after
# hw/build.sh. Run inside the dev shell.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${OUT:-$here/build}
lib=$(dirname "$(readlink -f "$(which bsc)")")/../lib/Verilog
cd "$out"
# TOP=1: the lane behind its 32-bit ports (bsv/ZScreenLaneTop.bsv)
# Q=1: zscreen's Q alone (bsv/ZScreenQ.bsv), fed by `qfixed --trace`
# VIEW=1: zscreen's view alone (bsv/ZScreenView.bsv), fed the same way
# ZS=1: zscreen end to end (bsv/ZScreen.bsv), fed by `zcircuit --trace`
# TSQ=1: tsdetect's Q alone (bsv/TsQ.bsv), fed by `tsfixed --trace`
# TS=1: tsdetect end to end (bsv/TsDetect.bsv), fed by `tscircuit --trace`
# TOPK=1: topk end to end (bsv/TopK.bsv), fed by `topkcircuit --trace`
# AGG=1: aggregate end to end (bsv/Aggregate.bsv), fed by `aggcircuit --trace`
asserts=
if [ "${Q:-0}" = 1 ]; then top=mkZScreenQ; tb=q_tb;
elif [ "${AGG:-0}" = 1 ]; then top=mkAggregate; tb=agg_tb   # aggregate end to end
  asserts=--no-assert-case
elif [ "${TOPK:-0}" = 1 ]; then top=mkTopK; tb=topk_tb   # topk end to end
  asserts=--no-assert-case
elif [ "${TS:-0}" = 1 ]; then top=mkTsDetect; tb=ts_tb   # tsdetect end to end
  asserts=--no-assert-case
elif [ "${TSQ:-0}" = 1 ]; then top=mkTsQ; tb=tsq_tb   # tsdetect's Q
  asserts=--no-assert-case
elif [ "${ZS:-0}" = 1 ]; then top=mkZScreen; tb=zs_tb   # zscreen end to end
  asserts=--no-assert-case
elif [ "${VIEW:-0}" = 1 ]; then top=mkZScreenView; tb=view_tb
  # the testbench holds EN_start through the clock edge, so bsc's
  # parallel_case checks see the new phase and the old enable together for
  # that one evaluation; nothing is latched from it
  asserts=--no-assert-case
elif [ "${TOP:-0}" = 1 ]; then top=mkZScreenLaneTop; tb=top_tb; else top=mkZScreenLane; tb=lane_tb; fi
verilator --cc --exe --build --no-timing $asserts -O2 -j 8 -Wno-fatal -Wno-lint -Wno-style -Wno-MULTIDRIVEN \
  --top-module $top -y "$lib" -y bsv bsv/$top.v rho/rho_*.sv \
  "$here/tb/$tb.cpp" -o $tb -Mdir obj_$tb > verilator.log 2>&1 \
  || { grep -m10 -E "%Error" verilator.log >&2; exit 1; }
echo "$out/obj_$tb/$tb"
