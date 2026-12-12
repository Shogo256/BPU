// SPDX-License-Identifier: LicenseRef-Proprietary
// topk end to end behind 32-bit ports, to place it on a device (hw/pnr.sh
// TOPK=1): its M alone takes 1,126 bits. fx goes in whole (33 bits); M is
// read a word at a time.

package TopKTop;

import Vector :: *;
import TopK :: *;

interface TopKTop;
   method Action put(Bit#(33) fx);
   method ActionValue#(Bool) verdict;
   // M, 1,126 bits, 32 a word, least significant first
   method Bit#(32) result(UInt#(6) i);
endinterface

(* synthesize *)
module mkTopKTop(TopKTop);
   TopK tk <- mkTopK;

   method Action put(Bit#(33) fx) = tk.put(unpack(fx));

   method ActionValue#(Bool) verdict;
      let v <- tk.verdict;
      return v;
   endmethod

   method Bit#(32) result(UInt#(6) i);
      Bit#(1152) wide = zeroExtend(pack(tk.m));
      Vector#(36, Bit#(32)) ws = unpack(wide);
      return i <= 35 ? ws[i] : 0;
   endmethod
endmodule

endpackage
