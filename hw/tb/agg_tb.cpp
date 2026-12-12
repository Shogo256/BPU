// SPDX-License-Identifier: LicenseRef-Proprietary
// Drives mkAggregate (aggregate end to end) through Verilator from a script
// on stdin, as `aggcircuit --trace` writes it (`i KEY FX`, one line per
// item). Puts an item whenever the circuit takes one, waits until it is
// idle, then reads every row. Output, as aggcircuit writes what is
// expected: one line per key, `k KEY 0` for a key never seen, else
// `k KEY N S SS MIN MAX`; and on stderr the clocks and the host's waits.
// With --gaps the host leaves a clock empty now and then (a fixed pseudo-
// random pattern), so that an item meets a row written two clocks before,
// not one.
#include "VmkAggregate.h"
#include "verilated.h"
#include <cstdio>
#include <cstdint>
#include <string>
#include <vector>
#include <iostream>

typedef __int128 i128;
typedef unsigned __int128 u128;

static u128 getBits(const uint32_t* w, int lo, int width, bool sign) {
  u128 v = 0;
  for (int i = 0; i < width; i++) {
    int b = lo + i;
    v |= (u128)((w[b / 32] >> (b % 32)) & 1) << i;
  }
  if (sign && width < 128 && ((v >> (width - 1)) & 1)) v |= ~(u128)0 << width;
  return v;
}

static std::string dec(i128 v) {
  if (v == 0) return "0";
  bool neg = v < 0;
  u128 u = neg ? -(u128)v : (u128)v;
  std::string s;
  while (u) { s.insert(s.begin(), char('0' + (int)(u % 10))); u /= 10; }
  return neg ? "-" + s : s;
}

int main(int argc, char** argv) {
  Verilated::commandArgs(argc, argv);
  std::vector<std::pair<int, long long>> items;
  std::string tag;
  int key;
  long long fx;
  while (std::cin >> tag >> key >> fx) {
    if (tag != "i") return 2;
    items.push_back({key, fx});
  }
  VmkAggregate m;
  auto tick = [&]() { m.CLK = 0; m.eval(); m.CLK = 1; m.eval(); };
  m.RST_N = 0; tick(); tick(); m.RST_N = 1;
  bool gaps = argc > 1 && std::string(argv[1]) == "--gaps";
  uint32_t lfsr = 0xace1u;
  size_t put = 0;
  long clocks = 0, waitTotal = 0, gapTotal = 0;
  while (put < items.size()) {
    m.EN_put = 0; m.EN_ask = 0;
    m.eval();
    lfsr = (lfsr >> 1) ^ (-(lfsr & 1u) & 0xb400u);
    if (gaps && (lfsr & 3) == 0) {
      gapTotal++;
    } else if (m.RDY_put) {
      m.put_k = items[put].first;
      m.put_fx = (uint64_t)items[put].second & ((1ull << 33) - 1);
      m.EN_put = 1;
      put++;
    } else {
      waitTotal++;
    }
    tick(); clocks++;
    if (clocks > 1000000000L) return 1;
  }
  m.EN_put = 0; m.eval();
  long drain = 0;
  while (!m.idle) { tick(); drain++; m.eval(); if (drain > 100) return 1; }
  fprintf(stderr, "clocks %ld items %zu waited %ld gaps %ld drain %ld\n", clocks, put, waitTotal, gapTotal, drain);
  // answer: seen, and the row: n 64 | s 96 | ss 126 | min 33 | max 33, most significant first
  for (int k = 0; k < 64; k++) {
    m.EN_ask = 1; m.ask_k = k; m.eval();
    if (!m.RDY_ask) return 3;
    tick();
    m.EN_ask = 0; m.eval();
    const uint32_t* w = m.answer_snd.data();
    if (!m.answer_fst) { printf("k %d 0\n", k); continue; }
    printf("k %d %s %s %s %s %s\n", k,
           dec((i128)getBits(w, 288, 64, false)).c_str(),
           dec((i128)getBits(w, 192, 96, true)).c_str(),
           dec((i128)getBits(w, 66, 126, false)).c_str(),
           dec((i128)getBits(w, 33, 33, true)).c_str(),
           dec((i128)getBits(w, 0, 33, true)).c_str());
  }
  return 0;
}
