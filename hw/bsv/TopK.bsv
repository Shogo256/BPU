// SPDX-License-Identifier: LicenseRef-Proprietary
// topk end to end as a circuit: the top K scores, the epoch control of
// spec/bss.md 2.3, and the verdicts. What Engine::run does for TopK.
//
// M is the top K themselves, kept sorted, descending, in registers. An item
// is inserted in one clock: it is compared with all K side by side, and
// those below it move down one place (K comparators; the merge of the top
// K is a sort, which ρ leaves out, so this is Bluespec, spec/open.md
// OPEN-6). The top K of a stream are the top K of the union of its parts,
// so one lane inserting every item holds the stream's M itself: there are
// no segments to merge.
//
// The view is the K-th largest, or none while fewer than K are in (then
// every item passes). It reads M's contents, but M is up to date one clock
// after the last item, so a boundary costs a clock, not a drain.
//
// Everything is whole numbers, as in Rust: the circuit's M and verdicts
// are topk's own, with no fixed-point model between. The count n is kept
// in 64 bits, as Rust's u64: it is only counted, read by neither the view
// nor a verdict, so it sets no declared count.

package TopK;

import FIFOF :: *;
import Vector :: *;

typedef 32 K;
`ifndef TOPK_EPOCH
`define TOPK_EPOCH 64
`endif

typedef Int#(33) Score;     // an item's fixed-point image, |fx| <= 2^31

typedef struct {
   Vector#(K, Score) top;   // descending; the first len are filled
   UInt#(6) len;
   UInt#(64) n;
} TopKM deriving (Bits, Eq);

interface TopK;
   method Action put(Score fx);
   method ActionValue#(Bool) verdict;   // True: the item passes
   method TopKM m;
endinterface

(* synthesize *)
module mkTopK(TopK);
   Reg#(Vector#(K, Score)) top <- mkReg(replicate(minBound));
   Reg#(UInt#(6)) len <- mkReg(0);
   Reg#(UInt#(64)) n <- mkReg(0);

   // the view: the K-th largest at the last boundary, if K are in
   Reg#(Bool) full <- mkReg(False);
   Reg#(Score) kth <- mkReg(0);
   Reg#(UInt#(16)) epochLen <- mkReg(1);
   Reg#(UInt#(16)) filled <- mkReg(0);
   FIFOF#(Bool) verdicts <- mkFIFOF;

   rule boundary (filled == epochLen);
      full <= len == fromInteger(valueOf(K));
      kth <= top[valueOf(K) - 1];
      filled <= 0;
      UInt#(16) e = fromInteger(`TOPK_EPOCH);
      epochLen <= truncate(max(1, min(n, zeroExtend(e))));
   endrule

   method Action put(Score fx) if (filled < epochLen);
      // insert: place i takes fx if fx beats it and not the place above,
      // the place above's value if fx beat that, else keeps its own. Ties
      // keep the value already there first; only values are kept, so the
      // order among equals does not show.
      Vector#(K, Score) t = top;
      Vector#(K, Score) nt = t;
      for (Integer i = 0; i < valueOf(K); i = i + 1) begin
         Bool beatsHere = fromInteger(i) >= len || fx > t[i];
         Bool beatsAbove = i > 0 && (fromInteger(i - 1) >= len || fx > t[i - 1]);
         nt[i] = beatsAbove ? t[i - 1] : (beatsHere ? fx : t[i]);
      end
      top <= nt;
      if (len < fromInteger(valueOf(K))) len <= len + 1;
      n <= n + 1;
      verdicts.enq(!full || fx > kth);
      filled <= filled + 1;
   endmethod

   method ActionValue#(Bool) verdict;
      verdicts.deq;
      return verdicts.first;
   endmethod

   method TopKM m = TopKM { top: top, len: len, n: n };
endmodule

endpackage
