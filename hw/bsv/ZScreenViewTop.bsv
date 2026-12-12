// SPDX-License-Identifier: LicenseRef-Proprietary
// The view behind 32-bit ports, to place it on a device alone (hw/pnr.sh
// VIEW=1): its own ports take 534 bits, past the package's pins. The host
// writes M and Q a word at a time, starts the view, and reads it a word at a
// time. The words are this wrapper's own registers, kept in their own module
// so the view's storage can be counted apart.
//
//   word(i, w)  M and Q as one 316-bit value, n | S | SS | Q from the top,
//               word 0 the lowest
//   start       the view from them
//   result(i)   the view's 218 bits, word 0 the lowest; ready when done

package ZScreenViewTop;

import Vector :: *;
import ZScreenLane :: *;
import ZScreenQ :: *;
import ZScreenView :: *;

interface ZScreenViewTop;
  method Action word(UInt#(4) i, Bit#(32) w);
  method Action start;
  method Bit#(32) result(UInt#(3) i);
endinterface

(* synthesize *)
module mkZScreenViewTop(ZScreenViewTop);
  ZScreenView v <- mkZScreenView;
  Vector#(10, Reg#(Bit#(32))) words <- replicateM(mkReg(0));

  method Action word(UInt#(4) i, Bit#(32) w);
    words[i] <= w;
  endmethod

  method Action start;
    Bit#(320) all = pack(readVReg(words));
    Bit#(316) b = truncate(all);
    match {.n, .s, .ss, .q} = Tuple4#(N, S, SS, QState)'(unpack(b));
    v.start(n, s, ss, q);
  endmethod

  method Bit#(32) result(UInt#(3) i);
    Bit#(224) b = zeroExtend(pack(v.view));
    Vector#(7, Bit#(32)) ws = unpack(b);
    return ws[i];
  endmethod
endmodule

endpackage
