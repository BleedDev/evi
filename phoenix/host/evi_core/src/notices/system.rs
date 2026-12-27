//! A plugin's `Notice::System`: a Windows notification raised under the app id Phoenix gave its
//! process. Windows' settings for Discord and its do not disturb apply to it as to Discord's own,
//! and a click goes to Phoenix, which comes forward. It's silent like Discord's, and says which
//! plugin it's from.
//!
//! `Notice::Person` is one about someone, as desktop plugins make with Discord's own notifications
//! and looking like those: their picture, in front or not (Discord's don't look at that either), one per tag, and a click
//! that opens your DM: a `discord://` link, which Windows hands to Discord's launcher and that to the
//! Phoenix that's open, as with any link you click.

use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{Interface, HSTRING};
use windows::Data::Xml::Dom::{XmlDocument, XmlElement};
use windows::Win32::System::Com::{CoIncrementMTAUsage, CoTaskMemFree};
use windows::Win32::UI::Shell::{GetCurrentProcessExplicitAppUserModelID, SHQueryUserNotificationState, QUNS_ACCEPTS_NOTIFICATIONS, QUNS_APP};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::UI::Notifications::{NotificationSetting, ToastNotification, ToastNotificationManager};

const LAYOUT: &str = r#"<toast><visual><binding template="ToastGeneric"><text/><text/><text placement="attribution"/></binding></visual><audio silent="true"/></toast>"#;
const PERSON: &str = r#"<toast activationType="protocol"><visual><binding template="ToastGeneric"><image placement="appLogoOverride" hint-crop="circle"/><text/><text/></binding></visual><audio silent="true"/></toast>"#;
/// Windows refuses a notification over 5 KB
const MAX_TITLE: usize = 100;
const MAX_TEXT: usize = 400;
const BURST: usize = 3;
/// About people: each is another person or thing, and replaces its own last one
const BURST_OF_PEOPLE: usize = 20;
const BURST_WITHIN: Duration = Duration::from_secs(30);

fn within_limit(shown: &mut Vec<(String, Instant)>, id: &str, most: usize, now: Instant) -> bool {
    shown.retain(|(_, at)| now.duration_since(*at) < BURST_WITHIN);
    let ok = shown.iter().filter(|(by, _)| by == id).count() < most;
    if ok {
        shown.push((id.into(), now));
    }
    ok
}

fn plain(text: &str, max: usize) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(max).collect::<String>().trim().to_string()
}

/// What a notification about someone has besides its words
#[derive(Debug, PartialEq)]
struct About {
    link: String,
    /// Their picture, as a file: Windows takes no web address from an app like Discord
    face: Option<String>,
    tag: String,
    group: String,
}

/// Kept for good: while another thread takes the last apartment down, nothing can be made in it
pub(crate) fn keep_apartment() {
    static APARTMENT: std::sync::Once = std::sync::Once::new();
    APARTMENT.call_once(|| {
        let _ = unsafe { CoIncrementMTAUsage() };
    });
}

/// Filled in as text nodes, so nothing a plugin says is read as markup
fn document(title: &str, text: &str, from: &str, about: Option<&About>) -> windows::core::Result<XmlDocument> {
    keep_apartment();
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(if about.is_some() { PERSON } else { LAYOUT }))?;
    if let Some(about) = about {
        doc.DocumentElement()?.SetAttribute(&HSTRING::from("launch"), &HSTRING::from(&about.link))?;
        let image: XmlElement = doc.GetElementsByTagName(&HSTRING::from("image"))?.Item(0)?.cast()?;
        match &about.face {
            Some(face) => image.SetAttribute(&HSTRING::from("src"), &HSTRING::from(face))?,
            None => drop(image.ParentNode()?.RemoveChild(&image)?),
        }
    }
    let lines = doc.GetElementsByTagName(&HSTRING::from("text"))?;
    for (i, line) in [title, text, from].into_iter().take(if about.is_some() { 2 } else { 3 }).enumerate() {
        lines.Item(i as u32)?.AppendChild(&doc.CreateTextNode(&HSTRING::from(line))?)?;
    }
    Ok(doc)
}

fn phoenix_in_front() -> bool {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    pid == std::process::id()
}

/// Phoenix posts none of Discord's own in the other states (full screen, presenting, locked)
fn windows_takes_them() -> bool {
    unsafe { SHQueryUserNotificationState() }.map_or(true, |s| matches!(s, QUNS_ACCEPTS_NOTIFICATIONS | QUNS_APP))
}

