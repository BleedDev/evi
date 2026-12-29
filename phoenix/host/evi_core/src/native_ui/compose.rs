//! Text into the open chat's message box (2.0.101989), as Phoenix's emoji picker does it (chat/pane_pickers.rs),
//! so mentions stay whole and undo works. The hook only remembers each chat's box; the text goes in from a
//! window message of Evi's, while nothing in GPUI has the `App`.
use super::*;
use std::{cell::RefCell, ffi::c_void, mem::transmute, ops::Range, sync::{atomic::AtomicUsize, MutexGuard}, time::{Duration, Instant}};
use windows::Win32::{
    Foundation::HWND,
    Graphics::Gdi::InvalidateRect,
    UI::WindowsAndMessaging::{KillTimer, SetTimer},
};

/// `(out, pane, channel, context)`: starts the composer's builder
const COMPOSER_PREPARE_FN: usize = 0x0613_e4ce;
type ComposerPrepareFn = unsafe extern "C" fn(*mut c_void, *mut u8, u64, *const *mut u8) -> *mut c_void;
/// `(app, entity, type name, its length, closure data, closure table)`: lends the entity to the closure, then
/// notifies what depends on it
const APP_UPDATE_ENTITY_FN: usize = 0x0b92_7da0;
type UpdateEntityFn = unsafe extern "C" fn(*mut u8, *const Entity, *const u8, usize, *mut c_void, *const ClosureTable);
/// `(entities, id's low half, high half)`: null for one that's gone or lent out
const ENTITY_MAP_GET_FN: usize = 0x0b8e_d1a0;
type EntityMapGetFn = unsafe extern "C" fn(*mut u8, u32, u32) -> *mut u8;
/// `(state, text, its length, context)`
const RICH_TEXT_INSERT_FN: usize = 0x0b2d_f5c0;
type InsertFn = unsafe extern "C" fn(*mut u8, *const u8, usize, *mut Context);
/// `(state, start, end, text, its length, context)`
const RICH_TEXT_REPLACE_FN: usize = 0x0b2e_0160;
type ReplaceFn = unsafe extern "C" fn(*mut u8, usize, usize, *const u8, usize, *mut Context);

const COMPOSER_PREPARE_SITE: usize = 0x0618_25e0;
/// The pane's box, and the `App`'s entities
const PANE_BOX: usize = 0x0618_2d00;
const APP_ENTITIES: usize = 0x0cfd_10f7;
const BOX_TEXT: usize = 0x0b2d_e43e;
const BOX_LEN: usize = 0x0b2d_e442;

const TIMER: usize = 0x4576_6953;
const AGAIN_MS: u32 = 15;
/// A menu or a drag can keep the `App` a while. Text that comes later than this would surprise you
const TOO_LATE: Duration = Duration::from_secs(3);

pub(crate) fn available() -> bool {
    super::above_composer::composer_ready()
}

