//! Evi for Phoenix updates itself. A few seconds after Phoenix starts (and every 6 hours while it
//! runs; sooner after a check that failed), it asks for Evi's GitHub releases (evi.rest's mirror
//! first, then GitHub), takes the newest `phoenix-v<version>` one above this Evi, downloads its
//! `Evi-for-Phoenix-Setup-<version>.exe`, checks
//! it against the release's `.sha256` file and runs it with `--quiet`. Setup puts the new files in
//! place (a DLL Phoenix has loaded is moved aside, swept later), so the new Evi starts with Discord
//! next time. Releases of Evi for Discord's desktop app (plain version tags) are never picked.
//! Evi does this (`run`), and the starter when Evi crashes Discord before it gets here (guard.rs).
//!
//! Off when "Check for updates when Discord starts" is (`checkEviUpdates` in settings.json, on by
//! default); betas ("0.2.0-beta.1") only with "Get beta versions" (`betaUpdates`). Every Evi for Phoenix
//! release is marked prerelease on GitHub (see `pick`).

use std::cmp::Ordering;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;

const EVI_REPO: &str = "BleedDev/evi";
/// Whose releases are installed. A fork builds with EVI_PHOENIX_UPDATE_REPO=<owner>/<repo> for its own.
/// Its casing must be GitHub's exactly (`Owner/Repo`): download URLs are checked with `starts_with` against it.
pub const REPO: &str = repo_or_default(option_env!("EVI_PHOENIX_UPDATE_REPO"));

/// Set but empty (a CI variable nobody filled in) is as good as not set
const fn repo_or_default(repo: Option<&'static str>) -> &'static str {
    match repo {
        Some(repo) if !repo.is_empty() => repo,
        _ => EVI_REPO,
    }
}

const TAG: &str = "phoenix-v";
const MAX_SETUP: u64 = 96 << 20;

/// A release to install: its version and its Setup's and checksum's download URLs
#[derive(Debug, PartialEq)]
pub struct Found {
    pub version: String,
    pub setup: String,
    pub sha: String,
}

/// Where `repo`'s releases are listed, asked in this order. evi.rest only mirrors Evi's own.
fn apis(repo: &str) -> &'static [&'static str] {
    if repo == EVI_REPO {
        &["https://evi.rest/v1/github", "https://api.github.com"]
    } else {
        &["https://api.github.com"]
    }
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    // No socket is kept for the next check: 6 hours on, after sleep or another network, it may be
    // half open, and the check would hang on it for the whole 60 s
    AGENT.get_or_init(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(60)).max_idle_connections(0).user_agent("evi-phoenix").build())
}

/// Where Evi's settings are (evi_core's data.rs has the same)
pub fn data_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Evi")
}

