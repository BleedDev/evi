//! Where Phoenix reads its answers' JSON on Linux, and Evi's hooks there.
//!
//! Each type has a small reader of its own, `fn(out, json: &[u8])`: text from the bytes (one function,
//! the same for all), then the value from the text. Phoenix often hands a reader on by its address,
//! where no pointer of Phoenix's could be changed to get in front of it. The second function is only
//! ever called through its one pointer, so that's where Evi goes in.
//!
//! How they're found, each step from what the code does:
//! - the text function, as the first call of the profile's reader (reads.rs), and all readers, as
//!   they call it;
//! - what a reader reads: down the calls to the visitor that uses the text "struct UserProfile with "
//!   (or Badge, or Message).

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use super::reads::{few, profile_reader, reads, whole, Kind, EACH, KINDS};
use crate::scan::Image;

/// A reader is a small function
const MAX_READER: usize = 0x100;
/// `movups xmm1,[rsi+0x10]; movups xmm2,[rsi+0x20]`: takes a `Text`, by its address, as the 2nd argument
const TAKES_TEXT: [u8; 8] = [0x0f, 0x10, 0x4e, 0x10, 0x0f, 0x10, 0x56, 0x20];

/// serde_json's reader over a text, as Phoenix's readers begin with it
#[repr(C)]
struct Text {
    at: *const u8,
    len: usize,
    /// How much of it is read
    index: usize,
    raw: usize,
    /// The text again
    text: *const u8,
    text_len: usize,
}

/// How this Phoenix reads its answers' JSON: a function for each type
pub struct Way {
    /// Makes a text from an answer's bytes, for all of them
    text: usize,
}

impl Way {
    /// Where `kind` is read: each function making one from a text
    pub fn of(&self, img: &Image, kind: Kind) -> Result<Vec<usize>, String> {
        let (_, _, most) = KINDS[place(kind)];
        let found = img.memo_found(&format!("answers:{kind:?}"), |f| img.function_start(f) == Some(f) && takes_text(img, f), || {
            let mut readers: Vec<usize> = img.find_calls(self.text).into_iter().filter_map(|at| img.function_start(at)).collect();
            readers.dedup();
            let mut from: Vec<usize> = readers.into_iter().filter_map(|r| self.from_text(img, r)).collect();
            from.sort_unstable();
            from.dedup();
            let mut steps = HashMap::new();
            from.retain(|&f| reads(img, f, kind, most, &mut steps));
            from
        });
        few(kind, found)
    }

    /// The function the reader `r` makes its value from the text with: the one other it calls
    fn from_text(&self, img: &Image, r: usize) -> Option<usize> {
        let (start, end) = whole(img, r).filter(|(s, e)| e - s <= MAX_READER)?;
        match img.calls_in(start, end)[..] {
            [text, f] if text == self.text && img.function_start(f) == Some(f) && takes_text(img, f) => Some(f),
            _ => None,
        }
    }

    /// Evi's part in reading `kind` from now on; `at` is what `of` said
    pub unsafe fn install(&self, img: &Image, kind: Kind, at: &[usize]) -> Result<(), String> {
        let first = place(kind) * EACH;
        for (&f, i) in at.iter().zip(first..first + EACH) {
            crate::hook::install(&ORIGINALS[i], img, f, std::mem::transmute::<usize, FromText>(HOOKS[i] as usize))?;
        }
        Ok(())
    }
}

fn place(kind: Kind) -> usize {
    KINDS.iter().position(|k| k.0 == kind).unwrap_or(0)
}

fn takes_text(img: &Image, f: usize) -> bool {
    unsafe { img.bytes_at(f, 0x28) }.is_some_and(|b| b.windows(TAKES_TEXT.len()).any(|w| w == TAKES_TEXT))
}

pub fn find(img: &Image) -> Result<Way, String> {
    let profile = profile_reader(img)?;
    let text = (profile..profile + 0x20).find_map(|at| img.goes_to(at)).filter(|&t| img.function_start(t) == Some(t));
    Ok(Way { text: text.ok_or("the profile reader doesn't start with making a text")? })
}

