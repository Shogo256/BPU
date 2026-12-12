// SPDX-License-Identifier: LicenseRef-Proprietary
// zscreen's Q as a circuit: the EWMA mean and variance that advance keeps,
// in fixed point with 40 fraction bits (spec/bpu.md 3.6: σ >= 2^-8).
//
// Q is a recurrence, each item reading the Q the one before left, so it is
// not an array program for ρ: it is registers and a rule, here in Bluespec.
// The update, with α = 2^-6 and shifts that floor, as bench/qfixed.rs
// mirrors it in Rust:
//   first item:  mean = x, var = 0
//   then:        d = x - mean; mean += d >> 6;
//                t = var + ((d·d >> 40) >> 6); var = t - (t >> 6)
//
// Only the mean is a loop from one clock to the next: a subtraction, a
// shift and an addition. The square reads d alone, so it leaves the loop
// and runs as a pipeline into the variance, whose own loop is an addition,
// a shift and a subtraction. Q is read once an epoch, for the view, when no
// item is in flight.
//
// Widths: x comes at 28 fraction bits with |x| < 2^15, as the lane takes it;
// rounding x to 28 bits can reach 2^15 itself, so the mean holds [-2^15,
// 2^15]: Int#(57) with 40 fraction bits. |d| <= 2^16, so the square shifted
// by 46 is below 2^66. The variance stays below 2^30 for such inputs (it is
// a weighted variance of values within a range of 2^16), held at 31.40;
// the simulation stops if it ever would not fit.

package ZScreenQ;

typedef 40 QFrac;
typedef Int#(57) Mean;       // 17.40, signed
typedef UInt#(71) Var;       // 31.40
typedef UInt#(57) AbsD;      // |d| <= 2^56
typedef UInt#(67) Sq;        // (d·d) >> 46 < 2^66

typedef struct {
  Mean mean;
  Var variance;
  Bool seen;
} QState deriving (Bits, Eq, FShow);

interface ZScreenQ;
  // One item, x at 28 fraction bits, as the lane's Item carries it.
  method Action put(Int#(64) x28);
  // Q after every item put so far: ready when none is in flight.
  method QState q;
endinterface

(* synthesize *)
module mkZScreenQ(ZScreenQ);
  Reg#(Mean) mean <- mkReg(0);
  Reg#(Var) variance <- mkReg(0);
  Reg#(Bool) seen <- mkReg(False);
  // the variance's pipeline: |d| of the item put last clock, then its square
  RWire#(AbsD) dIn <- mkRWire;
  Reg#(Maybe#(AbsD)) s1 <- mkReg(tagged Invalid);
  Reg#(Maybe#(Sq)) s2 <- mkReg(tagged Invalid);

  (* fire_when_enabled, no_implicit_conditions *)
  rule step;
    s1 <= dIn.wget;
    case (s1) matches
      tagged Valid .a: begin
        UInt#(114) a2 = zeroExtend(a) * zeroExtend(a);
        s2 <= tagged Valid truncate(a2 >> (valueOf(QFrac) + 6));
      end
      tagged Invalid: s2 <= tagged Invalid;
    endcase
    if (s2 matches tagged Valid .p) begin
      UInt#(72) t = zeroExtend(variance) + zeroExtend(p);
      UInt#(72) v = t - (t >> 6);
      if (v >= (1 << 71)) begin
        $display("ZScreenQ: the variance overflows 31.40");
        $finish(1);
      end
      variance <= truncate(v);
    end
  endrule

  method Action put(Int#(64) x28);
    Mean x = truncate(x28 << (valueOf(QFrac) - 28));
    if (!seen) begin
      mean <= x;
      seen <= True;
    end else begin
      Int#(58) d = signExtend(x) - signExtend(mean);
      mean <= truncate(signExtend(mean) + (d >> 6));
      UInt#(58) ad = unpack(pack(d < 0 ? -d : d));
      dIn.wset(truncate(ad));
    end
  endmethod

  method QState q if (!isValid(s1) && !isValid(s2));
    return QState { mean: mean, variance: variance, seen: seen };
  endmethod
endmodule

endpackage
