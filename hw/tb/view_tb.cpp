// SPDX-License-Identifier: LicenseRef-Proprietary
// Drives mkZScreenView through Verilator from a script on stdin, as
// `qfixed --trace` or `qfixed --view-edges` writes it:
//   v N S SS MEAN VAR SEEN    M (count, Σ fx, Σ fx²) and Q (raw, decimal)
// Output, for each: "v LO HI MEAN INVVAR K OVER" (decimal, raw fixed point), and
// on stderr the most clocks one view took.
#include "VmkZScreenView.h"
#include "verilated.h"
#include <cstdio>
#include <cstdint>
#include <string>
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

static i128 parse(const std::string& s) {
  bool neg = s[0] == '-';
  u128 v = 0;
  for (size_t i = neg ? 1 : 0; i < s.size(); i++) v = v * 10 + (s[i] - '0');
  return neg ? -(i128)v : (i128)v;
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
  VmkZScreenView m;
  auto tick = [&]() { m.CLK = 0; m.eval(); m.CLK = 1; m.eval(); };
  m.RST_N = 0; tick(); tick(); m.RST_N = 1;
  long most = 0;
  std::string tag, n, s, ss, mean, var, seen;
  while (std::cin >> tag >> n >> s >> ss >> mean >> var >> seen) {
    if (tag != "v") return 2;
    while (!m.RDY_start) tick();
    m.start_n = (uint32_t)parse(n);
    m.start_s = (uint64_t)parse(s) & ((1ull << 63) - 1);
    setBits(m.start_ss.data(), 0, 93, (u128)parse(ss));
    // QState: mean (57) | variance (71) | seen (1)
    setBits(m.start_q.data(), 72, 57, (u128)parse(mean));
    setBits(m.start_q.data(), 1, 71, (u128)parse(var));
    setBits(m.start_q.data(), 0, 1, seen == "1");
    m.EN_start = 1; tick(); m.EN_start = 0;
    long c = 1;
    m.eval();
    while (!m.RDY_view) {
      tick(); c++; m.eval();
      if (c > 1000) { fprintf(stderr, "no view after 1000 clocks\n"); return 1; }
    }
    if (c > most) most = c;
    const uint32_t* w = m.view.data();
    printf("v %s %s %s %s %s %d\n", dec(getBits(w, 176, 42, true)).c_str(), dec(getBits(w, 134, 42, true)).c_str(),
           dec(getBits(w, 70, 64, true)).c_str(), dec(getBits(w, 6, 64, true)).c_str(), dec(getBits(w, 0, 6, true)).c_str(),
           int(m.over));
  }
  fprintf(stderr, "clocks %ld\n", most);
  return 0;
}