type FromText = unsafe extern "C" fn(*mut c_void, *mut Text) -> *mut c_void;
/// `EACH` for each of KINDS
static ORIGINALS: [OnceLock<FromText>; EACH * KINDS.len()] = [const { OnceLock::new() }; EACH * KINDS.len()];

unsafe extern "C" fn from_text<const N: usize>(out: *mut c_void, text: *mut Text) -> *mut c_void {
    change(KINDS[N / EACH].0, text);
    ORIGINALS[N].get().unwrap()(out, text)
}

const HOOKS: [FromText; EACH * KINDS.len()] = [
    from_text::<0>,
    from_text::<1>,
    from_text::<2>,
    from_text::<3>,
    from_text::<4>,
    from_text::<5>,
    from_text::<6>,
    from_text::<7>,
    from_text::<8>,
    from_text::<9>,
    from_text::<10>,
    from_text::<11>,
];

/// Phoenix reads what Evi or a plugin made of the text, if they made something of it
unsafe fn change(kind: Kind, text: *mut Text) {
    let Some(t) = text.as_mut() else { return };
    // Only a whole answer, not begun yet
    if t.index != 0 || (t.at, t.len) != (t.text, t.text_len) {
        return;
    }
    let (at, len) = super::instead(t.at, t.len, || super::changed(kind, t.at, t.len));
    (t.at, t.len, t.text, t.text_len) = (at, len, at, len);
}

// ---- Whose badges Phoenix asks for

/// `mov rsi,[rbx]; mov rdx,[rbx+8]; lea rdi,[rbx+x]`: whose badges, for the path, out of the request's state
const FROM_STATE: &str = "48 8b 33 48 8b 53 08 48 8d 7b ??";
/// `movzx eax,byte ptr [rsi+x]; lea rcx,[steps]; movsxd rax,dword ptr [rcx+rax*4]; add rax,rcx`: the
/// request goes on from the step it's at, which its state says
const STEPS: &str = "0f b6 86 ?? ?? ?? ?? 48 8d 0d ?? ?? ?? ?? 48 63 04 81 48 01 c8";

/// Where `pat` ("48 ??") is in `code`
fn find_in(code: &[u8], pat: &str) -> Option<usize> {
    let pat: Vec<Option<u8>> = pat.split(' ').map(|b| u8::from_str_radix(b, 16).ok()).collect();
    code.windows(pat.len()).position(|w| pat.iter().zip(w).all(|(p, b)| p.is_none_or(|p| p == *b)))
}

/// Where in the state of the request at `f` its step is, if `f` is one that begins with the code
/// leading up to `site`
fn step_at(img: &Image, f: usize, site: usize) -> Option<usize> {
    let i = find_in(unsafe { img.bytes_at(f, 0x40) }?, STEPS)?;
    let word = |at: usize| Some(i32::from_le_bytes(unsafe { img.bytes_at(at, 4) }?.try_into().ok()?));
    let steps = img.rel32_target(f + i + 10);
    let begins = steps.wrapping_add_signed(word(steps)? as isize);
    let at = usize::try_from(word(f + i + 3)?).ok().filter(|&at| at < 0x1000)?;
    (begins >= f && begins <= site && site - begins < 0x20).then_some(at)
}

/// The request for a badge list, and where its step is: of those calling the path's writer, the one that
/// begins with it. (The writer itself is called directly, and can't be hooked by a pointer.)
fn find_request(img: &Image) -> Result<(usize, usize), String> {
    let writer = super::path_writer(img)?;
    let mut found: Vec<(usize, usize)> = Vec::new();
    for site in img.find_calls(writer) {
        let takes = unsafe { img.bytes_at(site - 11, 11) }.is_some_and(|b| find_in(b, FROM_STATE).is_some());
        if let Some(f) = img.function_start(site).filter(|_| takes) {
            found.extend(step_at(img, f, site).map(|at| (f, at)));
        }
    }
    match found[..] {
        [one] => Ok(one),
        _ => Err(format!("{} requests for a badge list", found.len())),
    }
}

/// The function that makes the request for a badge list
pub fn find_path(img: &Image) -> Result<usize, String> {
    find_request(img).map(|r| r.0)
}

