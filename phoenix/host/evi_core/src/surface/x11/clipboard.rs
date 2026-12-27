//! The clipboard. What Evi copied is given out by the window's thread for as long as nothing else was
//! copied; what others copied is asked for on a connection of its own, by whoever wants it.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xproto::{Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property, PropertyNotifyEvent, SelectionNotifyEvent, SelectionRequestEvent, Window, WindowClass, SELECTION_NOTIFY_EVENT};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME};

use super::super::lock;
use super::{Atoms, Done};

/// What Evi copied, while it's what the clipboard has
static OURS: Mutex<Option<String>> = Mutex::new(None);

/// How long the program that has the clipboard gets to answer, and one that takes a long text piece by piece
const ANSWER_BY: Duration = Duration::from_secs(1);
const TAKE_BY: Duration = Duration::from_secs(10);
/// A text longer than this is given out in pieces, and in pieces this long
const PIECE: usize = 256 << 10;
/// Longer than this isn't taken
const MOST: usize = 64 << 20;

pub(super) fn keep(text: Option<String>) {
    *lock(&OURS) = text;
}

/// A long text on its way to another program
struct Giving {
    to: Window,
    property: Atom,
    kind: Atom,
    text: Vec<u8>,
    at: usize,
    last: Instant,
}

/// The giving side, on the window's thread
pub(super) struct Clipboard {
    /// Has the clipboard for Evi: never shown
    pub(super) window: Window,
    giving: Vec<Giving>,
}

/// A window that's never shown
pub(super) fn hidden_window(conn: &RustConnection, root: Window, events: EventMask) -> Done<Window> {
    let window = conn.generate_id()?;
    conn.create_window(COPY_DEPTH_FROM_PARENT as u8, window, root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, COPY_FROM_PARENT, &CreateWindowAux::new().event_mask(events))?;
    Ok(window)
}

impl Clipboard {
    pub(super) fn new(conn: &RustConnection, root: Window) -> Done<Clipboard> {
        Ok(Clipboard { window: hidden_window(conn, root, EventMask::NO_EVENT)?, giving: Vec::new() })
    }

    pub(super) fn copy(&self, conn: &RustConnection, atoms: &Atoms, text: String) -> Done<()> {
        keep(Some(text));
        conn.set_selection_owner(self.window, atoms.CLIPBOARD, CURRENT_TIME)?;
        Ok(())
    }

    /// Another program wants what Evi copied
    pub(super) fn asked(&mut self, conn: &RustConnection, atoms: &Atoms, e: &SelectionRequestEvent) -> Done<()> {
        // (old programs name no property: the kind is it then)
        let property = if e.property == x11rb::NONE { e.target } else { e.property };
        let text = lock(&OURS).clone().filter(|_| e.selection == atoms.CLIPBOARD);
        let given = match text {
            Some(text) => self.give(conn, atoms, e.requestor, property, e.target, text)?,
            None => false,
        };
        let answer = SelectionNotifyEvent { response_type: SELECTION_NOTIFY_EVENT, sequence: 0, time: e.time, requestor: e.requestor, selection: e.selection, target: e.target, property: if given { property } else { x11rb::NONE } };
        conn.send_event(false, e.requestor, EventMask::NO_EVENT, answer)?;
        Ok(())
    }