/// Part of `above_composer::group`: both hook the composer
pub(super) const MOVES: &[&[usize]] = &[&[PANE_BOX], &[APP_ENTITIES], &[BOX_TEXT, 0x0b2d_f5d6], &[BOX_LEN, 0x0b2d_f601]];
pub(super) const USES: &[usize] = &[APP_UPDATE_ENTITY_FN, ENTITY_MAP_GET_FN, RICH_TEXT_INSERT_FN, RICH_TEXT_REPLACE_FN];
pub(super) const EVIDENCE: &[Check] = &[
    // The composer's builder: the pane, the chat's id and the context are its own arguments
    (0x0618_25b8, &[0x4d, 0x89, 0xc5, 0x49, 0x89, 0xd6, 0x49, 0x89, 0xcc, 0x4c, 0x8b, 0xbd, 0x58, 0x2d, 0, 0]),
    (0x0618_25d6, &[0x48, 0x8d, 0x8d, 0xc0, 0x17, 0, 0, 0x4d, 0x89, 0xf9]),
    // A context starts with the `App`
    (0x0618_2622, &[0x49, 0x8b, 0x17]),
    (PANE_BOX, &[0x49, 0x8d, 0x96, 0xa8, 0x1a, 0, 0]),
    // The chat is looked up by that id
    (0x0613_e58c, &[0x48, 0x8b, 0x55, 0, 0x48, 0x83, 0xc2, 0x10, 0x48, 0x8d, 0x4d, 0xe8, 0x4d, 0x89, 0xf0]),
    // `App::update_entity`: counts itself in, then hands on the closure's data and table
    (0x0b92_7dbd, &[0x48, 0xff, 0x81, 0xf0, 5, 0, 0, 0x8b, 0x42, 4]),
    (0x0b92_7e08, &[0x48, 0x8b, 0x45, 0x78, 0x48, 0x8b, 0x4d, 0x70, 0x48, 0x89, 0x44, 0x24, 0x28, 0x48, 0x89, 0x4c, 0x24, 0x20, 0x48, 0x8b, 0x4d, 0xe8]),
    // It takes the entity by its id, and calls the table's fifth with (data, state, its table, app)
    (APP_ENTITIES, &[0x48, 0x8d, 0x71, 0x28, 0x8b, 0x3a, 0x8b, 0x5a, 4, 0x48, 0x89, 0xf1, 0x89, 0xfa, 0x41, 0x89, 0xd8]),
    (0x0cfd_1118, &[0x48, 0x8b, 0x45, 0x78, 0x48, 0x8b, 0x4d, 0x70]),
    (0x0cfd_113a, &[0x48, 0x8b, 0x40, 0x20, 0x4c, 0x89, 0xf2, 0x4d, 0x89, 0xf8, 0x4d, 0x89, 0xe1]),
    // An entity that's gone, or lent out already, isn't found
    (0x0b8e_d1bb, &[0x44, 0x89, 0xc7, 0x89, 0xd6]),
    (0x0b8e_d20c, &[0x4c, 0x8d, 0x04, 0x40, 0x31, 0xc0]),
    (0x0b8e_d224, &[0x48, 0x8b, 0x41, 8, 0x48, 0x8b, 0x51, 0x10]),
    // `RefCell::borrow_mut`: who has the `App` is counted right before it
    (0x0b8e_0a45, &[0x48, 0x83, 0x79, 0x68, 0]),
    (0x0b8e_0a50, &[0x48, 0xc7, 0x41, 0x68, 0xff, 0xff, 0xff, 0xff, 0x48, 0x8d, 0x41, 0x70]),
    // An entity's handle, copied: its map's weak count goes up
    (0x0b8f_97a0, &[0xf2, 0x0f, 0x10, 2, 0x48, 0x8b, 0x42, 8, 0x48, 0x83, 0xf8, 0xff]),
    (0x0b8f_97ae, &[0xf0, 0x48, 0xff, 0x40, 8]),
    // The state's context: the `App`, then such a handle
    (0x05fc_1b6d, &[0x48, 0x8b, 0x56, 8, 0x48, 0x8d, 0x75, 0xc8, 0x48, 0x89, 0xf1]),
    (0x05fc_1b7d, &[0x4c, 0x89, 0x66, 0xf8]),
    // `replace(state, start, end, text, its length, context)`
    (0x05fc_1be5, &[0x4d, 0x8b, 0x4d, 8, 0x49, 0x8b, 0x45, 0x10, 0x48, 0x8d, 0x4d, 0xc0, 0x48, 0x89, 0x4c, 0x24, 0x28, 0x48, 0x89, 0x44, 0x24, 0x20, 0x48, 0x89, 0xf9, 0x48, 0x89, 0xda, 0x4d, 0x89, 0xf0]),
    (RICH_TEXT_REPLACE_FN, &[0x48, 0x83, 0xec, 0x48, 0x48, 0x8b, 0x44, 0x24, 0x70, 0x4c, 0x8b, 0x54, 0x24, 0x78, 0x4c, 0x89, 0x54, 0x24, 0x38, 0x48, 0x89, 0x44, 0x24, 0x20, 0xc6, 0x44, 0x24, 0x30, 0, 0xc6, 0x44, 0x24, 0x28, 2]),
    // Both ends are brought back into the text
    (BOX_TEXT, &[0x48, 0x8b, 0x46, 0x38, 0x48, 0x8b, 0x7e, 0x40, 0x48, 0x39, 0xfa, 0x48, 0x0f, 0x43, 0xd7]),
    (0x0b2d_e458, &[0x49, 0x39, 0xf8, 0x4c, 0x0f, 0x43, 0xc7]),
    // `insert(state, text, its length, context)`, in place of what's selected
    (0x0b2d_f5d0, &[0x48, 0x89, 0xd0, 0x48, 0x8b, 0x39, 0x48, 0x8b, 0x71, 0x38]),
    (0x0b2d_f5fb, &[0x48, 0x8b, 0x13, 0x4d, 0x8b, 0x12, 0x4c, 0x8b, 0x59, 0x40]),
    (0x0b2d_f735, &[0x4c, 0x89, 0x4c, 0x24, 0x38, 0x4c, 0x89, 0x44, 0x24, 0x20, 0xc6, 0x44, 0x24, 0x30, 0, 0xc6, 0x44, 0x24, 0x28, 0]),
];

