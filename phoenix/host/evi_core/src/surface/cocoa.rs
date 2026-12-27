//! The window on the Mac. AppKit's windows are the main thread's, which is Phoenix's: it only makes the
//! window, passes on what happens in it and shows finished pictures. The page lives and is drawn on a
//! thread of its own, and the main thread never waits for it.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSBackingStoreType, NSCursor, NSEvent, NSEventModifierFlags, NSMenuItem, NSTextInputClient, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindow, NSWindowDelegate,
    NSWindowOcclusionState, NSWindowStyleMask, NSWindowTabbingMode,
};
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{kCGColorSpaceSRGB, CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo};
use objc2_foundation::{ns_string, NSArray, NSAttributedString, NSAttributedStringKey, NSNotFound, NSNotification, NSPoint, NSRange, NSRangePointer, NSRect, NSSize, NSString, NSUInteger};
use objc2_quartz_core::{kCAGravityTopLeft, CALayer, CATransaction};

use super::mac_keys::{self, Held};
use super::size::{Size, LEAST};
use super::{lock, Cursor, Event, Key, Page, MAKE, SHOWN};

/// Between two frames
const FRAME: Duration = Duration::from_nanos(1_000_000_000 / 60);
/// A line of a wheel without fine steps, in CSS pixels
const LINE: f32 = 40.0;
/// Evi's item in Discord's menu, among others
const TAG: isize = 0x45_7669;

// ---- What the two threads tell each other -------------------------------------------------------------

struct Shared {
    /// Whether the page's thread runs
    started: bool,
    events: Vec<Event>,
    /// CSS pixels, and the screen's for each
    size: (f32, f32, f32),
    /// Somebody can see the window
    seen: bool,
    /// The page wants to be drawn
    dirty: bool,
    /// A picture is on its way to the main thread
    showing: bool,
    cursor: Cursor,
}

static SHARED: Mutex<Shared> = Mutex::new(Shared { started: false, events: Vec::new(), size: (0.0, 0.0, 1.0), seen: false, dirty: false, showing: false, cursor: Cursor::Arrow });
static BELL: Condvar = Condvar::new();

fn tell(change: impl FnOnce(&mut Shared)) {
    change(&mut lock(&SHARED));
    BELL.notify_all();
}

fn happened(e: Event) {
    tell(|s| match (s.events.last_mut(), e) {
        // Only where the pointer is now matters
        (Some(last @ Event::Move { .. }), e @ Event::Move { .. }) => *last = e,
        (_, e) => s.events.push(e),
    });
}

pub(super) fn wake() {
    tell(|s| s.dirty = true);
}

pub(super) fn open() {
    ask_to_open(None);
}

/// Shows the window and waits until it's there, or for why it isn't
pub(super) fn open_now() -> Result<(), String> {
    if MainThreadMarker::new().is_some() {
        open();
        return Ok(());
    }
    let (tell, told) = sync_channel(1);
    ask_to_open(Some(tell));
    told.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| Err("Discord doesn't answer".into()))
}

fn ask_to_open(answer: Option<SyncSender<Result<(), String>>>) {
    on_main(move |mtm| {
        let opened = show(mtm);
        if let Err(e) = &opened {
            crate::log(&format!("window: Evi's window can't open: {e}"));
        }
        if let Some(answer) = answer {
            let _ = answer.try_send(opened);
        }
    });
}

pub(super) fn close() {
    on_main(|_| {
        if let Some(w) = window() {
            hide(&w);
        }
    });
}

/// Later, on the main thread
pub(crate) fn on_main(f: impl FnOnce(MainThreadMarker) + Send + 'static) {
    DispatchQueue::main().exec_async(move || {
        if let Some(mtm) = MainThreadMarker::new() {
            f(mtm);
        }
    });
}

// ---- The page's thread ----------------------------------------------------------------------------------

/// Tells the page what happened. True once it has to be drawn before it hears more: a key counts with
/// what's held as it's pressed
fn pass_on(page: &mut dyn Page, events: &mut Vec<Event>) -> bool {
    let mut n = 0;
    let mut key = false;
    while let Some(e) = events.get(n) {
        if key && !matches!(e, Event::Text(_)) {
            break;
        }
        key |= matches!(e, Event::Key { down: true, .. });
        page.event(e.clone());
        n += 1;
    }
    events.drain(..n);
    key
}

