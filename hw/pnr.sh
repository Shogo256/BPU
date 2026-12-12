#!/usr/bin/env bash
# SPDX-License-Identifier: LicenseRef-Proprietary
# Place and route the lane behind its 32-bit ports (mkZScreenLaneTop) on an
# ECP5-85k, after hw/build.sh, and print the use of the device and the
# highest clock nextpnr finds. Pins are left unconstrained: the aim is the
# lane's own timing, not a board. Run inside the dev shell.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-$here/build}
lib=$(dirname "$(readlink -f "$(which bsc)")")/../lib/Verilog
cd "$out"
# Q=1: zscreen's Q alone (mkZScreenQ, its ports 64 bits in and 129 out)
# VIEW=1: zscreen's view behind its 32-bit ports (mkZScreenViewTop)
# ALL=1: zscreen end to end behind its 32-bit ports (mkZScreenTop)
# TSQ=1: tsdetect's Q behind its 32-bit ports (mkTsQTop)
# TS=1: tsdetect end to end behind its 32-bit ports (mkTsDetectTop)
# TOPK=1: topk end to end behind its 32-bit ports (mkTopKTop)
# AGG=1: aggregate end to end behind its 32-bit ports (mkAggregateTop), as
#   hw/build.sh built it: M in block RAM, or in registers (AGG_FF=1).
#   Flattened: BRAM2's port A can write, so kept apart yosys maps the table
#   as true dual port, 18 bits a block (20 blocks); flattened, it sees port A
#   only reads and uses 36 bits a block (10).
if [ "${Q:-0}" = 1 ]; then
  yosys -p "read_verilog -DBSV_NO_INITIAL_BLOCKS bsv/mkZScreenQ.v; synth_ecp5 -top mkZScreenQ -json top.json" > pnr_synth.log 2>&1
elif [ "${AGG:-0}" = 1 ]; then
  yosys -p "read_verilog -DBSV_NO_INITIAL_BLOCKS $lib/BRAM2.v; read_verilog -DBSV_NO_INITIAL_BLOCKS bsv/mkAggregate.v bsv/mkAggregateTop.v; synth_ecp5 -top mkAggregateTop -json top.json; tee -o agg_stat.txt stat" > pnr_synth.log 2>&1
elif [ "${TOPK:-0}" = 1 ]; then
  yosys -p "read_verilog -DBSV_NO_INITIAL_BLOCKS $lib/FIFO2.v; read_verilog -DBSV_NO_INITIAL_BLOCKS bsv/mkTopK.v bsv/mkTopKTop.v; synth_ecp5 -top mkTopKTop -noflatten -json top.json; tee -o topk_stat.txt stat" > pnr_synth.log 2>&1
elif [ "${TS:-0}" = 1 ]; then
  yosys -p "read_verilog -DBSV_NO_INITIAL_BLOCKS $lib/SizedFIFO.v $lib/FIFO2.v; read_verilog -sv $(ls rho/rho_*.sv | tr '\n' ' '); read_verilog -DBSV_NO_INITIAL_BLOCKS bsv/mkZScreenLane.v bsv/mkTsQ.v bsv/mkTsDetect.v bsv/mkTsDetectTop.v; synth_ecp5 -top mkTsDetectTop -noflatten -json top.json; tee -o ts_stat.txt stat" > pnr_synth.log 2>&1
elif [ "${TSQ:-0}" = 1 ]; then
  yosys -p "read_verilog -DBSV_NO_INITIAL_BLOCKS bsv/mkTsQ.v bsv/mkTsQTop.v; synth_ecp5 -top mkTsQTop -noflatten -json top.json; tee -o tsq_stat.txt stat" > pnr_synth.log 2>&1
elif [ "${ALL:-0}" = 1 ]; then
  yosys -p "read_verilog -DBSV_NO_INITIAL_BLOCKS $lib/SizedFIFO.v; read_verilog -sv $(ls rho/rho_*.sv | tr '\n' ' '); read_verilog -DBSV_NO_INITIAL_BLOCKS bsv/mkZScreenLane.v bsv/mkZScreenQ.v bsv/mkZScreenView.v bsv/mkZScreen.v bsv/mkZScreenTop.v; synth_ecp5 -top mkZScreenTop -noflatten -json top.json; tee -o all_stat.txt stat" > pnr_synth.log 2>&1
elif [ "${VIEW:-0}" = 1 ]; then
  yosys -p "read_verilog -DBSV_NO_INITIAL_BLOCKS bsv/mkZScreenView.v bsv/mkZScreenViewTop.v; synth_ecp5 -top mkZScreenViewTop -noflatten -json top.json; tee -o view_stat.txt stat" > pnr_synth.log 2>&1
else
  yosys -p "read_verilog -DBSV_NO_INITIAL_BLOCKS $lib/SizedFIFO.v; read_verilog -sv $(ls rho/rho_*.sv | tr '\n' ' '); read_verilog -DBSV_NO_INITIAL_BLOCKS bsv/mkZScreenLane.v bsv/mkZScreenLaneTop.v; synth_ecp5 -top mkZScreenLaneTop -json top.json" > pnr_synth.log 2>&1
fi
nextpnr-ecp5 --85k --package CABGA381 --json top.json --textcfg top.config --lpf-allow-unconstrained --freq ${FREQ:-50} --seed ${SEED:-1} --timing-allow-fail > pnr.log 2>&1 \
  || { grep -E "ERROR" pnr.log >&2; exit 1; }
grep -E "TRELLIS_IO:|DP16KD:|MULT18X18D:|TRELLIS_FF:|TRELLIS_COMB:|Max frequency" pnr.log | tail -6