pub(crate) fn open_channel() -> Option<u64> {
    crate::pages::here()?.0.parse().ok()
}

pub(super) fn site() -> Site {
    Site::new(COMPOSER_PREPARE_SITE, COMPOSER_PREPARE_FN, composer_prepare_hook as *const ())
}

struct Held {
    channel: u64,
    /// The GPUI window it's in: a chat can be popped out as well. None until that window's frame is made
    window: Option<usize>,
    app: *mut u8,
    text: Entity,
}

const MOST_BOXES: usize = 16;

thread_local! {
    /// The latest last. Only Phoenix's UI thread builds composers and gets window messages
    static BOXES: RefCell<Vec<Held>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "C" fn composer_prepare_hook(out: *mut c_void, pane: *mut u8, channel: u64, cx: *const *mut u8) -> *mut c_void {
    let _ = crate::cost::ui(crate::cost::Group::Views, || std::panic::catch_unwind(|| {
        let app = *cx;
        if !available() {
            return;
        }
        if App::borrowed(app) != -1 {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| crate::log("compose: a message box's context isn't as Evi knows it, so nothing is written in one"));
            return;
        }
        let text = Composer::text(pane);
        BOXES.with_borrow_mut(|boxes| {
            boxes.retain(|b| b.window.is_some() || b.channel != channel);
            if boxes.len() == MOST_BOXES {
                boxes.remove(0);
            }
            boxes.push(Held { channel, window: None, app, text });
        });
    }));
    let orig: ComposerPrepareFn = transmute(at(COMPOSER_PREPARE_FN));
    orig(out, pane, channel, cx)
}

/// A frame of this window is made, on Phoenix's UI thread. The hook can't tell the window, but GPUI builds and
/// makes one window's frame at a time
pub(crate) fn framed(window: usize) {
    BOXES.with_borrow_mut(|boxes| settle(boxes, window));
}

/// The boxes built since the last frame are this window's, in place of those it had for the same chats
fn settle(boxes: &mut Vec<Held>, window: usize) {
    let new: Vec<u64> = boxes.iter().filter(|b| b.window.is_none()).map(|b| b.channel).collect();
    if new.is_empty() {
        return;
    }
    boxes.retain(|b| b.window != Some(window) || !new.contains(&b.channel));
    boxes.iter_mut().filter(|b| b.window.is_none()).for_each(|b| b.window = Some(window));
}

/// A chat's boxes, the main window's first, then the latest. Plugins' buttons only take presses in the main window
fn of_chat(boxes: &[Held], channel: u64, main: Option<usize>) -> Vec<&Held> {
    let mut found: Vec<&Held> = boxes.iter().rev().filter(|b| b.channel == channel).collect();
    found.sort_by_key(|b| main.is_none() || b.window != main);
    found
}

pub(crate) type Done = Box<dyn FnOnce(Result<(), &'static str>) + Send>;

struct Write {
    account: (u64, Option<u64>),
    channel: u64,
    text: String,
    /// In place of everything in the box
    all: bool,
    since: Instant,
    done: Done,
}

static WAITING: Mutex<Vec<Write>> = Mutex::new(Vec::new());

fn waiting() -> MutexGuard<'static, Vec<Write>> {
    WAITING.lock().unwrap_or_else(|e| e.into_inner())
}

/// From any thread. `done` runs on a thread of its own
pub(crate) fn put(channel: u64, text: String, all: bool, done: Done) {
    let write = Write { account: (crate::discord::revision(), crate::discord::confirmed()), channel, text, all, since: Instant::now(), done };
    waiting().push(write);
    crate::in_frame::send();
}

