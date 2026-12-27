//! Evi with a stand-in for the settings sidebar: once Evi's hooks are in, it asks Phoenix's own functions
//! for the sidebar's sections, each row's name and icon, and presses rows, through the pointers the sidebar
//! uses, on a thread of this library's. Settings can't be opened signed out, so this shows in the running
//! client that Evi's rows come out right and Phoenix's own stay as they are. It also asks the message box's
//! function which command is being typed. Not for users.
//!   run.sh section 40 libsettings_rows.so      (PLUGINS: a folder with the SDK's counter example, for /count)
//!
//! Only for the Phoenix below: the places are written down, not looked for.
#![cfg(target_os = "linux")]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU16, Ordering::Relaxed};
use std::time::{Duration, Instant};

use evi_core::{log, scan::Image};

/// 2.0.102204, x64
const PHOENIX: u64 = 0x6741_c172_059e_14e0;
/// The pointers Phoenix calls these through: a page's name, whether it shows, the sidebar's sections, a
/// row, what's under a row, the command being typed
const NAME: usize = 0x1b56_0ac8;
const VISIBLE: usize = 0x1b56_2a70;
const SECTIONS: usize = 0x1b6b_a8c0;
const ROW: usize = 0x1b6b_a8a8;
const UNDER: usize = 0x1b6b_a8e0;
const TYPED: usize = 0x1b64_5620;
/// What builds the message box's list of commands, and Phoenix's table of its own
const LIST: usize = 0x1b86_b9d8;
const COMMANDS: (usize, usize) = (0x1b4b_4d18, 17);
/// The last two of the vtable of a row's press
const PRESS: [usize; 2] = [0x1aea_a3b8, 0x1aea_a3c0];
/// The section builder and the finder of the command itself: what their pointers hold without Evi
const SECTIONS_OWN: usize = 0x10b1_afb3;
const TYPED_OWN: usize = 0x10e3_700e;

type RustString = [usize; 3];
type Name = unsafe extern "C" fn(*mut RustString, usize) -> usize;
type Visible = unsafe extern "C" fn(usize, usize) -> bool;
/// Each: its heading (key, null for none, its length, English, its length, a hash), then its pages
/// (capacity, bytes, length)
type Sections = unsafe extern "C" fn(*mut RustString, usize) -> usize;
type Row = unsafe extern "C" fn(*mut u8, usize, usize, usize) -> usize;
type Under = unsafe extern "C" fn(*mut usize, usize, *const u8, usize, usize, usize, usize, usize, usize) -> usize;
type Typed = unsafe extern "C" fn(*mut usize, *const u8, usize, usize) -> usize;
type List = unsafe extern "C" fn(*mut RustString, *mut [usize; 10]) -> usize;
type Press = unsafe extern "C" fn(*const u8, usize) -> usize;

/// What's at a pointer of Phoenix's now
unsafe fn through<F: Copy>(img: &Image, slot: usize) -> F {
    std::mem::transmute_copy(&std::ptr::read_volatile((img.base + slot) as *const usize))
}

/// What a press of Phoenix's went on to: the settings page's own handler gets (itself, what was pressed, ..)
static PRESSED: AtomicU16 = AtomicU16::new(0);
unsafe extern "C" fn settings_page(_this: *const c_void, item: *const u8, _cx: usize) {
    PRESSED.store(u16::from_be_bytes([*item, *item.add(1)]), Relaxed);
}

/// Phoenix's texts: up to 23 bytes are in it (their number, then they), longer ones and fixed ones are
/// elsewhere (what kind, where, length)
unsafe fn text(s: &RustString) -> String {
    let own = std::slice::from_raw_parts(s.as_ptr().cast::<u8>(), 24);
    let bytes = match own[0] as usize {
        n @ ..=23 => &own[1..=n],
        _ => std::slice::from_raw_parts(s[1] as *const u8, s[2].min(100)),
    };
    String::from_utf8_lossy(bytes).into_owned()
}