/// A request going on: `(out, state, context)`
type RequestFn = unsafe extern "C" fn(*mut c_void, *const u64, *mut c_void) -> *mut c_void;
static REQUEST: OnceLock<RequestFn> = OnceLock::new();
static STEP: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn request_hook(out: *mut c_void, state: *const u64, context: *mut c_void) -> *mut c_void {
    // It begins: what the path is made of comes first in its state
    if !state.is_null() && *state.cast::<u8>().add(STEP.load(Ordering::Relaxed)) == 0 {
        super::asked(*state as usize, *state.add(1));
    }
    REQUEST.get().unwrap()(out, state, context)
}

pub(super) unsafe fn install_path(img: &Image, _at: usize) -> Result<(), String> {
    let (f, step) = find_request(img)?;
    STEP.store(step, Ordering::Relaxed);
    crate::hook::install(&REQUEST, img, f, request_hook as RequestFn)
}

// ---- Saving the badge list's order and hidden badges

static MAKE_LIST: OnceLock<super::ListFn> = OnceLock::new();
/// How long the call of the function making a list is
pub(super) const CALL: usize = 6;

/// Where the call at `site` goes, if it can be the one making a list
pub(super) fn list_call(img: &Image, site: usize) -> Option<usize> {
    (unsafe { *(site as *const [u8; 2]) } == [0xff, 0x15]).then(|| img.goes_to(site)).flatten()
}

/// `lea rdx,[base+index*4]`: where a list ends, as the last argument
pub(super) fn is_list_end(w: &[u8]) -> bool {
    // REX.W, 8D, modrm rdx with a SIB (and a byte to add, or none), SIB scale 4
    (0x48..=0x4b).contains(&w[0]) && w[1] == 0x8d && w[2] & 0xbf == 0x14 && w[3] & 0xc0 == 0x80
}

/// Phoenix's own, past Evi's hook
pub(super) unsafe fn make_list(out: *mut c_void, begin: *const u32, end: *const u32) -> *mut c_void {
    MAKE_LIST.get().unwrap()(out, begin, end)
}

/// Passes where the call returns to (the caller's [rsp]) as a 4th argument
#[unsafe(naked)]
unsafe extern "C" fn list_entry(_out: *mut c_void, _begin: *const u32, _end: *const u32) -> *mut c_void {
    core::arch::naked_asm!("mov rcx, [rsp]", "jmp {hook}", hook = sym super::list_hook)
}

