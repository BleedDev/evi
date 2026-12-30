//! Plugins' kept files, served to Phoenix from this PC (re/media/FINDINGS.md).
//!
//! Discord's attachment links expire (about a day) and Phoenix's media cache drops them then, so a
//! deleted message's pictures and videos vanish. A plugin keeps a copy (`Evi::keep_file`) and points
//! the message at it (`Evi::file_url`): `http://127.0.0.1:<port>/evi/<plugin>/<name>`, served here.
//! Phoenix loads loopback http like any media (Discord's own component gallery does), without its
//! resize parameters (only Discord's hosts and localhost get those; 127.0.0.1 is treated as
//! localhost, so the query is ignored here). GET and HEAD, with Range for video. The path never
//! contains "/attachments/" or "/external/" (Phoenix sorts URLs by those), and ports 3000 and
//! 4000 are never used (Phoenix treats 127.0.0.1:4000 as Discord's media proxy).
//!
//! Files live in each plugin's storage folder, under `files`, 100 MB each and 2 GB per plugin.

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::OnceLock;

use crate::log;

pub const MAX_FILE: u64 = 100 << 20;
const MAX_FILES: u64 = 2 << 30;

static PORT: OnceLock<Option<u16>> = OnceLock::new();

/// The server's port, starting it the first time
pub fn port() -> Option<u16> {
    *PORT.get_or_init(|| {
        // The same port every start: kept files' addresses are saved in deleted messages, in
        // Phoenix's cache, and must still work after a restart
        let dir = crate::data::dir();
        let saved = dir.is_absolute().then(|| dir.join("phoenix-data").join("media-port"));
        let last = saved.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| s.trim().parse::<u16>().ok()).filter(|&p| p != 0);
        for k in 0..9 {
            let want = if k == 0 { last } else { None };
            if k == 0 && want.is_none() {
                continue;
            }
            let Ok(l) = TcpListener::bind(("127.0.0.1", want.unwrap_or(0))) else { continue };
            let Ok(p) = l.local_addr().map(|a| a.port()) else { continue };
            if p == 3000 || p == 4000 {
                continue;
            }
            std::thread::spawn(move || {
                for s in l.incoming().flatten() {
                    std::thread::spawn(move || {
                        let _ = serve(s);
                    });
                }
            });
            if last != Some(p) {
                if let Some(f) = saved.as_ref() {
                    let _ = f.parent().map(std::fs::create_dir_all);
                    let _ = std::fs::write(f, p.to_string());
                }
            }
            log(&format!("media: serving plugins' kept files on 127.0.0.1:{p}"));
            return Some(p);
        }
        log("media: no port for plugins' kept files");
        None
    })
}

/// A kept file's name: letters, digits, '.', '_' and '-', 1 to 100 of them, not starting with '.'
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 100 && !name.starts_with('.') && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn files_dir(plugin: &str) -> Option<PathBuf> {
    crate::host::data_dir(plugin).map(|d| d.join("files"))
}

/// Keeps a file for a plugin (None forgets it)
pub fn keep(plugin: &str, name: &str, data: Option<&[u8]>) -> Result<(), String> {
    if !valid_name(name) {
        return Err(format!("{name:?} isn't a file name Evi keeps"));
    }
    let dir = files_dir(plugin).ok_or("no storage for that plugin")?;
    let path = dir.join(name);
    let Some(data) = data else {
        crate::stand_in::noted(plugin, name, false);
        let removed = std::fs::remove_file(&path);
        crate::ui::pictures::forget(&path);
        return match removed {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    };
    if data.len() as u64 > MAX_FILE {
        return Err("files are 100 MB at most".into());
    }
    let others: u64 = std::fs::read_dir(&dir).map_or(0, |d| d.flatten().filter(|e| e.file_name() != name).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum());
    if others + data.len() as u64 > MAX_FILES {
        return Err("a plugin keeps 2 GB of files at most".into());
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })?;
    crate::ui::pictures::forget(&path);
    crate::stand_in::noted(plugin, name, true);
    Ok(())
}

/// Where a kept file is; None when it isn't kept
pub(crate) fn path(plugin: &str, name: &str) -> Option<PathBuf> {
    if !valid_name(name) {
        return None;
    }
    Some(files_dir(plugin)?.join(name)).filter(|p| p.is_file())
}

/// A kept file's address for Phoenix; None when it isn't kept or the server isn't running
pub fn url(plugin: &str, name: &str) -> Option<String> {
    path(plugin, name)?;
    Some(format!("http://127.0.0.1:{}/evi/{plugin}/{name}", port()?))
}

/// The file behind an address `url` gave this plugin, whatever port it was given on
pub(crate) fn kept(plugin: &str, url: &str) -> Option<PathBuf> {
    let (_, path) = url.strip_prefix("http://127.0.0.1:")?.split_once('/')?;
    let (owner, name) = path.strip_prefix("evi/")?.split_once('/')?;
    if owner == plugin && valid_name(name) { Some(files_dir(plugin)?.join(name)) } else { None }
}

fn content_type(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        _ => "application/octet-stream",
    }
}

/// `bytes=a-b`, `bytes=a-` or `bytes=-n` for a file of `len`: (start, end inclusive)
pub fn range(h: &str, len: u64) -> Option<(u64, u64)> {
    let r = h.trim().strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = r.split_once('-')?;
    if len == 0 {
        return None;
    }
    let (start, end) = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        (len.saturating_sub(n), len - 1)
    } else {
        let s: u64 = a.parse().ok()?;
        let e = if b.is_empty() { len - 1 } else { b.parse::<u64>().ok()?.min(len - 1) };
        (s, e)
    };
    (start <= end && start < len).then_some((start, end))
}

