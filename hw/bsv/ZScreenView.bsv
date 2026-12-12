// SPDX-License-Identifier: LicenseRef-Proprietary
// zscreen's view as a circuit: what `view` computes once an epoch, from the
// whole stream's M (n, S, SS) and Q, for the lane (ZScreenLane's View).
//
//   bounds: as zscreen::exact_bounds, exactly: with T = 16·max(0, n·SS − S²)
//           and r = ⌊√T⌋, hi = ⌊(S + r)/n⌋ and lo = ⌈(S − r)/n⌉;
//           ±NO_BOUND while n = 0
//   mean:   Q's mean at 28 fraction bits, by a shift that floors
//   1/var:  scaled into [1, 4) by 4^k: with V the variance at 40 fraction
//           bits and e = 40 + 2k the least even e with 2^e >= V, 2^e/V lies
//           in [1, 4), the same k as zscreen::scale; invVar = ⌊2^(e+28)/V⌋.
//           0, and k = 0, while Q has seen nothing or V = 0
//
// The view is made once an epoch, so its arithmetic is sequential, one bit a
// clock: the two products by shifts and additions, the square root digit by
// digit, the divisions bit by bit. No wide product or divider is built, and
// no long combinational path. About 190 clocks for the bounds, with 1/var
// alongside.
//
// Declared: n <= EXACT_MAX_N = 1,518,500,249, the count up to which
// exact_bounds is exact in i128 (zscreen.rs); with |fx| <= 2^31, then
// |S| < 2^62 and SS < 2^93. Past it the view is over, as Rust's: its bounds
// are ±NO_BOUND and it admits no item, so the run stops at that boundary
// (Bss::admits). The run stops at the first boundary past it, so n there is
// at most EXACT_MAX_N + E, which N, S and SS still hold.

package ZScreenView;

import ZScreenLane :: *;
import ZScreenQ :: *;

typedef UInt#(31) N;
typedef Int#(63) S;
typedef UInt#(93) SS;

// zscreen's declared count; a test build may lower it (-D EXACT_MAX_N=L,
// bench/zcircuit.rs --limit L) to reach the refusal in simulation
`ifndef EXACT_MAX_N
`define EXACT_MAX_N 1518500249
`endif
Integer exactMaxN = `EXACT_MAX_N;
Integer noBound = 1099511627776;   // 2^40

interface ZScreenView;
  method Action start(N n, S s, SS ss, QState q);
  method View view;                // ready once start's view is done
  method Bool over;                // with it: n past EXACT_MAX_N, admit no item
endinterface

typedef enum { Idle, Mul, Sqrt, Div, Fin, Done } BPhase deriving (Bits, Eq);
typedef enum { Idle, Scale, Div, Done } IPhase deriving (Bits, Eq);