fn app_id() -> windows::core::Result<HSTRING> {
    unsafe {
        let raw = GetCurrentProcessExplicitAppUserModelID()?;
        let id = HSTRING::from_wide(raw.as_wide());
        CoTaskMemFree(Some(raw.0.cast()));
        id
    }
}

fn post(title: &str, text: &str, from: &str, about: Option<&About>) -> Result<(), String> {
    let e = |e: windows::core::Error| e.to_string();
    let windows = ToastNotificationManager::CreateToastNotifierWithId(&app_id().map_err(e)?).map_err(e)?;
    if windows.Setting().map_err(e)? != NotificationSetting::Enabled {
        return Err("Discord's notifications are off in Windows".into());
    }
    let toast = ToastNotification::CreateToastNotification(&document(title, text, from, about).map_err(e)?).map_err(e)?;
    if let Some(about) = about {
        toast.SetTag(&HSTRING::from(&about.tag)).map_err(e)?;
        toast.SetGroup(&HSTRING::from(&about.group)).map_err(e)?;
    }
    windows.Show(&toast).map_err(e)
}

/// False when it isn't shown: Phoenix is in front, you're on Do Not Disturb or turned plugin
/// alerts off, or it's a burst
pub(crate) fn show(id: &str, title: &str, text: &str) -> bool {
    !phoenix_in_front() && send(id, title, text, None, false)
}

/// Windows' own limit on a tag and a group
const MAX_TAG: usize = 64;

/// `Notice::Person`: false with plugin alerts off, in a burst, or on Do Not Disturb unless `busy_too`
pub(crate) fn person(id: &str, user: &str, tag: &str, title: &str, text: &str, busy_too: bool) -> bool {
    let Some(user) = user.parse().ok().filter(|u: &NonZeroU64| u.to_string() == user) else { return false };
    let tag = plain(&format!("{user}-{tag}"), MAX_TAG);
    send(id, title, text, Some((user, tag)), busy_too)
}

/// Your DM with them, or their profile when you have none (a link can't start one)
fn way_to(user: NonZeroU64) -> String {
    use crate::handoff::Place;
    match crate::discord::unique_dm(user.get()).and_then(NonZeroU64::new) {
        Some(channel) => Place::Chat(evi_plugin::links::Destination { guild: None, channel, message: None }),
        None => Place::Person(user),
    }
    .link()
}

/// Their picture's address and what to keep it under
fn face(user: u64, hash: Option<&str>) -> (String, String) {
    match hash.filter(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')) {
        Some(h) => (format!("https://cdn.discordapp.com/avatars/{user}/{h}.png?size=128"), format!("{user}-{h}.png")),
        None => {
            let n = (user >> 22) % 6;
            (format!("https://cdn.discordapp.com/embed/avatars/{n}.png"), format!("{n}.png"))
        }
    }
}

const MAX_FACES: usize = 200;

/// The picture as a file of Evi's, fetched the first time
fn kept_face(dir: &Path, url: &str, name: &str) -> Result<PathBuf, String> {
    let file = dir.join(name);
    if !file.is_file() {
        let e = |e: std::io::Error| e.to_string();
        let png = crate::ui::pictures::fetch(url)?.encode_png().map_err(|e| e.to_string())?;
        std::fs::create_dir_all(dir).map_err(e)?;
        let all: Vec<PathBuf> = std::fs::read_dir(dir).map_err(e)?.flatten().map(|f| f.path()).collect();
        if all.len() >= MAX_FACES {
            all.iter().for_each(|old| drop(std::fs::remove_file(old)));
        }
        std::fs::write(&file, png).map_err(e)?;
    }
    Ok(file)
}

/// `C:\a b.png` as `file:///C:/a%20b.png`
fn file_url(path: &Path) -> String {
    let mut out = String::from("file:///");
    for c in path.to_string_lossy().chars() {
        match c {
            '\\' => out.push('/'),
            ' ' | '%' | '#' | '?' => out.push_str(&format!("%{:02X}", c as u32)),
            _ => out.push(c),
        }
    }
    out
}

fn about(id: &str, user: NonZeroU64, tag: String) -> About {
    let hash = crate::stores::legacy_lookup("user", &user.to_string())
        .and_then(|v| serde_json::from_str::<serde_json::Value>(&v).ok())
        .and_then(|v| v.get("avatar")?.as_str().map(String::from));
    let (url, name) = face(user.get(), hash.as_deref());
    let face = kept_face(&crate::data::dir().join("phoenix-faces"), &url, &name)
        .map_err(|e| crate::log(&format!("{id}: a notification without a picture: {e}")))
        .ok();
    About { link: way_to(user), face: face.map(|f| file_url(&f)), tag, group: plain(&format!("evi-{id}"), MAX_TAG) }
}

