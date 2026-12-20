# Launch Phoenix suspended, recolour tokens inside the embedded themes/mana.json, resume.
import ctypes as C, ctypes.wintypes as W, re, sys, os, json
k32 = C.WinDLL('kernel32', use_last_error=True); nt = C.WinDLL('ntdll')
exe = sys.argv[1]; recolor = json.loads(sys.argv[2])  # {"token": "#rrggbbaa"}
class SI(C.Structure): _fields_=[('cb',W.DWORD),('r',C.c_void_p),('d',C.c_void_p),('t',C.c_void_p)]+[(f'x{i}',W.DWORD) for i in range(8)]+[('w',W.WORD),('r2',W.WORD),('r3',C.c_void_p),('h1',W.HANDLE),('h2',W.HANDLE),('h3',W.HANDLE)]
class PI(C.Structure): _fields_=[('hp',W.HANDLE),('ht',W.HANDLE),('pid',W.DWORD),('tid',W.DWORD)]
si=SI(); si.cb=C.sizeof(si); pi=PI()
ok=k32.CreateProcessW(exe,None,None,None,False,0x4,None,os.path.dirname(exe),C.byref(si),C.byref(pi))
assert ok, C.get_last_error()
# image base from PEB
class PBI(C.Structure): _fields_=[('e',C.c_void_p),('peb',C.c_void_p),('a',C.c_void_p),('u',C.c_void_p),('pid',C.c_void_p),('ppid',C.c_void_p)]
pbi=PBI(); nt.NtQueryInformationProcess(pi.hp,0,C.byref(pbi),C.sizeof(pbi),None)
base=C.c_uint64(); k32.ReadProcessMemory(pi.hp,C.c_void_p(pbi.peb+0x10),C.byref(base),8,None); base=base.value
# map file offset -> RVA using section table
data=open(exe,'rb').read()
pe=int.from_bytes(data[0x3c:0x40],'little'); nsec=int.from_bytes(data[pe+6:pe+8],'little'); opt=int.from_bytes(data[pe+20:pe+22],'little')
secs=[]
for i in range(nsec):
    o=pe+24+opt+40*i; va,vs,rs,rp=[int.from_bytes(data[o+8+4*j:o+12+4*j],'little') for j in (0,)]+[int.from_bytes(data[o+12:o+16],'little'),int.from_bytes(data[o+16:o+20],'little'),int.from_bytes(data[o+20:o+24],'little')]
    secs.append((data[o:o+8].rstrip(b'\0'),int.from_bytes(data[o+12:o+16],'little'),int.from_bytes(data[o+8:o+12],'little'),int.from_bytes(data[o+16:o+20],'little'),int.from_bytes(data[o+20:o+24],'little')))
def rva(off):
    for n,va,vs,rs,rp in secs:
        if rp<=off<rp+rs: return va+off-rp
hdr=data.find(b'"generated": "mana-gpui/tools/gen_tokens.py')
start=data.rfind(b'{\n  "name": "Mana"',0,hdr); 
# end = matching close of top level: find '\n}' after start
end=data.find(b'\n}',hdr)+2
blob=bytearray(data[start:end]); n=0
for tok,col in recolor.items():
    rx=re.compile(rb'"'+re.escape(tok.encode())+rb'": "(#[0-9a-f]{8})"')
    for mm in rx.finditer(blob):
        blob[mm.start(1):mm.end(1)]=col.encode(); n+=1
print(f"base {base:#x} json file@{start:#x} rva {rva(start):#x} len {end-start} patched {n} values")
addr=base+rva(start); old=W.DWORD()
assert k32.VirtualProtectEx(pi.hp,C.c_void_p(addr),len(blob),0x04,C.byref(old)), C.get_last_error()
w=C.c_size_t(); assert k32.WriteProcessMemory(pi.hp,C.c_void_p(addr),bytes(blob),len(blob),C.byref(w)), C.get_last_error()
k32.VirtualProtectEx(pi.hp,C.c_void_p(addr),len(blob),old.value,C.byref(old))
k32.ResumeThread(pi.ht); print("resumed pid",pi.pid,"wrote",w.value)
