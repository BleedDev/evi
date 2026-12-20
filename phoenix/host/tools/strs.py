import mmap, re, sys
path = sys.argv[1]; pats = sys.argv[2:]
with open(path,'rb') as f:
    m = mmap.mmap(f.fileno(),0,access=mmap.ACCESS_READ)
    for p in pats:
        rx = re.compile(p.encode())
        hits = list(rx.finditer(m))
        print(f"== {p}: {len(hits)} hits")
        seen=set()
        for h in hits[:40]:
            s = max(0,h.start()-60); e = h.end()+100
            ctx = m[s:e]
            txt = re.sub(rb'[^\x20-\x7e]', b'.', ctx).decode()
            if txt in seen: continue
            seen.add(txt); print(hex(h.start()), txt)
