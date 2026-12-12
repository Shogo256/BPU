// SPDX-License-Identifier: LicenseRef-Proprietary
// aggregate end to end behind 32-bit ports, to place it on a device
// (hw/pnr.sh AGG=1): its M takes 22,528 bits. An item goes in whole (a key
// and fx, 39 bits); a row is read out a word at a time.

package AggregateTop;

import Vector :: *;
import Aggregate :: *;

interface AggregateTop;
   method Action put(Bit#(39) item);   // key in the top 6 bits, fx below
   method Bool idle;
   method Action ask(UInt#(6) k);
   // seen and the row, 353 bits, 32 a word, least significant first
   method Bit#(32) result(UInt#(4) i);
endinterface

(* synthesize *)
module mkAggregateTop(AggregateTop);
   Aggregate ag <- mkAggregate;

   method Action put(Bit#(39) item) = ag.put(unpack(item[38:33]), unpack(item[32:0]));
   method Bool idle = ag.idle;
   method Action ask(UInt#(6) k) = ag.ask(k);

   method Bit#(32) result(UInt#(4) i);
      match {.s, .st} = ag.answer;
      Bit#(384) wide = zeroExtend({pack(st), pack(s)});
      Vector#(12, Bit#(32)) ws = unpack(wide);
      return i <= 11 ? ws[i] : 0;
   endmethod
endmodule

endpackage
