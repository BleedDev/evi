//! Keeps plugins' secret settings unreadable in settings.json. They're sealed (AES-256-GCM) with a key
//! of Evi's own that's in the user's keyring (the Secret Service: GNOME's, KDE's, KeePassXC). Where there's
//! no keyring, or it's locked, the key is a file only this user can read, away from the settings: that
//! keeps secrets out of a settings file that's shown or copied, not from someone who's in the account.
//!
//! Asking the keyring can take as long as the user takes to unlock it, and secrets are read while pages
//! are drawn. So a thread of its own asks, once, and only when there's a secret. What was sealed with
//! the keyring's key can't be read before it answers: the plugins get their settings again then.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};

use super::dbus::{Bus, Failed, Value};
use crate::log;

type Key = [u8; 32];

/// Mixed in, so what was sealed here for something else doesn't open as a plugin's setting
const USE: &[u8] = b"Evi for Phoenix plugin setting";
/// What a sealed value starts with: how it was made, then whose key
const MADE: u8 = 1;
const KEYRING: u8 = b'k';
const FILE: u8 = b'f';

/// A keyring that wants a confirmation has it here in time or not at all
const PATIENCE: Duration = Duration::from_secs(60);
/// How long a locked keyring is looked at again
const LOCKED_FOR: Duration = Duration::from_secs(60 * 60);

fn seal(key: &Key, whose: u8, plain: &[u8]) -> Option<Vec<u8>> {
    let mut nonce = [0; NONCE_LEN];
    SystemRandom::new().fill(&mut nonce).ok()?;
    let mut sealed = plain.to_vec();
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).ok()?);
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(USE), &mut sealed).ok()?;
    Some([&[MADE, whose][..], &nonce, &sealed].concat())
}

fn open(key: &Key, sealed: &[u8]) -> Option<Vec<u8>> {
    let nonce = Nonce::try_assume_unique_for_key(sealed.get(2..2 + NONCE_LEN)?).ok()?;
    let mut b = sealed.get(2 + NONCE_LEN..)?.to_vec();
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).ok()?);
    let n = key.open_in_place(nonce, Aad::from(USE), &mut b).ok()?.len();
    b.truncate(n);
    Some(b)
}

fn new_key() -> Option<Key> {
    let mut key = [0; 32];
    SystemRandom::new().fill(&mut key).ok()?;
    Some(key)
}

enum Ring {
    NotAsked,
    Asking,
    /// No keyring, or none that gives Evi a key now
    None,
    Key(Key),
}

struct Keys {
    ring: Ring,
    file: Option<Key>,
    /// The keyring was asked to keep a new key too
    made: bool,
    /// A plugin went without a secret meanwhile
    missed: bool,
}

static KEYS: Mutex<Keys> = Mutex::new(Keys { ring: Ring::NotAsked, file: None, made: false, missed: false });

fn keys() -> std::sync::MutexGuard<'static, Keys> {
    KEYS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Encrypts `plain` for this user
pub(crate) fn protect(plain: &[u8]) -> Option<Vec<u8>> {
    let mut k = keys();
    if let Ring::Key(key) = &k.ring {
        return seal(key, KEYRING, plain);
    }
    if !k.made && !matches!(k.ring, Ring::Asking) {
        k.made = true;
        ask(&mut k, true);
    }
    if k.file.is_none() {
        k.file = file_key(&super::evi_local()?, true);
    }
    seal(k.file.as_ref()?, FILE, plain)
}

pub(crate) fn unprotect(sealed: &[u8]) -> Option<Vec<u8>> {
    let mut k = keys();
    match sealed {
        [MADE, KEYRING, ..] => match &k.ring {
            Ring::Key(key) => open(key, sealed),
            ring => {
                let first = matches!(ring, Ring::NotAsked);
                k.missed = true;
                if first {
                    ask(&mut k, false);
                }
                None
            }
        },
        [MADE, FILE, ..] => {
            if k.file.is_none() {
                k.file = file_key(&super::evi_local()?, false);
            }
            open(k.file.as_ref()?, sealed)
        }
        _ => None,
    }
}

