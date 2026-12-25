//! What Evi's scans of Phoenix found, kept so they're done once per Phoenix build.
//!
//! Finding Phoenix's functions and tables means reading its whole image (over 300 MB of code)
//! for byte patterns, which took seconds on every start. On one build the answers never change,
//! so each whole-image search (scan.rs) is asked here first, by what it searches for:
//! - shipped: answers for the Phoenix builds known at release, built into Evi (`scans.txt`, made by
//!   running Evi and `probe` on each build before a release), so most PCs never scan;
//! - local: answers found on this PC (`%LOCALAPPDATA%\Evi\phoenix\scans\<build>.txt`), for a build
//!   that came out after the release: it's scanned once, the first time.
//!
//! Answers are offsets in the image (it loads at another address each start), and scan.rs checks
//! each one against the bytes at it before using it (a wrong one is searched for again).
//! EVI_SCAN_FRESH=1 searches everything again (still saving what it finds): for checking a build.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

/// One line per answer: `<build> <query> <values>`, values comma-separated hex (`-`: none)
const SHIPPED: &str = include_str!("../scans.txt");

struct Store {
    map: HashMap<(u64, String), Vec<u64>>,
    loaded: HashSet<u64>,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);

pub(crate) fn local_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Evi\phoenix\scans"))
}

fn fresh() -> bool {
    std::env::var_os("EVI_SCAN_FRESH").is_some_and(|v| v == "1")
}

fn parse(line: &str) -> Option<(u64, String, Vec<u64>)> {
    let mut it = line.split(' ');
    let id = u64::from_str_radix(it.next()?, 16).ok()?;
    let key = it.next()?.to_string();
    let vals = it.next()?;
    let vals = if vals == "-" { Vec::new() } else { vals.split(',').map(|v| u64::from_str_radix(v, 16)).collect::<Result<_, _>>().ok()? };
    Some((id, key, vals))
}

fn line(id: u64, key: &str, vals: &[u64]) -> String {
    let v = if vals.is_empty() { "-".to_string() } else { vals.iter().map(|v| format!("{v:x}")).collect::<Vec<_>>().join(",") };
    format!("{id:016x} {key} {v}")
}

fn with_store<R>(id: u64, f: impl FnOnce(&mut Store) -> R) -> R {
    let mut g = STORE.lock().unwrap();
    let s = g.get_or_insert_with(|| Store { map: HashMap::new(), loaded: HashSet::new() });
    if s.loaded.insert(id) && !fresh() {
        let local = local_dir().and_then(|d| std::fs::read_to_string(d.join(format!("{id:016x}.txt"))).ok()).unwrap_or_default();
        for l in SHIPPED.lines().chain(local.lines()) {
            if let Some((i, k, v)) = parse(l.trim_end()) {
                if i == id {
                    s.map.insert((i, k), v);
                }
            }
        }
    }
    f(s)
}

/// This build's answers are known (shipped, or found here before): starting needs no scanning
pub fn known(id: u64) -> bool {
    with_store(id, |s| s.map.keys().any(|k| k.0 == id))
}

/// Where evi.rest keeps the answers for Phoenix builds that came out after this Evi
fn url(id: u64) -> String {
    let base = std::env::var("EVI_SCANS_BASE").unwrap_or_else(|_| "https://evi.rest/store/phoenix-scans".into());
    format!("{base}/{id:016x}.txt")
}

