// SPDX-License-Identifier: LicenseRef-Proprietary
// tsdetect's Q as a circuit: the baseline (mean, variance), the two CUSUMs,
// the alarm and y ≈ 1/√var, at 40 fraction bits (spec/bpu.md 3.6: σ >=
// 2^-8), as bench/tsfixed.rs mirrors it in Rust.
//
// Q's loop runs through serial products: σ = var·y for the CUSUMs and the
// alarm, then the baseline's update, then two Newton steps on y, three
// products each. A language does not shorten that (spec/open.md OPEN-6),
// so here it is a multi-cycle machine with one multiplier: each clock
// takes the product of the operands the clock before set, and sets the
// next; no comparison runs on behind a product in the same clock. An item
// takes 11 clocks: put, σ, α·d (with the CUSUMs and the alarm from the σ
// held), α·d², (1-α)·(var + α·d²),
// and 3 for each Newton step (v·y, v·y², y·(1.5 - t/2)); a reseed of y,
// outside warm-up rare, adds 2.
//
// α is a table, 1/(n+1) rounded to 40 bits for n < SPAN = 256, then 2^-8,
// indexed by the count of items seen, which is all of `seen` Q needs: it
// counts up to SPAN and stays. K, H, L and CAP are powers of two, so
// shifts. Products floor, as ρ's fixed point does. The baseline's update
// is computed whatever the alarm, and the alarm selects it.

package TsQ;

import Vector :: *;

typedef 40 TF;
typedef Int#(74) W;          // every operand and product: var + α·d² < 2^72

typedef struct {
  Int#(57) mean;             // 17.40
  UInt#(71) variance;        // 31.40
  UInt#(60) up;              // 20.40: at most CAP·σ, σ < 2^15
  UInt#(60) down;
  UInt#(61) y;               // 21.40: 1/√var, the seed at most 2^20
  UInt#(9) seen;             // up to SPAN
  Bool alarm;
  Bool low;                  // a past item read a variance below 2^-16
} TsQState deriving (Bits, Eq, FShow);

