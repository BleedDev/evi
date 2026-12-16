/** Test fixture: a Phoenix plugin DLL as far as evi.rest checks one (server/src/phoenixBuild.ts dllExports) */
/** A minimal x86-64 PE DLL exporting `names` (one section holding the export table) */
export function fakeDll(names: string[] = ["evi_plugin"], { machine = 0x8664, dll = true, pad = 0 } = {}) {
    const bytes = new Uint8Array(0x400 + pad);
    const v = new DataView(bytes.buffer);
    v.setUint16(0, 0x5a4d, true);
    v.setUint32(0x3c, 0x40, true);
    v.setUint32(0x40, 0x00004550, true);
    v.setUint16(0x44, machine, true);
    v.setUint16(0x46, 1, true);
    v.setUint16(0x54, 0xf0, true);
    v.setUint16(0x56, dll ? 0x2022 : 0x0022, true);
    const opt = 0x58;
    v.setUint16(opt, 0x20b, true);
    v.setUint32(opt + 108, 16, true);
    v.setUint32(opt + 112, 0x1000, true);
    v.setUint32(opt + 116, 0x100, true);
    const section = opt + 0xf0;
    v.setUint32(section + 8, 0x200, true);
    v.setUint32(section + 12, 0x1000, true);
    v.setUint32(section + 16, 0x200, true);
    v.setUint32(section + 20, 0x200, true);
    // Export directory at RVA 0x1000 (file 0x200): the names' RVAs at 0x1040, the names from 0x1080
    v.setUint32(0x200 + 24, names.length, true);
    v.setUint32(0x200 + 32, 0x1040, true);
    let at = 0x280;
    names.forEach((name, i) => {
        v.setUint32(0x240 + i * 4, 0x1000 + (at - 0x200), true);
        for (const c of name) bytes[at++] = c.charCodeAt(0);
        bytes[at++] = 0;
    });
    return bytes;
}
