//! Linux's program files, as code.rs has them: what the loader would do with one is read from its lists,
//! nothing is loaded. Functions are listed in `.eh_frame_hdr`, down to the smallest, each in one piece.
//! Where Windows' data has pointers, Linux's has a list of them (the loader fills them in), which is
//! also where the table is that most calls go through.
use super::Section;

pub(super) struct Read {
    pub(super) sections: Vec<Section>,
    /// (start, end, start), as code.rs has them
    pub(super) functions: Vec<(u32, u32, u32)>,
    /// (where a pointer is, where it points), in order
    pub(super) links: Vec<(u32, u32)>,
    /// The table of pointers calls and other uses go through, if the file says where it is
    pub(super) table: std::ops::Range<u32>,
}

fn number<const N: usize>(f: &[u8], at: usize) -> Option<u64> {
    let mut b = [0; 8];
    b[..N].copy_from_slice(f.get(at..at.checked_add(N)?)?);
    Some(u64::from_le_bytes(b))
}

fn small(f: &[u8], at: usize) -> Option<usize> {
    number::<4>(f, at).map(|v| v as usize)
}

/// Any number in the file that says where something is; one that can't be is None
fn place(f: &[u8], at: usize) -> Option<usize> {
    number::<8>(f, at).filter(|&v| v < u32::MAX as u64).map(|v| v as usize)
}

/// The `.got`, by the names of the file's sections
fn table(f: &[u8]) -> Option<std::ops::Range<u32>> {
    let (list, n, names) = (place(f, 40)?, number::<2>(f, 60)? as usize, number::<2>(f, 62)? as usize);
    let names = place(f, list + 64 * names + 24)?;
    (0..n).map(|i| list + 64 * i).find_map(|s| {
        let name = names + small(f, s)?;
        if f.get(name..name + 5)? != b".got\0" {
            return None;
        }
        let at = place(f, s + 16)? as u32;
        Some(at..at.checked_add(place(f, s + 32)? as u32)?)
    })
}

pub(super) fn read(f: &[u8]) -> Option<Read> {
    // 64 bits, x86-64
    if f.get(..6)? != b"\x7fELF\x02\x01" || number::<2>(f, 18)? != 0x3e {
        return None;
    }
    let (list, n) = (place(f, 32)?, number::<2>(f, 56)? as usize);
    let (mut sections, mut index, mut dynamic) = (Vec::new(), None, None);
    for s in (0..n).map(|i| list + 56 * i) {
        let (offset, rva, len) = (place(f, s + 8)?, place(f, s + 16)?, place(f, s + 32)?);
        match small(f, s)? {
            1 => sections.push(Section { rva, len, offset, code: small(f, s + 4)? & 1 != 0 }),
            2 => dynamic = Some((offset, len)),
            0x6474_e550 => index = Some((offset, rva)),
            _ => {}
        }
    }
    let at = |rva: usize, n: usize| {
        let s = sections.iter().find(|s: &&Section| rva >= s.rva && rva - s.rva + n <= s.len)?;
        f.get(s.offset + rva - s.rva..)?.get(..n)
    };
    // The list of functions, written the one way that's known: each start, and where its description is,
    // counted from the list's own start
    let (offset, rva) = index?;
    if f.get(offset..offset + 4)? != [1, 0x1b, 0x03, 0x3b] {
        return None;
    }
    let entries = f.get(offset + 12..)?.get(..small(f, offset + 8)?.checked_mul(8)?)?;
    let from = |base: usize, d: u32| base.wrapping_add_signed(d as i32 as isize);
    let mut functions = Vec::with_capacity(entries.len() / 8);
    for e in entries.chunks_exact(8) {
        let word = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let (start, about) = (from(rva, word(e, 0)), from(rva, word(e, 4)));
        // Its description says the start again (counted from there), then the length
        let Some(d) = at(about, 16) else { continue };
        let len = word(d, 12) as usize;
        if from(about + 8, word(d, 8)) == start && len > 0 && start + len < u32::MAX as usize {
            functions.push((start as u32, (start + len) as u32, start as u32));
        }
    }
    functions.sort_unstable();
    // What the loader does to the pointers: each is said to be "the program's start, and this much"
    let (mut lists, mut links) = ([None; 2], Vec::new());
    for e in f.get(dynamic?.0..)?.get(..dynamic?.1)?.chunks_exact(16) {
        match number::<8>(e, 0)? {
            7 => lists[0] = place(e, 8),
            8 => lists[1] = place(e, 8),
            // A shorter way to list them, not read here
            36 => return None,
            _ => {}
        }
    }
    if let [Some(from), Some(len)] = lists {
        for e in at(from, len)?.chunks_exact(24) {
            if let (Some(slot), 8, Some(to)) = (place(e, 0), number::<4>(e, 8)?, place(e, 16)) {
                links.push((slot as u32, to as u32));
            }
        }
    }
    links.sort_unstable();
    Some(Read { sections, functions, links, table: table(f).unwrap_or(0..0) })
}
