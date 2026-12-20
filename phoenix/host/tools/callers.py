# callers.py EXE rva [rva...]: direct E8/E9 rel32 call/jmp sites to each rva, with containing function (from .pdata)
import sys, mmap, struct, bisect, numpy as np, pefile
exe=sys.argv[1]
pe=pefile.PE(exe, fast_load=True)
f=open(exe,'rb'); m=mmap.mmap(f.fileno(),0,access=mmap.ACCESS_READ)
secs=[(s.Name.rstrip(b'\0').decode(),s.VirtualAddress,s.Misc_VirtualSize,s.PointerToRawData,s.SizeOfRawData) for s in pe.sections]
def rva2off(r):
    for n,va,vs,rp,rs in secs:
        if va<=r<va+rs: return rp+r-va
_,tva,tvs,trp,trs=[s for s in secs if s[0]=='.text'][0]
code=np.frombuffer(m,dtype=np.uint8,count=trs,offset=trp)
d=code[1:-3].astype(np.int64)|(code[2:-2].astype(np.int64)<<8)|(code[3:-1].astype(np.int64)<<16)|(code[4:].astype(np.int64)<<24)
d=np.where(d>=2**31,d-2**32,d)
op=code[:-4]
tgt=tva+np.arange(len(d))+5+d
exc=pe.OPTIONAL_HEADER.DATA_DIRECTORY[3]; po=rva2off(exc.VirtualAddress); n=exc.Size//12
rf=struct.unpack_from(f'<{n*3}I', m, po); starts=rf[0::3]; ends=rf[1::3]
def fn(r):
    i=bisect.bisect_right(starts,r)-1
    return f"{starts[i]:#x}" if i>=0 and starts[i]<=r<ends[i] else "?"
for a in sys.argv[2:]:
    a=int(a,16)
    hits=np.nonzero(((op==0xE8)|(op==0xE9))&(tgt==a))[0]
    print(f"{a:#x}: {len(hits)} sites", [(hex(tva+h), 'call' if op[h]==0xE8 else 'jmp', fn(tva+h)) for h in hits[:30]])