interface TsQ;
  method Action put(Int#(64) x28);   // x at 28 fraction bits, |x| < 2^15
  method TsQState q;                 // ready when no item is in flight
endinterface

typedef enum { Idle, Sig, Ad, Add, Vc, NA, NT, NY } Phase deriving (Bits, Eq);

function W mulF(W a, W b);
  Int#(148) p = signExtend(a) * signExtend(b);
  return truncate(p >> valueOf(TF));
endfunction

(* synthesize *)
module mkTsQ(TsQ);
  Integer one = 2 ** valueOf(TF);
  W oneW = fromInteger(one);

  Reg#(Int#(57)) mean <- mkReg(0);
  Reg#(UInt#(71)) variance <- mkReg(0);
  Reg#(UInt#(60)) up <- mkReg(0);
  Reg#(UInt#(60)) down <- mkReg(0);
  Reg#(UInt#(61)) y <- mkReg(0);
  Reg#(UInt#(9)) seen <- mkReg(0);
  Reg#(Bool) alarm <- mkReg(False);
  // tsdetect's declared σ >= 2^-8, as the variance Q keeps: set when an
  // item after warm-up reads a variance below 2^-16, that is with all its
  // bits from 2^-16 up 0 (a NOR, no comparison's carry), and kept. It
  // reads the variance and the count and feeds nothing in Q's loop.
  Reg#(Bool) low <- mkReg(False);

  // 1/(n+1) at 40 fraction bits, rounded
  function UInt#(41) recipAt(Integer i) = fromInteger((one + (i + 1) / 2) / (i + 1));
  Vector#(256, UInt#(41)) recip = genWith(recipAt);

  Reg#(Phase) ph <- mkReg(Idle);
  Reg#(W) mA <- mkReg(0);
  Reg#(W) mB <- mkReg(0);
  W pr = mulF(mA, mB);
  Reg#(W) d <- mkReg(0);
  Reg#(W) alpha <- mkReg(0);
  Reg#(W) ad <- mkReg(0);
  Reg#(W) sigmaR <- mkReg(0);
  Reg#(Bool) alarmN <- mkReg(False);
  Reg#(W) yc <- mkReg(0);
  Reg#(Bool) second <- mkReg(False);
  Reg#(Bool) reseeded <- mkReg(False);

  W v = unpack(zeroExtend(pack(variance)));

  function Action check(Bool ok, String what);
    action
      if (!ok) begin
        $display("TsQ: %s leaves its declared width", what);
        $finish(1);
      end
    endaction
  endfunction

  // σ = var·y, held a clock, so that no comparison runs on behind the
  // product; the clock after compares while the multiplier takes α·d
  rule sig (ph == Sig);
    sigmaR <= pr;
    mA <= alpha;
    mB <= d;
    ph <= Ad;
  endrule

  // the CUSUMs and the alarm from the σ held, and α·d from the multiplier
  rule adr (ph == Ad);
    W sigma = sigmaR;
    W slack = sigma >> 1;
    W cap = sigma << 4;
    W u = unpack(zeroExtend(pack(up))) + d - slack;
    W w = unpack(zeroExtend(pack(down))) - d - slack;
    W un = min(max(u, 0), cap);
    W dn = min(max(w, 0), cap);
    Bool a = alarm ? !(un < sigma && dn < sigma)
                   : (seen >= 256 && (un > sigma << 3 || dn > sigma << 3));
    check(un < fromInteger(2 ** 60) && dn < fromInteger(2 ** 60), "a CUSUM");
    up <= unpack(truncate(pack(un)));
    down <= unpack(truncate(pack(dn)));
    alarmN <= a;
    ad <= pr;
    mA <= pr;
    mB <= d;
    ph <= Add;
  endrule

  rule addr (ph == Add);
    mA <= oneW - alpha;
    mB <= v + pr;
    ph <= Vc;
  endrule

  // the baseline learns only from what it calls normal
  rule vc (ph == Vc);
    W vn = alarmN ? v : pr;
    W mn = alarmN ? signExtend(mean) : signExtend(mean) + ad;
    check(vn >= 0 && vn < fromInteger(2 ** 71), "the variance");
    check(mn >= -fromInteger(2 ** 56) && mn < fromInteger(2 ** 56), "the mean");
    variance <= unpack(truncate(pack(vn)));
    mean <= truncate(mn);
    alarm <= alarmN;
    if (seen < 256) seen <= seen + 1;
    if (vn == 0) begin
      y <= 0;
      ph <= Idle;
    end else begin
      yc <= unpack(zeroExtend(pack(y)));
      second <= False;
      reseeded <= False;
      mA <= vn;
      mB <= unpack(zeroExtend(pack(y)));
      ph <= NA;
    end
  endrule

  // Newton: v·y, then v·y², then y·(1.5 - t/2)
  rule na (ph == NA);
    mA <= pr;
    mB <= yc;
    ph <= NT;
  endrule

  rule nt (ph == NT);
    W t = pr;
    if (!reseeded && !(t > oneW / 4 && t < oneW * 9 / 4)) begin
      // var in [2^e, 2^(e+1)): y0 = 2^-⌈e/2⌉, so var·y0² is in [0.5, 2)
      UInt#(9) lz = zeroExtend(countZerosMSB(pack(variance)));
      Int#(9) bl = 71 - unpack(pack(lz));
      Int#(9) e = bl - 1 - fromInteger(valueOf(TF));
      Int#(9) s = (e + 1) >> 1;
      UInt#(9) sp = unpack(pack(s));
      UInt#(9) sn = unpack(pack(-s));
      W y0 = s >= 0 ? oneW >> sp : oneW << sn;
      yc <= y0;
      reseeded <= True;
      mA <= v;
      mB <= y0;
      ph <= NA;
    end else begin
      mA <= yc;
      mB <= oneW + oneW / 2 - (t >> 1);
      ph <= NY;
    end
  endrule

  rule ny (ph == NY);
    if (!second) begin
      yc <= pr;
      second <= True;
      reseeded <= False;
      mA <= v;
      mB <= pr;
      ph <= NA;
    end else begin
      check(pr >= 0 && pr < fromInteger(2 ** 61), "y");
      y <= unpack(truncate(pack(pr)));
      ph <= Idle;
    end
  endrule

  method Action put(Int#(64) x28) if (ph == Idle);
    W xf = signExtend(x28) << (valueOf(TF) - 28);
    if (seen == 0) begin
      mean <= truncate(xf);
      seen <= 1;
    end else begin
      d <= xf - signExtend(mean);
      if (seen >= 256 && (pack(variance) >> (valueOf(TF) - 16)) == 0) low <= True;
      alpha <= unpack(zeroExtend(pack(recip[min(seen, 255)])));
      mA <= v;
      mB <= unpack(zeroExtend(pack(y)));
      ph <= Sig;
    end
  endmethod

  method TsQState q if (ph == Idle);
    return TsQState { mean: mean, variance: variance, up: up, down: down, y: y, seen: seen, alarm: alarm, low: low };
  endmethod
endmodule

endpackage