/// On Phoenix's UI thread, for its main window
pub(crate) unsafe fn answer(hwnd: HWND) {
    let writes = std::mem::take(&mut *waiting());
    if writes.is_empty() {
        return;
    }
    let mut busy = Vec::new();
    let mut told = Vec::new();
    for write in writes {
        match apply(&write) {
            None if write.since.elapsed() < TOO_LATE => busy.push(write),
            result => told.push((write.done, result.unwrap_or(Err("Phoenix was busy")))),
        }
    }
    if !busy.is_empty() {
        waiting().splice(0..0, busy);
        later(hwnd);
    }
    if !told.is_empty() {
        let _ = InvalidateRect(hwnd, None, false);
        let _ = std::thread::Builder::new().name("evi compose".into()).spawn(move || told.into_iter().for_each(|(done, result)| done(result)));
    }
}

unsafe fn later(hwnd: HWND) {
    unsafe extern "system" fn again(hwnd: HWND, _: u32, id: usize, _: u32) {
        let _ = KillTimer(hwnd, id);
        answer(hwnd);
    }
    SetTimer(hwnd, TIMER, AGAIN_MS, Some(again));
}

/// None while GPUI has the `App`
unsafe fn apply(write: &Write) -> Option<Result<(), &'static str>> {
    if write.account != (crate::discord::revision(), crate::discord::confirmed()) {
        return Some(Err("another account is shown"));
    }
    if open_channel() != Some(write.channel) {
        return Some(Err("another chat is open"));
    }
    let main = crate::redraw::main_window();
    let boxes: Vec<(*mut u8, Entity)> = BOXES.with_borrow(|boxes| of_chat(boxes, write.channel, main).into_iter().map(|b| (b.app, b.text)).collect());
    // There's one `App` for all windows
    let Some(&(app, _)) = boxes.first() else {
        return Some(Err("this chat has no message box"));
    };
    if App::borrowed(app) != 0 {
        return None;
    }
    let Some(text) = boxes.into_iter().map(|(_, text)| text).find(|text| App::has(app, text)) else {
        return Some(Err("this chat's message box is gone"));
    };
    let mut changed = false;
    App::update_entity(app, &text, &mut |state, cx| {
        let before = RichText::text(state).to_vec();
        if write.all {
            RichText::replace(state, 0..usize::MAX, &write.text, cx);
        } else {
            RichText::insert(state, &write.text, cx);
        }
        let after = RichText::text(state);
        changed = after != before || write.all && after == write.text.as_bytes();
    });
    Some(if changed { Ok(()) } else { Err("the message box didn't take it") })
}

struct App;

impl App {
    /// The `App` is in a `RefCell`, whose borrow count comes right before it: -1 while it's being changed
    unsafe fn borrowed(app: *mut u8) -> isize {
        app.cast::<isize>().sub(1).read()
    }

    /// Only while nothing has the `App`
    unsafe fn has(app: *mut u8, entity: &Entity) -> bool {
        let entities = app.add(offset(APP_ENTITIES, 0x28) as usize);
        !transmute::<usize, EntityMapGetFn>(at(ENTITY_MAP_GET_FN))(entities, entity.id as u32, (entity.id >> 32) as u32).is_null()
    }

    /// On Phoenix's UI thread, while nothing has the `App` and it `has` the entity: otherwise GPUI panics, which
    /// closes Discord
    unsafe fn update_entity(app: *mut u8, entity: &Entity, change: Change) {
        struct Call<'a, 'b>(&'a Entity, Change<'b>);
        unsafe extern "C" fn call(data: *mut c_void, state: *mut u8, _: *const c_void, app: *mut u8) {
            let Call(entity, change) = &mut *data.cast::<Call>();
            Context::with(app, entity, |cx| change(state, cx));
        }
        static TABLE: ClosureTable = ClosureTable { drop: 0, size: size_of::<Call>(), align: align_of::<Call>(), call_once: call, call_mut: call };
        const NAME: &str = "evi";
        // As `RefCell::borrow_mut` does
        let count = app.cast::<isize>().sub(1);
        count.write(-1);
        transmute::<usize, UpdateEntityFn>(at(APP_UPDATE_ENTITY_FN))(app, entity, NAME.as_ptr(), NAME.len(), std::ptr::from_mut(&mut Call(entity, change)).cast(), &TABLE);
        count.write(0);
    }
}

