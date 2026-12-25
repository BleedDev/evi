"""native_sigs.py <2.0.101989 Discord.exe> <newer Discord.exe>: writes evi_core/native_sigs.txt.

evi_core's native_ui names places in Phoenix (functions, call sites, tables) by their offsets in
2.0.101989. This reads those names out of the Rust sources and works out how to find each one in any
build: several independent routes per place, each checked on both builds. Run it after naming a new
place, or to teach Evi a build whose functions changed. Nothing is run; both files are only read.
Needs numpy, capstone and pefile. `--score` chooses routes from the old build alone and says how they
do on the newer one: how a future update would go.

The table's lines (read by native_ui/sigs.rs; <name> is an offset in 2.0.101989):
  <name> @ <groups>                 the integrations that need it
  <name> = <code> <delta> [> [<code> <delta>]]... [^] [*<slot>] [+<n>]
      a route: code that occurs once (a `.` stands before the 4 bytes to search for), then `>` follow
      the rel32 there, code that occurs once in the function reached, `^` the start of the function
      this is in, `*` a pointer, `+` a distance
  <name> ~ <i,..>                   evidence bytes that move with every build
  <name> $ <function> <i,..>        evidence offsets into the function's frame
  <name> % <i,..>                   evidence offsets into structs (sigs::Slot may read them)
  <name> # <code>                   the whole function, for those Evi calls (one line per known form)
  <name> #> <code> <length>         the same for the function a <length>-byte thunk jumps to
  ! <build> <offsets>               the answers for a build known at release, in the order of names
"""
import os, sys
# This folder's dis.py would stand in for Python's own
sys.path = [p for p in sys.path if os.path.abspath(p or ".") != os.path.dirname(os.path.abspath(__file__))]
import bisect, collections, glob, mmap, random, re, struct, time
from concurrent.futures import ThreadPoolExecutor

import capstone
import numpy as np
import pefile

HERE = os.path.dirname(os.path.abspath(__file__))
SRC = os.path.join(HERE, "..", "evi_core", "src")
OUT = os.path.join(HERE, "..", "evi_core", "native_sigs.txt")
SCORE = "--score" in sys.argv
EXES = [a for a in sys.argv[1:] if not a.startswith("--")]
STEP, WORKERS, T0 = 1 << 23, 8, time.time()
ROUTES, BODY = 5, 1600          # routes kept per place; the largest function compared whole
# Its own frame changed in 2.0.102170 and nothing else: its evidence holds the arguments instead
NOT_WHOLE = {"CLIENT_SPAWN_FN"}
md = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_64)
md.detail = True
X = capstone.x86
random.seed(2)


def say(*a):
    print(f"[{time.time() - T0:4.0f} s]", *a, flush=True)


