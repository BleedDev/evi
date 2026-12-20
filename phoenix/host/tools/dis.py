# dis.py EXE rva [maxinsn] : disassemble the whole function containing rva (bounds from .pdata), annotating strings.
import sys, mmap, struct, bisect, re, pefile, capstone
exe=sys.argv[1]; want=int(sys.argv[2],16); maxn=int(sys.argv[3]) if len(sys.argv)>3 else 4000
pe=pefile.PE(exe, fast_load=True)
f=open(exe,'rb'); m=mmap.mmap(f.fileno(),0,access=mmap.ACCESS_READ)
secs=[(s.Name.rstrip(b'\0').decode(),s.VirtualAddress,s.Misc_VirtualSize,s.PointerToRawData,s.SizeOfRawData) for s in pe.sections]
def rva2off(r):
    for n,va,vs,rp,rs in secs:
        if va<=r<va+rs: return rp+r-va
exc=pe.OPTIONAL_HEADER.DATA_DIRECTORY[3]
po=rva2off(exc.VirtualAddress); n=exc.Size//12
rf=struct.unpack_from(f'<{n*3}I', m, po)
starts=rf[0::3]; ends=rf[1::3]
i=bisect.bisect_right(starts,want)-1
s,e=starts[i],ends[i]
# chained unwind info may split funcs; report
print(f"function {s:#x}-{e:#x} ({e-s} bytes)")
md=capstone.Cs(capstone.CS_ARCH_X86,capstone.CS_MODE_64); md.detail=False
code=m[rva2off(s):rva2off(s)+(e-s)]
def strat(r):
    o=rva2off(r)
    if o is None: return ''
    b=m[o:o+48]
    t=re.match(rb'[\x20-\x7e]{3,}',b)
    return ' ; "'+t.group().decode()+'"' if t else ''
k=0
for ins in md.disasm(code,s):
    note=''
    mm=re.search(r'\[rip ([+-]) (0x[0-9a-f]+)\]',ins.op_str)
    if mm:
        t=ins.address+ins.size+(int(mm.group(2),16)*(1 if mm.group(1)=='+' else -1))
        note=f' ; ->{t:#x}'+strat(t)
    print(f"{ins.address:#x}: {ins.mnemonic} {ins.op_str}{note}")
    k+=1
    if k>=maxn: break
