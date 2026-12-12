// SPDX-License-Identifier: LicenseRef-Proprietary
// tsdetect end to end as a circuit: M's lane, Q and the view, joined by
// the epoch control of spec/bss.md 2.3, with the stream's M in registers.
//
// The view is Q's alarm alone and reads no M, so the epochs need nothing
// from the lane: a boundary reads the alarm from Q, which an item leaves
// idle before the next comes in (TsQ takes one item at a time), and the
// lane runs on across boundaries, flushed only to keep a segment within
// its widths (SEG items) and at the end. M is associative, so where its
// segments end does not change it.
//
// M's lane is zscreen's (ZScreenLane), given a view that passes nothing
// and records nothing (bounds at ±NO_BOUND, 1/var 0): of it, tsdetect
// uses contribute, the count and the limb sums. Its pass and record ρ
// programs run idle, area spent for nothing, until tsdetect has a lane of
// its own. The verdict is the view's alarm, and the count in alarm counts
// the items put under an alarm: decide and record read nothing else.
//
// Past tsdetect's declared count (MAX_N), or once Q's variance has fallen
// below its declared σ (Q's low), a boundary's view admits no item: put is
// never ready again, refused says which, and the M of every item before
// stays as merged.

package TsDetect;

import FIFOF :: *;
import ZScreenLane :: *;
import ZScreenView :: *;
import TsQ :: *;

`ifndef TS_EPOCH
`define TS_EPOCH 4
`endif
// tsdetect's declared count (tsdetect.rs MAX_N); a test build may lower it
// (bench/tscircuit.rs --limit L) to reach the refusal in simulation
`ifndef TS_MAX_N
`define TS_MAX_N 2147483643
`endif
// Items a lane segment takes before it is flushed: its M holds 2^21.
`ifndef SEG
`define SEG 1048576
`endif

typedef struct {
   N n;
   S s;
   SS ss;
   N inAlarm;
} TsM deriving (Bits, Eq);

interface TsDetect;
   method Action put(Item it);
   method ActionValue#(Bool) verdict;   // True: the item passes
   method Action finish;                // the end of the stream
   method TsM m;                        // ready once finished
   method TsQState q;
   method UInt#(2) refused;             // 0 no; 1 past the count; 2 below the σ
endinterface

typedef enum { Init, Run, Roll, Last, Done, Stop, Over } Phase deriving (Bits, Eq);

(* synthesize *)
module mkTsDetect(TsDetect);
   ZScreenLane lane <- mkZScreenLane;
   TsQ qq <- mkTsQ;

   Integer noBound = 1099511627776;   // 2^40
   View neutral = View { lo: -fromInteger(noBound), hi: fromInteger(noBound), mean: 0, invVar: 0, k: 0 };

   Reg#(Phase) phase <- mkReg(Init);
   Reg#(TsM) mt <- mkReg(TsM { n: 0, s: 0, ss: 0, inAlarm: 0 });   // inAlarm kept apart, below
   Reg#(N) inAlarm <- mkReg(0);
   Reg#(Bool) viewAlarm <- mkReg(False);
   Reg#(UInt#(2)) breach <- mkReg(0);
   Reg#(UInt#(16)) len <- mkReg(1);
   Reg#(UInt#(16)) filled <- mkReg(0);
   Reg#(N) taken <- mkReg(0);              // items put so far
   Reg#(UInt#(22)) segN <- mkReg(0);
   FIFOF#(Bool) verdicts <- mkFIFOF;

   function TsM mergeSeg(TsM t, M m);
      Int#(64) segS = (signExtend(m.sh) << 16) + signExtend(m.sl);
      Int#(95) segSS = (unpack(zeroExtend(pack(m.qhh))) << 32) + (signExtend(m.qhl) << 17)
                       + unpack(zeroExtend(pack(m.qll)));
      Int#(95) ss = unpack(zeroExtend(pack(t.ss))) + segSS;
      TsM r = t;
      r.n = t.n + zeroExtend(m.n);
      r.s = t.s + truncate(segS);
      r.ss = unpack(truncate(pack(ss)));
      return r;
   endfunction

   rule init (phase == Init);
      lane.start(neutral);
      phase <= Run;
   endrule

   // the lane's own verdicts (all Drop under the neutral view) are not
   // tsdetect's; they are taken so that its segments can end
   (* fire_when_enabled *)
   rule drop;
      let v <- lane.verdict;
   endrule

   // a boundary: the view is the alarm of Q, idle once the epoch's last
   // item is in it, whether n has passed the declared count (n is the
   // items put, which the control counts itself: the lane need not be
   // drained), and Q's low; the next epoch is min(n, E) items. A view past
   // the count or below the σ admits no item: the lane's last segment is
   // merged and the run stops. The count is named first, as tsdetect's
   // admits names it.
   rule boundary (phase == Run && filled == len);
      let s = qq.q;
      viewAlarm <= s.alarm;
      filled <= 0;
      UInt#(16) e = fromInteger(`TS_EPOCH);
      len <= max(1, min(truncate(taken), e));
      Bool over = taken > fromInteger(`TS_MAX_N);
      if (over || s.low) begin
         lane.flush;
         breach <= over ? 1 : 2;
         phase <= Stop;
      end
   endrule

   rule stopMerge (phase == Stop);
      mt <= mergeSeg(mt, lane.result);
      phase <= Over;
   endrule

   rule roll (phase == Run && segN == fromInteger(`SEG));
      lane.flush;
      phase <= Roll;
   endrule

   rule rollMerge (phase == Roll);
      mt <= mergeSeg(mt, lane.result);
      lane.start(neutral);
      segN <= 0;
      phase <= Run;
   endrule

   rule lastMerge (phase == Last);
      mt <= mergeSeg(mt, lane.result);
      phase <= Done;
   endrule

   method Action put(Item it) if (phase == Run && filled < len && segN < fromInteger(`SEG));
      if (taken == maxBound) begin
         $display("TsDetect: past the count its M is declared for");
         $finish(1);
      end
      lane.put(it);
      qq.put(it.x);
      verdicts.enq(viewAlarm);
      if (viewAlarm) inAlarm <= inAlarm + 1;
      filled <= filled + 1;
      taken <= taken + 1;
      segN <= segN + 1;
   endmethod

   method ActionValue#(Bool) verdict;
      verdicts.deq;
      return verdicts.first;
   endmethod

   // after a full epoch's boundary, as Engine::run builds that view too
   method Action finish if (phase == Run && filled < len);
      lane.flush;
      phase <= Last;
   endmethod

   method TsM m if (phase == Done || phase == Over);
      TsM r = mt;
      r.inAlarm = inAlarm;
      return r;
   endmethod

   method TsQState q = qq.q;
   method UInt#(2) refused = phase == Over ? breach : 0;
endmodule

endpackage
