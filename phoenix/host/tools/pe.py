import sys, pefile
pe = pefile.PE(sys.argv[1], fast_load=True)
pe.parse_data_directories()
print("machine", hex(pe.FILE_HEADER.Machine), "dllchars", hex(pe.OPTIONAL_HEADER.DllCharacteristics))
imp = []
for e in getattr(pe, 'DIRECTORY_ENTRY_IMPORT', []):
    imp.append(e.dll.decode())
print("IMPORTS(" + str(len(imp)) + "):", ", ".join(imp))
for e in getattr(pe, 'DIRECTORY_ENTRY_DELAY_IMPORT', []):
    print("DELAY", e.dll.decode())
for s in pe.sections:
    print("SEC", s.Name.rstrip(b'\0').decode('latin1'), "va", hex(s.VirtualAddress), "vsz", hex(s.Misc_VirtualSize))
exp = getattr(pe, 'DIRECTORY_ENTRY_EXPORT', None)
print("EXPORTS:", 0 if not exp else len(exp.symbols))
