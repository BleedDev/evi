//! What the window shows, in memory the X server reads too (MIT-SHM), or sent to it where that can't be
//! (another PC's screen). Only the rows that changed go to the window.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{ConnectionExt as _, Gcontext, ImageFormat, Window};
use x11rb::rust_connection::RustConnection;

use super::Done;

/// The server says when it has read a picture. If it never does, it's taken as read after this long
const READ_BY: Duration = Duration::from_secs(1);

/// Memory shared with the X server
struct Shared {
    at: *mut u8,
    len: usize,
    seg: shm::Seg,
}

// Only a pointer to memory of its own
unsafe impl Send for Shared {}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.at.cast(), self.len) };
    }
}

impl Shared {
    fn new(conn: &RustConnection, len: usize) -> Done<Shared> {
        let fd = unsafe { libc::memfd_create(c"evi-window".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        // (posix_fallocate: with no memory left this fails here, where ftruncate would leave writing to it
        // to end Phoenix)
        let no = unsafe { libc::posix_fallocate(fd.as_raw_fd(), 0, len as libc::off_t) };
        if no != 0 {
            return Err(std::io::Error::from_raw_os_error(no).into());
        }
        let at = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
        if at == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error().into());
        }
        let shared = Shared { at: at.cast(), len, seg: conn.generate_id()? };
        conn.shm_attach_fd(shared.seg, fd, true)?.check()?;
        Ok(shared)
    }

    fn bytes(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.at, self.len) }
    }
}

pub(super) struct Picture {
    /// Whether the server can share memory, until it says no
    can_share: bool,
    shared: Option<Shared>,
    /// The picture where it isn't shared
    own: Vec<u8>,
    /// Its width and height in pixels; none was drawn yet at 0
    size: (u32, u32),
    /// A part of the window came to light, so what it shows isn't all of it any more
    pub(super) lost: bool,
    /// When the server was asked to read it, until it has
    reading: Option<Instant>,
}

impl Picture {
    pub(super) fn new(conn: &RustConnection) -> Picture {
        // (1.2 is what takes a file's memory; anything older is from before 2013)
        let can_share = conn.extension_information(shm::X11_EXTENSION_NAME).ok().flatten().is_some()
            && conn.shm_query_version().ok().and_then(|c| c.reply().ok()).is_some_and(|v| (v.major_version, v.minor_version) >= (1, 2));
        Picture { can_share, shared: None, own: Vec::new(), size: (0, 0), lost: false, reading: None }
    }

    /// The server still reads it: it can't be written yet
    pub(super) fn busy(&self) -> bool {
        self.reading.is_some_and(|t| t.elapsed() < READ_BY)
    }

    pub(super) fn read(&mut self) {
        self.reading = None;
    }

    /// Gives its memory back (the window is hidden)
    pub(super) fn forget(&mut self, conn: &RustConnection) {
        if let Some(s) = self.shared.take() {
            let _ = conn.shm_detach(s.seg);
        }
        *self = Picture { can_share: self.can_share, shared: None, own: Vec::new(), size: (0, 0), lost: false, reading: None };
    }

    /// Shows `new` (`w` x `h`, 4 bytes a pixel) in the window
    pub(super) fn show(&mut self, conn: &RustConnection, window: Window, gc: Gcontext, new: &[u8], w: u32, h: u32) -> Done<()> {
        let row = w as usize * 4;
        let len = row * h as usize;
        // (X counts in 16 bits)
        if len == 0 || new.len() < len || w > 0x7fff || h > 0x7fff {
            return Ok(());
        }
        let new = &new[..len];
        let other = self.size != (w, h);
        if other {
            self.make_room(conn, len);
            self.size = (w, h);
        }
        let old = match &mut self.shared {
            Some(s) => &mut s.bytes()[..len],
            None => &mut self.own[..len],
        };
        let rows = if std::mem::take(&mut self.lost) || other { Some((0, h as usize)) } else { changed_rows(old, new, row) };
        let Some((from, to)) = rows else { return Ok(()) };
        old[from * row..to * row].copy_from_slice(&new[from * row..to * row]);
        self.put(conn, window, gc, from, to)
    }

    /// Shows it again as it was drawn last (a part of the window came to light)
    pub(super) fn again(&mut self, conn: &RustConnection, window: Window, gc: Gcontext) -> Done<()> {
        self.lost = false;
        if self.size.1 == 0 {
            return Ok(());
        }
        self.put(conn, window, gc, 0, self.size.1 as usize)
    }

    fn make_room(&mut self, conn: &RustConnection, len: usize) {
        if self.can_share && self.shared.as_ref().is_none_or(|s| s.len < len) {
            if let Some(s) = self.shared.take() {
                let _ = conn.shm_detach(s.seg);
            }
            // A bit more than needed: while the window is made larger it doesn't take new memory each time
            match Shared::new(conn, (len + len / 4).next_multiple_of(4096)) {
                Ok(s) => self.shared = Some(s),
                Err(e) => {
                    crate::log(&format!("window: pictures are sent to the screen, not shared with it: {e}"));
                    self.can_share = false;
                }
            }
        }
        if self.shared.is_none() {
            self.own.resize(len, 0);
        }
    }

    fn put(&mut self, conn: &RustConnection, window: Window, gc: Gcontext, from: usize, to: usize) -> Done<()> {
        let (w, h) = (self.size.0 as u16, self.size.1 as u16);
        let format = ImageFormat::Z_PIXMAP;
        if let Some(s) = &self.shared {
            conn.shm_put_image(window, gc, w, h, 0, from as u16, w, (to - from) as u16, 0, from as i16, 24, format.into(), true, s.seg, 0)?;
            self.reading = Some(Instant::now());
            return Ok(());
        }
        // In pieces the server takes (the request itself is 28 bytes at most)
        let row = w as usize * 4;
        let most = (conn.maximum_request_bytes().saturating_sub(28) / row).clamp(1, 1024);
        for at in (from..to).step_by(most) {
            let end = (at + most).min(to);
            conn.put_image(format, window, gc, w, (end - at) as u16, 0, at as i16, 0, 24, &self.own[at * row..end * row])?;
        }
        Ok(())
    }
}

/// The first row that's different, and the one after the last
fn changed_rows(old: &[u8], new: &[u8], row: usize) -> Option<(usize, usize)> {
    let first = old.chunks_exact(row).zip(new.chunks_exact(row)).position(|(a, b)| a != b)?;
    let last = old.chunks_exact(row).zip(new.chunks_exact(row)).rposition(|(a, b)| a != b)?;
    Some((first, last + 1))
}

#[cfg(test)]
mod tests {
    use super::changed_rows;

    #[test]
    fn only_rows_that_changed_are_sent() {
        let old = [0u8; 8 * 5];
        let mut new = old;
        assert_eq!(changed_rows(&old, &new, 8), None);
        new[8 * 2 + 3] = 1;
        assert_eq!(changed_rows(&old, &new, 8), Some((2, 3)));
        new[0] = 1;
        new[39] = 1;
        assert_eq!(changed_rows(&old, &new, 8), Some((0, 5)));
    }
}