pub(super) unsafe fn install_list(img: &Image, at: usize) -> Result<(), String> {
    crate::hook::install(&MAKE_LIST, img, at, list_entry as super::ListFn)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(json: &[u8]) -> Text {
        Text { at: json.as_ptr(), len: json.len(), index: 0, raw: 0, text: json.as_ptr(), text_len: json.len() }
    }

    unsafe fn said(t: &Text) -> &[u8] {
        std::slice::from_raw_parts(t.at, t.len)
    }

    #[test]
    fn a_text_is_changed_as_a_whole_or_not_at_all() {
        let user = "405352176098213889";
        // (as badges.rs's own tests set them: they run at the same time)
        let list = br#"{"badges":[{"badge_id":1}]}"#;
        unsafe extern "C" fn phoenix(out: *mut c_void, _: *const u64, _: *mut c_void) -> *mut c_void {
            out
        }
        REQUEST.set(phoenix).unwrap();
        STEP.store(24, Ordering::Relaxed);
        // The request begins (step 0) for one user, and one for another goes on (step 3)
        for state in [[1u64, 405352176098213888, 0, 0], [1, 5, 0, 3]] {
            let mut out = 0u8;
            let at = &raw mut out as *mut c_void;
            assert_eq!(unsafe { request_hook(at, state.as_ptr(), std::ptr::null_mut()) }, at);
        }
        *super::super::DOC.write().unwrap() = Some(super::super::tests::doc());
        unsafe {
            let mut t = text(list);
            change(Kind::Badges, &mut t);
            assert!(said(&t).len() > list.len(), "{}", String::from_utf8_lossy(said(&t)));
            assert_eq!((t.at, t.len, t.index, t.raw), (t.text, t.text_len, 0, 0));
            // Begun already, or one that isn't what it should be
            let mut t = Text { index: 1, ..text(list) };
            change(Kind::Badges, &mut t);
            assert_eq!(said(&t), list);
            let mut t = Text { text_len: 3, ..text(list) };
            change(Kind::Badges, &mut t);
            assert_eq!((said(&t), t.text_len), (&list[..], 3));
            change(Kind::Badges, std::ptr::null_mut());
            // Nothing to change: the very same text
            let json = format!(r#"{{"user":{{"id":"{user}"}},"badges":[]}}"#);
            for (kind, json) in [(Kind::Profile, json.as_bytes()), (Kind::Profile, b"null"), (Kind::Badges, br#"{"badge_id":1}"#), (Kind::Messages, b"[]"), (Kind::Messages, b"")] {
                let mut t = text(json);
                change(kind, &mut t);
                assert_eq!((t.at, t.len), (json.as_ptr(), json.len()));
            }
        }
    }

    /// Each hook goes on to Phoenix's function of its own place
    #[test]
    fn a_hook_for_each_place() {
        unsafe extern "C" fn phoenix(out: *mut c_void, _: *mut Text) -> *mut c_void {
            out
        }
        unsafe extern "C" fn other(_: *mut c_void, _: *mut Text) -> *mut c_void {
            std::ptr::null_mut()
        }
        let mut out = 0u8;
        let at = &raw mut out as *mut c_void;
        for (i, original) in ORIGINALS.iter().enumerate() {
            original.set(if i % 5 < 2 { phoenix } else { other }).unwrap();
        }
        for (i, hook) in HOOKS.iter().enumerate() {
            let went_on = unsafe { std::hint::black_box(hook)(at, &mut text(b"null")) };
            assert_eq!(went_on == at, i % 5 < 2, "{i}");
        }
    }

    /// `lea rdx,[r13+rbp*4]`, `lea rdx,[r12+rax*4]`, and others
    #[test]
    fn where_a_list_ends() {
        assert!(is_list_end(&[0x49, 0x8d, 0x54, 0xad]) && is_list_end(&[0x49, 0x8d, 0x14, 0x84]));
        assert!(!is_list_end(&[0x49, 0x8d, 0x14, 0xc4]) && !is_list_end(&[0x49, 0x8d, 0x74, 0xad]) && !is_list_end(&[0x4c, 0x8d, 0x04, 0x81]));
    }

    static LEFT: AtomicUsize = AtomicUsize::new(0);

    /// The list function gets what it's called with, whoever calls
    #[test]
    fn a_list_goes_on_to_phoenix() {
        unsafe extern "C" fn phoenix(out: *mut c_void, begin: *const u32, end: *const u32) -> *mut c_void {
            LEFT.store(end.offset_from(begin) as usize, Ordering::SeqCst);
            out
        }
        MAKE_LIST.set(phoenix).unwrap();
        let (list, mut out) = ([1u32, 2, 3], 0u8);
        let hook: super::super::ListFn = std::hint::black_box(list_entry);
        let r = list.as_ptr_range();
        let at = &raw mut out as *mut c_void;
        assert_eq!(unsafe { hook(at, r.start, r.end) }, at);
        assert_eq!(LEFT.load(Ordering::SeqCst), 3);

        // The call for the order, known by where it returns to: Discord never gets Evi's numbers
        // (as if a save were on its way to evi.rest already: nothing is sent from here)
        super::super::SENDING.store(1, Ordering::SeqCst);
        let ours = [1u32, super::super::FIRST_ID, 3, super::super::FIRST_ID + 9];
        let r = ours.as_ptr_range();
        let order = super::super::ORDER_RET.as_ptr();
        let back: *mut c_void;
        unsafe {
            core::arch::asm!("lea rax, [rip + 2f]", "mov [rcx], rax", "call r8", "2:",
                in("rdi") at, in("rsi") r.start, in("rdx") r.end, in("rcx") order, in("r8") hook, lateout("rax") back, clobber_abi("C"));
        }
        assert_eq!((back, LEFT.load(Ordering::SeqCst)), (at, 2));
    }
}
