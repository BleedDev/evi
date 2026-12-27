//! A right-click menu, a row of the DM list and a picture's request as Phoenix makes them, given to
//! Phoenix's own functions: shows without an account that Evi's hooks add plugins' items and lines to
//! them, that Phoenix takes what it gets, and that a click arrives (EVI_MENUS=1, gateway_frames.rs).
//! Only for 2.0.102204, x64: the places are written down, not looked for.

use std::ffi::c_void;

use evi_core::{log, scan::Image};

const ALLOCATE: usize = 0x0fde_a7c6;
const ROW_NEW: usize = 0x1404_7566;
const WITH_ID: usize = 0x13ec_d00b;
/// The pointers Phoenix calls these through: the menu view's conversion, to_leyline, the line under a
/// name, Request::new
const VIEW: usize = 0x1b6f_6520;
const LEYLINE: usize = 0x1b63_aa10;
const LINE: usize = 0x1b59_c418;
const REQUEST: usize = 0x1b81_4330;
/// GET
const METHOD: usize = 0x019a_34e0;
const ITEM: usize = 0x220;

type Allocate = unsafe extern "C" fn(usize, usize) -> *mut u8;
type RowNew = unsafe extern "C" fn(*mut u8, *const u8, u8, u8) -> *mut u8;
type WithId = unsafe extern "C" fn(*mut u8, *mut u8, *const u8, usize) -> *mut u8;
type View = unsafe extern "C" fn(*mut [usize; 3], *mut [usize; 4]) -> *mut c_void;
type Leyline = unsafe extern "C" fn(*mut [usize; 8], *const u8, usize, *const u8, usize) -> *mut c_void;
type Request = unsafe extern "C" fn(*mut [usize; 0x40], *const u8, u32, *const u8, usize) -> *mut c_void;
type Handler = unsafe extern "C" fn(*const u8, usize, usize);

unsafe fn at<F: Copy>(img: &Image, place: usize) -> F {
    std::mem::transmute_copy(&(img.base + place))
}

unsafe fn through<F: Copy>(img: &Image, slot: usize) -> F {
    std::mem::transmute_copy(&std::ptr::read_volatile((img.base + slot) as *const usize))
}

fn smol(s: &str) -> [u8; 24] {
    let mut out = [0; 24];
    out[0] = s.len() as u8;
    out[1..=s.len()].copy_from_slice(s.as_bytes());
    out
}

unsafe extern "C" fn nothing() {}

/// Discord's items for a menu, each doing something with `ids`: (id, label)
unsafe fn items(img: &Image, menu: &[(&str, &str)], ids: &[u64]) -> *mut u8 {
    let allocate: Allocate = at(img, ALLOCATE);
    let all = allocate(menu.len() * ITEM, 8);
    let never = nothing as *const () as usize;
    let table: &'static [usize; 6] = Box::leak(Box::new([never, ids.len() * 8, 8, never, never, never]));
    for (k, (id, label)) in menu.iter().enumerate() {
        let rc = allocate(16 + ids.len() * 8, 8).cast::<u64>();
        rc.cast::<[u64; 2]>().write([1, 1]);
        rc.add(2).copy_from_nonoverlapping(ids.as_ptr(), ids.len());
        let mut item = [0u64; ITEM / 8];
        (item[0], item[1], item[2], item[3]) = (2, 0, rc as u64, table.as_ptr() as u64);
        at::<RowNew>(img, ROW_NEW)(item.as_mut_ptr().add(4).cast(), smol(label).as_ptr(), 0, 0);
        at::<WithId>(img, WITH_ID)(all.add(k * ITEM), item.as_mut_ptr().cast(), id.as_ptr(), id.len());
    }
    all
}

/// Whether `text` is in the `most` bytes from `from`, as far as they can be read
fn holds(from: usize, most: usize, text: &str) -> bool {
    let mut read = Vec::new();
    for page in (from..from + most).step_by(8) {
        let mut out = [0u8; 8];
        let (to, of) = (libc::iovec { iov_base: out.as_mut_ptr().cast(), iov_len: 8 }, libc::iovec { iov_base: page as *mut c_void, iov_len: 8 });
        if unsafe { libc::process_vm_readv(libc::getpid(), &to, 1, &of, 1, 0) } != 8 {
            break;
        }
        read.extend(out);
    }
    read.windows(text.len()).any(|w| w == text.as_bytes())
}

/// A row that asks for its line as Phoenix's does, with its model where that has it
#[unsafe(naked)]
unsafe extern "C" fn row(_out: *mut u8, _group: usize, _members: usize, _kind: usize, _model: *const u64, _line: usize) {
    std::arch::naked_asm!("sub rsp, 0x88", "mov qword ptr [rsp + 0x70], r8", "call r9", "add rsp, 0x88", "ret")
}

