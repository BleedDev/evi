# xref.py EXE needle [needle...]: finds code (RIP-relative LEA/MOV) and data (absolute qword) refs to strings.
import sys, mmap, numpy as np, pefile
exe=sys.argv[1]
pe=pefile.PE(exe, fast_load=True); base=pe.OPTIONAL_HEADER.ImageBase
f=open(exe,'rb'); m=mmap.mmap(f.fileno(),0,access=mmap.ACCESS_READ)
secs=[(s.Name.rstrip(b'\0').decode(),s.VirtualAddress,s.Misc_VirtualSize,s.PointerToRawData,s.SizeOfRawData) for s in pe.sections]
def off2rva(o):
    for n,va,vs,rp,rs in secs:
        if rp<=o<rp+rs: return va+o-rp
def rva2off(r):
    for n,va,vs,rp,rs in secs:
        if va<=r<va+rs: return rp+r-va
text=[s for s in secs if s[0]=='.text'][0]
_,tva,tvs,trp,trs=text
code=np.frombuffer(m,dtype=np.uint8,count=trs,offset=trp)
# candidate rip-relative: opcode 8D (lea) or 8B (mov) with modrm mod=00 rm=101
mod=code[2:]; op=code[1:-1]; rex=code[:-2]
cand=np.nonzero(((rex&0xF8)==0x48)&((op==0x8D)|(op==0x8B))&((mod&0xC7)==0x05))[0]
disp=np.frombuffer(code.tobytes() if False else m, dtype=np.uint8, count=0) # placeholder
d=np.zeros(len(cand),dtype=np.int64)
idx=cand+3
d=(code[idx].astype(np.int64)|(code[idx+1].astype(np.int64)<<8)|(code[idx+2].astype(np.int64)<<16)|(code[idx+3].astype(np.int64)<<24))
d=np.where(d>=2**31,d-2**32,d)
target=tva+cand+7+d  # rva
for nd in sys.argv[2:]:
    o=m.find(nd.encode())
    hits=[]
    while o!=-1 and len(hits)<4:
        hits.append(o); o=m.find(nd.encode(),o+1)
    for o in hits:
        r=off2rva(o)
        crefs=cand[target==r]
        # absolute data refs
        va=(base+r).to_bytes(8,'little'); drefs=[]; p=m.find(va)
        while p!=-1 and len(drefs)<8: drefs.append(p); p=m.find(va,p+1)
        print(f"{nd!r} file {o:#x} rva {r:#x}: code refs {[hex(tva+c) for c in crefs[:10]]} data refs(file) {[hex(x) for x in drefs]}")
