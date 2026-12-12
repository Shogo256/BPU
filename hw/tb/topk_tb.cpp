// SPDX-License-Identifier: LicenseRef-Proprietary
// Drives mkTopK (topk end to end) through Verilator from a script on
// stdin, as `topkcircuit --trace` writes it (`i FX`, one line per item).
// Puts an item whenever the circuit takes one and takes every verdict as
// it comes. Output, as topkcircuit writes what is expected:
//   verdicts <one 0/1 per item>
//   m LEN N TOP_0 .. TOP_{LEN-1}
// and on stderr the clocks, and each wait of the host before an item
// ("wait ITEM CLOCKS").
#include "VmkTopK.h"
#include "verilated.h"
#include <cstdio>
#include <cstdint>
#include <string>
#include <vector>
#include <iostream>

typedef __int128 i128;
typedef unsigned __int128 u128;

static i128 getBits(const uint32_t* w, int lo, int width, bool sign) {
  u128 v = 0;
  for (int i = 0; i < width; i++) {
    int b = lo + i;
    v |= (u128)((w[b / 32] >> (b % 32)) & 1) << i;
  }
  if (sign && ((v >> (width - 1)) & 1)) v |= ~(u128)0 << width;
  return (i128)v;
}

int main(int argc, char** argv) {
  Verilated::commandArgs(argc, argv);
  std::vector<long long> items;
  std::string tag;
  long long fx;
  while (std::cin >> tag >> fx) {
    if (tag != "i") return 2;
    items.push_back(fx);
  }
  VmkTopK m;
  auto tick = [&]() { m.CLK = 0; m.eval(); m.CLK = 1; m.eval(); };
  m.RST_N = 0; tick(); tick(); m.RST_N = 1;
  std::string verdicts;
  size_t put = 0;
  long clocks = 0, wait = 0, waitTotal = 0;
  while (verdicts.size() < items.size()) {
    m.EN_put = 0; m.EN_verdict = 0;
    m.eval();
    if (m.RDY_verdict) { m.EN_verdict = 1; verdicts += m.verdict ? '1' : '0'; }
    if (put < items.size()) {
      if (m.RDY_put) {
        m.put_fx = (uint64_t)items[put] & ((1ull << 33) - 1);
        m.EN_put = 1;
        if (wait > 0) { fprintf(stderr, "wait %zu %ld\n", put, wait); waitTotal += wait; }
        wait = 0;
        put++;
      } else {
        wait++;
      }
    }
    tick(); clocks++;
    if (clocks > 1000000000L) return 1;
  }
  m.EN_put = 0; m.EN_verdict = 0; m.eval();
  printf("verdicts %s\n", verdicts.c_str());
  // TopKM: top 32 x 33 | len 6 | n 64
  const uint32_t* w = m.m.data();
  int len = (int)getBits(w, 64, 6, false);
  printf("m %d %llu", len, (unsigned long long)getBits(w, 0, 64, false));
  for (int i = 0; i < len; i++) printf(" %lld", (long long)getBits(w, 70 + 33 * i, 33, true));
  printf("\n");
  fprintf(stderr, "clocks %ld items %zu waited %ld\n", clocks, put, waitTotal);
  return 0;
}
