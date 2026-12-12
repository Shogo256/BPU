// SPDX-License-Identifier: LicenseRef-Proprietary
// aggregate end to end as a circuit: per key, the count, the exact sum and
// sum of squares of fx, the minimum and the maximum. What Engine::run does
// for Aggregate: Q and the view are empty, every verdict is Drop, so the
// circuit is M's lane alone. Nothing it does depends on where the epochs
// end, so it has no epoch control: a boundary costs no clock.
//
// M is a table of 64 rows, one per key, 352 bits a row. It is kept in one
// of two places, chosen at build time (spec/open.md OPEN-1, DESIGN-8
// Measurement 18):
//   block RAM (the default): a row is read a clock after its address is given.
//     An item's row is read at the clock edge where the item before it is
//     written, so when the two share a key the read gets the row before that
//     write. The circuit either forwards the row just written (the default)
//     or, with AGG_STALL, holds the item a clock so that its read comes after
//     the write. Forwarding is the default: an item takes one clock whatever
//     the keys, so the worst time follows from the count alone; holding is
//     smaller, but takes two clocks for an item whose key repeats.
//   registers (AGG_FF): a row is read and written in the same clock, so an
//     item never sees a stale row; but choosing one row of 64 is wide, and
//     on the ECP5-85k routing did not converge in three tries, varying the
//     seed and the router (spec/open.md DESIGN-8 Measurement 18); that is not
//     proof that it cannot.
// The forwarding needs no check that a row was written at the last edge:
// lastS is always the row last written to lastK (a later write to that key
// updates both), so forwarding it whenever the keys match is right; before
// any write, the key is not seen and the row read is not used. lastV is
// kept, though it cannot be observed (DESIGN-8 Measurement 18).
// Whether a row was ever written is kept apart, a bit per key in registers,
// so the table needs no initial contents: a key not yet seen takes the item
// as its first.
//
// Everything is whole numbers, as in Rust, and wide enough for any count
// Rust's u64 can hold: |s| <= n 2^31 < 2^95 and ss <= n 2^62 < 2^126. The
// mean and the standard deviation are computed from M at the end
// (finalize), outside the circuit.

package Aggregate;

`ifndef AGG_FF
`define AGG_EBR
`endif

import Vector :: *;
`ifdef AGG_EBR
import BRAMCore :: *;
`endif

typedef 64 Keys;
typedef UInt#(TLog#(Keys)) Key;
typedef Int#(33) Fx;        // an item's fixed-point image, |fx| <= 2^31

typedef struct {
   UInt#(64) n;
   Int#(96) s;
   UInt#(126) ss;
   Fx min;
   Fx max;
} Stats deriving (Bits, Eq);

interface Aggregate;
   method Action put(Key k, Fx fx);
   method Bool idle;            // every item put is in M
   // reading M out, once idle: ask for a key, its row is there a clock later
   method Action ask(Key k);
   method Tuple2#(Bool, Stats) answer;   // seen, and the row if seen
endinterface

// a row with one more item; a key not seen before takes it as its first
function Stats absorb(Bool seen, Stats o, Fx fx, UInt#(63) sq);
   return seen
      ? Stats { n: o.n + 1, s: o.s + signExtend(fx), ss: o.ss + zeroExtend(sq),
                min: min(o.min, fx), max: max(o.max, fx) }
      : Stats { n: 1, s: signExtend(fx), ss: zeroExtend(sq), min: fx, max: fx };
endfunction

// fx^2 <= 2^62, from |fx| <= 2^31 (32 bits unsigned)
function UInt#(63) square(Fx fx);
   UInt#(32) a = truncate(unpack(pack(abs(fx))));
   UInt#(64) p = unsignedMul(a, a);
   return truncate(p);
endfunction

(* synthesize *)
module mkAggregate(Aggregate);
   Reg#(Bit#(64)) seen <- mkReg(0);

   // stage 1: the item as put; stage 2: with its square, updating its row
   RWire#(Tuple2#(Key, Fx)) inW <- mkRWire;
   RWire#(Key) askW <- mkRWire;
   Reg#(Bool) v1 <- mkReg(False);
   Reg#(Key) k1 <- mkRegU;
   Reg#(Fx) f1 <- mkRegU;
   Reg#(Bool) v2 <- mkReg(False);
   Reg#(Key) k2 <- mkRegU;
   Reg#(Fx) f2 <- mkRegU;
   Reg#(UInt#(63)) sq2 <- mkRegU;
   Reg#(Bool) seenA <- mkReg(False);   // ask's answer: seen

`ifdef AGG_EBR
   // port A reads (an item's row, or ask's), port B writes
   BRAM_DUAL_PORT#(Key, Stats) rows <- mkBRAMCore2(valueOf(Keys), False);
`ifndef AGG_STALL
   // the row written at the last clock edge, for the item whose read it met
   Reg#(Bool) lastV <- mkReg(False);
   Reg#(Key) lastK <- mkRegU;
   Reg#(Stats) lastS <- mkRegU;
`endif
`else
   Vector#(Keys, Reg#(Stats)) rows <- replicateM(mkRegU);
   Reg#(Stats) answerR <- mkRegU;
`endif

`ifdef AGG_STALL
   // the item in stage 1 has the key stage 2 is writing: its read waits a clock
   Bool hold = v1 && v2 && k1 == k2;
`else
   Bool hold = False;
`endif

   (* fire_when_enabled, no_implicit_conditions *)
   rule step;
      // stage 2: update the row
      if (v2) begin
         Bool s = seen[k2] == 1;
`ifdef AGG_EBR
`ifdef AGG_STALL
         Stats o = rows.a.read;
`else
         Stats o = lastV && lastK == k2 ? lastS : rows.a.read;
`endif
`else
         Stats o = rows[k2];
`endif
         Stats nw = absorb(s, o, f2, sq2);
`ifdef AGG_EBR
         rows.b.put(True, k2, nw);
`ifndef AGG_STALL
         lastK <= k2; lastS <= nw;
`endif
`else
         rows[k2] <= nw;
`endif
         seen[k2] <= 1;
      end
`ifdef AGG_EBR
`ifndef AGG_STALL
      lastV <= v2;
`endif
`endif
      // stage 1 to 2: square, and read the row
      if (!hold) begin
         v2 <= v1; k2 <= k1; f2 <= f1; sq2 <= square(f1);
         case (inW.wget) matches
            tagged Valid {.k, .fx}: begin v1 <= True; k1 <= k; f1 <= fx; end
            tagged Invalid: v1 <= False;
         endcase
      end else
         v2 <= False;
      // the read port: the row of the item entering stage 2, or ask's (ask
      // waits for nothing in flight)
      Maybe#(Key) rd = v1 && !hold ? tagged Valid k1 : askW.wget;
      if (askW.wget matches tagged Valid .k) seenA <= seen[k] == 1;
`ifdef AGG_EBR
      if (rd matches tagged Valid .k) rows.a.put(False, k, ?);
`else
      if (askW.wget matches tagged Valid .k) answerR <= rows[k];
`endif
   endrule

   method Action put(Key k, Fx fx) if (!hold);
      inW.wset(tuple2(k, fx));
   endmethod

   method Bool idle = !v1 && !v2;

   method Action ask(Key k) if (!v1 && !v2);
      askW.wset(k);
   endmethod

`ifdef AGG_EBR
   method Tuple2#(Bool, Stats) answer = tuple2(seenA, rows.a.read);
`else
   method Tuple2#(Bool, Stats) answer = tuple2(seenA, answerR);
`endif
endmodule

endpackage