/// The key kept in a file of `dir`; a new one when there's none and `make`
fn file_key(dir: &Path, make: bool) -> Option<Key> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    let path = dir.join("secret.key");
    let read = || std::fs::read(&path).ok().and_then(|b| Key::try_from(b).ok());
    if let Some(key) = read() {
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        return Some(key);
    }
    if !make {
        return None;
    }
    let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
    let key = new_key()?;
    let new = dir.join(format!(".secret.key.{}", std::process::id()));
    let _ = std::fs::remove_file(&new);
    let written = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new).and_then(|mut f| {
        f.write_all(&key)?;
        f.sync_all()
    });
    // (a half written one is replaced, one another Evi just made isn't)
    if std::fs::metadata(&path).is_ok_and(|m| m.len() != 32) {
        let _ = std::fs::remove_file(&path);
    }
    let kept = written.and_then(|()| std::fs::hard_link(&new, &path).or_else(|e| if path.exists() { Err(e) } else { std::fs::rename(&new, &path) }));
    let _ = std::fs::remove_file(&new);
    match kept {
        Ok(()) => Some(key),
        Err(e) => read().or_else(|| {
            log(&format!("secrets: no key for plugins' secret settings: {e}"));
            None
        }),
    }
}

#[derive(Debug, PartialEq)]
enum Found {
    Key(Key),
    Locked,
    None(String),
}

/// Has a thread ask the keyring for Evi's key (`make`: or keep a new one)
fn ask(k: &mut Keys, make: bool) {
    k.ring = Ring::Asking;
    let spawned = std::thread::Builder::new().name("evi keyring".into()).spawn(move || {
        let start = Instant::now();
        let mut told = false;
        let found = loop {
            match Bus::session(PATIENCE).map(|mut bus| look(&mut bus, make)) {
                Ok(Found::Locked) if start.elapsed() < LOCKED_FOR => {
                    if !std::mem::replace(&mut told, true) {
                        log("secrets: the keyring is locked; plugins get their secret settings once it's open");
                    }
                    std::thread::sleep(Duration::from_secs(if start.elapsed().as_secs() < 120 { 3 } else { 20 }));
                }
                Ok(found) => break found,
                Err(e) => break Found::None(why(e)),
            }
        };
        let again = {
            let mut k = keys();
            k.ring = match found {
                Found::Key(key) => {
                    log("secrets: the key is in the keyring");
                    Ring::Key(key)
                }
                Found::Locked => Ring::None,
                Found::None(why) => {
                    log(&format!("secrets: no key in a keyring: {why}"));
                    Ring::None
                }
            };
            matches!(k.ring, Ring::Key(_)) && std::mem::take(&mut k.missed)
        };
        if again {
            crate::plugins::resync();
        }
    });
    if spawned.is_err() {
        k.ring = Ring::None;
    }
}

fn why(e: Failed) -> String {
    match e {
        Failed::Said(s) | Failed::Lost(s) => s,
    }
}

const SERVICE: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
/// What Evi's key is found by in the keyring
const ABOUT: [(&str, &str); 2] = [("xdg:schema", "rest.evi.Phoenix"), ("use", "plugin settings")];