fn serve(s: TcpStream) -> std::io::Result<()> {
    s.set_read_timeout(Some(std::time::Duration::from_secs(30)))?;
    let mut r = BufReader::new(s.try_clone()?);
    let mut w = s;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let mut parts = line.split_whitespace();
        let (method, target) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
        let mut range_h = None;
        let mut close = false;
        loop {
            let mut h = String::new();
            if r.read_line(&mut h)? == 0 || h.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                match k.trim().to_ascii_lowercase().as_str() {
                    "range" => range_h = Some(v.trim().to_string()),
                    "connection" => close = v.trim().eq_ignore_ascii_case("close"),
                    _ => {}
                }
            }
        }
        let path = target.split(['?', '#']).next().unwrap_or("");
        let file = path.strip_prefix("/evi/").and_then(|p| p.split_once('/')).filter(|(plugin, name)| crate::host::data_dir(plugin).is_some() && valid_name(name)).and_then(|(plugin, name)| Some(files_dir(plugin)?.join(name)));
        if crate::frame::probe() {
            log(&format!("media: {method} {path}{}", range_h.as_deref().map_or(String::new(), |r| format!(" ({r})"))));
        }
        let head = method == "HEAD";
        let Some(mut f) = file.as_ref().filter(|_| head || method == "GET").and_then(|p| std::fs::File::open(p).ok()) else {
            w.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")?;
            if close {
                return Ok(());
            }
            continue;
        };
        let len = f.metadata()?.len();
        let ct = content_type(file.as_ref().and_then(|p| p.to_str()).unwrap_or(""));
        let (status, start, end) = match range_h.as_deref().map(|h| range(h, len)) {
            Some(Some((a, b))) => ("206 Partial Content", a, b),
            Some(None) => {
                w.write_all(format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\n\r\n").as_bytes())?;
                continue;
            }
            None => ("200 OK", 0, len.saturating_sub(1)),
        };
        let n = if len == 0 { 0 } else { end - start + 1 };
        let mut hdr = format!("HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {n}\r\nAccept-Ranges: bytes\r\nCache-Control: max-age=31536000, immutable\r\n");
        if status.starts_with("206") {
            hdr.push_str(&format!("Content-Range: bytes {start}-{end}/{len}\r\n"));
        }
        hdr.push_str("\r\n");
        w.write_all(hdr.as_bytes())?;
        if !head && n > 0 {
            f.seek(SeekFrom::Start(start))?;
            std::io::copy(&mut (&mut f).take(n), &mut w)?;
        }
        w.flush()?;
        if close {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(range("bytes=0-", 10), Some((0, 9)));
        assert_eq!(range("bytes=2-5", 10), Some((2, 5)));
        assert_eq!(range("bytes=-3", 10), Some((7, 9)));
        assert_eq!(range("bytes=8-100", 10), Some((8, 9)));
        assert_eq!(range("bytes=10-", 10), None);
        assert_eq!(range("items=0-1", 10), None);
    }

    #[test]
    fn names() {
        assert!(valid_name("123_0.png"));
        assert!(!valid_name("../x.png"));
        assert!(!valid_name(".hidden"));
        assert!(!valid_name("a/b"));
        assert!(!valid_name(""));
    }

    /// A kept file is served whole and in ranges; others aren't
    #[test]
    fn serves_kept_files() {
        let dir = std::env::temp_dir().join(format!("evi-media-test-{}", std::process::id()));
        let _env = crate::data::EnvGuard::set(&[(crate::sys::EVI_DIR_VAR, dir.as_path())]);
        keep("media-test", "a.png", Some(b"0123456789")).unwrap();
        assert!(path("media-test", "a.png").is_some());
        assert!(path("media-test", "b.png").is_none() && path("other-plugin", "a.png").is_none() && path("media-test", "../files/a.png").is_none());
        let url = url("media-test", "a.png").unwrap();
        let addr = url.trim_start_matches("http://").split('/').next().unwrap().to_string();
        let get = |req: &str| {
            let mut s = TcpStream::connect(&addr).unwrap();
            s.write_all(req.as_bytes()).unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        };
        let whole = get("GET /evi/media-test/a.png?width=100 HTTP/1.1\r\nConnection: close\r\n\r\n");
        assert!(whole.starts_with("HTTP/1.1 200") && whole.contains("Content-Type: image/png") && whole.ends_with("0123456789"), "{whole}");
        let part = get("GET /evi/media-test/a.png HTTP/1.1\r\nRange: bytes=2-4\r\nConnection: close\r\n\r\n");
        assert!(part.starts_with("HTTP/1.1 206") && part.contains("Content-Range: bytes 2-4/10") && part.ends_with("234"), "{part}");
        let missing = get("GET /evi/media-test/b.png HTTP/1.1\r\nConnection: close\r\n\r\n");
        assert!(missing.starts_with("HTTP/1.1 404"));
        let escape = get("GET /evi/media-test/..%2f..%2fx HTTP/1.1\r\nConnection: close\r\n\r\n");
        assert!(escape.starts_with("HTTP/1.1 404"));
        keep("media-test", "a.png", None).unwrap();
        assert!(super::url("media-test", "a.png").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