/// Fetches this build's answers from evi.rest (published for each Phoenix build as it comes out),
/// keeping them on this PC. False when evi.rest has none yet (then this PC scans, once) or can't
/// be reached in a few seconds. Each answer is still checked against Phoenix's bytes before use.
pub fn download(id: u64) -> bool {
    if fresh() {
        return false;
    }
    let agent = ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(4)).user_agent("Evi-Phoenix").build();
    let text = match agent.get(&url(id)).call() {
        Ok(r) => {
            let mut s = String::new();
            use std::io::Read;
            if r.into_reader().take(1 << 20).read_to_string(&mut s).is_err() {
                return false;
            }
            s
        }
        Err(ureq::Error::Status(404, _)) => {
            crate::log(&format!("scans: evi.rest has nothing for Phoenix build {id:016x} yet; it's scanned here, once"));
            return false;
        }
        Err(e) => {
            crate::log(&format!("scans: evi.rest couldn't be asked about Phoenix build {id:016x} ({e}); it's scanned here, once"));
            return false;
        }
    };
    // Only well-formed answers for this build
    let lines: Vec<(u64, String, Vec<u64>)> = text.lines().filter_map(|l| parse(l.trim_end())).filter(|l| l.0 == id).collect();
    if lines.is_empty() {
        return false;
    }
    if let Some(d) = local_dir() {
        let _ = std::fs::create_dir_all(&d);
        let body: String = lines.iter().map(|(i, k, v)| line(*i, k, v) + "\n").collect();
        let _ = std::fs::write(d.join(format!("{id:016x}.txt")), body);
    }
    let n = lines.len();
    with_store(id, |s| {
        for (i, k, v) in lines {
            s.map.insert((i, k), v);
        }
    });
    crate::log(&format!("scans: {n} answers for Phoenix build {id:016x} from evi.rest; nothing to scan"));
    true
}

/// After this PC scanned a build evi.rest had nothing for: offers the answers to evi.rest, once
/// per build, so other PCs needn't scan it. Only an Evi linked to one of Evi's developers can
/// publish them (evi.rest refuses everyone else's, and this Evi keeps its own copy either way).
pub fn upload(id: u64) {
    let Some(dir) = local_dir() else { return };
    let sent = dir.join(format!("{id:016x}.sent"));
    if sent.exists() {
        return;
    }
    let Some(install) = crate::tabs::store::install_id() else { return };
    let Ok(text) = std::fs::read_to_string(dir.join(format!("{id:016x}.txt"))) else { return };
    let base = std::env::var("EVI_SCANS_API").unwrap_or_else(|_| "https://evi.rest/v1".into());
    let agent = ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(20)).user_agent("Evi-Phoenix").build();
    let r = agent.put(&format!("{base}/admin/phoenix-scans/{id:016x}")).set("X-Evi-Install", &install).set("Content-Type", "text/plain; charset=utf-8").send_string(&text);
    match r {
        Ok(_) => crate::log(&format!("scans: published {} answers for Phoenix build {id:016x} on evi.rest", text.lines().count())),
        Err(ureq::Error::Status(401 | 403, _)) => {}
        Err(e) => {
            crate::log(&format!("scans: couldn't offer Phoenix build {id:016x}'s answers to evi.rest: {e}"));
            return;
        }
    }
    let _ = std::fs::write(sent, "");
}