/// Evi's key in the keyring. Never makes the keyring ask for its password: that's for the programs the
/// user started
fn look(bus: &mut Bus, make: bool) -> Found {
    let found = (|| -> Result<Found, Failed> {
        let mut call = |path: &str, interface: &str, member: &str, args| bus.call(SERVICE, path, &format!("org.freedesktop.{interface}"), member, args, PATIENCE);
        let none = |why: &str| Ok(Found::None(why.into()));
        // As it is over the bus: that's a socket only this user is let into
        let session = call(ROOT, "Secret.Service", "OpenSession", vec![Value::str("plain"), Value::Variant(Box::new(Value::str("")))])?;
        let Some(session) = session.get(1).and_then(Value::text).map(String::from) else { return none("it answered something else") };
        let items = call(ROOT, "Secret.Service", "SearchItems", vec![Value::strings(&ABOUT)])?;
        let first = |i: usize| items.get(i).and_then(|v| v.items().first()).and_then(Value::text).map(String::from);
        if let Some(item) = first(0) {
            let secret = call(&item, "Secret.Item", "GetSecret", vec![Value::path(&session)])?;
            if let Some(key) = secret.first().and_then(|s| s.items().get(2)).and_then(Value::raw).and_then(|b| unhex(&b)) {
                return Ok(Found::Key(key));
            }
            if !make {
                return none("the one in it is damaged");
            }
        } else if first(1).is_some() {
            return Ok(Found::Locked);
        }
        if !make {
            return none("Evi's isn't in it");
        }
        let to = call(ROOT, "Secret.Service", "ReadAlias", vec![Value::str("default")])?;
        let Some(to) = to.first().and_then(Value::text).filter(|p| *p != "/") else { return none("there's none to put it in") };
        let locked = call(to, "DBus.Properties", "Get", vec![Value::str("org.freedesktop.Secret.Collection"), Value::str("Locked")])?;
        if locked.first().and_then(Value::yes) != Some(false) {
            return none("it's locked");
        }
        let Some(key) = new_key() else { return none("no random numbers") };
        let about = Value::options(vec![
            ("org.freedesktop.Secret.Item.Label", Value::str("Evi: plugins' secret settings")),
            ("org.freedesktop.Secret.Item.Attributes", Value::strings(&ABOUT)),
        ]);
        let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
        let secret = Value::Struct(vec![Value::path(&session), Value::bytes(&[]), Value::bytes(hex.as_bytes()), Value::str("text/plain")]);
        let made = call(to, "Secret.Collection", "CreateItem", vec![about, secret, Value::Bool(true)])?;
        // ("/" for the item: it wants to ask the user first)
        if made.first().and_then(Value::text).is_none_or(|p| p == "/") {
            return none("it didn't take a new one");
        }
        Ok(Found::Key(key))
    })();
    found.unwrap_or_else(|e| Found::None(why(e)))
}