class Img:
    def __init__(self, exe):
        pe = pefile.PE(exe, fast_load=True)
        self.base = pe.OPTIONAL_HEADER.ImageBase
        self.f = open(exe, "rb")
        self.m = mmap.mmap(self.f.fileno(), 0, access=mmap.ACCESS_READ)
        self.secs = [(s.Name.rstrip(b"\0").decode(), s.VirtualAddress, s.Misc_VirtualSize, s.PointerToRawData, s.SizeOfRawData) for s in pe.sections]
        _, self.tva, vs, self.trp, rs = [s for s in self.secs if s[0] == ".text"][0]
        self.trs = min(vs, rs)
        self.text = np.frombuffer(self.m, dtype=np.uint8, count=self.trs, offset=self.trp)
        exc = pe.OPTIONAL_HEADER.DATA_DIRECTORY[3]
        rf = np.frombuffer(self.m, dtype=np.uint32, count=exc.Size // 12 * 3, offset=self.off(exc.VirtualAddress)).reshape(-1, 3)
        self.starts, self.ends = rf[:, 0].astype(np.int64), rf[:, 1].astype(np.int64)
        # scan.rs's Image::id
        o, h = pe.DOS_HEADER.e_lfanew, 0xCBF29CE484222325
        first = o + 24 + pe.FILE_HEADER.SizeOfOptionalHeader
        for a, b in ((o + 8, o + 12), (o + 80, o + 84), (o + 88, o + 92), (first, first + 40 * len(pe.sections))):
            for x in self.m[a:b]:
                h = ((h ^ x) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
        self.id = h
        t = self.text
        self.words = t[:-3].astype(np.uint32) | (t[1:-2].astype(np.uint32) << 8) | (t[2:-1].astype(np.uint32) << 16) | (t[3:].astype(np.uint32) << 24)

        def part(lo):
            c = self.words[lo:lo + STEP]
            return np.bincount(((c * np.uint32(2654435761)) >> np.uint32(10)).astype(np.int32), minlength=1 << 22)
        with ThreadPoolExecutor(WORKERS) as ex:
            self.hist = sum(ex.map(part, range(0, len(self.words), STEP)))

    def off(self, r):
        for _, va, _, rp, rs in self.secs:
            if va <= r < va + rs:
                return rp + r - va

    def get(self, r, n):
        o = self.off(r)
        return bytes(self.m[o:o + n]) if o is not None else b""

    def fn(self, r):
        i = int(np.searchsorted(self.starts, r, side="right")) - 1
        s, e = int(self.starts[i]), int(self.ends[i])
        return (s, e) if s <= r < e else None

    def often(self, code):
        v = int.from_bytes(code, "little")
        return int(self.hist[((v * 2654435761) & 0xFFFFFFFF) >> 10])

    def find_all(self, sigs):
        """{key: (code, keep)} -> {key: [offset]}, in one pass over the code"""
        anchors, out = {}, {k: [] for k in sigs}
        for k, (code, keep) in sigs.items():
            i = anchor(self, code, keep)
            if i is not None:
                anchors.setdefault(int.from_bytes(code[i:i + 4], "little"), []).append((k, i))
        want = np.array(sorted(anchors), dtype=np.uint32)
        if not len(want):
            return out
        bloom = np.zeros(1 << 16, dtype=bool)
        bloom[(want & 0xFFFF).astype(np.int64)] = True

        def part(lo):
            c = self.words[lo:lo + STEP]
            cand = np.nonzero(bloom[c.astype(np.uint16)])[0]
            vals = c[cand]
            at = np.minimum(np.searchsorted(want, vals), len(want) - 1)
            hit = want[at] == vals
            return cand[hit] + lo, vals[hit]
        with ThreadPoolExecutor(WORKERS) as ex:
            res = list(ex.map(part, range(0, len(self.words), STEP)))
        pos, vals = np.concatenate([r[0] for r in res]), np.concatenate([r[1] for r in res])
        order = np.argsort(vals, kind="stable")
        pos, vals = pos[order], vals[order]
        for v, users in anchors.items():
            ps = pos[np.searchsorted(vals, v, "left"):np.searchsorted(vals, v, "right")]
            for k, i in users:
                code, keep = sigs[k]
                s = ps - i
                s = s[(s >= 0) & (s + len(code) <= len(self.text))]
                for q in range(len(code)):
                    if len(s) == 0:
                        break
                    if keep[q]:
                        s = s[self.text[s + q] == code[q]]
                out[k] = (np.sort(s)[:60] + self.tva).tolist()
        return out

    def insns(self, s, e):
        return list(md.disasm(self.get(s, e - s), s))


def anchor(img, code, keep):
    """Where the pattern's rarest four known bytes are"""
    best = None
    for i in range(len(code) - 3):
        if keep[i] and keep[i + 1] and keep[i + 2] and keep[i + 3]:
            n = img.often(code[i:i + 4])
            if best is None or n < best[0]:
                best = (n, i)
    return best and best[1]


def is_rip(x):
    return x.modrm and (x.modrm & 0xC7) == 0x05 and x.disp_offset


def keep_of(x, loose):
    """Which bytes of an instruction stay the same between builds. loose: offsets into structs and frames may not."""
    k = bytearray(b"\1" * x.size)
    if is_rip(x) or (loose and x.disp_offset and x.disp_size == 4):
        k[x.disp_offset:x.disp_offset + 4] = b"\0" * 4
    if x.imm_offset and x.imm_size == 4 and (x.group(X.X86_GRP_CALL) or x.group(X.X86_GRP_JUMP) or (loose and x.mnemonic == "sub" and x.op_str.startswith("rsp"))):
        k[x.imm_offset:x.imm_offset + 4] = b"\0" * 4
    return k


# ---- what the sources name ----------------------------------------------------------------------
num = lambda s: int(s.replace("_", ""), 0)
NOT_OURS = ("identify.rs", "fonts.rs", "notifications.rs", "voice.rs", "navigation.rs", "sigs.rs")
A, B = Img(EXES[0]), Img(EXES[1])
assert A.id == 0x12B90A00CA396AF2, "the first file must be 2.0.101989's Discord.exe"
say(f"builds {A.id:016x}, {B.id:016x}")
srcs, consts, evidence, targets = {}, {}, [], set()
needs = collections.defaultdict(set)    # offset -> groups
for p in glob.glob(os.path.join(SRC, "native_ui", "*.rs")) + [os.path.join(SRC, "native_rows", f) for f in ("phoenix.rs", "lists.rs")]:
    f = os.path.basename(p)
    if f in NOT_OURS:
        continue
    s = re.split(r"#\[cfg\(test\)\]\s*mod |\n#\[test\]", open(p, encoding="utf-8").read())[0]
    srcs[f] = "\n".join(l.split("//")[0] for l in s.splitlines())
    for n, v in re.findall(r"const (\w+): usize = (0x[0-9a-fA-F_]+);", srcs[f]):
        consts[(f, n)] = num(v)


def value(f, e):
    t = 0
    for part in e.replace("super::", "").split("+"):
        part = part.strip()
        m = re.match(r"^(?:(\w+)::)?([A-Z]\w*)$", part)
        t += consts[((m.group(1) + ".rs") if m.group(1) else f, m.group(2))] if m else num(part)
    return t


for f, s in srcs.items():
    group = "native_person_rows" if f == "lists.rs" else re.search(r'name: "(\w+)"', s).group(1)
    E = r"((?:\w+::)?\w+(?:\s*\+\s*\w+)?)"
    for e, body in re.findall(r"\(\s*" + E + r"\s*,\s*&\[([^\]]*)\]", s):
        try:
            at = value(f, e)
        except (KeyError, ValueError):
            continue
        evidence.append((group, at, bytes(num(x) for x in body.replace("\n", " ").split(",") if x.strip())))
        needs[at].add(group)
    for a, t in re.findall(r"Site::new\(\s*" + E + r"\s*,\s*" + E + r"\s*,", s):
        targets.add(value(f, t))
        if a != "at":
            needs[value(f, a)].add(group)
        needs[value(f, t)].add(group)
    for (ff, n), v in consts.items():
        if ff == f and v >= A.tva and (n.endswith("_FN") or v > 0x40000):
            needs[v].add(group)
    for v in re.findall(r"\b0x[0-9a-fA-F_]{7,11}\b", s):
        if num(v) > 0x40000:
            needs[num(v)].add(group)
for v in list(needs):
    if A.off(v) is None or v in (0xFFC857, 0x8995FF):   # (two colours)
        del needs[v]
in_text = lambda v: A.tva <= v < A.tva + A.trs
code, data = sorted(filter(in_text, needs)), sorted(v for v in needs if not in_text(v))
datas = set(data)
# Leaf functions have no entry in the exception directory: known by being named
leaves = sorted({v for v in consts.values() if in_text(v) and v in needs and not A.fn(v)} | {0x113065F0})
say(f"named: {len(code)} in code, {len(data)} in data; {len(evidence)} pieces of evidence")


def start_of(v):
    f = A.fn(v)
    if f:
        return f[0]
    i = bisect.bisect_right(leaves, v) - 1
    return leaves[i] if i >= 0 and v - leaves[i] < 256 else v


cache = {}


def body_of(r):
    s = start_of(r)
    if s not in cache:
        f = A.fn(s)
        cache[s] = A.insns(s, min(f[1], s + 400000) if f else s + 256)
    return cache[s]


def windows(r, sizes, shortest=9, order=(False, True)):
    """Whole instructions around the one at (or holding) r: (code, keep, how far r is from their start)"""
    ins = body_of(r)
    addrs = [x.address for x in ins]
    i = bisect.bisect_right(addrs, r) - 1
    if i < 0 or not addrs[i] <= r < addrs[i] + ins[i].size:
        return
    for loose in order:
        for back, n in sizes:
            a = max(0, i - back)
            w = ins[a:a + n]
            c, k = b"".join(bytes(x.bytes) for x in w), b"".join(bytes(keep_of(x, loose)) for x in w)
            if len(c) <= 420 and sum(k) >= shortest:
                yield c, k, r - addrs[a]


# ---- routes ---------------------------------------------------------------------------------------
def unique(cands, want):
    """{key: [(code, keep, delta)]} -> {key: [(code, keep, delta, offset in B)]}: up to `want` that occur once in both"""
    sigs = {(k, d): w for k, v in cands.items() for d, w in enumerate(v)}
    with ThreadPoolExecutor(2) as ex:
        a, b = ex.map(lambda i: i.find_all({k: w[:2] for k, w in sigs.items()}), (A, B))
    out = collections.defaultdict(list)
    for (k, d), w in sigs.items():
        if len(a[(k, d)]) != 1 or len(out[k]) >= want or any(w[:2] == o[:2] for o in out[k]):
            continue
        r = b[(k, d)][0] + w[2] if len(b[(k, d)]) == 1 else None
        if r is not None or SCORE:
            out[k].append((*w, r))
    say(f"  {sum(1 for v in out.values() if v)} of {len(cands)}")
    return out


def refs(wanted):
    """{offset: [the rel32 fields (call, jump, address) in A's code that land on it]}"""
    w, out = A.words.astype(np.int32), collections.defaultdict(list)
    want = np.array(sorted(wanted), dtype=np.int64)
    look = np.zeros(1 << 16, dtype=bool)
    look[want & 0xFFFF] = True

    def part(lo):
        c = w[lo:lo + STEP].astype(np.int64)
        t = c + np.arange(lo, lo + len(c), dtype=np.int64) + A.tva + 4
        near = np.nonzero(look[t & 0xFFFF])[0]
        k = np.isin(t[near], want)
        return near[k] + lo, t[near][k]
    with ThreadPoolExecutor(WORKERS) as ex:
        for ps, ts in ex.map(part, range(0, len(w), STEP)):
            for p, t in zip(ps.tolist(), ts.tolist()):
                b1, b2 = int(A.text[p - 1]), int(A.text[p - 2])
                if b1 in (0xE8, 0xE9) or (b1 & 0xC7) == 0x05 or (b2 == 0x0F and b1 & 0xF0 == 0x80):
                    out[t].append(A.tva + p)
    return out


def pointers(wanted):
    """{offset: [where in A's data a pointer to it is]}"""
    out, want = collections.defaultdict(list), np.array(sorted(A.base + t for t in wanted), dtype=np.uint64)
    for n, va, _, rp, rs in A.secs:
        if n not in (".text", ".pdata", ".reloc", ".rsrc"):
            q = np.frombuffer(A.m, dtype=np.uint64, count=rs // 8, offset=rp)
            for i in np.nonzero(np.isin(q, want))[0]:
                out[int(q[i]) - A.base].append(va + int(i) * 8)
    return out


def once(img, s, c, k):
    """Where the code occurs in the function starting at s, if once"""
    f = img.fn(s)
    e = f[1] if f and f[0] == s else s + 256
    pat = b"".join(re.escape(bytes([b])) if x else b"[\\s\\S]" for b, x in zip(c, k))
    r = [s + m.start() for m in re.finditer(b"(?=" + pat + b")", img.get(s, e - s))]
    return r[0] if len(r) == 1 else None


INNER = ((0, 1), (0, 2), (0, 4), (2, 6), (4, 8), (0, 10), (6, 14), (0, 24), (12, 24), (20, 50), (0, 60), (30, 80), (60, 80))


def inside(v, s, sb):
    """The step from the start of a function to a place in it"""
    for c, k, d in windows(v, INNER, 3, (True, False)):
        if once(A, s, c, k) is None:
            continue
        b = once(B, sb, c, k) if sb is not None else None
        if b is not None or SCORE:
            return ("code", c, k, d), (b + d if b is not None else None)
    return None


def followed(r):
    return None if r is None else r + 4 + struct.unpack("<i", B.get(r, 4))[0]


known = {}


def reach(wanted, depth):
    """Routes to functions and data through what refers to them"""
    wanted = {t for t in wanted if t not in known}
    if not wanted:
        return
    rf, cands = refs(wanted), {}
    named = [x for x in code]
    for t in wanted:
        # From a place inside it that's found by itself
        known[t] = [(steps + [("^",)], b if b is None else (B.fn(b) or (None,))[0]) for v in inner_names[t] for steps, b in direct[v][:2]]
        if len(known[t]) >= 3:
            continue
        s = [x for x in rf.get(t, []) if A.fn(x) or start_of(x) != x]
        i = lambda x: bisect.bisect_left(named, x)
        near = [x for x in s if any(abs(x - v) < 6000 for v in named[max(0, i(x) - 1):i(x) + 1])][:8]
        for n, x in enumerate(dict.fromkeys(near + (s if len(s) <= 24 else random.sample(s, 24)))):
            ws = list(windows(x, ((3, 10), (8, 20), (20, 40))))
            if ws:
                cands[(t, n)] = ws[:4]
    say(f"{len(wanted)} to reach, {len(cands)} references")
    for (t, _), ws in unique(cands, 1).items():
        for c, k, d, r in ws:
            known[t].append(([("code", c, k, d), (">",)], followed(r)))
    poor = {t for t in wanted if not known[t]}
    if not poor or not depth:
        return
    # Through the function a reference is in
    par = {t: [x for x in rf.get(t, []) if A.fn(x) or start_of(x) != x][:12] for t in poor}
    reach({start_of(x) for xs in par.values() for x in xs}, depth - 1)
    for t, xs in par.items():
        for x in xs:
            p = start_of(x)
            for steps, b in known.get(p, [])[:2]:
                i = inside(x, p, b)
                if i:
                    known[t].append((steps + [i[0], (">",)], followed(i[1])))
    # Through a table holding a pointer to it, itself reached from code or from another table
    poor = {t for t in poor if not known[t]}
    level, hops = poor, []
    for size in (0x48, 0x10):
        tables = {}
        for t, qs in (pointers(level) if level else {}).items():
            for q in qs[:6]:
                for slot in range(0, size, 8):
                    tables.setdefault(q - slot, []).append((t, slot))
        hops.append(tables)
        live = {x for x, r in refs(set(tables)).items() if r} if tables else set()
        reach(live, depth - 1)
        if live:
            break
        level = set(tables)
    for tables in reversed(hops):
        for x, users in tables.items():
            for t, slot in users:
                for steps, b in known.get(x, [])[:3]:
                    q = struct.unpack("<Q", B.get(b + slot, 8))[0] - B.base if b is not None and B.off(b + slot) else None
                    if q is not None and 0 < q < 0x30000000 or SCORE:
                        known.setdefault(t, []).append((steps + [("*", slot)], q))


routes = collections.defaultdict(list)
say("code that occurs once")
STRICT, LOOSE = ((0, 10), (6, 14), (0, 24), (14, 24), (0, 60)), ((0, 14), (8, 20), (0, 30), (20, 40), (0, 60), (30, 60))
for sizes, order, want in ((LOOSE, (True,), 2), (STRICT, (False,), 2)):
    for v, ws in unique({v: list(windows(v, sizes, 9, order)) for v in code}, want).items():
        routes[v] += [([("code", *w[:3])], w[3]) for w in ws if all(w[:2] != r[0][0][1:3] for r in routes[v])]
direct, inner_names = {v: list(r) for v, r in routes.items()}, collections.defaultdict(list)
for v in code:
    if direct.get(v) and A.fn(v) and A.fn(v)[0] != v:
        inner_names[A.fn(v)[0]].append(v)
# A vtable's size is beside its start
beside = {v: v - 8 for v in data if v - 8 in datas}
reach({start_of(v) for v in code if len(routes[v]) < 3} | {v for v in data if v not in beside}, 3)
for v in data:
    if v not in beside:
        routes[v] += known.get(v, [])
for v, t in beside.items():
    routes[v] += [(steps + [("+", 8)], None if b is None else b + 8) for steps, b in routes[t]]
for v in code:
    if len(routes[v]) < 3:
        s = start_of(v)
        for steps, b in known.get(s, [])[:8]:
            if v == s:
                routes[v].append((steps, b))
            else:
                i = inside(v, s, b)
                if i:
                    routes[v].append((steps + [i[0]], i[1]))

# A function too short to tell apart: with the ones the linker put after it
def and_next(v):
    s = start_of(v)
    ins = A.insns(s, s + 420)
    for n in (20, 40, 70):
        w = ins[:n]
        if w[-1].address > v:
            yield b"".join(bytes(x.bytes) for x in w), b"".join(bytes(keep_of(x, False)) for x in w), v - s


for v, ws in unique({v: list(and_next(v)) for v in code if len(routes[v]) < 2}, 2).items():
    routes[v] += [([("code", *w[:3])], w[3]) for w in ws]

# ---- where everything is in the newer build ---------------------------------------------------------
new, lost = {}, []
for v in sorted(needs):
    votes = collections.Counter(b for _, b in routes[v] if b is not None).most_common()
    if len(votes) > 1:
        say(f"  routes differ for {v:#x}: {[(hex(a), n) for a, n in votes]}")
    if votes and (len(votes) == 1 or votes[1][1] * 2 <= votes[0][1]):
        new[v] = votes[0][0]
    else:
        lost.append(v)
say(f"found {len(new)} of {len(needs)}; not found: {[(hex(v), sorted(needs[v])) for v in lost]}")
say("routes per place:", sorted(collections.Counter(min(len(routes[v]), 6) for v in needs).items()))
if SCORE:
    truth = {}
    for l in open(OUT, encoding="utf-8"):
        if l.startswith(f"! {B.id:016x} "):
            truth = dict(zip([int(x.split()[0], 16) for x in open(OUT, encoding="utf-8") if " @ " in x], [int(x, 16) for x in l.split()[2].split(",")]))
    print(f"chosen from the old build alone: {sum(new.get(v) == t for v, t in truth.items())} of {len(truth)} right, wrong: {[hex(v) for v in new if truth.get(v) not in (None, new[v])]}")
    sys.exit()


# ---- evidence and whole functions -------------------------------------------------------------------
def has_frame(ins):
    return any(x.mnemonic == "lea" and x.op_str.startswith("rbp, [rsp") for x in ins[:40])


lines = ["# Made by tools/native_sigs.py; don't edit. How native_ui's places are found in any Phoenix build (native_ui/sigs.rs)."]
lines += [f"{v:x} @ {','.join(sorted(needs[v]))}" for v in sorted(needs)]


def text_of(img, c, k, mark=False):
    i = anchor(img, c, k) if mark else None
    return "".join(("." if j == i else "") + (f"{b:02x}" if x else "??") for j, (b, x) in enumerate(zip(c, k)))


for v in sorted(needs):
    good = [r for r in routes[v] if r[1] == new.get(v)]
    good.sort(key=lambda r: len(r[0]))
    seen = {}
    for steps, _ in good:
        w = [f"{text_of(A, s[1], s[2], i == 0)} {s[3]:x}" if s[0] == "code" else s[0] if len(s) == 1 else f"{s[0]}{s[1]:x}" for i, s in enumerate(steps)]
        seen.setdefault(f"{v:x} = {' '.join(w)}")
    lines += list(seen)[:ROUTES]

longest = {}
for _, at, b in evidence:
    if at in new and at not in datas and len(b) > len(longest.get(at, b"")):
        longest[at] = b
for at, b in sorted(longest.items()):
    assert A.get(at, len(b)) == b, f"the evidence at {at:#x} isn't what 2.0.101989 has"
    ins, moving, frame, fields = body_of(at), [], [], []
    framed = has_frame(ins)
    for n, x in enumerate(ins):
        if x.address + x.size <= at:
            continue
        if x.address >= at + len(b):
            break
        d = x.address - at
        moved = [d + i for i, k in enumerate(keep_of(x, False)) if not k]
        size = x.mnemonic == "sub" and x.op_str.startswith("rsp") and x.imm_size == 4
        size |= x.mnemonic == "mov" and x.op_str.startswith("eax, 0x") and n + 2 < len(ins) and ins[n + 2].mnemonic == "sub" and ins[n + 2].op_str == "rsp, rax"
        if size:
            moved += range(d + x.imm_offset, d + x.imm_offset + 4)     # a frame's size is the compiler's business
        elif x.imm_offset and x.imm_size == 4 and not moved and x.mnemonic in ("mov", "add"):
            fields.append(d + x.imm_offset)
        if x.disp_offset and x.disp_size == 4 and not is_rip(x):
            q, base = d + x.disp_offset, x.reg_name([o for o in x.operands if o.type == X.X86_OP_MEM][0].mem.base)
            if base == "rsp" or base == "rbp" and framed:
                if q + 4 <= len(b):
                    frame.append(q)
                else:
                    moved += range(q, q + 4)
            else:
                fields.append(q)
        moving += [i for i in moved if 0 <= i < len(b)]
    hexes = lambda v: ",".join(f"{i:x}" for i in v if i >= 0)
    if moving:
        lines.append(f"{at:x} ~ {hexes(moving)}")
    if frame:
        lines.append(f"{at:x} $ {start_of(at):x} {hexes(frame)}")
    if any(0 <= i and i + 4 <= len(b) for i in fields):
        lines.append(f"{at:x} % {hexes(i for i in fields if i + 4 <= len(b))}")
    now = B.get(new[at], len(b))
    free = set(moving) | {i + j for i in frame + fields for j in range(4)}
    if any(x != y for i, (x, y) in enumerate(zip(b, now)) if i not in free):
        say(f"  CHANGED evidence {at:#x} -> {new[at]:#x}: {b.hex(' ')} | {now.hex(' ')}")


def whole(img, s):
    """A function as a pattern, and the length of the jump it ends in when it's only a thunk"""
    f = img.fn(s)
    f = f if f and f[0] == s else None
    ins = img.insns(s, f[1] if f else s + 256)
    if not f:
        last = next((i for i, x in enumerate(ins) if x.mnemonic in ("ret", "jmp", "int3")), len(ins) - 1)
        ins = ins[:last + 1]
    c, k = b"".join(bytes(x.bytes) for x in ins), b"".join(bytes(keep_of(x, False)) for x in ins)
    thunk = len(c) if not f and ins[-1].mnemonic == "jmp" and ins[-1].bytes[0] == 0xE9 else 0
    return text_of(img, c, k), len(c), thunk


called = {v for (f, n), v in consts.items() if v in new and in_text(v) and v not in targets and n not in NOT_WHOLE and not n.endswith("SITE") and start_of(v) == v}
same = 0
for v in sorted(called):
    forms = [whole(A, v), whole(B, new[v])]
    if max(f[1] for f in forms) > BODY:
        continue
    lines += dict.fromkeys(f"{v:x} # {f[0]}" for f in forms)
    same += forms[0][0] == forms[1][0]
    if forms[0][0] != forms[1][0]:
        say(f"  CHANGED function {v:#x} {[n for (f, n), x in consts.items() if x == v]}: read it before trusting it")
    jumps = []
    for img, s, (_, _, n) in ((A, v, forms[0]), (B, new[v], forms[1])):
        if n:
            c = whole(img, s + n + struct.unpack("<i", img.get(s + n - 4, 4))[0])
            jumps.append(f"{v:x} #> {c[0]} {n:x}")
    lines += dict.fromkeys(jumps)
say(f"{same} called functions are the same in both builds")
lines.append(f"! {B.id:016x} " + ",".join(f"{new.get(v, 0):x}" for v in sorted(needs)))
open(OUT, "w", newline="\n", encoding="utf-8").write("\n".join(lines) + "\n")
say(f"wrote {os.path.normpath(OUT)}: {len(lines)} lines, {os.path.getsize(OUT)} bytes")
