// SPDX-License-Identifier: LicenseRef-Proprietary
// Drives mkTsDetect (tsdetect end to end) through Verilator from a script
// on stdin, as `tscircuit --trace` writes it:
//   i FX X28     one item: its fixed-point image and x at 28 fraction bits
// Puts an item whenever the circuit takes one, takes every verdict as it
// comes, and calls finish after the last. Output, as zcircuit writes what
// is expected:
//   verdicts <one 0/1 per item>
//   refused <0: no, 1: past the count, 2: below the σ>
//   m N S SS IN_ALARM
//   q MEAN VAR UP DOWN Y SEEN ALARM LOW
// and on stderr the clocks, and each wait of the host before an item
// ("wait ITEM CLOCKS"): the clocks the epoch control held the items back.
#include "VmkTsDetect.h"
#include "verilated.h"
#include <cstdio>
#include <cstdint>
#include <string>
#include <vector>
#include <iostream>

typedef __int128 i128;
typedef unsigned __int128 u128;

static void setBits(uint32_t* w, int lo, int width, u128 v) {
  for (int i = 0; i < width; i++) {
    int b = lo + i;
    uint32_t bit = (uint32_t)((v >> i) & 1);
    w[b / 32] = (w[b / 32] & ~(1u << (b % 32))) | (bit << (b % 32));
  }
}

static i128 getBits(const uint32_t* w, int lo, int width, bool sign) {
  u128 v = 0;
  for (int i = 0; i < width; i++) {
    int b = lo + i;
    v |= (u128)((w[b / 32] >> (b % 32)) & 1) << i;
  }
  if (sign && ((v >> (width - 1)) & 1)) v |= ~(u128)0 << width;
  return (i128)v;
}

static std::string dec(i128 v) {
  if (v == 0) return "0";
  bool neg = v < 0;
  u128 u = neg ? -(u128)v : (u128)v;
  std::string s;
  while (u) { s.insert(s.begin(), char('0' + int(u % 10))); u /= 10; }
  return neg ? "-" + s : s;
}

int main(int argc, char** argv) {
  Verilated::commandArgs(argc, argv);
  std::vector<std::pair<long long, long long>> items;
  std::string tag;
  long long fx, x;
  while (std::cin >> tag >> fx >> x) {
    if (tag != "i") return 2;
    items.push_back({fx, x});
  }
  VmkTsDetect m;
  auto tick = [&]() { m.CLK = 0; m.eval(); m.CLK = 1; m.eval(); };
  m.RST_N = 0; tick(); tick(); m.RST_N = 1;
  std::string verdicts;
  size_t put = 0;
  long clocks = 0, wait = 0, waitTotal = 0;
  bool finished = false;
  for (;;) {
    m.EN_put = 0; m.EN_verdict = 0; m.EN_finish = 0;
    m.eval();
    if (m.RDY_verdict) { m.EN_verdict = 1; verdicts += m.verdict ? '1' : '0'; }
    if (put < items.size()) {
      if (m.RDY_put) {
        setBits(m.put_it.data(), 64, 33, (u128)(i128)items[put].first);
        setBits(m.put_it.data(), 0, 64, (u128)(i128)items[put].second);
        m.EN_put = 1;
        if (wait > 0) { fprintf(stderr, "wait %zu %ld\n", put, wait); waitTotal += wait; }
        wait = 0;
        put++;
      } else if (m.refused) {
        break;
      } else {
        wait++;
      }
    } else if (!finished && m.RDY_finish) {
      m.EN_finish = 1;
      finished = true;
    }
    tick(); clocks++;
    m.EN_put = 0; m.EN_verdict = 0; m.EN_finish = 0;
    m.eval();
    if ((finished || m.refused) && m.RDY_m && verdicts.size() == put) break;
    if (clocks > 100000000L) { fprintf(stderr, "no end after 1e8 clocks\n"); return 1; }
  }
  // the verdicts of the items taken before a refusal
  while (verdicts.size() < put) {
    m.eval();
    if (m.RDY_verdict) { m.EN_verdict = 1; verdicts += m.verdict ? '1' : '0'; }
    tick(); clocks++; m.EN_verdict = 0;
    if (clocks > 100000000L) return 1;
  }
  m.eval();
  while (!m.RDY_m) { tick(); clocks++; m.eval(); if (clocks > 100000000L) return 1; }
  printf("verdicts %s\n", verdicts.c_str());
  printf("refused %d\n", int(m.refused));
  // TsM: n 31 | s 63 | ss 93 | inAlarm 31
  const uint32_t* w = m.m.data();
  printf("m %s %s %s %s\n", dec(getBits(w, 187, 31, false)).c_str(), dec(getBits(w, 124, 63, true)).c_str(),
         dec(getBits(w, 31, 93, false)).c_str(), dec(getBits(w, 0, 31, false)).c_str());
  // TsQState: mean 57 | var 71 | up 60 | down 60 | y 61 | seen 9 | alarm 1 | low 1
  const uint32_t* q = m.q.data();
  printf("q %s %s %s %s %s %s %d %d\n", dec(getBits(q, 263, 57, true)).c_str(), dec(getBits(q, 192, 71, false)).c_str(),
         dec(getBits(q, 132, 60, false)).c_str(), dec(getBits(q, 72, 60, false)).c_str(),
         dec(getBits(q, 11, 61, false)).c_str(), dec(getBits(q, 2, 9, false)).c_str(), int((q[0] >> 1) & 1), int(q[0] & 1));
  fprintf(stderr, "clocks %ld items %zu waited %ld\n", clocks, put, waitTotal);
  return 0;
}