fn settings() -> Value {
    std::fs::read_to_string(data_dir().join("settings.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

fn flag(s: &Value, key: &str, default: bool) -> bool {
    s.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
}

fn numbers(v: &str) -> Option<Vec<u64>> {
    v.split('.').map(|p| p.parse().ok()).collect()
}

/// "0.1.10" > "0.1.9"; a prerelease ("0.2.0-beta.1") is below its release
pub fn compare(a: &str, b: &str) -> Ordering {
    let (an, ap) = a.split_once('-').map_or((a, None), |(n, p)| (n, Some(p)));
    let (bn, bp) = b.split_once('-').map_or((b, None), |(n, p)| (n, Some(p)));
    let (x, y) = (numbers(an).unwrap_or_default(), numbers(bn).unwrap_or_default());
    for i in 0..x.len().max(y.len()) {
        match x.get(i).unwrap_or(&0).cmp(y.get(i).unwrap_or(&0)) {
            Ordering::Equal => continue,
            o => return o,
        }
    }
    match (ap, bp) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(p), Some(q)) => p.cmp(q),
    }
}

/// The newest Evi for Phoenix release in GitHub's release list above `current`
pub fn pick(list: &Value, current: &str, beta: bool) -> Option<Found> {
    pick_release(list, current, beta).map(|(f, _)| f)
}

/// `pick`, with the release it came from (its notes and page, for the General tab)
pub fn pick_release<'a>(list: &'a Value, current: &str, beta: bool) -> Option<(Found, &'a Value)> {
    // Downloads come from the repo's releases only (or, in a test, from the stand-in server)
    let prefix = std::env::var("EVI_UPDATE_API").map_or(format!("https://github.com/{REPO}/releases/download/"), |b| format!("{}/", b.trim_end_matches('/')));
    let mut best: Option<(Found, &Value)> = None;
    for r in list.as_array()? {
        let Some(version) = r.get("tag_name").and_then(|t| t.as_str()).and_then(|t| t.strip_prefix(TAG)) else { continue };
        let core = version.split_once('-').map_or(version, |x| x.0);
        if numbers(core).is_none_or(|n| n.len() != 3) {
            continue;
        }
        if r.get("draft").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        // Evi for Phoenix's releases are all marked prerelease on GitHub, so nothing that wants Evi for
        // Discord's desktop app (GitHub's and evi.rest's "latest", Evi's Setup) ever takes one; a beta
        // is a version with a "-" ("0.2.0-beta.1")
        if version.contains('-') && !beta {
            continue;
        }
        if compare(version, current) != Ordering::Greater || best.as_ref().is_some_and(|(b, _)| compare(version, &b.version) != Ordering::Greater) {
            continue;
        }
        let name = format!("Evi-for-Phoenix-Setup-{version}.exe");
        let url = |n: &str| {
            r.get("assets")?.as_array()?.iter().find(|a| a.get("name").and_then(|v| v.as_str()) == Some(n))?.get("browser_download_url")?.as_str().filter(|u| u.starts_with(&prefix)).map(String::from)
        };
        if let (Some(setup), Some(sha)) = (url(&name), url(&format!("{name}.sha256"))) {
            best = Some((Found { version: version.to_string(), setup, sha }, r));
        }
    }
    best
}