    fn give(&mut self, conn: &RustConnection, atoms: &Atoms, to: Window, property: Atom, kind: Atom, text: String) -> Done<bool> {
        let texts = [atoms.UTF8_STRING, atoms.TEXT_UTF8, atoms.TEXT_PLAIN, atoms.TEXT, AtomEnum::STRING.into()];
        if kind == atoms.TARGETS {
            let all: Vec<Atom> = [atoms.TARGETS].into_iter().chain(texts).collect();
            conn.change_property32(PropMode::REPLACE, to, property, AtomEnum::ATOM, &all)?;
            return Ok(true);
        }
        if !texts.contains(&kind) {
            return Ok(false);
        }
        let (kind, text) = if kind == u32::from(AtomEnum::STRING) {
            // Latin-1, by definition
            (kind, text.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect())
        } else {
            (if kind == atoms.TEXT { atoms.UTF8_STRING } else { kind }, text.into_bytes())
        };
        if text.len() <= PIECE.min(conn.maximum_request_bytes() / 2) {
            conn.change_property8(PropMode::REPLACE, to, property, kind, &text)?;
            return Ok(true);
        }
        self.giving.retain(|g| g.last.elapsed() < TAKE_BY && (g.to, g.property) != (to, property));
        // The other program deletes each piece once it has it
        conn.change_window_attributes(to, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE))?;
        conn.change_property32(PropMode::REPLACE, to, property, atoms.INCR, &[text.len() as u32])?;
        self.giving.push(Giving { to, property, kind, text, at: 0, last: Instant::now() });
        Ok(true)
    }

    /// A property of another program's window: it may have taken a piece
    pub(super) fn taken(&mut self, conn: &RustConnection, e: &PropertyNotifyEvent) -> Done<()> {
        if e.state != Property::DELETE {
            return Ok(());
        }
        let Some(i) = self.giving.iter().position(|g| (g.to, g.property) == (e.window, e.atom)) else { return Ok(()) };
        let g = &mut self.giving[i];
        let end = (g.at + PIECE.min(conn.maximum_request_bytes() / 2)).min(g.text.len());
        // (an empty piece says it was the last)
        conn.change_property8(PropMode::REPLACE, g.to, g.property, g.kind, &g.text[g.at..end])?;
        if g.at == end {
            conn.change_window_attributes(g.to, &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT))?;
            self.giving.swap_remove(i);
        } else {
            g.at = end;
            g.last = Instant::now();
        }
        Ok(())
    }
}

/// The clipboard's text
pub(super) fn get(display: &str) -> Option<String> {
    if let Some(text) = lock(&OURS).clone() {
        return Some(text);
    }
    match ask(display) {
        Ok(text) => text,
        Err(e) => {
            crate::log(&format!("window: the clipboard can't be read: {e}"));
            None
        }
    }
}

fn ask(display: &str) -> Done<Option<String>> {
    let (conn, screen) = RustConnection::connect(Some(display))?;
    let atoms = Atoms::new(&conn)?.reply()?;
    let root = conn.setup().roots.get(screen).ok_or("no screen")?.root;
    let window = hidden_window(&conn, root, EventMask::PROPERTY_CHANGE)?;
    for kind in [atoms.UTF8_STRING, AtomEnum::STRING.into()] {
        if let Some(bytes) = convert(&conn, &atoms, window, kind)? {
            // (Latin-1 is Unicode's first 256)
            return Ok(Some(if kind == atoms.UTF8_STRING { String::from_utf8_lossy(&bytes).into_owned() } else { bytes.into_iter().map(char::from).collect() }));
        }
    }
    Ok(None)
}

fn convert(conn: &RustConnection, atoms: &Atoms, window: Window, kind: Atom) -> Done<Option<Vec<u8>>> {
    let property = atoms.EVI_SELECTION;
    conn.convert_selection(window, atoms.CLIPBOARD, kind, property, CURRENT_TIME)?;
    let answer = wait(conn, |e| match e {
        Event::SelectionNotify(e) => Some(e.property),
        _ => None,
    })?;
    if answer != Some(property) {
        return Ok(None);
    }
    let read = || -> Done<(Atom, Vec<u8>)> {
        let r = conn.get_property(true, window, property, AtomEnum::ANY, 0, (MOST / 4) as u32)?.reply()?;
        Ok((r.type_, r.value))
    };
    let (is, mut bytes) = read()?;
    if is != atoms.INCR {
        return Ok(Some(bytes));
    }
    bytes.clear();
    loop {
        let next = wait(conn, |e| match e {
            Event::PropertyNotify(e) if e.atom == property && e.state == Property::NEW_VALUE => Some(()),
            _ => None,
        })?;
        let piece = if next.is_some() { read()?.1 } else { return Ok(None) };
        if piece.is_empty() {
            return Ok(Some(bytes));
        }
        if bytes.len() + piece.len() > MOST {
            return Ok(None);
        }
        bytes.extend(piece);
    }
}

/// The first event `wanted` takes, if it comes in time
fn wait<T>(conn: &RustConnection, wanted: impl Fn(Event) -> Option<T>) -> Done<Option<T>> {
    use std::os::fd::AsRawFd;
    let by = Instant::now() + ANSWER_BY;
    conn.flush()?;
    loop {
        while let Some(e) = conn.poll_for_event()? {
            if let Some(t) = wanted(e) {
                return Ok(Some(t));
            }
        }
        let left = by.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        super::poll_on(&[conn.stream().as_raw_fd()], Some(left));
    }
}
