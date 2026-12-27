//! Where Phoenix unpacks its gateway messages, and its `String::clone`: what gateway.rs puts itself in
//! front of, and what it calls.

use crate::scan::Image;

/// The first 48 bytes of Phoenix 2.0.101321's gateway inflater (RVA 0xd4de710). Its only caller is
/// the gateway session (it logs "gateway: zstd-stream failed; reconnecting with zlib-stream" on Err).
#[cfg(windows)]
const INFLATE: [u8; 48] = [
    0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xc8, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x45, 0x40, 0xfe,
    0xff, 0xff, 0xff, 0x48, 0x89, 0xce, 0x0f, 0x10, 0x02, 0x0f, 0x29, 0x45, 0xf0, 0x48, 0xc7, 0x02, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x42, 0x08,
];

/// `push rbp; push r14; push rsi; push rdi; push rbx; sub rsp,0x20; lea rbp,[rsp+0x20]; mov rdi,rcx;
/// mov rsi,[rdx+0x10]; test rsi,rsi; je ..; mov r14,[rdx+8]; call ..; mov edx,1; mov rcx,rsi; call
/// <alloc>`: String::clone (its source's len, its ptr, then the allocation, align 1)
#[cfg(windows)]
const STRING_CLONE: &str = "55 41 56 56 57 53 48 83 ec 20 48 8d 6c 24 20 48 89 cf 48 8b 72 10 48 85 f6 74 ?? 4c 8b 72 08 e8 ?? ?? ?? ?? ba 01 00 00 00 48 89 f1 e8";

/// What the gateway session logs when a message couldn't be unpacked, in the function that does it
#[cfg(not(windows))]
const FAILED: &[u8] = b"gateway: zstd-stream failed";

/// `movups xmm0,[rsi]` and `mov qword ptr [rsi],0; mov qword ptr [rsi+8],1; mov qword ptr [rsi+0x10],0`:
/// the unpacker first takes the buffer it keeps (rsi = self), leaving an empty one. Windows' does the same
#[cfg(elf)]
const TAKES_BUFFER: [&[u8]; 2] =
    [&[0x0f, 0x10, 0x06], &[0x48, 0xc7, 0x06, 0, 0, 0, 0, 0x48, 0xc7, 0x46, 0x08, 1, 0, 0, 0, 0x48, 0xc7, 0x46, 0x10, 0, 0, 0, 0]];

/// As on Windows: `(out, from)` are kept, its source's len, its ptr, then the allocation (align 1), up
/// to the call that makes it
#[cfg(elf)]
const STRING_CLONE: &str = "55 48 89 e5 41 57 41 56 41 54 53 49 89 fe 48 8b 5e 10 48 85 db 74 ?? 4c 8b 66 08 ff 15 ?? ?? ?? ?? be 01 00 00 00 48 89 df ff 15";

/// The same on the Mac: the first steps are kept registers and `mov x20, x8` (where the copy goes); then the
/// source's len, `cbz`, its ptr, `mov x0, len; mov w1, #1` and the call that allocates
#[cfg(mac)]
const STRING_CLONE: &str = "f6 57 bd a9 f4 4f 01 a9 fd 7b 02 a9 fd 83 00 91 f4 03 08 aa 13 08 40 f9 ?? ?? ?? b4 16 04 40 f9 ?? ?? ?? ?? e0 03 13 aa 21 00 80 52 ?? ?? ?? ?? ?? ?? ?? b4 f5 03 00 aa e1 03 16 aa e2 03 13 aa";

/// Phoenix's `String::clone`: `(out, from)`
#[cfg(not(mac))]
pub type CloneFn = unsafe extern "C" fn(*mut [usize; 3], *const [usize; 3]) -> *mut [usize; 3];
/// On the Mac `out` has a register of its own (x8): that's returning it whole
#[cfg(mac)]
pub type CloneFn = unsafe extern "C" fn(*const [usize; 3]) -> Fields;

/// A string's (cap, ptr, len), as Phoenix returns it
#[cfg(mac)]
#[repr(C)]
pub struct Fields(pub [usize; 3]);

/// A copy of the string `from`, in Phoenix's own memory
pub unsafe fn clone_with(clone: CloneFn, from: &[usize; 3]) -> [usize; 3] {
    #[cfg(mac)]
    return clone(from).0;
    #[cfg(not(mac))]
    {
        let mut out = [0; 3];
        clone(&mut out, from);
        out
    }
}

/// String::clone, for replacing gateway messages (exactly one in Phoenix)
pub fn string_clone(img: &Image) -> Result<usize, String> {
    match img.find_text_hex(STRING_CLONE).as_slice() {
        [one] => Ok(*one),
        [] => Err("Phoenix's String::clone wasn't found".into()),
        many => Err(format!("{} places look like Phoenix's String::clone", many.len())),
    }
}

/// The function that unpacks gateway messages (see gateway.rs)
#[cfg(windows)]
pub unsafe fn unpacker(img: &Image) -> Result<usize, String> {
    img.find_text_pattern(&INFLATE).ok_or_else(|| "Phoenix's gateway inflater wasn't found".to_string())
}

/// The function that unpacks gateway messages (see gateway.rs): the one with the unpacker's first
/// steps that the gateway session calls
#[cfg(not(windows))]
pub unsafe fn unpacker(img: &Image) -> Result<usize, String> {
    #[cfg(elf)]
    let takes = |f: usize| img.bytes_at(f, 64).is_some_and(|b| TAKES_BUFFER.iter().all(|t| b.windows(t.len()).any(|w| w == *t)));
    // `ldr q,[x0]`, `stp xzr,x,[x0]` and `str xzr,[x0,#0x10]`: takes the buffer it keeps (x0 = self) as well.
    // And x8 is kept: what it returns goes where the caller says
    #[cfg(mac)]
    let takes = |f: usize| {
        let first = img.words(f, f + 64);
        let any = |mask: u32, is: u32| first.iter().any(|w| w & mask == is);
        any(!31, 0x3dc0_0000) && any(!(31 << 10), 0xa900_001f) && any(!0, 0xf900_081f) && any(!31, 0xaa08_03e0)
    };
    img.memo_one("gateway:unpacker", "Phoenix's gateway unpacker", |f| img.function_start(f) == Some(f) && takes(f), || {
        let mut found = std::collections::BTreeSet::new();
        for session in img.fns_referencing(FAILED) {
            let (start, end) = img.function_bounds(session).ok_or("the gateway session's end isn't known")?;
            found.extend(img.calls_in(start, end).into_iter().filter(|&f| img.function_start(f) == Some(f) && takes(f)));
        }
        match found.len() {
            1 => Ok(*found.first().unwrap()),
            n => Err(format!("{n} places look like Phoenix's gateway unpacker")),
        }
    })
}
