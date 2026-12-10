// SPDX-License-Identifier: AGPL-3.0-only
// zscreen's M lane as a circuit: what RustLanes::segment does in software.
//
// The per-item arithmetic comes from ρ (hw/rho/*.rho, one program per
// output, each a [Rows, 1] frame compiled by rhoc --emit-sv). This module
// fills in what ρ's circuits leave out (spec/open.md DESIGN-8): the input
// FIFO and backpressure, framing, the reset between frames, collecting the
// outputs, M in registers whose widths are declared here, and the verdicts.
//
// A segment: start(view), put each item, flush, then read result. The view
// is fixed for the segment, as in software; the epoch and Q stay in Rust.
//
// Two rules from ρ's circuits shape the framing:
//   - a frame's cells must enter on consecutive clocks: a gap inside a frame
//     misaligns stages that combine a computed value with a source
//     (measured: qhl, qll and bin go wrong, pass and the limbs do not);
//   - a circuit has no ready, so its outputs cannot be held back: a frame
//     starts only when the verdict FIFO has room for all of it.

package ZScreenLane;

import FIFOF :: *;
import Vector :: *;

// Rows of one frame: the shape the ρ programs are compiled at (hw/build.sh
// passes ROWS to both).
`ifndef ROWS
`define ROWS 64
`endif
typedef `ROWS Rows;
typedef UInt#(TAdd#(TLog#(Rows), 1)) RowCount;
// Depths that follow the ρ circuits' latencies, which hw/build.sh reads from
// rhoc and passes in: OUTQ holds the outputs a fast circuit puts out while
// the slowest catches up (the spread of the latencies, and room to spare);
// INFLIGHT holds the rows fed before their first outputs come back.
`ifndef OUTQ
`define OUTQ 16
`endif
`ifndef INFLIGHT
`define INFLIGHT 32
`endif
// Items in one segment at most, as a count's width: 2^21.
typedef 22 CountBits;
typedef 32 Bins;
// Fraction bits of the ρ programs' cells: 16 for decide and contribute,
// 28 for record (16 lost up to 31 bins against Rust's f64; 28 matched).
typedef 16 FracInt;
typedef 28 FracBin;

typedef struct {
   Int#(42) lo;      // an item passes when fx < lo or fx > hi;
   Int#(42) hi;      // |lo|, |hi| <= NO_BOUND = 2^40, which 41 bits do not hold
   Int#(64) mean;    // fixed point, FracBin fraction bits
   Int#(64) invVar;  // 1/var · 4^k in [1, 4), fixed point, FracBin; 0 while there is no spread
   Int#(6) k;        // the record scales x − mean by 2^-k, |k| <= 31
} View deriving (Bits, Eq);
// The view scales 1/var into [1, 4) by 4^k and the record reads
// (d·2^-k)² · (1/var)·4^k, the same z², so that 1/var keeps its significant
// bits however large or small: at 28 fraction bits 1/var = 6.9e-7 is 185,
// 0.3% off, and 1e12 does not fit at all (hw/rho/bin.rho clips d first, so
// the scaled value stays within ±8).

typedef struct {
   Int#(33) fx;      // the item's fixed-point image, |fx| <= 2^31
   Int#(64) x;       // the item as read, fixed point, FracBin fraction bits
} Item deriving (Bits, Eq);

// M of one segment of at most 2^21 items, the limb sums as the ρ kernel
// keeps them (software widens them to S and SS). With fx = H·2^16 + L,
// |H| <= 2^15 and 0 <= L < 2^16, each width holds 2^21 terms.
typedef struct {
   UInt#(CountBits) n;
   Int#(38) sh;      // Σ H,    |Σ| <= 2^36
   UInt#(37) sl;     // Σ L,     Σ  <  2^37
   UInt#(52) qhh;    // Σ H·H,   Σ  <= 2^51
   Int#(53) qhl;     // Σ H·L,  |Σ| <  2^52
   UInt#(53) qll;    // Σ L·L,   Σ  <  2^53
   Int#(33) minF;
   Int#(33) maxF;
   Vector#(Bins, UInt#(CountBits)) hist;
} M deriving (Bits, Eq);

