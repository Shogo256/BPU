// SPDX-License-Identifier: LicenseRef-Proprietary
// Drives mkTsQ (tsdetect's Q) through Verilator from a script on stdin, as
// `tsfixed --trace` writes it:
//   x X28    put one item, x at 28 fraction bits (decimal)
//   q        wait until no item is in flight, print Q
// Output: "q MEAN VAR UP DOWN Y SEEN ALARM" (decimal, raw fixed point),
// then on stderr the clocks taken. Items are put as soon as the circuit
// takes one, unless the host idles: GAP (argv[1], 0 = never) idles one
// clock in GAP between puts at random.
#include "VmkTsQ.h"
#include "verilated.h"
#include <cstdio>
#include <cstdlib>
#include <cstdint>
#include <string>
#include <iostream>

static __int128 getBits(const uint32_t* w, int lo, int width, bool sign) {
  unsigned __int128 v = 0;
  for (int i = 0; i < width; i++) {
    int b = lo + i;
    v |= (unsigned __int128)((w[b / 32] >> (b % 32)) & 1) << i;
  }
  if (sign && ((v >> (width - 1)) & 1)) v |= ~(unsigned __int128)0 << width;
  return (__int128)v;
}

static std::string dec(__int128 v) {
  if (v == 0) return "0";
  bool neg = v < 0;
  unsigned __int128 u = neg ? -(unsigned __int128)v : (unsigned __int128)v;
  std::string s;
  while (u) { s.insert(s.begin(), char('0' + int(u % 10))); u /= 10; }
  return neg ? "-" + s : s;
}

int main(int argc, char** argv) {
  Verilated::commandArgs(argc, argv);
  int gap = argc > 1 ? atoi(argv[1]) : 0;
  VmkTsQ m;
  auto tick = [&]() { m.CLK = 0; m.eval(); m.CLK = 1; m.eval(); };
  m.RST_N = 0; tick(); tick(); m.RST_N = 1;
  unsigned rng = 7;
  long clocks = 0;
  std::string tag;
  while (std::cin >> tag) {
    if (tag == "x") {
      long long x; std::cin >> x;
      while (gap && ((rng = rng * 1103515245u + 12345u) >> 16) % gap == 0) { m.EN_put = 0; tick(); clocks++; }
      m.eval();
      while (!m.RDY_put) { tick(); clocks++; m.eval(); }
      m.put_x28 = (uint64_t)x; m.EN_put = 1; tick(); clocks++; m.EN_put = 0;
    } else if (tag == "q") {
      m.EN_put = 0; m.eval();
      while (!m.RDY_q) { tick(); clocks++; m.eval(); }
      const uint32_t* w = m.q.data();
      // TsQState: mean 57 | var 71 | up 60 | down 60 | y 61 | seen 9 | alarm 1 | low 1
      printf("q %s %s %s %s %s %s %d %d\n", dec(getBits(w, 263, 57, true)).c_str(), dec(getBits(w, 192, 71, false)).c_str(),
             dec(getBits(w, 132, 60, false)).c_str(), dec(getBits(w, 72, 60, false)).c_str(),
             dec(getBits(w, 11, 61, false)).c_str(), dec(getBits(w, 2, 9, false)).c_str(), int((w[0] >> 1) & 1), int(w[0] & 1));
    } else {
      return 2;
    }
  }
  fprintf(stderr, "clocks %ld\n", clocks);
  return 0;
}
