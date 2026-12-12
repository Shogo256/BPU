# SPDX-License-Identifier: LicenseRef-Proprietary
# Feeds segments to the lane's testbench and checks verdicts and M against
# Rust's semantics (src/workloads/zscreen.rs): contribute, record, decide
# over one segment with a fixed view, as RustLanes::segment computes them.
import bisect, random, subprocess, sys
tb, gap, seed = sys.argv[1], sys.argv[2], int(sys.argv[3])
# argv[4], optional: comma-separated segment lengths in place of the mix
lengths = [int(v) for v in sys.argv[4].split(",")] if len(sys.argv) > 4 else None
r = random.Random(seed)
FB = 28
BOUNDS = [(i / 4) ** 2 for i in range(32)]
def sample():
    k = r.random()
    if k < 0.03: x = r.choice([1, -1]) * (32767.99998 - r.random() * 1e-3)
    else: x = r.gauss(0, 1) * r.choice([0.5, 1, 3, 100, 3000])
    x = max(min(x, 32767.99998), -32767.99998)
    return x, int(round(x * 65536))
segs = []
# argv[5] == "edge": segments at the ends of every declared width instead
EDGE_FX = [2**31, -2**31, -2**31 + 65535, 2**31 - 1, 65535, -1, 0]
def edge_x(fx):
    # an x that rounds to fx: the end values come from just inside |x| < 2^15
    return {2**31: 32767.999995, -2**31: -32767.999995}.get(fx, fx / 65536)
if len(sys.argv) > 5 and sys.argv[5] == "edge":
    nb = 2**40
    for fx in EDGE_FX:                       # 2^21 items of one end value: every sum at its end
        segs.append((-nb, nb, 0.0, 1.0, [(edge_x(fx), fx)] * 2**21))
    mix = [(edge_x(f), f) for f in EDGE_FX] * 50
    for lo, hi in [(-nb, nb), (nb, -nb), (2**31, -2**31), (-2**31, 2**31), (2**31 - 1, 2**31 - 1), (0, 0)]:
        segs.append((lo, hi, 0.0, 1.0, mix))
    for mean, var in [(32767.99, 1.0), (-32767.99, 1.0), (0.0, 1e-6), (0.0, 1e-9), (0.0, 1e-12), (5.0, 1e12)]:
        segs.append((-nb, nb, mean, 1.0 / var, mix + [(mean + d, round((mean + d) * 65536)) for d in (1e-7, 1e-4, 1e-3, 0.5, 3.0) if abs(mean + d) < 32767.99999]))
    lengths = []
for n in lengths or [1, 2, 63, 64, 65, 127, 128, 200, 1000, 4096] + [r.randint(1, 3000) for _ in range(6)]:
    items = [sample() for _ in range(n)]
    lo = r.randint(-2**31, 2**31); hi = lo + r.randint(0, 2**32)
    if r.random() < 0.1: lo, hi = -2**40, 2**40          # NO_BOUND: nothing passes
    mean = r.gauss(0, 5)
    iv = 0.0 if r.random() < 0.15 else 1.0 / (r.choice([0.25, 1.0, 9.0, 1e4, 1e6]) * r.uniform(0.5, 2))
    segs.append((lo, hi, mean, iv, items))
script = []
for lo, hi, mean, iv, items in segs:
    # the view's scaling: 1/var · 4^k in [1, 4), |k| <= 31 (hw/bsv/ZScreenLane.bsv)
    k = 0
    while iv != 0.0 and iv * 4.0 ** k < 1.0: k += 1
    while iv != 0.0 and iv * 4.0 ** k >= 4.0: k -= 1
    assert -31 <= k <= 31, iv
    script.append(f"seg {lo} {hi} {round(mean * 2**FB)} {round(iv * 4.0**k * 2**FB)} {k} {len(items)}")
    script += [f"item {fx} {round(x * 2**FB)}" for x, fx in items]
out = subprocess.run([tb, gap], input="\n".join(script) + "\n", capture_output=True, text=True, check=True).stdout.split("\n")
def field(v, lo, w, signed):
    x = (v >> lo) & ((1 << w) - 1)
    return x - (1 << w) if signed and x >> (w - 1) else x
bad = 0; rows = []
for i, (lo, hi, mean, iv, items) in enumerate(segs):
    verd, mline, cl = out[3 * i], out[3 * i + 1], out[3 * i + 2]
    got_v = verd.split()[1] if len(verd.split()) > 1 else ""
    v = int(mline.split()[1], 16)
    # M's layout, from the top: n 22, sh 38, sl 38, qhh 52, qhl 53, qll 53,
    # min 33, max 33, hist 32 x 22 (hw/bsv/ZScreenLane.bsv)
    n, sh, sl = field(v, 1004, 22, 0), field(v, 966, 38, 1), field(v, 928, 38, 1)
    qhh, qhl, qll = field(v, 876, 52, 0), field(v, 823, 53, 1), field(v, 770, 53, 0)
    mn, mx = field(v, 737, 33, 1), field(v, 704, 33, 1)
    hist = [field(v, 22 * b, 22, 0) for b in range(32)]
    got = (n, sh * 65536 + sl, qhh * 2**32 + 2 * qhl * 65536 + qll, mn, mx, hist)
    fxs = [fx for _, fx in items]
    h = [0] * 32
    if iv != 0.0:
        for x, _ in items:
            d = x - mean; z2 = d * d * iv
            h[bisect.bisect_right(BOUNDS, z2) - 1] += 1
    want = (len(items), sum(fxs), sum(f * f for f in fxs), min(fxs), max(fxs), h)
    want_v = "".join("1" if (fx > hi or fx < lo) else "0" for fx in fxs)
    ok = got == want and got_v == want_v
    bad += not ok
    rows.append((len(items), int(cl.split()[1]), int(cl.split()[3])))
    if not ok:
        if got_v != want_v:
            dif = [j for j in range(min(len(got_v), len(want_v))) if got_v[j] != want_v[j]]
            print(f"  verdicts: got {len(got_v)}, want {len(want_v)}, first differing rows {dif[:5]}",
                  [(fxs[j], lo, hi) for j in dif[:2]])
        print(f"segment {i} ({len(items)} items) DIFFERS:",
              "verdicts" if got_v != want_v else "", [k for k, (a, b) in enumerate(zip(got, want)) if a != b])
print(f"gap {gap}: {len(segs)} segments, {sum(n for n, _, _ in rows)} items, {bad} differ")
print("items:clocks:held", " ".join(f"{n}:{c}:{h}" for n, c, h in rows))