unsafe fn run() -> Result<(), String> {
    let img = Image::current()?;
    if img.id != PHOENIX {
        return Err(format!("not made for build {:016x}", img.id));
    }
    let name = |page: usize| {
        let mut s = [0; 3];
        through::<Name>(&img, NAME)(&mut s, page);
        text(&s)
    };
    log(&format!("settings_rows: before: pages 25 to 22 are {:?}", [25, 24, 23, 22].map(name)));
    let since = Instant::now();
    while through::<usize>(&img, TYPED) == img.base + TYPED_OWN || through::<usize>(&img, SECTIONS) == img.base + SECTIONS_OWN {
        if since.elapsed() > Duration::from_secs(60) {
            return Err("Evi's hooks didn't go in".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // (the plugins start after the hooks)
    std::thread::sleep(Duration::from_secs(5));

    let mut out = [0; 3];
    // What a normal account can see
    through::<Sections>(&img, SECTIONS)(&mut out, 0);
    let sections = std::slice::from_raw_parts(out[1] as *const [usize; 8], out[2].min(20));
    let mut row = vec![0u64; 0x4b0 / 8 + 8];
    let mut rows = 0;
    for s in sections {
        let heading = if s[0] == 0 { "none".into() } else { String::from_utf8_lossy(std::slice::from_raw_parts(s[2] as *const u8, s[3].min(100))).into_owned() };
        let pages = std::slice::from_raw_parts(s[6] as *const u8, s[7].min(40));
        log(&format!("settings_rows: section {heading:?}: {} rows", pages.len()));
        for &page in pages {
            through::<Row>(&img, ROW)(row.as_mut_ptr().cast(), page as usize, 0, 0);
            let icon = *row.as_ptr().cast::<u8>().add(0x496).cast::<u16>();
            let name = if page == 0xff { "(Log Out)".into() } else { name(page as usize) };
            log(&format!("settings_rows:   page {page:3} {name:?}, icon {icon}"));
            rows += 1;
        }
    }
    log(&format!("settings_rows: {rows} rows. Asked by search or a link, pages 25 to 22 show: {:?}", [25, 24, 23, 22].map(|p| through::<Visible>(&img, VISIBLE)(p, 0))));
    let mut under = vec![usize::MAX; 0x1000 / 8];
    let route = b"experiments";
    through::<Under>(&img, UNDER)(under.as_mut_ptr(), 22, route.as_ptr(), route.len(), 0, 0, 0, 0, 0);
    log(&format!("settings_rows: under page 22: {}", if under[0] == usize::MAX { "nothing" } else { "something" }));

    // A row's press: what it's about (24 bytes), then the settings page's handler, an Rc<dyn Fn>
    let handler: [usize; 6] = [0, 8, 8, 0, 0, settings_page as *const () as usize];
    let rc = [1usize, 1, 0];
    for (tag, page) in [(0x1a, 1), (0x1a, 13), (0x1b, 0), (0x1a, 25), (0x1a, 23), (0x1a, 22), (0x1a, 24)] {
        for slot in PRESS {
            let mut closure = [0usize; 5];
            let at = closure.as_mut_ptr().cast::<u8>();
            (*at, *at.add(1)) = (tag, page);
            (closure[3], closure[4]) = (rc.as_ptr() as usize, handler.as_ptr() as usize);
            PRESSED.store(0, Relaxed);
            through::<Press>(&img, slot)(closure.as_ptr().cast(), 0);
            log(&format!("settings_rows: pressed {tag:#x} {page}: Phoenix's settings page got {:#06x}", PRESSED.load(Relaxed)));
        }
    }

    // The list for a channel that isn't known (nothing is in what Phoenix keeps of Discord), so none of
    // the commands can be used in it: Phoenix goes through its own and the plugins' and keeps none
    let (known, no, channel, at) = (vec![0usize; 0x2000], [0usize; 2], [42usize, 0], COMMANDS.0 + img.base);
    let ways = [&no as *const _ as usize, &no as *const _ as usize, known.as_ptr() as usize, &channel as *const _ as usize, &channel as *const _ as usize];
    let mut commands = [at, at + COMMANDS.1 * 0x58, ways[0], ways[1], ways[2], ways[3], ways[4], 0, 0, 0];
    let mut list = [usize::MAX; 3];
    through::<List>(&img, LIST)(&mut list, &mut commands);
    log(&format!("settings_rows: the list has {} commands, {} of Phoenix's left to look at", list[2], (commands[1] - commands[0]) / 0x58));

    for line in ["/count", "/count ", "/count hello", "/shrug", "hello /count x", "/count @a"] {
        let mut out = [0usize; 8];
        through::<Typed>(&img, TYPED)(out.as_mut_ptr(), line.as_ptr(), line.len(), line.len());
        log(&format!("settings_rows: {line:?}: {}", if out[0] == usize::MAX { "no list" } else { "a list" }));
    }
    // (Evi's window is on its own thread, open at the last row that was pressed)
    std::thread::sleep(Duration::from_secs(5));
    log(&format!("settings_rows: Evi's window is open: {}", evi_core::surface::shown()));
    Ok(())
}

extern "C" fn entry() {
    if !evi_core::in_phoenix() {
        return;
    }
    evi_core::start();
    std::thread::spawn(|| {
        if let Err(e) = unsafe { run() } {
            log(&format!("settings_rows: {e}"));
        }
    });
}

#[used]
#[link_section = ".init_array"]
static ENTRY: extern "C" fn() = entry;