/// GPUI's `Entity`: its id, a weak handle to the counts, its type
#[repr(C)]
#[derive(Clone, Copy)]
struct Entity {
    id: u64,
    counts: *const [AtomicUsize; 2],
    of: [u64; 2],
}

/// GPUI's `Context`
#[repr(C)]
struct Context {
    app: *mut u8,
    entity: Entity,
}

impl Context {
    /// Phoenix takes and drops copies of the handle, so it counts as one more. The app's own keeps it above 0
    unsafe fn with<R>(app: *mut u8, entity: &Entity, f: impl FnOnce(&mut Self) -> R) -> R {
        let weak = (entity.counts as usize != usize::MAX).then(|| &(*entity.counts)[1]);
        if let Some(weak) = weak {
            weak.fetch_add(1, Ordering::Relaxed);
        }
        let r = f(&mut Self { app, entity: *entity });
        if let Some(weak) = weak {
            weak.fetch_sub(1, Ordering::Release);
        }
        r
    }
}

/// The vtable of a `&mut dyn FnMut`
#[repr(C)]
struct ClosureTable {
    drop: usize,
    size: usize,
    align: usize,
    call_once: unsafe extern "C" fn(*mut c_void, *mut u8, *const c_void, *mut u8),
    call_mut: unsafe extern "C" fn(*mut c_void, *mut u8, *const c_void, *mut u8),
}

/// Gets the entity's state and its context
type Change<'a> = &'a mut dyn FnMut(*mut u8, &mut Context);

struct Composer;

impl Composer {
    /// Valid while the pane is
    unsafe fn text(pane: *mut u8) -> Entity {
        pane.add(offset(PANE_BOX, 0x1aa8) as usize).cast::<Entity>().read()
    }
}

/// `mana_gpui`'s `RichTextState`, while `App::update_entity` lends it out. A read-only box takes no change
struct RichText;

impl RichText {
    unsafe fn text<'a>(state: *mut u8) -> &'a [u8] {
        let field = |place, was| state.add(offset(place, was) as usize).cast::<usize>().read();
        let len = field(BOX_LEN, 0x40);
        if len == 0 {
            return &[];
        }
        std::slice::from_raw_parts(field(BOX_TEXT, 0x38) as *const u8, len)
    }

    /// At the caret, in place of what's selected
    unsafe fn insert(state: *mut u8, text: &str, cx: &mut Context) {
        transmute::<usize, InsertFn>(at(RICH_TEXT_INSERT_FN))(state, text.as_ptr(), text.len(), cx);
    }

    /// Phoenix clamps both ends to the text, between characters and outside mentions
    unsafe fn replace(state: *mut u8, range: Range<usize>, text: &str, cx: &mut Context) {
        transmute::<usize, ReplaceFn>(at(RICH_TEXT_REPLACE_FN))(state, range.start, range.end, text.as_ptr(), text.len(), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_goes_into_the_main_windows_box_first() {
        const MAIN: usize = 0x1000;
        const POPPED_OUT: usize = 0x2000;
        let held = |id, channel| Held { channel, window: None, app: std::ptr::null_mut(), text: Entity { id, counts: std::ptr::null(), of: [0; 2] } };
        let ids = |boxes: &[Held], main| of_chat(boxes, 7, main).iter().map(|b| b.text.id).collect::<Vec<_>>();
        let mut boxes = vec![held(1, 7), held(2, 8)];
        settle(&mut boxes, MAIN);
        boxes.push(held(3, 7));
        settle(&mut boxes, POPPED_OUT);
        assert_eq!(ids(&boxes, Some(MAIN)), [1, 3], "though the other was built last");
        assert_eq!(ids(&boxes, None), [3, 1]);
        boxes.push(held(4, 7));
        settle(&mut boxes, MAIN);
        settle(&mut boxes, POPPED_OUT);
        assert_eq!(ids(&boxes, Some(MAIN)), [4, 3], "in place of the one it had");
        assert_eq!(boxes.len(), 3, "the other chat's stays");
    }
}