unsafe fn text(s: &[u8; 24]) -> Option<String> {
    let word = |k: usize| usize::from_le_bytes(s[k..k + 8].try_into().unwrap());
    let t = match s[0] {
        n @ 0..=23 => &s[1..=n as usize],
        0x18 => std::slice::from_raw_parts(word(8) as *const u8, word(16)),
        0x19 => std::slice::from_raw_parts((word(8) + 16) as *const u8, word(16)),
        _ => return None,
    };
    Some(String::from_utf8_lossy(t).into_owned())
}

/// The account, the channel with logged messages, the DM with someone who went offline, and an attachment Evi has a
/// copy of (EVI_FRAMES's sent.txt, run.sh's KEEP)
const ME: u64 = 1_570_000_000_000_001_001;
const CHANNEL: u64 = 1_570_000_000_000_007_001;
const DM: u64 = 1_570_000_000_000_007_002;
const KEPT: &str = "https://cdn.discordapp.com/attachments/1570000000000007001/1583115334402048190/a.png?ex=1&is=2&hm=3";
const OTHER: &str = "https://cdn.discordapp.com/attachments/1570000000000007001/1583115334402048191/a.png?ex=1&is=2&hm=3";
const PLUGINS: &str = "Clear Logged Messages";

/// Request::new itself: what its pointer holds until Evi's last hook of these is in
const REQUEST_NEW: usize = 0x1900_2fc9;

pub unsafe fn run(img: &Image) {
    let since = std::time::Instant::now();
    while through::<usize>(img, REQUEST) == img.base + REQUEST_NEW {
        if since.elapsed().as_secs() > 30 {
            return log("menus stand-in: Evi's hooks didn't go in");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    // Plugins' items are only for the account that's shown
    evi_core::panel_shows(ME);
    std::thread::sleep(std::time::Duration::from_secs(1));

    let menu = [("mark-channel-read", "Mark As Read"), ("mute-channel", "Mute Channel")];

    // As leyline rows: Phoenix only borrows these items
    let discords = items(img, &menu, &[CHANNEL]);
    let mut rows = [0usize; 8];
    through::<Leyline>(img, LEYLINE)(&mut rows, discords, menu.len(), std::ptr::null(), 0);
    let found = |t| rows.iter().any(|&w| w > 0x10000 && holds(w, 0x4000, t));
    log(&format!("menus stand-in: as rows {:x?}: Discord's item {}, the plugin's {}", &rows[..3], found("Mark As Read"), found(PLUGINS)));

    // In the menu view: an iterator over the items, which it takes. Twice: the second time there's
    // nothing left to clear
    for _ in 0..2 {
        let buf = items(img, &menu, &[CHANNEL]) as usize;
        let (mut out, mut iter) = ([0usize; 3], [buf, buf, menu.len(), buf + menu.len() * ITEM]);
        through::<View>(img, VIEW)(&mut out, &mut iter);
        let [cap, at, len] = out;
        log(&format!("menus stand-in: Phoenix made {len} rows (room for {cap}) of {} items", menu.len()));
        if len != menu.len() + 2 {
            continue;
        }
        let evis = at + (len - 1) * ITEM;
        let [kind, tag, rc, table] = *(evis as *const [usize; 4]);
        log(&format!("menus stand-in: the last: kind {kind}, handler {tag}, label there {}", holds(evis, ITEM, PLUGINS)));
        let table = *(table as *const [usize; 6]);
        std::mem::transmute::<usize, Handler>(table[5])((rc + 16) as *const u8, 0, 0);
        log("menus stand-in: clicked");
        std::thread::sleep(std::time::Duration::from_secs(1));
    }

    // The DM list: someone with a line, someone without, a group
    let line: usize = through(img, LINE);
    for (what, group, members, channel) in [("the DM", 0, 0, DM), ("another DM", 0, 0, DM + 1), ("a group", 1, 3, DM)] {
        let mut model = [0u64; 0x100 / 8];
        model[0x58 / 8] = channel;
        let mut out = [0u8; 24];
        row(out.as_mut_ptr(), group, members, 2, model.as_ptr(), line);
        log(&format!("menus stand-in: under {what}: {:?}", text(&out)));
    }

    // What a request is made for
    for url in [KEPT, OTHER] {
        let mut out = [0usize; 0x40];
        through::<Request>(img, REQUEST)(&mut out, (img.base + METHOD) as *const u8, 1, url.as_ptr(), url.len());
        let kept = out.windows(2).find(|w| w[0] > 0x10000 && (20..300).contains(&w[1]) && holds(w[0], 8, "http")).map(|w| String::from_utf8_lossy(std::slice::from_raw_parts(w[0] as *const u8, w[1])).into_owned());
        log(&format!("menus stand-in: a request for {url} is for {}", kept.unwrap_or_default()));
    }
}