fn thread(mut page: Box<dyn Page>) {
    let mut events = Vec::new();
    let (mut owed, mut moving, mut next) = (false, false, Instant::now());
    loop {
        let (w, h, scale) = {
            let mut s = lock(&SHARED);
            loop {
                events.append(&mut s.events);
                if !events.is_empty() && !(owed && s.seen) {
                    drop(s);
                    owed = pass_on(&mut *page, &mut events);
                    s = lock(&SHARED);
                    s.dirty = true;
                    continue;
                }
                let due = s.seen && !s.showing && (s.dirty || moving || owed) && s.size.0 >= 1.0 && s.size.1 >= 1.0;
                let wait = next.saturating_duration_since(Instant::now());
                if due && wait.is_zero() {
                    s.dirty = false;
                    break s.size;
                }
                s = if due { BELL.wait_timeout(s, wait).unwrap_or_else(|e| e.into_inner()).0 } else { BELL.wait(s).unwrap_or_else(|e| e.into_inner()) };
            }
        };
        owed = false;
        next = Instant::now() + FRAME;
        moving = page.draw(w, h, scale, &mut |pixels, pw, ph| {
            if let Some(image) = picture(pixels, pw as usize, ph as usize) {
                lock(&SHARED).showing = true;
                on_main(move |_| put_up(image, scale));
            }
        });
        let cursor = page.cursor();
        if std::mem::replace(&mut lock(&SHARED).cursor, cursor) != cursor {
            on_main(|_| point());
        }
    }
}

/// A finished picture. Core Graphics' pictures never change once they're made, so any thread may have one
struct Picture(CFRetained<CGImage>);
unsafe impl Send for Picture {}

/// Of blue, green, red, alpha
fn picture(pixels: &[u8], w: usize, h: usize) -> Option<Picture> {
    if w == 0 || h == 0 || pixels.len() != w * h * 4 {
        return None;
    }
    let from = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(pixels)))?;
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // (opaque: what's in the alpha isn't looked at)
    let layout = CGBitmapInfo(CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::NoneSkipFirst.0);
    unsafe { CGImage::new(w, h, 8, 32, w * 4, Some(&space), layout, Some(&from), std::ptr::null(), false, CGColorRenderingIntent::RenderingIntentDefault) }.map(Picture)
}

// ---- The main thread's side -------------------------------------------------------------------------------

struct Here {
    window: Retained<NSWindow>,
    view: Retained<View>,
    layer: Retained<CALayer>,
    /// As it's kept
    size: Size,
}

thread_local! {
    /// The window once it was open; hidden, not gone, when it's closed. Never borrowed while AppKit is
    /// called: it calls back
    static HERE: RefCell<Option<Here>> = const { RefCell::new(None) };
    static MENU: RefCell<Option<Retained<Target>>> = const { RefCell::new(None) };
    /// The pointer is over the page
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

fn window() -> Option<Retained<NSWindow>> {
    HERE.with(|h| h.borrow().as_ref().map(|h| h.window.clone()))
}

fn view() -> Option<Retained<View>> {
    HERE.with(|h| h.borrow().as_ref().map(|h| h.view.clone()))
}

fn put_up(image: Picture, scale: f32) {
    if let Some(layer) = HERE.with(|h| h.borrow().as_ref().map(|h| h.layer.clone())) {
        CATransaction::begin();
        // (or each picture would fade into the next)
        CATransaction::setDisableActions(true);
        layer.setContentsScale(scale.into());
        let image: &AnyObject = (*image.0).as_ref();
        unsafe { layer.setContents(Some(image)) };
        CATransaction::commit();
    }
    tell(|s| s.showing = false);
}

/// The pointer looks as the page wants it
fn point() {
    if !INSIDE.get() {
        return;
    }
    let c = lock(&SHARED).cursor;
    match c {
        Cursor::Arrow | Cursor::Wait => NSCursor::arrowCursor(),
        Cursor::Hand => NSCursor::pointingHandCursor(),
        Cursor::Text => NSCursor::IBeamCursor(),
        Cursor::Crosshair => NSCursor::crosshairCursor(),
        Cursor::NotAllowed => NSCursor::operationNotAllowedCursor(),
        Cursor::Grab => NSCursor::openHandCursor(),
        Cursor::Grabbing => NSCursor::closedHandCursor(),
        #[allow(deprecated)]
        Cursor::ResizeH => NSCursor::resizeLeftRightCursor(),
        #[allow(deprecated)]
        Cursor::ResizeV => NSCursor::resizeUpDownCursor(),
    }
    .set();
}

fn show(mtm: MainThreadMarker) -> Result<(), String> {
    if !lock(&SHARED).started {
        let make = MAKE.get().ok_or("Evi hasn't started yet")?;
        // The page is made on its own thread, which it never leaves; the window comes up meanwhile
        let run = move || match make() {
            Ok(page) => thread(page),
            Err(e) => {
                crate::log(&format!("window: Evi's pages can't be drawn: {e}"));
                lock(&SHARED).started = false;
                close();
            }
        };
        // (first: it may be over before this goes on)
        lock(&SHARED).started = true;
        if let Err(e) = std::thread::Builder::new().name("evi-window".into()).spawn(run) {
            lock(&SHARED).started = false;
            return Err(e.to_string());
        }
    }
    let w = window().unwrap_or_else(|| build(mtm));
    let dark = crate::paint::appearance().0 != "light";
    w.setAppearance(NSAppearance::appearanceNamed(unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } }).as_deref());
    if w.isMiniaturized() {
        w.deminiaturize(None);
    }
    SHOWN.store(true, Ordering::Release);
    w.makeKeyAndOrderFront(None);
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    measure(true);
    Ok(())
}