function M mEmpty() =
   M { n: 0, sh: 0, sl: 0, qhh: 0, qhl: 0, qll: 0,
       minF: maxBound, maxF: minBound, hist: replicate(0) };

// ---- the ρ circuits ------------------------------------------------------

interface Rho1;          // one input space
   method Action restart();
   method Action feed(Int#(64) a);
   method Bool valid;
   method Int#(64) out;
endinterface

interface Rho3;          // three input spaces, in the program's port order
   method Action restart();
   method Action feed(Int#(64) a, Int#(64) b, Int#(64) c);
   method Bool valid;
   method Int#(64) out;
endinterface

interface Rho5;          // five input spaces, in the program's port order
   method Action restart();
   method Action feed(Int#(64) a, Int#(64) b, Int#(64) c, Int#(64) d, Int#(64) e);
   method Bool valid;
   method Int#(64) out;
endinterface

import "BVI" rho_pass = module mkRhoPass(Rho3);
   default_clock clk(clk, (*unused*) clk_gate);
   default_reset no_reset;
   method restart() enable(rst);
   method feed(in_FX, in_LO, in_HI) enable(in_valid);
   method out_valid valid;
   method out_OUTPUT out;
   schedule (restart, feed, valid, out) CF (restart, feed, valid, out);
endmodule

import "BVI" rho_bin = module mkRhoBin(Rho5);
   default_clock clk(clk, (*unused*) clk_gate);
   default_reset no_reset;
   method restart() enable(rst);
   method feed(in_X, in_MEAN, in_LIM, in_SCALE, in_INVVAR) enable(in_valid);
   method out_valid valid;
   method out_OUTPUT out;
   schedule (restart, feed, valid, out) CF (restart, feed, valid, out);
endmodule

import "BVI" rho_limbh = module mkRhoLimbh(Rho1);
   default_clock clk(clk, (*unused*) clk_gate);
   default_reset no_reset;
   method restart() enable(rst);
   method feed(in_FX) enable(in_valid);
   method out_valid valid;
   method out_OUTPUT out;
   schedule (restart, feed, valid, out) CF (restart, feed, valid, out);
endmodule

import "BVI" rho_limbl = module mkRhoLimbl(Rho1);
   default_clock clk(clk, (*unused*) clk_gate);
   default_reset no_reset;
   method restart() enable(rst);
   method feed(in_FX) enable(in_valid);
   method out_valid valid;
   method out_OUTPUT out;
   schedule (restart, feed, valid, out) CF (restart, feed, valid, out);
endmodule

import "BVI" rho_qhh = module mkRhoQhh(Rho1);
   default_clock clk(clk, (*unused*) clk_gate);
   default_reset no_reset;
   method restart() enable(rst);
   method feed(in_FX) enable(in_valid);
   method out_valid valid;
   method out_OUTPUT out;
   schedule (restart, feed, valid, out) CF (restart, feed, valid, out);
endmodule

import "BVI" rho_qhl = module mkRhoQhl(Rho1);
   default_clock clk(clk, (*unused*) clk_gate);
   default_reset no_reset;
   method restart() enable(rst);
   method feed(in_FX) enable(in_valid);
   method out_valid valid;
   method out_OUTPUT out;
   schedule (restart, feed, valid, out) CF (restart, feed, valid, out);
endmodule

import "BVI" rho_qll = module mkRhoQll(Rho1);
   default_clock clk(clk, (*unused*) clk_gate);
   default_reset no_reset;
   method restart() enable(rst);
   method feed(in_FX) enable(in_valid);
   method out_valid valid;
   method out_OUTPUT out;
   schedule (restart, feed, valid, out) CF (restart, feed, valid, out);
endmodule

// ---- the lane ------------------------------------------------------------

interface ZScreenLane;
   method Action start(View v);
   method Action put(Item it);
   method Action flush();
   method ActionValue#(Bool) verdict;   // True: the item passes
   method M result;
endinterface

// The fixed-point cell of an integer v, with f fraction bits.
function Int#(64) toCell(Int#(n) v, Integer f) provisos (Add#(n, a__, 64));
   Int#(64) w = signExtend(v);
   return w << f;
endfunction

// The whole part of a cell, f fraction bits (the cells here are whole).
function Int#(64) whole(Int#(64) c, Integer f) = c >> f;

(* synthesize *)
module mkZScreenLane(ZScreenLane);
   Integer rows = valueOf(Rows);
   Integer fi = valueOf(FracInt);
   Integer fb = valueOf(FracBin);

   Rho3 rPass  <- mkRhoPass;
   Rho5 rBin   <- mkRhoBin;
   Rho1 rLimbh <- mkRhoLimbh;
   Rho1 rLimbl <- mkRhoLimbl;
   Rho1 rQhh   <- mkRhoQhh;
   Rho1 rQhl   <- mkRhoQhl;
   Rho1 rQll   <- mkRhoQll;

   Reg#(View) view <- mkRegU;
   Reg#(M) m <- mkReg(mEmpty);

   // Items wait here until a whole frame is in; put stalls when it is full.
   FIFOF#(Item) inQ <- mkSizedFIFOF(rows);
   Reg#(UInt#(32)) enqd <- mkReg(0);    // items put
   Reg#(UInt#(32)) taken <- mkReg(0);   // items handed to frames
   UInt#(32) waiting = enqd - taken;
   Reg#(Bool) flushing <- mkReg(False);

   // A frame runs from its reset until its last row is merged; it streams
   // from its reset until its last row is fed. Two registers, so that
   // feeding and merging each write their own and run in the same clock.
   Reg#(Bool) inFrame <- mkReg(False);
   Reg#(Bool) streaming <- mkReg(False);
   Reg#(RowCount) sent <- mkReg(0);
   Reg#(RowCount) realRows <- mkReg(0);
   Reg#(RowCount) merged <- mkReg(0);

   // Outputs of the ρ circuits, in row order. A circuit cannot be held
   // back, so a full FIFO would lose an output: the depth covers the spread
   // of the latencies (a fast circuit's outputs wait for the slowest), and
   // a simulation stops at once if one ever fills (rule overflow below).
   Integer outq = `OUTQ;
   FIFOF#(Int#(64)) qPass  <- mkSizedFIFOF(outq);
   FIFOF#(Int#(64)) qBin   <- mkSizedFIFOF(outq);
   FIFOF#(Int#(64)) qLimbh <- mkSizedFIFOF(outq);
   FIFOF#(Int#(64)) qLimbl <- mkSizedFIFOF(outq);
   FIFOF#(Int#(64)) qQhh   <- mkSizedFIFOF(outq);
   FIFOF#(Int#(64)) qQhl   <- mkSizedFIFOF(outq);
   FIFOF#(Int#(64)) qQll   <- mkSizedFIFOF(outq);
   FIFOF#(Bool) isReal <- mkSizedFIFOF(`INFLIGHT);
   // A frame starts only when this is empty, so a frame's verdicts fit.
   FIFOF#(Bool) verdicts <- mkSizedFIFOF(rows);

   Bool idle = !inFrame && waiting == 0 && !flushing;

   rule startFrame (!inFrame && !verdicts.notEmpty
                    && (waiting >= fromInteger(rows) || (flushing && waiting > 0)));
      UInt#(32) k = min(waiting, fromInteger(rows));
      rPass.restart; rBin.restart; rLimbh.restart; rLimbl.restart;
      rQhh.restart; rQhl.restart; rQll.restart;
      realRows <= truncate(k);
      taken <= taken + k;
      sent <= 0;
      inFrame <= True;
      streaming <= True;
   endrule

   // One row every clock from the first to the last: no gap in a frame.
   (* fire_when_enabled *)
   rule stream (streaming);
      Item it = Item { fx: 0, x: 0 };     // a padded row; its outputs are dropped
      Bool r = sent < realRows;
      if (r) begin
         it = inQ.first;
         inQ.deq;
      end
      Int#(64) fx = toCell(it.fx, fi);
      rPass.feed(fx, toCell(view.lo, fi), toCell(view.hi, fi));
      Int#(64) one = 1 << fb;
      Int#(64) lim = 8 << fb;
      Int#(64) scale = view.k >= 0 ? one >> view.k : one << (-view.k);
      Int#(64) clip = view.k >= 0 ? lim << view.k : lim >> (-view.k);
      rBin.feed(it.x, view.mean, clip, scale, view.invVar);
      rLimbh.feed(fx);
      rLimbl.feed(fx);
      rQhh.feed(fx);
      rQhl.feed(fx);
      rQll.feed(fx);
      isReal.enq(r);
      sent <= sent + 1;
      if (sent == fromInteger(rows - 1)) streaming <= False;
   endrule

   // An output arriving at a full FIFO is lost: stop the simulation rather
   // than hang or go wrong in silence. Synthesis leaves these out.
   rule overflow ((rPass.valid && !qPass.notFull) || (rBin.valid && !qBin.notFull)
                  || (rLimbh.valid && !qLimbh.notFull) || (rLimbl.valid && !qLimbl.notFull)
                  || (rQhh.valid && !qQhh.notFull) || (rQhl.valid && !qQhl.notFull)
                  || (rQll.valid && !qQll.notFull) || (streaming && !isReal.notFull));
      $display("ZScreenLane: a rho output found its FIFO full and was lost (OUTQ %0d, INFLIGHT %0d)", outq, `INFLIGHT);
      $finish(1);
   endrule

   (* fire_when_enabled *) rule capPass  (rPass.valid);  qPass.enq(rPass.out);   endrule
   (* fire_when_enabled *) rule capBin   (rBin.valid);   qBin.enq(rBin.out);     endrule
   (* fire_when_enabled *) rule capLimbh (rLimbh.valid); qLimbh.enq(rLimbh.out); endrule
   (* fire_when_enabled *) rule capLimbl (rLimbl.valid); qLimbl.enq(rLimbl.out); endrule
   (* fire_when_enabled *) rule capQhh   (rQhh.valid);   qQhh.enq(rQhh.out);     endrule
   (* fire_when_enabled *) rule capQhl   (rQhl.valid);   qQhl.enq(rQhl.out);     endrule
   (* fire_when_enabled *) rule capQll   (rQll.valid);   qQll.enq(rQll.out);     endrule

   // merge(m, merge(contribute, record)) for one row, and its verdict.
   rule mergeRow (inFrame);
      let p = qPass.first;  qPass.deq;
      let b = qBin.first;   qBin.deq;
      let h = qLimbh.first; qLimbh.deq;
      let l = qLimbl.first; qLimbl.deq;
      let hh = qQhh.first;  qQhh.deq;
      let hl = qQhl.first;  qQhl.deq;
      let ll = qQll.first;  qQll.deq;
      let r = isReal.first; isReal.deq;
      if (r) begin
         M n = m;
         Int#(33) fx = truncate(whole(h, fi) * 65536 + whole(l, fi));
         n.n = m.n + 1;
         n.sh = m.sh + truncate(whole(h, fi));
         n.sl = m.sl + unpack(truncate(pack(whole(l, fi))));
         n.qhh = m.qhh + unpack(truncate(pack(whole(hh, fi))));
         n.qhl = m.qhl + truncate(whole(hl, fi));
         n.qll = m.qll + unpack(truncate(pack(whole(ll, fi))));
         n.minF = min(m.minF, fx);
         n.maxF = max(m.maxF, fx);
         if (view.invVar != 0) begin
            UInt#(5) bin = unpack(truncate(pack(whole(b, fb))));
            n.hist[bin] = m.hist[bin] + 1;
         end
         m <= n;
         verdicts.enq(whole(p, fi) != 0);
      end
      if (merged == fromInteger(rows - 1)) begin
         merged <= 0;
         inFrame <= False;
      end
      else merged <= merged + 1;
   endrule

   rule endFlush (flushing && !inFrame && waiting == 0);
      flushing <= False;
   endrule

   method Action start(View v) if (idle);
      view <= v;
      m <= mEmpty;
   endmethod

   method Action put(Item it) if (!flushing);
      inQ.enq(it);
      enqd <= enqd + 1;
   endmethod

   method Action flush() if (!flushing);
      flushing <= True;
   endmethod

   method ActionValue#(Bool) verdict;
      verdicts.deq;
      return verdicts.first;
   endmethod

   method M result if (idle && !verdicts.notEmpty);
      return m;
   endmethod
endmodule

endpackage
