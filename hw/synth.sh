#!/usr/bin/env bash
# SPDX-License-Identifier: LicenseRef-Proprietary
# Synthesize the lane for ECP5 in $OUT (default hw/build), after
# hw/build.sh, and print each module's storage: modules are kept apart
# (-noflatten) so state and path can be counted apart (spec/bpu.md 5.2).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-$here/build}
lib=$(dirname "$(readlink -f "$(which bsc)")")/../lib/Verilog
cd "$out"
yosys -p "read_verilog -DBSV_NO_INITIAL_BLOCKS $lib/SizedFIFO.v; read_verilog -sv $(ls rho/rho_*.sv | tr '\n' ' '); read_verilog -DBSV_NO_INITIAL_BLOCKS bsv/mkZScreenLane.v; synth_ecp5 -top mkZScreenLane -noflatten; tee -o stat.txt stat" > synth.log 2>&1
awk '/^=== /{name=$2} /TRELLIS_FF|DP16KD|TRELLIS_DPR16X4|MULT18X18D/{print name, $2, $1}' stat.txt | sed 's/\$paramod\$[0-9a-f]*\\//' | sort -u
