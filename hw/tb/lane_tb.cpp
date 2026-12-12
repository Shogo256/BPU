// SPDX-License-Identifier: LicenseRef-Proprietary
// Drives mkZScreenLane through Verilator, segment by segment, from a text
// script on stdin, and prints each segment's verdicts, M and clock count:
//   seg LO HI MEAN INVVAR K N    (fixed-point raw values, decimal)
//   item FX X                    (N lines)
// Output: "verdicts <bits>", "m <hex, 1026 bits>", "clocks <n> held <k>",
// where held is the most items the lane held at once: put, verdict not out.
// Between puts the host idles one clock in GAP (argv[1], 0 = never), to
// show the lane frames only whole frames whatever the host's pace.
#include "VmkZScreenLane.h"
#include "verilated.h"
#include <cstdio>
#include <cstdlib>
#include <cstdint>
#include <string>
#include <vector>
#include <iostream>

static void setBits(uint32_t* w, int lo, int width, __int128 v) {
  for (int i = 0; i < width; i++) {
    int b = lo + i;
    uint32_t bit = (uint32_t)((v >> i) & 1);
    w[b / 32] = (w[b / 32] & ~(1u << (b % 32))) | (bit << (b % 32));
  }
}

int main(int argc, char** argv) {
  Verilated::commandArgs(argc, argv);
  int gap = argc > 1 ? atoi(argv[1]) : 0;
  VmkZScreenLane m;
  auto tick = [&]() { m.CLK = 0; m.eval(); m.CLK = 1; m.eval(); };
  m.RST_N = 0; tick(); tick(); m.RST_N = 1;
  unsigned rng = 7;
  std::string tag;
  while (std::cin >> tag) {
    if (tag != "seg") return 2;
    long long lo, hi, mean, iv, k; long n;
    std::cin >> lo >> hi >> mean >> iv >> k >> n;
    std::vector<std::pair<long long, long long>> items(n);
    for (auto& it : items) { std::string t; std::cin >> t >> it.first >> it.second; }
    long clocks = 0;
    // start
    while (!m.RDY_start) { tick(); clocks++; }
    setBits(m.start_v.data(), 176, 42, lo); setBits(m.start_v.data(), 134, 42, hi);
    setBits(m.start_v.data(), 70, 64, mean); setBits(m.start_v.data(), 6, 64, iv);
    setBits(m.start_v.data(), 0, 6, k);   // two's complement in 6 bits
    m.EN_start = 1; tick(); clocks++; m.EN_start = 0;
    std::string verdicts;
    long put = 0, out = 0, held = 0; bool flushed = false;
    for (long t = 0; t < 10000000; t++) {
      m.EN_put = 0; m.EN_flush = 0; m.EN_verdict = 0;
      m.eval();
      bool idle = gap && ((rng = rng * 1103515245u + 12345u) >> 16) % gap == 0;
      if (put < n && m.RDY_put && !idle) {
        setBits(m.put_it.data(), 64, 33, items[put].first);
        setBits(m.put_it.data(), 0, 64, items[put].second);
        m.EN_put = 1; put++;
      } else if (put == n && !flushed && m.RDY_flush) {
        m.EN_flush = 1; flushed = true;
      }
      if (m.RDY_verdict) { verdicts += m.verdict ? '1' : '0'; m.EN_verdict = 1; out++; }
      if (put - out > held) held = put - out;
      m.eval();
      if (flushed && !m.EN_flush && m.RDY_result && !m.RDY_verdict) break;
      tick(); clocks++;
    }
    printf("verdicts %s\nm ", verdicts.c_str());
    for (int i = 32; i >= 0; i--) printf("%08x", m.result[i]);
    printf("\nclocks %ld held %ld\n", clocks, held);
  }
  m.final();
  return 0;
}
