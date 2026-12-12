// SPDX-License-Identifier: LicenseRef-Proprietary
// tsdetect's Q behind 32-bit ports, to place it on a device alone (hw/pnr.sh
// TSQ=1): its own ports take 383 bits. x is staged in two words and put;
// Q is read a word at a time. The staging words are this wrapper's own
// registers, in their own module.

package TsQTop;

import Vector :: *;
import TsQ :: *;

interface TsQTop;
   method Action xWord(UInt#(1) i, Bit#(32) data);
   method Action put;
   // Q, 319 bits, 32 a word, least significant first; ready when idle
   method Bit#(32) result(UInt#(4) i);
endinterface

(* synthesize *)
module mkTsQTop(TsQTop);
   TsQ tq <- mkTsQ;
   Reg#(Vector#(2, Bit#(32))) xWords <- mkReg(replicate(0));

   method Action xWord(UInt#(1) i, Bit#(32) data);
      let v = xWords;
      v[i] = data;
      xWords <= v;
   endmethod

   method Action put = tq.put(unpack(pack(xWords)));

   method Bit#(32) result(UInt#(4) i);
      Bit#(320) wide = zeroExtend(pack(tq.q));
      Vector#(10, Bit#(32)) ws = unpack(wide);
      return i <= 9 ? ws[i] : 0;
   endmethod
endmodule

endpackage
