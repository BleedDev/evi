//! Events' whole way, with a stand-in for Phoenix: a send that takes them as Phoenix's does, called by
//! Evi's hook for Discord's events and by `dispatch` for Evi's.

use std::sync::atomic::AtomicBool;

use super::*;

/// A channel as far as Evi goes: what counts its users comes first (as in every Arc)
#[repr(C)]
struct Channel {
    strong: AtomicUsize,
    closed: AtomicBool,
}

static CAME: Mutex<Vec<(usize, [u64; EVENT / 8])>> = Mutex::new(Vec::new());

/// Phoenix's send: Ok is a word of ones, for a closed channel the event comes back
#[cfg(not(mac))]
#[inline(never)]
unsafe extern "C" fn phoenix(out: *mut u8, holder: *const usize, ev: *const u8) -> *mut u8 {
    let event: [u64; EVENT / 8] = rd(ev, 0);
    if (*(*holder as *const Channel)).closed.load(Ordering::SeqCst) {
        (out as *mut [u64; EVENT / 8]).write_unaligned(event);
    } else {
        (out as *mut u64).write_unaligned(u64::MAX);
        CAME.lock().unwrap().push((*holder, event));
    }
    out
}

#[cfg(mac)]
#[inline(never)]
unsafe extern "C" fn phoenix(holder: *const usize, ev: *const u8) -> std::mem::MaybeUninit<Event> {
    let event: [u64; EVENT / 8] = rd(ev, 0);
    if (*(*holder as *const Channel)).closed.load(Ordering::SeqCst) {
        return std::mem::MaybeUninit::new(Event(event));
    }
    CAME.lock().unwrap().push((*holder, event));
    std::mem::MaybeUninit::new(Event([u64::MAX; EVENT / 8]))
}

/// Phoenix's String::clone
#[cfg(mac)]
unsafe extern "C" fn clone(from: *const [usize; 3]) -> crate::phoenix::gateway::Fields {
    let v = std::slice::from_raw_parts((*from)[1] as *const u8, (*from)[2]).to_vec().into_boxed_slice();
    let (len, at) = (v.len(), Box::into_raw(v) as *mut u8 as usize);
    crate::phoenix::gateway::Fields([len, at, len])
}

#[cfg(not(mac))]
unsafe extern "C" fn clone(out: *mut [usize; 3], from: *const [usize; 3]) -> *mut [usize; 3] {
    let v = std::slice::from_raw_parts((*from)[1] as *const u8, (*from)[2]).to_vec().into_boxed_slice();
    let (len, at) = (v.len(), Box::into_raw(v) as *mut u8 as usize);
    out.write([len, at, len]);
    out
}

unsafe fn text(at: u64, len: u64) -> String {
    String::from_utf8(std::slice::from_raw_parts(at as *const u8, len as usize).to_vec()).unwrap()
}

/// Phoenix calls it through this (on Linux; on Windows the function itself is changed)
static THROUGH: [SendFn; 1] = [phoenix];

