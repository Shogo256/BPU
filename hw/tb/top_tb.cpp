// SPDX-License-Identifier: LicenseRef-Proprietary
// Drives mkZScreenLaneTop (the lane behind 32-bit ports) through Verilator,
// with the same script and output as lane_tb.cpp, so check_lane.py reads
// both. Each item takes three writes (two words of x, then fx), so the host
// is slower here than the lane; the point is the ports, not the pace.
#include "VmkZScreenLaneTop.h"
#include "verilated.h"
#include <cstdio>
#include <cstdlib>
#include <cstdint>
#include <string>
#include <vector>
#include <iostream>

int main(int argc, char** argv) {
  Verilated::commandArgs(argc, argv);
  VmkZScreenLaneTop m;
  auto tick = [&]() { m.CLK = 0; m.eval(); m.CLK = 1; m.eval(); };
  auto clear = [&]() { m.EN_viewWord = m.EN_start = m.EN_itemWord = m.EN_put = m.EN_flush = m.EN_verdict = 0; };
  m.RST_N = 0; clear(); tick(); tick(); m.RST_N = 1;
  std::string tag;
  while (std::cin >> tag) {
    if (tag != "seg") return 2;
    long long lo, hi, mean, iv, k; long n;
    std::cin >> lo >> hi >> mean >> iv >> k >> n;
    std::vector<std::pair<long long, long long>> items(n);
    for (auto& it : items) { std::string t; std::cin >> t >> it.first >> it.second; }
    // the view as 218 bits: lo, hi, mean, invVar, k from the top
    std::vector<uint32_t> vw(7, 0);
    auto put_bits = [&](int at, int width, __int128 v) {
      for (int i = 0; i < width; i++) { int b = at + i; if ((v >> i) & 1) vw[b / 32] |= 1u << (b % 32); }
    };
    put_bits(176, 42, lo); put_bits(134, 42, hi); put_bits(70, 64, mean); put_bits(6, 64, iv); put_bits(0, 6, k);
    long clocks = 0, put = 0, out = 0, held = 0;
    std::string verdicts;
    auto step = [&]() {
      if (m.RDY_verdict && !m.EN_verdict) { verdicts += m.verdict ? '1' : '0'; m.EN_verdict = 1; out++; }
      tick(); clocks++; clear();
      if (put - out > held) held = put - out;
    };
    for (int i = 0; i < 7; i++) {
      while (!m.RDY_viewWord) step();
      m.viewWord_i = i; m.viewWord_data = vw[i]; m.EN_viewWord = 1; m.eval(); step();
    }
    while (!m.RDY_start) step();
    m.EN_start = 1; m.eval(); step();
    for (auto& it : items) {
      uint64_t x = (uint64_t)it.second;
      for (int w = 0; w < 2; w++) {
        while (!m.RDY_itemWord) step();
        m.itemWord_i = w; m.itemWord_data = (uint32_t)(x >> (32 * w)); m.EN_itemWord = 1; m.eval(); step();
      }
      while (!m.RDY_put) { m.eval(); step(); }
      m.put_fx = (uint64_t)it.first & ((1ull << 33) - 1); m.EN_put = 1; m.eval(); put++; step();
    }
    while (!m.RDY_flush) step();
    m.EN_flush = 1; m.eval(); step();
    for (long t = 0; t < 10000000; t++) {
      m.eval();
      if (m.RDY_result && !m.RDY_verdict) break;
      step();
    }
    printf("verdicts %s\nm ", verdicts.c_str());
    for (int i = 32; i >= 0; i--) { m.result_i = i; m.eval(); printf("%08x", m.result); }
    printf("\nclocks %ld held %ld\n", clocks, held);
  }
  m.final();
  return 0;
}