fn build(mtm: MainThreadMarker) -> Retained<NSWindow> {
    let size = Size::read();
    let screen = objc2_app_kit::NSScreen::mainScreen(mtm).map_or(NSSize::new(1280.0, 800.0), |s| s.visibleFrame().size);
    let content = NSSize::new(f64::from(size.width.max(LEAST.0)).min(screen.width), f64::from(size.height.max(LEAST.1)).min(screen.height - 28.0));
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), content);
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable | NSWindowStyleMask::Resizable;
    let w = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect, style, NSBackingStoreType::Buffered, false) };
    // HERE has it for good
    unsafe { w.setReleasedWhenClosed(false) };
    w.setTitle(ns_string!("Evi"));
    w.setTabbingMode(NSWindowTabbingMode::Disallowed);
    w.setContentMinSize(NSSize::new(f64::from(LEAST.0).min(screen.width), f64::from(LEAST.1).min(screen.height - 28.0)));
    let view = View::new(mtm, rect);
    // A layer of Evi's own: a picture smaller than the window, as it's made larger, stays at the top left
    let layer = CALayer::layer();
    layer.setContentsGravity(unsafe { kCAGravityTopLeft });
    layer.setOpaque(true);
    view.setLayer(Some(&layer));
    view.setWantsLayer(true);
    let options = NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::MouseMoved | NSTrackingAreaOptions::CursorUpdate | NSTrackingAreaOptions::ActiveInKeyWindow | NSTrackingAreaOptions::InVisibleRect;
    let area = unsafe { NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), rect, options, Some(view.as_ref()), None) };
    view.addTrackingArea(&area);
    HERE.with(|h| *h.borrow_mut() = Some(Here { window: w.clone(), view: view.clone(), layer, size }));
    w.setContentView(Some(&view));
    w.setDelegate(Some(ProtocolObject::from_ref(&*view)));
    w.makeFirstResponder(Some(&view));
    w.center();
    if size.maximized {
        w.zoom(None);
    }
    w
}

/// How big the page is now, and whether it can be seen
fn measure(seen: bool) {
    let (Some(w), Some(v)) = (window(), view()) else { return };
    let size = v.bounds().size;
    let scale = w.backingScaleFactor() as f32;
    tell(|s| {
        s.size = (size.width as f32, size.height as f32, scale);
        s.seen = seen;
        s.dirty = true;
    });
}

fn hide(w: &NSWindow) {
    keep_size(w);
    w.orderOut(None);
    SHOWN.store(false, Ordering::Release);
    INSIDE.set(false);
    tell(|s| {
        s.seen = false;
        s.events.extend([Event::Leave, Event::Focus(false)]);
    });
}

