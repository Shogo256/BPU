// SPDX-License-Identifier: LicenseRef-Proprietary
// zscreen end to end as a circuit: the lane (M's per-item functions), Q and
// the view, joined by the epoch control of spec/bss.md 2.3, with the whole
// stream's M in registers. What Engine::run does in software.
//
// An epoch: the lane starts with the view, takes the epoch's items while Q
// advances on each, and is flushed when the epoch is full; its M is merged
// into the stream's M; once Q has no item in flight, the view is built
// from the stream's M and Q, and the next epoch starts with it, min(n, E)
// items long. Epochs are 1, 1, 2, 4, …, E items (DESIGN-7). A view past the
// declared count (n > EXACT_MAX_N) admits no item: put is never ready
// again, refused says so, and the M of every item before stays as merged.
//
// A view whose Q variance is below the declared σ's, 2^-16 (and above 0,
// so the lane records), does not stop the run: the verdict does not read
// Q. Every item of its epoch is recorded under it, so at the merge M's low
// count takes the segment's n (spec/bpu.md 3.6).
//
// The host puts items, takes one verdict per item, and calls finish at the
// end of the stream; m and q then hold the final state. The lane's result
// waits for its verdicts to be taken, so the host takes them as they come.

package ZScreen;

import Vector :: *;
import ZScreenLane :: *;
import ZScreenQ :: *;
import ZScreenView :: *;

// The epoch length E (zscreen's EPOCH), at most one lane segment (2^21).
`ifndef EPOCH
`define EPOCH 16384
`endif
typedef `EPOCH Epoch;
typedef UInt#(TAdd#(TLog#(Epoch), 1)) Fill;

// The stream's M: zscreen's M at the widths the declared count n <=
// EXACT_MAX_N + E gives (|fx| <= 2^31).
typedef struct {
   N low;                            // items recorded under a low view, <= n
   N n;                              // < 2^31
   S s;                              // |Σ fx|  < 2^62
   SS ss;                            //  Σ fx²  < 2^93
   Int#(33) minF;
   Int#(33) maxF;
   Vector#(Bins, N) hist;
} MTotal deriving (Bits, Eq);

function MTotal mTotalEmpty() =
   MTotal { low: 0, n: 0, s: 0, ss: 0, minF: maxBound, maxF: minBound, hist: replicate(0) };

// A segment's M, its sums in limbs (ZScreenLane), merged into the stream's:
// S = SH·2^16 + SL, SS = QHH·2^32 + QHL·2^17 + QLL. Under a low view all
// the segment's items count as recorded below the declaration.
function MTotal mergeSegment(MTotal t, M m, Bool low);
   Int#(64) segS = (signExtend(m.sh) << 16) + signExtend(m.sl);
   Int#(95) segSS = (unpack(zeroExtend(pack(m.qhh))) << 32) + (signExtend(m.qhl) << 17)
                    + unpack(zeroExtend(pack(m.qll)));
   Int#(95) ss = unpack(zeroExtend(pack(t.ss))) + segSS;
   MTotal r = t;
   r.n = t.n + zeroExtend(m.n);
   r.low = t.low + (low ? zeroExtend(m.n) : 0);
   r.s = t.s + truncate(segS);
   r.ss = unpack(truncate(pack(ss)));
   r.minF = min(t.minF, m.minF);
   r.maxF = max(t.maxF, m.maxF);
   for (Integer b = 0; b < valueOf(Bins); b = b + 1)
      r.hist[b] = t.hist[b] + zeroExtend(m.hist[b]);
   return r;
endfunction

interface ZScreen;
   method Action put(Item it);
   method ActionValue#(Bool) verdict;   // True: the item passes
   method Action finish;                // the end of the stream
   method Bool refused;                 // past the declared count
   method MTotal m;                     // ready once finished or refused
   method QState q;
endinterface

typedef enum { Init, ViewWait, Run, Drain, ViewStart, Last, Done, Over } Phase deriving (Bits, Eq);

(* synthesize *)
module mkZScreen(ZScreen);
   ZScreenLane lane <- mkZScreenLane;
   ZScreenQ qq <- mkZScreenQ;
   ZScreenView vw <- mkZScreenView;

   Reg#(Phase) phase <- mkReg(Init);
   Reg#(MTotal) mt <- mkReg(mTotalEmpty);
   Reg#(Fill) len <- mkReg(1);
   Reg#(Fill) filled <- mkReg(0);
   // the epoch's view reads a variance below 2^-16: its bits from 2^-16 up
   // are all 0 (a NOR, as tsdetect's), and Q has a spread
   Reg#(Bool) low <- mkReg(False);
   function Bool lowOf(QState s) =
      s.seen && s.variance != 0 && (s.variance >> (valueOf(QFrac) - 16)) == 0;

   // the first view: view(empty, init_q)
   rule init (phase == Init);
      vw.start(0, 0, 0, qq.q);
      low <= lowOf(qq.q);
      phase <= ViewWait;
   endrule

   rule gotView (phase == ViewWait);
      if (vw.over)
         phase <= Over;
      else begin
         lane.start(vw.view);
         filled <= 0;
         N e = fromInteger(valueOf(Epoch));
         len <= truncate(max(1, min(mt.n, e)));
         phase <= Run;
      end
   endrule

   rule boundary (phase == Run && filled == len);
      lane.flush;
      phase <= Drain;
   endrule

   rule merge (phase == Drain);
      mt <= mergeSegment(mt, lane.result, low);
      phase <= ViewStart;
   endrule

   rule startView (phase == ViewStart);
      vw.start(mt.n, mt.s, mt.ss, qq.q);
      low <= lowOf(qq.q);
      phase <= ViewWait;
   endrule

   rule lastMerge (phase == Last);
      mt <= mergeSegment(mt, lane.result, low);
      phase <= Done;
   endrule

   method Action put(Item it) if (phase == Run && filled < len);
      lane.put(it);
      qq.put(it.x);
      filled <= filled + 1;
   endmethod

   method ActionValue#(Bool) verdict;
      let v <- lane.verdict;
      return v;
   endmethod

   // An epoch with items in it is flushed and merged; a full one has been
   // already, and its view built, as Engine::run does.
   method Action finish if (phase == Run && filled < len);
      if (filled > 0) begin
         lane.flush;
         phase <= Last;
      end else
         phase <= Done;
   endmethod

   method Bool refused = phase == Over;

   method MTotal m if (phase == Done || phase == Over);
      return mt;
   endmethod

   method QState q = qq.q;
endmodule

endpackage