fn send(id: &str, title: &str, text: &str, who: Option<(NonZeroU64, String)>, busy_too: bool) -> bool {
    let (title, text) = (plain(title, MAX_TITLE), plain(text, MAX_TEXT));
    let quiet = || crate::discord::me().and_then(|me| crate::discord::id(&me)).is_some_and(crate::stores::do_not_disturb);
    if title.is_empty() || !crate::plugins::services::alerts_on() || (!busy_too && quiet()) {
        return false;
    }
    static SHOWN: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());
    if !within_limit(&mut SHOWN.lock().unwrap_or_else(|e| e.into_inner()), id, if who.is_some() { BURST_OF_PEOPLE } else { BURST }, Instant::now()) {
        return false;
    }
    let id = id.to_string();
    // The shell can take long to answer, and plugins ask from Phoenix's own threads
    std::thread::Builder::new()
        .name(format!("evi notice {id}"))
        .spawn(move || {
            if !windows_takes_them() {
                return;
            }
            let about = who.map(|(user, tag)| about(&id, user, tag));
            let from = format!("{} \u{b7} Evi plugin", crate::plugins::services::consent::name(&id));
            if let Err(e) = post(&title, &text, &from, about.as_ref()) {
                crate::log(&format!("{id}: no Windows notification: {e}"));
            }
        })
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugins_text_stays_text() {
        let hostile = r#"</text><image src="https://example.com/x.png"/> & "co""#;
        let doc = document(hostile, "two\u{1f600}", "A Plugin", None).unwrap();
        assert_eq!(doc.GetElementsByTagName(&"image".into()).unwrap().Length().unwrap(), 0);
        let lines = doc.GetElementsByTagName(&"text".into()).unwrap();
        let said: Vec<String> = (0..3).map(|i| lines.Item(i).unwrap().InnerText().unwrap().to_string()).collect();
        assert_eq!(said, [hostile, "two\u{1f600}", "A Plugin"]);
        assert_eq!(plain(" a\n\u{0}b ", 9), "a  b");
        let most = "&".repeat(MAX_TITLE + MAX_TEXT + MAX_TITLE);
        assert!(document(&most, "", "", None).unwrap().GetXml().unwrap().to_string().len() < 5000);
    }

    #[test]
    fn one_about_someone_has_their_picture_and_opens_their_dm() {
        let mut about = About {
            link: "discord://-/channels/@me/45".into(),
            face: Some(file_url(Path::new(r"C:\a b\7-x.png"))),
            tag: "7-online".into(),
            group: "evi-a".into(),
        };
        let xml = |a: &About| document("Five", "is online", "A Plugin", Some(a)).unwrap().GetXml().unwrap().to_string();
        let said = xml(&about);
        for part in [r#"activationType="protocol""#, r#"launch="discord://-/channels/@me/45""#, r#"src="file:///C:/a%20b/7-x.png""#, r#"hint-crop="circle""#, "<text>Five</text><text>is online</text>", r#"silent="true""#] {
            assert!(said.contains(part), "{part} in {said}");
        }
        assert!(!said.contains("A Plugin"), "it looks like Discord's own");
        about.face = None;
        assert!(!xml(&about).contains("<image"));
    }

    #[test]
    fn faces_are_discords_own() {
        assert_eq!(face(7, Some("a_1f")).0, "https://cdn.discordapp.com/avatars/7/a_1f.png?size=128");
        assert_eq!(face(7 << 22, None).0, "https://cdn.discordapp.com/embed/avatars/1.png");
        assert_eq!(face(7 << 22, Some("../x")), face(7 << 22, None), "a hash names no other file");
    }

    #[test]
    fn a_person_is_a_number() {
        for user in ["", "0", "x", "7/8", "+7", "007"] {
            assert!(!person("a", user, "online", "Five", "is online", false), "{user}");
        }
    }

    #[test]
    fn a_burst_is_each_plugins_own() {
        let (mut shown, start) = (Vec::new(), Instant::now());
        assert!((0..BURST).all(|_| within_limit(&mut shown, "a", BURST, start)));
        assert!(!within_limit(&mut shown, "a", BURST, start));
        assert!(within_limit(&mut shown, "b", BURST, start));
        assert!(within_limit(&mut shown, "a", BURST, start + BURST_WITHIN));
    }
}
