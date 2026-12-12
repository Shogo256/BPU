// SPDX-License-Identifier: LicenseRef-Proprietary
// zscreen's M lane behind 32-bit ports, so that it fits a device's pins:
// the lane's own ports are 1,352 wires wide (M alone is 1,026 bits). The
// host writes the view and each item word by word and reads M back word by
// word; a verdict comes out one at a time.
//
// Each operation is a method of its own, so that each waits only on what
// it needs: putting an item waits for room in the lane, starting a segment
// waits for the lane to be idle, and neither blocks the other.
//
// The staging registers here are path, not state: they hold one view or
// one item on its way in (spec/bpu.md 3.1).

package ZScreenLaneTop;

import Vector :: *;
import ZScreenLane :: *;

interface ZScreenLaneTop;
   // The view, 32 bits a word, least significant first (218 bits, 7 words).
   method Action viewWord(UInt#(3) i, Bit#(32) data);
   method Action start;
   // The item, 97 bits: words 0 and 1 staged (x), then fx, which puts it.
   method Action itemWord(UInt#(1) i, Bit#(32) data);
   method Action put(Bit#(33) fx);
   method Action flush;
   method ActionValue#(Bool) verdict;
   // M, 32 bits a word, least significant first (1,026 bits, 33 words);
   // ready once the segment is flushed and its verdicts are out.
   method Bit#(32) result(UInt#(6) i);
endinterface

(* synthesize *)
module mkZScreenLaneTop(ZScreenLaneTop);
   ZScreenLane lane <- mkZScreenLane;
   Reg#(Vector#(7, Bit#(32))) viewWords <- mkReg(replicate(0));
   Reg#(Vector#(2, Bit#(32))) itemWords <- mkReg(replicate(0));

   method Action viewWord(UInt#(3) i, Bit#(32) data);
      let v = viewWords;
      v[i] = data;
      viewWords <= v;
   endmethod

   method Action start;
      Bit#(224) w = pack(viewWords);
      lane.start(unpack(truncate(w)));
   endmethod

   method Action itemWord(UInt#(1) i, Bit#(32) data);
      let v = itemWords;
      v[i] = data;
      itemWords <= v;
   endmethod

   method Action put(Bit#(33) fx);
      Bit#(97) w = {fx, pack(itemWords)};
      lane.put(unpack(w));
   endmethod

   method Action flush = lane.flush;

   method ActionValue#(Bool) verdict;
      let v <- lane.verdict;
      return v;
   endmethod

   method Bit#(32) result(UInt#(6) i);
      Bit#(1056) wide = zeroExtend(pack(lane.result));
      Vector#(33, Bit#(32)) ws = unpack(wide);
      return i <= 32 ? ws[i] : 0;
   endmethod
endmodule

endpackage