pub fn releases() -> Result<Value, String> {
    let base = std::env::var("EVI_UPDATE_API").ok();
    let apis: Vec<&str> = match &base {
        Some(b) => vec![b.as_str()],
        None => apis(REPO).to_vec(),
    };
    let mut last = String::new();
    for api in apis {
        match agent().get(&format!("{api}/repos/{REPO}/releases?per_page=30")).set("Accept", "application/vnd.github+json").call() {
            Ok(r) => return r.into_json().map_err(|e| e.to_string()),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

fn download(url: &str, max: u64) -> Result<Vec<u8>, String> {
    let r = agent().get(url).call().map_err(|e| e.to_string())?;
    let mut body = Vec::new();
    r.into_reader().take(max + 1).read_to_end(&mut body).map_err(|e| e.to_string())?;
    if body.len() as u64 > max {
        return Err("too big".into());
    }
    Ok(body)
}

fn updates_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join(r"Evi\phoenix\updates")
}

/// Downloads and checks `found`'s Setup into `dir`; returns its path
pub fn fetch(found: &Found, dir: &Path) -> Result<PathBuf, String> {
    let sha = String::from_utf8_lossy(&download(&found.sha, 4096)?).split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("the release's .sha256 file has no sha256 in it".into());
    }
    let setup = download(&found.setup, MAX_SETUP)?;
    let got = crate::sha256(&setup);
    if got != sha {
        return Err(format!("the download doesn't match the release's sha256 ({}\u{2026}, expected {}\u{2026})", &got[..12], &sha[..12]));
    }
    if !setup.starts_with(b"MZ") {
        return Err("the download isn't a program".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("Evi-for-Phoenix-Setup-{}.exe", found.version));
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, &setup).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&path);
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Setups downloaded before (installed, or this version's leftovers) go
fn sweep(dir: &Path, keep: Option<&Path>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if Some(e.path().as_path()) != keep {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// One check: installs a newer Evi for Phoenix when there is one. Returns what it did, for the log.
pub fn once(current: &str) -> String {
    check(current).unwrap_or_else(|e| e)
}

/// `once`, with a check that failed as an error
pub fn check(current: &str) -> Result<String, String> {
    let s = settings();
    if !flag(&s, "checkEviUpdates", true) {
        return Ok("off (Check for updates when Discord starts is off)".into());
    }
    newest(current, flag(&s, "betaUpdates", false))
}

/// Downloads, checks and starts the newest Setup above `current` (the General tab's Install too)
pub fn install_newest(current: &str, beta: bool) -> String {
    newest(current, beta).unwrap_or_else(|e| e)
}

fn newest(current: &str, beta: bool) -> Result<String, String> {
    let list = releases().map_err(|e| format!("can't reach GitHub: {e}"))?;
    let Some(found) = pick(&list, current, beta) else { return Ok(format!("{current} is the newest")) };
    let dir = updates_dir();
    let setup = fetch(&found, &dir).map_err(|e| format!("{} is out, but {e}", found.version))?;
    sweep(&dir, Some(&setup));
    match std::process::Command::new(&setup).arg("--quiet").spawn() {
        Ok(_) => Ok(format!("{} downloaded and checked; installing it (it starts with Discord next time)", found.version)),
        Err(e) => Err(format!("{} downloaded, but Setup didn't start: {e}", found.version)),
    }
}

/// How long until the next check, after this many in a row failed (often the PC's network isn't up
/// yet at sign-in): 5 minutes, then longer, up to an hour
pub fn wait(failed: u32) -> Duration {
    match failed {
        0 => Duration::from_secs(6 * 3600),
        n => Duration::from_secs((300 << (n - 1).min(4)).min(3600)),
    }
}

/// Runs for as long as Phoenix does, from the installed Evi only. `current`: that Evi's version
pub fn run(current: &str, log: fn(&str)) {
    sweep(&updates_dir(), None);
    std::thread::sleep(Duration::from_secs(10));
    let mut installed: Option<String> = None;
    let mut failed = 0;
    loop {
        if installed.is_none() {
            let r = check(installed.as_deref().unwrap_or(current));
            failed = if r.is_ok() { 0 } else { failed + 1 };
            let r = r.unwrap_or_else(|e| e);
            log(&format!("updates: {r}"));
            if r.contains("installing it") {
                installed = r.split_whitespace().next().map(String::from);
            }
        }
        std::thread::sleep(wait(failed));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str, pre: bool, draft: bool, with_assets: bool) -> Value {
        let v = tag.trim_start_matches(TAG);
        let base = format!("https://github.com/{REPO}/releases/download/{tag}/");
        let assets = if with_assets {
            json!([
                { "name": format!("Evi-for-Phoenix-Setup-{v}.exe"), "browser_download_url": format!("{base}Evi-for-Phoenix-Setup-{v}.exe") },
                { "name": format!("Evi-for-Phoenix-Setup-{v}.exe.sha256"), "browser_download_url": format!("{base}Evi-for-Phoenix-Setup-{v}.exe.sha256") },
            ])
        } else {
            json!([])
        };
        json!({ "tag_name": tag, "prerelease": pre, "draft": draft, "assets": assets })
    }

    #[test]
    fn versions_compare() {
        assert_eq!(compare("0.1.10", "0.1.9"), Ordering::Greater);
        assert_eq!(compare("0.2.0-beta.1", "0.2.0"), Ordering::Less);
        assert_eq!(compare("0.2.0-beta.1", "0.1.0"), Ordering::Greater);
        assert_eq!(compare("1.0.0", "1.0.0"), Ordering::Equal);
    }

    /// evi.rest has no other repo's releases
    #[test]
    fn a_fork_asks_github_only() {
        assert_eq!(apis(EVI_REPO), ["https://evi.rest/v1/github", "https://api.github.com"]);
        assert_eq!(apis("someone/evi"), ["https://api.github.com"]);
    }

    #[test]
    fn an_empty_repo_is_evis_own() {
        assert_eq!(repo_or_default(None), EVI_REPO);
        assert_eq!(repo_or_default(Some("")), EVI_REPO);
        assert_eq!(repo_or_default(Some("someone/evi")), "someone/evi");
    }

    #[test]
    fn a_failed_check_is_repeated_soon() {
        let minutes: Vec<u64> = (0..8).map(|n| wait(n).as_secs() / 60).collect();
        assert_eq!(minutes, [360, 5, 10, 20, 40, 60, 60, 60]);
        assert_eq!(wait(u32::MAX).as_secs(), 3600);
    }

    /// Only Evi for Phoenix's own releases, above this one, finished, with both files
    #[test]
    fn picks_the_newest_phoenix_release() {
        let list = json!([
            release("v3.4.0", false, false, true),
            release("v9.9.9", false, false, true),
            release("phoenix-v0.3.0", false, true, true),
            release("phoenix-v0.2.1", false, false, false),
            release("phoenix-v0.2.0-beta.1", true, false, true),
            release("phoenix-v0.1.2", false, false, true),
            release("phoenix-v0.1.10", true, false, true),
            release("phoenix-v0.1.0", false, false, true),
            release("phoenix-vx", false, false, true),
        ]);
        let f = pick(&list, "0.1.0", false).unwrap();
        assert_eq!(f.version, "0.1.10");
        assert!(f.setup.ends_with("/phoenix-v0.1.10/Evi-for-Phoenix-Setup-0.1.10.exe"));
        assert!(f.sha.ends_with(".exe.sha256"));
        assert_eq!(pick(&list, "0.1.0", true).unwrap().version, "0.2.0-beta.1");
        assert_eq!(pick(&list, "0.1.10", false), None);
        // A download from anywhere but the repo's releases isn't taken
        let mut odd = release("phoenix-v0.5.0", false, false, true);
        odd["assets"][0]["browser_download_url"] = json!("https://example.com/Evi-for-Phoenix-Setup-0.5.0.exe");
        assert_eq!(pick(&json!([odd]), "0.1.0", false), None);
    }

    /// The download is kept only when it matches the release's sha256
    #[test]
    fn downloads_are_checked() {
        use std::io::{BufRead, BufReader, Write};
        let setup = b"MZ pretend setup".to_vec();
        let good = crate::sha256(&setup);
        let serve = |bodies: Vec<Vec<u8>>| {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", l.local_addr().unwrap());
            std::thread::spawn(move || {
                for body in bodies {
                    let (c, _) = l.accept().unwrap();
                    let mut r = BufReader::new(c.try_clone().unwrap());
                    loop {
                        let mut line = String::new();
                        r.read_line(&mut line).unwrap();
                        if line == "\r\n" {
                            break;
                        }
                    }
                    let mut c = c;
                    write!(c, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                    c.write_all(&body).unwrap();
                }
            });
            base
        };
        let dir = std::env::temp_dir().join(format!("evi-update-test-{}", std::process::id()));
        let found = |base: &str| Found { version: "0.1.1".into(), setup: format!("{base}/setup"), sha: format!("{base}/sha") };
        let base = serve(vec![format!("{good} *Evi-for-Phoenix-Setup-0.1.1.exe\n").into_bytes(), setup.clone()]);
        let path = fetch(&found(&base), &dir).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), setup);
        let base = serve(vec![format!("{} *x\n", "0".repeat(64)).into_bytes(), setup.clone()]);
        assert!(fetch(&found(&base), &dir).unwrap_err().contains("doesn't match"));
        let base = serve(vec![b"not a checksum".to_vec()]);
        assert!(fetch(&found(&base), &dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
