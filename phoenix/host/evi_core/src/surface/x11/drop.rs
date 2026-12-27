//! Files dropped on the window (the XDND protocol, version 5): the program they come from says where the
//! pointer is, and is told whether they could be dropped there.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use x11rb::protocol::xproto::{Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, Window};
use x11rb::rust_connection::RustConnection;

use super::{Atoms, Done};

/// Files held over the window
#[derive(Default)]
pub(super) struct Dragged {
    from: Window,
    /// They're files, not something Evi can't take
    files: bool,
}

impl Dragged {
    pub(super) fn enter(&mut self, conn: &RustConnection, atoms: &Atoms, data: [u32; 5]) -> Done<()> {
        // More than three kinds are in a property of the other window
        let kinds: Vec<Atom> = if data[1] & 1 != 0 {
            conn.get_property(false, data[0], atoms.XdndTypeList, AtomEnum::ATOM, 0, 1024)?.reply()?.value32().map(Iterator::collect).unwrap_or_default()
        } else {
            data[2..].to_vec()
        };
        *self = Dragged { from: data[0], files: kinds.contains(&atoms.URI_LIST) };
        Ok(())
    }

    /// Where in the window they are now (in pixels), if they're files. The other program is answered
    pub(super) fn position(&self, conn: &RustConnection, atoms: &Atoms, root: Window, window: Window, data: [u32; 5]) -> Done<Option<(i16, i16)>> {
        if data[0] != self.from {
            return Ok(None);
        }
        // (2: tell of every move, not only when it leaves a rectangle)
        let answer = [window, u32::from(self.files) | 2, 0, 0, if self.files { atoms.XdndActionCopy } else { 0 }];
        conn.send_event(false, self.from, EventMask::NO_EVENT, ClientMessageEvent::new(32, self.from, atoms.XdndStatus, answer))?;
        if !self.files {
            return Ok(None);
        }
        let at = conn.translate_coordinates(root, window, (data[2] >> 16) as i16, data[2] as i16)?.reply()?;
        Ok(Some((at.dst_x, at.dst_y)))
    }

    /// They were let go: asks for their names, which come as a SelectionNotify
    pub(super) fn dropped(&mut self, conn: &RustConnection, atoms: &Atoms, window: Window, data: [u32; 5]) -> Done<()> {
        if data[0] != self.from {
            return Ok(());
        }
        if self.files {
            conn.convert_selection(window, atoms.XdndSelection, atoms.URI_LIST, atoms.EVI_SELECTION, data[2])?;
            return Ok(());
        }
        self.finish(conn, atoms, window, false)
    }

    /// The names came (`property`: where they are, 0 if they didn't)
    pub(super) fn names(&mut self, conn: &RustConnection, atoms: &Atoms, window: Window, property: Atom) -> Done<Vec<PathBuf>> {
        let files = if property == x11rb::NONE { Vec::new() } else { files(&conn.get_property(true, window, property, AtomEnum::ANY, 0, 1 << 20)?.reply()?.value) };
        self.finish(conn, atoms, window, !files.is_empty())?;
        Ok(files)
    }

    fn finish(&mut self, conn: &RustConnection, atoms: &Atoms, window: Window, taken: bool) -> Done<()> {
        let from = std::mem::take(self).from;
        if from != x11rb::NONE {
            let action = if taken { atoms.XdndActionCopy } else { 0 };
            conn.send_event(false, from, EventMask::NO_EVENT, ClientMessageEvent::new(32, from, atoms.XdndFinished, [window, u32::from(taken), action, 0, 0]))?;
        }
        Ok(())
    }
}

/// The files of a text/uri-list that are on this PC
fn files(list: &[u8]) -> Vec<PathBuf> {
    list.split(|&b| b == b'\n' || b == b'\r' || b == 0)
        .filter_map(|line| {
            let rest = line.strip_prefix(b"file://")?;
            // file://host/path; the host is this PC when it's left out, as it nearly always is
            let slash = rest.iter().position(|&b| b == b'/')?;
            let (host, path) = rest.split_at(slash);
            if !host.is_empty() && host != b"localhost" && !this_pc(host) {
                return None;
            }
            let path = unescape(path);
            (!path.contains(&0)).then(|| PathBuf::from(OsString::from_vec(path)))
        })
        .collect()
}

fn this_pc(host: &[u8]) -> bool {
    std::fs::read("/proc/sys/kernel/hostname").is_ok_and(|n| n.trim_ascii_end() == host)
}