#[test]
fn evis_events_go_where_discords_go() {
    let through = || unsafe { std::ptr::read_volatile(&THROUGH[0]) };
    CLONE.store(clone as *const () as usize, Ordering::SeqCst);
    let (first, second) = (Channel { strong: AtomicUsize::new(1), closed: AtomicBool::new(false) }, Channel { strong: AtomicUsize::new(1), closed: AtomicBool::new(false) });
    let at = |c: &Channel| c as *const Channel as usize;
    let discord = |c: &Channel, name: &str, tag: u64| unsafe {
        let mut ev = [0u64; EVENT / 8];
        (ev[0], ev[1], ev[2]) = (tag, 1, 42);
        (ev[3], ev[4], ev[5]) = (name.len() as u64, name.as_ptr() as u64, name.len() as u64);
        (ev[8], ev[9]) = (b"{}".as_ptr() as u64, 2);
        #[cfg(not(mac))]
        let mut out = [0u64; EVENT / 8];
        #[cfg(not(mac))]
        assert_eq!(through()(out.as_mut_ptr().cast(), &at(c), ev.as_ptr().cast()) as usize, out.as_ptr() as usize);
        #[cfg(mac)]
        let out = through()(&at(c), ev.as_ptr().cast()).assume_init().0;
        assert_eq!(out[0], u64::MAX);
        assert_eq!(CAME.lock().unwrap().pop(), Some((at(c), ev)), "Discord's own event arrives as it was");
    };
    let evis = |name: &str, d: &str| dispatch(None, name, d);
    assert!(evis("MESSAGE_DELETE", "{}").unwrap_err().contains("can't take"));
    #[cfg(windows)]
    unsafe { crate::hook::install(&SEND, through(), send_hook as SendFn) }.unwrap();
    #[cfg(not(windows))]
    {
        let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        unsafe { crate::hook::install(&SEND, &Image::current().unwrap(), through() as usize, send_hook as SendFn) }.unwrap();
    }

    // Only after a client said it's there, and only what's an event
    discord(&first, "MESSAGE_CREATE", DISPATCH);
    discord(&first, "MESSAGE_CREATE", 3);
    assert!(!ready() && evis("MESSAGE_DELETE", "{}").unwrap_err().contains("isn't connected"));
    discord(&first, "READY", DISPATCH);
    assert!(ready());
    for (name, d) in [("message", "{}"), ("", "{}"), ("MESSAGE_DELETE", "[]"), ("MESSAGE_DELETE", "{")] {
        assert!(evis(name, d).is_err(), "{name} {d}");
    }
    assert!(CAME.lock().unwrap().is_empty());
    // Evi keeps the channel, once
    assert_eq!(first.strong.load(Ordering::SeqCst), 2);

    let d = r#"{"id":"8600","channel_id":"86","é":"ž"}"#;
    evis("MESSAGE_DELETE", d).unwrap();
    let [(to, ev)] = std::mem::take(&mut *CAME.lock().unwrap())[..] else { panic!("one event") };
    assert_eq!(to, at(&first));
    // No sequence number, the name with its capacity, no measurements, text of its own, and nothing else
    assert_eq!((ev[0], ev[1], ev[2], ev[3], ev[6], ev[7]), (7, 0, 0, 14, 0, 0));
    assert_eq!(unsafe { (text(ev[4], ev[5]), text(ev[8], ev[9])) }, ("MESSAGE_DELETE".into(), d.into()));
    assert_eq!(ev[10..], [0; 5]);

    // Both accounts' clients get a message's events, others one; a client that's gone gets no more
    discord(&second, "RESUMED", DISPATCH);
    evis("MESSAGE_UPDATE", d).unwrap();
    let mut to: Vec<usize> = std::mem::take(&mut *CAME.lock().unwrap()).iter().map(|e| e.0).collect();
    to.sort();
    let mut both = [at(&first), at(&second)];
    both.sort();
    assert_eq!(to, both);
    evis("TYPING_START", d).unwrap();
    assert_eq!(std::mem::take(&mut *CAME.lock().unwrap()).iter().map(|e| e.0).collect::<Vec<_>>(), [at(&second)]);
    second.closed.store(true, Ordering::SeqCst);
    evis("MESSAGE_UPDATE", d).unwrap();
    first.closed.store(true, Ordering::SeqCst);
    assert!(evis("MESSAGE_UPDATE", d).unwrap_err().contains("is gone"));
    assert!(evis("MESSAGE_UPDATE", d).unwrap_err().contains("isn't connected"));
    assert_eq!(CAME.lock().unwrap().len(), 1);
}

#[cfg(elf)]
#[test]
fn the_channel_is_loaded_and_reached() {
    // mov r15,[rsi]; lea r12,[r15+0x1c0] (2.0.102204), and with rdi and rbx
    let is = [0x4c, 0x8b, 0x3e, 0x4d, 0x8d, 0xa7, 0xc0, 0x01, 0, 0];
    assert!(loads_channel(&is) && loads_channel(&[0x48, 0x8b, 0x3e, 0x48, 0x8d, 0x9f, 0xc0, 0x01, 0, 0]));
    // From rdx, from [rsi+8], counting from another register, another distance
    for (i, b) in [(2, 0x3a), (2, 0x7e), (5, 0xa6), (3, 0x4c), (6, 0xc8)] {
        let mut not = is;
        not[i] = b;
        assert!(!loads_channel(&not), "{i}");
    }
}