fn keep_size(w: &NSWindow) {
    let Some(v) = view() else { return };
    let (now, maximized) = (v.bounds().size, w.isZoomed());
    HERE.with(|h| {
        let mut h = h.borrow_mut();
        let Some(h) = h.as_mut() else { return };
        // (made as large as the screen, it opens so again and has its old size after)
        let size = if maximized { Size { maximized, ..h.size } } else { Size { width: now.width as f32, height: now.height as f32, maximized } };
        if size != h.size {
            h.size = size;
            size.write();
        }
    });
}

/// Phoenix's windows draw all of themselves with their next frame. GPUI does that by itself when a window
/// was moved, so they're told so: nothing of Phoenix's is touched for it
pub(crate) fn redraw_phoenix() {
    on_main(|mtm| {
        let note = unsafe { NSNotification::notificationWithName_object(ns_string!("NSWindowDidMoveNotification"), None) };
        let windows = NSApplication::sharedApplication(mtm).windows();
        for w in &windows {
            let class = w.class().name().to_bytes();
            if (class == b"GPUIWindow" || class == b"GPUIPanel") && w.respondsToSelector(sel!(windowDidMove:)) {
                let _: () = unsafe { msg_send![&*w, windowDidMove: &*note] };
            }
        }
    });
}

// ---- Discord's menu ---------------------------------------------------------------------------------------

/// "Evi Settings…" is in Discord's own menu, and comes back when Phoenix makes its menus again (any
/// thread, now and then)
pub(crate) fn tend() {
    static ASKED: AtomicBool = AtomicBool::new(false);
    if !ASKED.swap(true, Ordering::AcqRel) {
        on_main(|mtm| {
            ASKED.store(false, Ordering::Release);
            menu_item(mtm);
        });
    }
}

fn menu_item(mtm: MainThreadMarker) -> Option<()> {
    let menu = NSApplication::sharedApplication(mtm).mainMenu()?.itemAtIndex(0)?.submenu()?;
    if menu.indexOfItemWithTag(TAG) >= 0 {
        return None;
    }
    let target = MENU.with(|m| m.borrow_mut().get_or_insert_with(|| Target::new(mtm)).clone());
    let item = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), ns_string!("Evi Settings\u{2026}"), Some(sel!(eviSettings:)), ns_string!("")) };
    // (a menu item doesn't keep its target: MENU does)
    unsafe { item.setTarget(Some(target.as_ref())) };
    item.setTag(TAG);
    // Under "About"
    menu.insertItem_atIndex(&item, menu.numberOfItems().min(1));
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        crate::log("window: \"Evi Settings\" is in Discord's menu");
    }
    Some(())
}

define_class!(
    // SAFETY: NSObject asks nothing of what's made from it, and Target has no Drop
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "EviMenuTarget"]
    struct Target;

    impl Target {
        #[unsafe(method(eviSettings:))]
        fn settings(&self, _sender: Option<&AnyObject>) {
            open();
        }
    }

    unsafe impl NSObjectProtocol for Target {}
);

impl Target {
    fn new(mtm: MainThreadMarker) -> Retained<Target> {
        unsafe { msg_send![Target::alloc(mtm), init] }
    }
}

// ---- The view ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct Ivars {
    /// What's being composed (a dead key, an input method) isn't written yet
    composing: Cell<bool>,
    /// Where the last click was: an input method's list opens there
    clicked: Cell<NSPoint>,
}

