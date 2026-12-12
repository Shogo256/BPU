// SPDX-License-Identifier: LicenseRef-Proprietary
// zscreen end to end behind 32-bit ports, to place it on a device (hw/pnr.sh
// ALL=1): its own ports take over 1,400 bits. As ZScreenLaneTop: the item's
// x is staged in two words and put with fx; the final M and Q are read a
// word at a time. The staging words are this wrapper's own registers, in
// their own module.

package ZScreenTop;

import Vector :: *;
import ZScreenLane :: *;
import ZScreenQ :: *;
import ZScreen :: *;

interface ZScreenTop;
   // The item, 97 bits: words 0 and 1 staged (x), then fx, which puts it.
   method Action itemWord(UInt#(1) i, Bit#(32) data);
   method Action put(Bit#(33) fx);
   method ActionValue#(Bool) verdict;
   method Action finish;
   method Bool refused;
   // The stream's M and then Q (1,276 + 129 bits), 32 bits a word, least
   // significant first; ready once finished or refused.
   method Bit#(32) result(UInt#(6) i);
endinterface

(* synthesize *)
module mkZScreenTop(ZScreenTop);
   ZScreen zs <- mkZScreen;
   Reg#(Vector#(2, Bit#(32))) itemWords <- mkReg(replicate(0));

   method Action itemWord(UInt#(1) i, Bit#(32) data);
      let v = itemWords;
      v[i] = data;
      itemWords <= v;
   endmethod

   method Action put(Bit#(33) fx);
      Bit#(97) w = {fx, pack(itemWords)};
      zs.put(unpack(w));
   endmethod

   method ActionValue#(Bool) verdict;
      let v <- zs.verdict;
      return v;
   endmethod

   method Action finish = zs.finish;
   method Bool refused = zs.refused;

   method Bit#(32) result(UInt#(6) i);
      Bit#(1408) wide = zeroExtend({pack(zs.q), pack(zs.m)});
      Vector#(44, Bit#(32)) ws = unpack(wide);
      return i <= 43 ? ws[i] : 0;
   endmethod
endmodule

endpackage
