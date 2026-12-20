import os
os.chdir(r'C:/Users/Public/evi-phoenix/evi_core/src')
p = 'logger.rs'
s = open(p, encoding='utf-8').read()

def rep(a, b):
    global s
    assert a in s, a[:80]
    s = s.replace(a, b, 1)

i = s.index('//! Phoenix gets Discord')
j = s.index('//! Phoenix draws the message itself')
s = s[:i] + '''//! Phoenix unpacks each gateway message (zstd-stream through its own copy of ruzstd, or
//! zlib-stream) in one function of its gateway transport, the inflater, which hands back the whole
//! unpacked message as a `Vec<u8>` (found by its first bytes). Evi hooks that function and reads each
//! message before Phoenix parses it, as JSON or ETF:
//! - `READY` tells who you are, and `MESSAGE_CREATE` who wrote each new message, for the ignore options.
//! - For a `MESSAGE_DELETE` (or `MESSAGE_DELETE_BULK`) that's kept, the message id inside the
//!   payload is overwritten with zeros (same length, still valid). Phoenix then handles a normal
//!   delete for a message that doesn't exist, so the real one stays in the chat.
//!
''' + s[j:]

i = s.index('/// The first 48 bytes of zstd')
j = s.index('/// The plugin is on in Evi')
s = s[:i] + '''/// The first 48 bytes of Phoenix 2.0.101321's gateway inflater (RVA 0xd4de710), in Rust:
/// `fn inflate(&mut self, wire: &[u8]) -> Result<Option<Vec<u8>>, InflateError>`. Its only caller is
/// the gateway session (it logs "gateway: zstd-stream failed; reconnecting with zlib-stream" on Err).
const INFLATE: [u8; 48] = [
    0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0xc8, 0x00, 0x00, 0x00, 0x48, 0x8d, 0xac, 0x24, 0x80, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x45, 0x40, 0xfe,
    0xff, 0xff, 0xff, 0x48, 0x89, 0xce, 0x0f, 0x10, 0x02, 0x0f, 0x29, 0x45, 0xf0, 0x48, 0xc7, 0x02, 0x00, 0x00, 0x00, 0x00, 0x48, 0xc7, 0x42, 0x08,
];

/// What the inflater returns, through the hidden return pointer (Rust's ABI on x64 Windows:
/// rcx = return slot, rdx = self, r8/r9 = the wire bytes' pointer and length):
/// `tag` 0 is Ok, 1 is Err. For Ok, `cap` is usize::MAX for None (a message still incomplete),
/// otherwise the unpacked message's Vec<u8> is (cap, ptr, len).
#[repr(C)]
struct Inflated {
    tag: usize,
    cap: usize,
    ptr: *mut u8,
    len: usize,
}

type InflateFn = unsafe extern "C" fn(*mut Inflated, *mut c_void, *const u8, usize) -> *mut Inflated;
static mut HOOK: Option<GenericDetour<InflateFn>> = None;

''' + s[j:]

i = s.index('pub unsafe fn install(img: &Image)')
j = s.index('fn find(hay: &[u8], needle: &[u8])')
s = s[:i] + '''pub unsafe fn install(img: &Image) -> Result<(), String> {
    let f = img.find_text_pattern(&INFLATE).ok_or("Phoenix's gateway inflater wasn't found")?;
    let d = GenericDetour::<InflateFn>::new(std::mem::transmute::<usize, InflateFn>(f), inflate_hook).map_err(|e| format!("hook: {e}"))?;
    d.enable().map_err(|e| e.to_string())?;
    HOOK = Some(d);
    log(&format!("message logger: reading the gateway at {:#x}", f - img.base));
    Ok(())
}

unsafe extern "C" fn inflate_hook(out: *mut Inflated, this: *mut c_void, wire: *const u8, len: usize) -> *mut Inflated {
    #[allow(static_mut_refs)]
    let r = HOOK.as_ref().unwrap().call(out, this, wire, len);
    if !r.is_null() {
        let o = &*r;
        // Ok(Some(message)): a whole unpacked gateway message
        if o.tag == 0 && o.cap != usize::MAX && (o.cap as isize) >= 0 && !o.ptr.is_null() && o.len > 0 && o.len <= o.cap {
            let buf = std::slice::from_raw_parts_mut(o.ptr, o.len);
            // Never let a surprise in a payload take Phoenix's network thread down
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_bytes(buf)));
        }
    }
    r
}

''' + s[j:]

# Only look at the start of a message for the event name (READY can be megabytes)
rep('''    if find(buf, b"MESSAGE_DELETE").is_some() {''', '''    if find(&buf[..buf.len().min(128)], b"MESSAGE_DELETE").is_some() {''')
open(p, 'w', encoding='utf-8').write(s)
print('ok')