define_class!(
    // SAFETY: what NSView needs is called where it's overridden, and View has no Drop
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "EviPagesView"]
    #[ivars = Ivars]
    struct View;

    impl View {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(isOpaque))]
        fn is_opaque(&self) -> bool {
            true
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.sized();
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn backing_changed(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidChangeBackingProperties] };
            self.sized();
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            self.button(e, 1, true);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, e: &NSEvent) {
            self.button(e, 1, false);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_down(&self, e: &NSEvent) {
            self.button(e, 3, true);
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_up(&self, e: &NSEvent) {
            self.button(e, 3, false);
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_down(&self, e: &NSEvent) {
            self.button(e, mac_keys::button(e.buttonNumber()), true);
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_up(&self, e: &NSEvent) {
            self.button(e, mac_keys::button(e.buttonNumber()), false);
        }

        #[unsafe(method(mouseMoved:))]
        fn moved(&self, e: &NSEvent) {
            self.pointer(e);
        }

        #[unsafe(method(mouseDragged:))]
        fn dragged(&self, e: &NSEvent) {
            self.pointer(e);
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_dragged(&self, e: &NSEvent) {
            self.pointer(e);
        }

        #[unsafe(method(otherMouseDragged:))]
        fn other_dragged(&self, e: &NSEvent) {
            self.pointer(e);
        }

        #[unsafe(method(mouseEntered:))]
        fn entered(&self, e: &NSEvent) {
            INSIDE.set(true);
            self.pointer(e);
        }

        #[unsafe(method(mouseExited:))]
        fn exited(&self, _e: &NSEvent) {
            INSIDE.set(false);
            happened(Event::Leave);
        }

        #[unsafe(method(cursorUpdate:))]
        fn cursor_update(&self, _e: &NSEvent) {
            INSIDE.set(true);
            point();
        }

        #[unsafe(method(scrollWheel:))]
        fn wheel(&self, e: &NSEvent) {
            let (x, y) = self.place(e);
            let by = if e.hasPreciseScrollingDeltas() { 1.0 } else { LINE };
            // (the Mac gives how the page moves, browsers how the view over it does)
            let (dx, dy) = (-e.scrollingDeltaX() as f32 * by, -e.scrollingDeltaY() as f32 * by);
            if dx != 0.0 || dy != 0.0 {
                happened(Event::Wheel { x, y, dx, dy });
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            // While something is composed, the keys are for that
            if !self.ivars().composing.get() {
                self.key(e, true);
            }
            // Gives the text, through the user's layout and input method, to insertText
            self.interpretKeyEvents(&NSArray::from_slice(&[e]));
        }

        #[unsafe(method(keyUp:))]
        fn key_up(&self, e: &NSEvent) {
            self.key(e, false);
        }

        /// Keys with Command come here first, then to Discord's menu
        #[unsafe(method(performKeyEquivalent:))]
        fn equivalent(&self, e: &NSEvent) -> bool {
            self.command(e)
        }
    }

    unsafe impl NSObjectProtocol for View {}

    unsafe impl NSWindowDelegate for View {
        /// It's hidden and stays as it is
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, w: &NSWindow) -> bool {
            hide(w);
            false
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn became_key(&self, _n: &NSNotification) {
            happened(Event::Focus(true));
        }

        #[unsafe(method(windowDidResignKey:))]
        fn resigned_key(&self, _n: &NSNotification) {
            self.ivars().composing.set(false);
            happened(Event::Focus(false));
        }

        #[unsafe(method(windowDidEndLiveResize:))]
        fn resized(&self, _n: &NSNotification) {
            if let Some(w) = self.window() {
                keep_size(&w);
            }
        }

        /// Covered whole, minimized or on another desktop: nothing is drawn for nobody
        #[unsafe(method(windowDidChangeOcclusionState:))]
        fn occluded(&self, _n: &NSNotification) {
            if let Some(w) = self.window() {
                measure(w.isVisible() && w.occlusionState().contains(NSWindowOcclusionState::Visible));
            }
        }
    }

    unsafe impl NSTextInputClient for View {
        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, text: &AnyObject, _instead_of: NSRange) {
            self.ivars().composing.set(false);
            // (a private letter is an arrow or a function key)
            let text: String = words(text).chars().filter(|c| !c.is_control() && !('\u{f700}'..='\u{f8ff}').contains(c)).collect();
            if !text.is_empty() {
                happened(Event::Text(text));
            }
        }

        /// What a key does instead of writing: `key` told the page. (NSView's own would beep)
        #[unsafe(method(doCommandBySelector:))]
        fn do_command(&self, _command: Sel) {}

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked(&self, text: &AnyObject, _selected: NSRange, _instead_of: NSRange) {
            self.ivars().composing.set(!words(text).is_empty());
        }

        #[unsafe(method(unmarkText))]
        fn unmark(&self) {
            self.ivars().composing.set(false);
        }

        #[unsafe(method(selectedRange))]
        fn selected_range(&self) -> NSRange {
            NSRange::new(0, 0)
        }

        #[unsafe(method(markedRange))]
        fn marked_range(&self) -> NSRange {
            if self.ivars().composing.get() { NSRange::new(0, 1) } else { NSRange::new(NSNotFound as usize, 0) }
        }

        #[unsafe(method(hasMarkedText))]
        fn has_marked(&self) -> bool {
            self.ivars().composing.get()
        }

        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        fn substring(&self, _range: NSRange, _actual: NSRangePointer) -> Option<Retained<NSAttributedString>> {
            None
        }

        #[unsafe(method_id(validAttributesForMarkedText))]
        fn attributes(&self) -> Retained<NSArray<NSAttributedStringKey>> {
            NSArray::new()
        }

        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        fn first_rect(&self, _range: NSRange, _actual: NSRangePointer) -> NSRect {
            let at = NSRect::new(self.ivars().clicked.get(), NSSize::new(1.0, 20.0));
            self.window().map_or(at, |w| w.convertRectToScreen(self.convertRect_toView(at, None)))
        }

        #[unsafe(method(characterIndexForPoint:))]
        fn index_at(&self, _point: NSPoint) -> NSUInteger {
            NSNotFound as usize
        }
    }
);

/// A text from the input system, which has it plain or with a look
fn words(text: &AnyObject) -> String {
    if let Some(t) = text.downcast_ref::<NSString>() {
        return t.to_string();
    }
    text.downcast_ref::<NSAttributedString>().map_or(String::new(), |t| t.string().to_string())
}

fn held(e: &NSEvent) -> Held {
    let f = e.modifierFlags();
    Held { command: f.contains(NSEventModifierFlags::Command), option: f.contains(NSEventModifierFlags::Option), shift: f.contains(NSEventModifierFlags::Shift), control: f.contains(NSEventModifierFlags::Control) }
}

/// What the key writes with no more than Shift held
fn typed(e: &NSEvent) -> Option<char> {
    e.charactersIgnoringModifiers()?.to_string().chars().next()
}

impl View {
    fn new(mtm: MainThreadMarker, rect: NSRect) -> Retained<View> {
        let this = View::alloc(mtm).set_ivars(Ivars::default());
        unsafe { msg_send![super(this), initWithFrame: rect] }
    }

    fn sized(&self) {
        // (before it's in its window there's nothing to measure)
        if self.window().is_some() {
            let seen = lock(&SHARED).seen;
            measure(seen);
        }
    }

    /// CSS pixels from the top left. (The view's own go up from the bottom)
    fn place(&self, e: &NSEvent) -> (f32, f32) {
        let p = self.convertPoint_fromView(e.locationInWindow(), None);
        (p.x as f32, (self.bounds().size.height - p.y) as f32)
    }

    fn pointer(&self, e: &NSEvent) {
        let (x, y) = self.place(e);
        happened(Event::Move { x, y });
    }

    fn button(&self, e: &NSEvent, button: u8, down: bool) {
        let (x, y) = self.place(e);
        if down {
            self.ivars().clicked.set(self.convertPoint_fromView(e.locationInWindow(), None));
            happened(Event::Down { x, y, button, clicks: mac_keys::clicks(e.clickCount()) });
        } else {
            happened(Event::Up { x, y, button });
        }
    }

    /// Whether a key with Command was for this window
    fn command(&self, e: &NSEvent) -> bool {
        let held = held(e);
        let Some(w) = self.window().filter(|w| held.command && w.isKeyWindow()) else { return false };
        match mac_keys::read(e.keyCode(), typed(e), held) {
            Some((Key::Letter('w'), ..)) => w.performClose(None),
            Some((Key::Letter('m'), ..)) => w.performMiniaturize(None),
            Some((Key::Letter('a' | 'c' | 'f' | 's' | 'v' | 'x' | 'y' | 'z'), ..)) => self.key(e, true),
            // (Command+Q and the like are Discord's)
            Some((Key::Letter(_), ..)) | None => return false,
            Some(_) => self.key(e, true),
        }
        true
    }

    fn key(&self, e: &NSEvent, down: bool) {
        if let Some((key, ctrl, shift, alt)) = mac_keys::read(e.keyCode(), typed(e), held(e)) {
            happened(Event::Key { key, ctrl, shift, alt, down });
        }
    }
}