/// `%20` and the like as what they stand for
fn unescape(s: &[u8]) -> Vec<u8> {
    let hex = |b: Option<&u8>| b.and_then(|&b| char::from(b).to_digit(16)).map(|d| d as u8);
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while let Some(&b) = s.get(i) {
        match (b, hex(s.get(i + 1)), hex(s.get(i + 2))) {
            (b'%', Some(high), Some(low)) => {
                out.push(high << 4 | low);
                i += 3;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dropped_files() {
        let list = b"# two files\r\nfile:///home/a/My%20plugin.zip\r\nfile://localhost/tmp/%C4%8D%\r\nfile://elsewhere/x\r\nhttps://evi.rest/x\r\nfile:///a%00b\r\nfile:\r\n";
        assert_eq!(files(list), [PathBuf::from("/home/a/My plugin.zip"), PathBuf::from("/tmp/\u{10d}%")]);
        assert_eq!(files(b""), Vec::<PathBuf>::new());
    }

    /// The other side: drops EVI_DROP (a text/uri-list) on the window named Evi, at 50, 60 in it
    #[test]
    #[ignore = "needs Evi's window on the display (evi_linux's example)"]
    fn drops_files_on_evi() {
        use x11rb::connection::Connection;
        use x11rb::protocol::xfixes::ConnectionExt as _;
        use x11rb::protocol::xproto::{PropMode, SelectionNotifyEvent, SELECTION_NOTIFY_EVENT};
        use x11rb::protocol::Event;
        use x11rb::wrapper::ConnectionExt as _;

        let list = std::env::var("EVI_DROP").unwrap().replace("\\n", "\r\n");
        let (conn, screen) = RustConnection::connect(None).unwrap();
        let a = Atoms::new(&conn).unwrap().reply().unwrap();
        let root = conn.setup().roots[screen].root;
        let me = super::super::clipboard::hidden_window(&conn, root, EventMask::PROPERTY_CHANGE).unwrap();
        let named = |w: Window| conn.get_property(false, w, a.XdndAware, AtomEnum::ANY, 0, 1).unwrap().reply().is_ok_and(|r| r.value_len == 1);
        let mut below = vec![root];
        let evi = loop {
            let w = below.pop().expect("no window takes files");
            if named(w) {
                break w;
            }
            below.extend(conn.query_tree(w).unwrap().reply().unwrap().children);
        };
        conn.set_selection_owner(me, a.XdndSelection, x11rb::CURRENT_TIME).unwrap();
        let send = |kind: Atom, data: [u32; 5]| conn.send_event(false, evi, EventMask::NO_EVENT, ClientMessageEvent::new(32, evi, kind, data)).unwrap().check().unwrap();
        let at = conn.translate_coordinates(evi, root, 50, 60).unwrap().reply().unwrap();
        send(a.XdndEnter, [me, 5 << 24, a.URI_LIST, 0, 0]);
        send(a.XdndPosition, [me, 0, u32::from(at.dst_x as u16) << 16 | u32::from(at.dst_y as u16), 0, a.XdndActionCopy]);
        let (mut takes, mut finished) = (false, false);
        while !finished {
            match conn.wait_for_event().unwrap() {
                Event::ClientMessage(e) if e.type_ == a.XdndStatus => {
                    takes = e.data.as_data32()[1] & 1 == 1;
                    send(a.XdndDrop, [me, 0, 0, 0, 0]);
                }
                Event::SelectionRequest(e) => {
                    conn.change_property8(PropMode::REPLACE, e.requestor, e.property, e.target, list.as_bytes()).unwrap();
                    let done = SelectionNotifyEvent { response_type: SELECTION_NOTIFY_EVENT, sequence: 0, time: e.time, requestor: e.requestor, selection: e.selection, target: e.target, property: e.property };
                    conn.send_event(false, e.requestor, EventMask::NO_EVENT, done).unwrap().check().unwrap();
                }
                Event::ClientMessage(e) if e.type_ == a.XdndFinished => {
                    println!("takes files: {takes}, took them: {}", e.data.as_data32()[1] & 1 == 1);
                    finished = true;
                }
                _ => {}
            }
        }
        conn.xfixes_query_version(5, 0).unwrap().reply().unwrap();
        let c = conn.xfixes_get_cursor_image_and_name().unwrap().reply().unwrap();
        println!("the pointer is {} x {}, {} pixels in it, {:?}", c.width, c.height, c.cursor_image.iter().filter(|p| **p != 0).count(), String::from_utf8_lossy(&c.name));
    }
}