fn unhex(b: &[u8]) -> Option<Key> {
    if b.len() != 64 {
        return None;
    }
    let digits: Vec<u8> = b.iter().map(|&c| (c as char).to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
    Key::try_from(digits.chunks_exact(2).map(|c| c[0] << 4 | c[1]).collect::<Vec<_>>()).ok()
}

#[cfg(test)]
mod tests {
    use super::super::dbus::service::Private;
    use super::*;
    use std::sync::Arc;

    #[test]
    fn only_the_same_key_opens() {
        let (a, b) = (new_key().unwrap(), new_key().unwrap());
        let sealed = seal(&a, FILE, b"sk-live-123456").unwrap();
        assert_ne!(sealed, seal(&a, FILE, b"sk-live-123456").unwrap());
        assert_eq!(open(&a, &sealed).unwrap(), b"sk-live-123456");
        assert_eq!(open(&b, &sealed), None);
        assert_eq!(open(&a, &seal(&a, FILE, b"").unwrap()).unwrap(), b"");
        for n in 0..sealed.len() {
            assert!(open(&a, &sealed[..n]).is_none());
            assert!(unprotect(&sealed[..n]).is_none());
        }
        for n in 2..sealed.len() {
            let mut bad = sealed.clone();
            bad[n] ^= 1;
            assert!(open(&a, &bad).is_none());
        }
        assert_eq!(unhex(&[b'0'; 63]), None);
        assert_eq!(unhex(b"zz"), None);
    }

    #[test]
    fn the_file_is_this_users_and_stays() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("evi-key-test-{}", std::process::id()));
        assert_eq!(file_key(&dir, false), None);
        let key = file_key(&dir, true).unwrap();
        assert_eq!(std::fs::metadata(dir.join("secret.key")).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!((file_key(&dir, false), file_key(&dir, true)), (Some(key), Some(key)));
        // Half written: a new one
        std::fs::write(dir.join("secret.key"), b"short").unwrap();
        assert_eq!(file_key(&dir, false), None);
        let new = file_key(&dir, true).unwrap();
        assert_eq!(file_key(&dir, true), Some(new));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
        // Nowhere to keep it
        std::fs::write(&dir, b"").unwrap();
        assert_eq!(file_key(&dir, true), None);
        std::fs::remove_file(&dir).unwrap();
    }

    /// A keyring as the specification has it: locked or not, with what it was given
    fn keyring(private: &Private, locked: bool, kept: Arc<Mutex<Option<Vec<u8>>>>) {
        private.serve(SERVICE, move |m| {
            let kept = &mut *kept.lock().unwrap();
            let none = || Value::Array("o".into(), vec![]);
            let answer = match (&*m.member, &*m.path) {
                ("OpenSession", ROOT) if m.body[0].text() == Some("plain") => vec![Value::Variant(Box::new(Value::str(""))), Value::path("/s/1")],
                ("SearchItems", ROOT) => {
                    assert_eq!(m.body[0].get("xdg:schema").and_then(Value::text), Some("rest.evi.Phoenix"));
                    let item = if kept.is_some() { Value::Array("o".into(), vec![Value::path("/c/1/1")]) } else { none() };
                    if locked { vec![none(), item] } else { vec![item, none()] }
                }
                ("ReadAlias", ROOT) => vec![Value::path("/c/1")],
                ("Get", "/c/1") => vec![Value::Variant(Box::new(Value::Bool(locked)))],
                ("CreateItem", "/c/1") if !locked => {
                    *kept = m.body[1].items()[2].raw();
                    vec![Value::path("/c/1/1"), Value::path("/")]
                }
                ("GetSecret", "/c/1/1") if !locked => {
                    assert_eq!(m.body[0].text(), Some("/s/1"));
                    vec![Value::Struct(vec![Value::path("/s/1"), Value::bytes(&[]), Value::bytes(kept.as_ref().unwrap()), Value::str("text/plain")])]
                }
                _ => return (Err("org.freedesktop.Secret.Error.IsLocked".into()), vec![]),
            };
            (Ok(answer), vec![])
        });
    }

    #[test]
    fn a_keyring_keeps_the_key() {
        let Some(private) = Private::new() else { return eprintln!("no dbus-daemon here") };
        // None on this bus
        assert!(matches!(look(&mut private.join(), true), Found::None(_)));
        let kept = Arc::new(Mutex::new(None));
        keyring(&private, false, kept.clone());
        let mut bus = private.join();
        assert!(matches!(look(&mut bus, false), Found::None(_)));
        let Found::Key(key) = look(&mut bus, true) else { panic!() };
        assert_eq!(kept.lock().unwrap().as_ref().unwrap().len(), 64);
        assert_eq!(look(&mut private.join(), false), Found::Key(key));
        *kept.lock().unwrap() = Some(b"not a key".to_vec());
        assert!(matches!(look(&mut bus, false), Found::None(_)));
    }

    #[test]
    fn a_locked_keyring_is_waited_for_or_left() {
        let Some(private) = Private::new() else { return eprintln!("no dbus-daemon here") };
        let kept = Arc::new(Mutex::new(None));
        keyring(&private, true, kept.clone());
        assert!(matches!(look(&mut private.join(), true), Found::None(_)));
        *kept.lock().unwrap() = Some(b"00".repeat(32));
        assert_eq!(look(&mut private.join(), true), Found::Locked);
    }

    /// With a real keyring: EVI_TEST_BUS is the address of a bus of its own that has one, open
    #[test]
    #[ignore = "set EVI_TEST_BUS to the address of a bus with an open keyring"]
    fn a_real_keyring_keeps_the_key() {
        let bus = || Bus::at(&std::env::var("EVI_TEST_BUS").unwrap(), PATIENCE).unwrap();
        let Found::Key(key) = look(&mut bus(), true) else { panic!("{:?}", look(&mut bus(), true)) };
        assert_eq!(look(&mut bus(), false), Found::Key(key));
        assert_eq!(look(&mut bus(), true), Found::Key(key));
    }
}
