# rawdis.py EXE rva count : linear disassembly from rva (for leaf functions without .pdata)
import sys, mmap, re, pefile, capstone
exe=sys.argv[1]; s=int(sys.argv[2],16); cnt=int(sys.argv[3])
pe=pefile.PE(exe, fast_load=True); fh=open(exe,'rb'); m=mmap.mmap(fh.fileno(),0,access=mmap.ACCESS_READ)
def r2o(r):
    for x in pe.sections:
        if x.VirtualAddress<=r<x.VirtualAddress+x.SizeOfRawData: return x.PointerToRawData+r-x.VirtualAddress
md=capstone.Cs(capstone.CS_ARCH_X86,capstone.CS_MODE_64)
def strat(r):
    o=r2o(r)
    if o is None: return ''
    t=re.match(rb'[\x20-\x7e]{3,}',m[o:o+48]); return ' ; "'+t.group().decode()+'"' if t else ''
k=0
for ins in md.disasm(m[r2o(s):r2o(s)+cnt*15],s):
    note=''
    mm=re.search(r'\[rip ([+-]) (0x[0-9a-f]+)\]',ins.op_str)
    if mm:
        t=ins.address+ins.size+(int(mm.group(2),16)*(1 if mm.group(1)=='+' else -1)); note=f' ; ->{t:#x}'+strat(t)
    print(f"{ins.address:#x}: {ins.mnemonic} {ins.op_str}{note}"); k+=1
    if k>=cnt or ins.mnemonic in('ret','int3') and k>3: break