(* synthesize *)
module mkZScreenView(ZScreenView);
  // ---- bounds
  Reg#(BPhase) bp <- mkReg(Idle);
  Reg#(UInt#(7)) bi <- mkReg(0);
  Reg#(N) n <- mkReg(0);
  Reg#(S) s <- mkReg(0);
  // n·SS and S², by shifts and additions over the bits of n and |S|
  Reg#(UInt#(124)) mc1 <- mkReg(0);   // SS·2^i
  Reg#(UInt#(124)) acc1 <- mkReg(0);  // n·SS
  Reg#(UInt#(62)) bits2 <- mkReg(0);  // |S| >> i
  Reg#(UInt#(124)) mc2 <- mkReg(0);   // |S|·2^i
  Reg#(UInt#(124)) acc2 <- mkReg(0);  // S²
  // ⌊√T⌋ digit by digit, T < 2^128, its pairs taken from the top
  Reg#(UInt#(128)) t <- mkReg(0);
  Reg#(UInt#(64)) root <- mkReg(0);
  Reg#(UInt#(67)) rem <- mkReg(0);
  // the two divisions by n: |S + r| and |r − S|, both below 2^64
  Reg#(UInt#(65)) numHi <- mkReg(0);
  Reg#(UInt#(65)) numLo <- mkReg(0);
  Reg#(Bool) negHi <- mkReg(False);
  Reg#(Bool) negLo <- mkReg(False);
  Reg#(UInt#(32)) remHi <- mkReg(0);
  Reg#(UInt#(32)) remLo <- mkReg(0);
  Reg#(Int#(42)) lo <- mkReg(0);
  Reg#(Int#(42)) hi <- mkReg(0);
  Reg#(Bool) isOver <- mkReg(False);

  // ---- 1/var
  Reg#(IPhase) ip <- mkReg(Idle);
  Reg#(Var) v <- mkReg(0);
  Reg#(UInt#(7)) e <- mkReg(0);
  Reg#(UInt#(7)) ii <- mkReg(0);       // dividend bit, from e + 28 down
  Reg#(UInt#(72)) irem <- mkReg(0);
  Reg#(UInt#(30)) iq <- mkReg(0);
  Reg#(Int#(64)) mean <- mkReg(0);

  rule mul (bp == Mul);
    if ((n >> bi) % 2 == 1) acc1 <= acc1 + mc1;
    if (bits2 % 2 == 1) acc2 <= acc2 + mc2;
    mc1 <= mc1 << 1;
    mc2 <= mc2 << 1;
    bits2 <= bits2 >> 1;
    if (bi == 61) begin
      // the last bit of |S|; n has only 31, so acc1 is done by now
      UInt#(124) a2 = acc2 + (bits2 % 2 == 1 ? mc2 : 0);
      Int#(126) spread = unpack(zeroExtend(pack(acc1))) - unpack(zeroExtend(pack(a2)));
      UInt#(125) sp = spread < 0 ? 0 : truncate(unpack(pack(spread)));
      t <= zeroExtend(sp) << 4;
      root <= 0;
      rem <= 0;
      bi <= 63;
      bp <= Sqrt;
    end else
      bi <= bi + 1;
  endrule

  // T moves up two bits a clock, so each digit pair is its top two bits:
  // no shifter picks a pair by the digit's index
  rule sqrt (bp == Sqrt);
    UInt#(2) pair = truncate(t >> 126);
    t <= t << 2;
    UInt#(67) r2 = (rem << 2) | zeroExtend(pair);
    UInt#(67) trial = (zeroExtend(root) << 2) | 1;
    UInt#(64) root2 = root << 1;
    if (r2 >= trial) begin
      rem <= r2 - trial;
      root2 = root2 | 1;
    end else
      rem <= r2;
    root <= root2;
    if (bi == 0) begin
      // hi = ⌊(S + r)/n⌋, lo = −⌊(r − S)/n⌋
      Int#(66) a = signExtend(s) + unpack(zeroExtend(pack(root2)));
      Int#(66) b = unpack(zeroExtend(pack(root2))) - signExtend(s);
      negHi <= a < 0;
      negLo <= b < 0;
      numHi <= truncate(unpack(pack(a < 0 ? -a : a)));
      numLo <= truncate(unpack(pack(b < 0 ? -b : b)));
      remHi <= 0;
      remLo <= 0;
      bi <= 64;
      bp <= Div;
    end else
      bi <= bi - 1;
  endrule

  // one quotient bit of each division a clock; the quotient takes the
  // dividend's place as its bits leave
  function Tuple2#(UInt#(65), UInt#(32)) divStep(UInt#(65) num, UInt#(32) r);
    UInt#(1) top = truncate(num >> 64);
    UInt#(33) r2 = (zeroExtend(r) << 1) | zeroExtend(top);
    UInt#(65) num2 = num << 1;
    if (r2 >= zeroExtend(n)) begin
      r2 = r2 - zeroExtend(n);
      num2 = num2 | 1;
    end
    return tuple2(num2, truncate(r2));
  endfunction

  function Int#(42) floorDiv(UInt#(65) q, UInt#(32) r, Bool neg);
    Int#(42) qi = unpack(truncate(pack(q)));
    return neg ? -qi - (r != 0 ? 1 : 0) : qi;
  endfunction

  rule div (bp == Div);
    match {.qh, .rh} = divStep(numHi, remHi);
    match {.ql, .rl} = divStep(numLo, remLo);
    numHi <= qh;
    remHi <= rh;
    numLo <= ql;
    remLo <= rl;
    if (bi == 0) bp <= Fin; else bi <= bi - 1;
  endrule

  // the floor's correction and lo's negation, a clock after the last
  // quotient bit rather than behind it
  rule fin (bp == Fin);
    hi <= floorDiv(numHi, remHi, negHi);
    lo <= -floorDiv(numLo, remLo, negLo);
    bp <= Done;
  endrule

  // e: the least even e with 2^e >= V, two at a time; V up to 2^71 − 1
  // takes e = 72, so 2^e needs 73 bits
  rule scale (ip == Scale);
    if ((UInt#(73)'(1) << e) >= zeroExtend(v)) begin
      ii <= e + 28;
      irem <= 0;
      iq <= 0;
      ip <= Div;
    end else
      e <= e + 2;
  endrule

  // ⌊2^(e+28)/V⌋, one bit of the dividend a clock
  rule idiv (ip == Div);
    UInt#(72) r2 = (irem << 1) | (ii == e + 28 ? 1 : 0);
    UInt#(30) q2 = iq << 1;
    if (r2 >= zeroExtend(v)) begin
      r2 = r2 - zeroExtend(v);
      q2 = q2 | 1;
    end
    irem <= r2;
    iq <= q2;
    if (ii == 0) ip <= Done; else ii <= ii - 1;
  endrule

  method Action start(N n0, S s0, SS ss0, QState q) if ((bp == Idle || bp == Done) && (ip == Idle || ip == Done));
    n <= n0;
    s <= s0;
    mc1 <= zeroExtend(ss0);
    acc1 <= 0;
    UInt#(63) absS = unpack(pack(s0 < 0 ? -s0 : s0));
    bits2 <= truncate(absS);
    mc2 <= zeroExtend(absS);
    acc2 <= 0;
    bi <= 0;
    Bool past = n0 > fromInteger(exactMaxN);
    isOver <= past;
    if (n0 == 0 || past) begin
      lo <= -fromInteger(noBound);
      hi <= fromInteger(noBound);
      bp <= Done;
    end else
      bp <= Mul;
    mean <= signExtend(q.mean >> (valueOf(QFrac) - 28));
    v <= q.variance;
    e <= 0;
    ip <= (q.seen && q.variance != 0) ? Scale : Done;
    iq <= 0;
  endmethod

  method View view if (bp == Done && ip == Done);
    Bool none = iq == 0;
    // k = (e − 40)/2, in [−20, 16] for V within 31.40
    Int#(8) ek = unpack(zeroExtend(pack(e)));
    Int#(8) k = (ek - 40) >> 1;
    Int#(64) iv = unpack(zeroExtend(pack(iq)));
    return View { lo: lo, hi: hi, mean: mean, invVar: iv, k: none ? 0 : truncate(k) };
  endmethod

  method Bool over if (bp == Done && ip == Done);
    return isOver;
  endmethod
endmodule

endpackage