/// The answer to `key` on build `id`: known and passing `check`, else `find` (and kept)
pub fn get(id: u64, key: &str, check: impl Fn(&[u64]) -> bool, find: impl FnOnce() -> Vec<u64>) -> Vec<u64> {
    if let Some(v) = with_store(id, |s| s.map.get(&(id, key.to_string())).cloned()) {
        if check(&v) {
            return v;
        }
        crate::log(&format!("scans: a kept answer for {} no longer matches; searching again", key.split(':').next().unwrap_or(key)));
    }
    let v = find();
    with_store(id, |s| s.map.insert((id, key.to_string()), v.clone()));
    if let Some(d) = local_dir() {
        let _ = std::fs::create_dir_all(&d);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(d.join(format!("{id:016x}.txt"))) {
            let _ = writeln!(f, "{}", line(id, key, &v));
        }
    }
    v
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests below set LOCALAPPDATA and the URLs for the whole process: one at a time
    use crate::data::TEST_APPDATA as ENV;

    #[test]
    fn lines_round_trip() {
        for vals in [vec![], vec![0x1a2b], vec![1, 0xffff_ffff_ffff, 3]] {
            let l = line(0xabc, "rdata:68690a", &vals);
            assert_eq!(parse(&l), Some((0xabc, "rdata:68690a".to_string(), vals)));
        }
        assert!(SHIPPED.lines().all(|l| l.trim().is_empty() || l.starts_with('#') || parse(l).is_some()));
    }

    /// After a scan, the answers go to evi.rest's admin route with this install's id, once per build
    #[test]
    fn answers_offered_once() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        use std::io::{BufRead, BufReader, Read, Write};
        let root = std::env::temp_dir().join(format!("evi-upload-test-{}", std::process::id()));
        let data = root.join("appdata");
        std::fs::create_dir_all(data.join("Evi")).unwrap();
        let install = "0123456789abcdef0123456789abcdef";
        std::fs::write(data.join(r"Evi\install-id"), install).unwrap();
        std::env::set_var("APPDATA", &data);
        let id = 0x2222_3333_4444_5555u64;
        let scans = root.join(r"local\Evi\phoenix\scans");
        std::fs::create_dir_all(&scans).unwrap();
        let answers = format!("{id:016x} rdata:6869 1a2b\n");
        std::fs::write(scans.join(format!("{id:016x}.txt")), &answers).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::env::set_var("EVI_SCANS_API", format!("http://{}", listener.local_addr().unwrap()));
        let got = std::thread::spawn(move || {
            let (c, _) = listener.accept().unwrap();
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut head = Vec::new();
            loop {
                let mut l = String::new();
                r.read_line(&mut l).unwrap();
                if l == "\r\n" {
                    break;
                }
                head.push(l.trim_end().to_string());
            }
            let len: usize = head.iter().find_map(|h| h.to_ascii_lowercase().strip_prefix("content-length: ").map(|v| v.parse().unwrap())).unwrap();
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let mut c = c;
            write!(c, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").unwrap();
            (head, String::from_utf8(body).unwrap())
        });
        // LOCALAPPDATA is read by local_dir(); the download test sets it too, so set it right before
        std::env::set_var("LOCALAPPDATA", root.join("local"));
        upload(id);
        let (head, body) = got.join().unwrap();
        assert_eq!(head[0], format!("PUT /admin/phoenix-scans/{id:016x} HTTP/1.1"));
        assert!(head.iter().any(|h| h.eq_ignore_ascii_case(&format!("x-evi-install: {install}"))));
        assert_eq!(body, answers);
        assert!(scans.join(format!("{id:016x}.sent")).exists());
        // Once: nothing listens now, and nothing is tried
        upload(id);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A build evi.rest has answers for: they're fetched, kept on this PC, and the build is known;
    /// lines for another build and garbage are left out; a build it has nothing for stays unknown
    #[test]
    fn answers_from_evi_rest() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        use std::io::{BufRead, BufReader, Write};
        let dir = std::env::temp_dir().join(format!("evi-scans-test-{}", std::process::id()));
        std::env::set_var("LOCALAPPDATA", &dir);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::env::set_var("EVI_SCANS_BASE", format!("http://{}", listener.local_addr().unwrap()));
        let (id, other) = (0x1234_5678_9abc_def0u64, 0x0fed_cba9_8765_4321u64);
        std::thread::spawn(move || {
            for conn in listener.incoming().take(2) {
                let mut c = conn.unwrap();
                let mut first = String::new();
                BufReader::new(&c).read_line(&mut first).unwrap();
                let (status, body) = if first.contains(&format!("{id:016x}")) {
                    ("200 OK", format!("{id:016x} rdata:6869 1a2b\n{other:016x} rdata:6869 99\nnot an answer\n{id:016x} calls:10 5,6\n"))
                } else {
                    ("404 Not Found", "Not found".to_string())
                };
                write!(c, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        assert!(download(id));
        assert!(known(id));
        let kept = std::fs::read_to_string(dir.join(format!(r"Evi\phoenix\scans\{id:016x}.txt"))).unwrap();
        assert_eq!(kept.lines().count(), 2);
        assert!(!kept.contains(&format!("{other:016x}")));
        assert_eq!(get(id, "calls:10", |_| true, || panic!("scanned a known answer")), vec![5, 6]);
        assert!(!download(0x1111_2222_3333_4444));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
