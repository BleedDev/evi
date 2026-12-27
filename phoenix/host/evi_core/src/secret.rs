//! Plugins' secret settings (`Opt::text(..).secret()`, an API key): kept in settings.json only as
//! `{"dpapi":"<base64>"}`, encrypted with Windows' data protection for the signed-in Windows user
//! (DPAPI, CryptProtectData), so the file never holds them as text and another Windows account or
//! machine can't read them. On Linux the key is in the user's keyring, else in a file of theirs
//! (sys/linux/secrets.rs). Evi decrypts them only in memory, to hand a plugin its settings and to
//! know how many dots to show. Never logged.

use serde_json::{json, Map, Value};

/// What settings.json keeps for a secret value; None when the system won't protect it (then it isn't
/// saved at all, rather than saved as text)
pub fn protect(plain: &str) -> Option<Value> {
    if plain.is_empty() {
        return Some(json!(""));
    }
    crate::sys::protect(plain.as_bytes()).map(|b| json!({ "dpapi": b64(&b) }))
}

/// A secret value as text: a protected one decrypted, a plain string as it is (from before it was
/// secret); None when it can't be read (another Windows user's, or damaged)
pub fn reveal(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => {
            let b = unb64(o.get("dpapi")?.as_str()?)?;
            String::from_utf8(crate::sys::unprotect(&b)?).ok()
        }
        _ => None,
    }
}

pub fn is_protected(v: &Value) -> bool {
    v.as_object().is_some_and(|o| o.len() == 1 && o.contains_key("dpapi"))
}

/// A plugin's settings as the plugin gets them: protected values decrypted (one that can't be read
/// is left out, so the plugin uses its default)
pub fn for_plugin(settings: &Map<String, Value>) -> Map<String, Value> {
    settings
        .iter()
        .filter_map(|(k, v)| if is_protected(v) { reveal(v).map(|s| (k.clone(), json!(s))) } else { Some((k.clone(), v.clone())) })
        .collect()
}

const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn b64(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= c.len() { ABC[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    s
}

pub(crate) fn unb64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut n, mut bits) = (0u32, 0);
    for ch in s.bytes().filter(|&c| c != b'=') {
        n = n << 6 | ABC.iter().position(|&a| a == ch)? as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((n >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn round_trip_and_never_plain() {
        // (on Linux the key is in a folder other tests move)
        let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let v = protect("sk-live-123456").unwrap();
        assert!(is_protected(&v));
        assert!(!v.to_string().contains("sk-live"), "settings.json never holds the text");
        assert_eq!(reveal(&v).as_deref(), Some("sk-live-123456"));
        // A value saved before the setting was secret still reads
        assert_eq!(reveal(&json!("old")).as_deref(), Some("old"));
        // Damaged: unreadable, so the plugin gets its default
        assert_eq!(reveal(&json!({"dpapi": "AAAA"})), None);
        let mut m = Map::new();
        m.insert("apiKey".into(), v);
        m.insert("broken".into(), json!({"dpapi": "AAAA"}));
        m.insert("on".into(), json!(true));
        let p = for_plugin(&m);
        assert_eq!(p["apiKey"], "sk-live-123456");
        assert!(!p.contains_key("broken"));
        assert_eq!(p["on"], true);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn nothing_is_kept_as_text() {
        assert_eq!(protect("sk-live-123456"), None);
    }

    #[test]
    fn base64() {
        for s in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar"] {
            assert_eq!(unb64(&b64(s)).unwrap(), s);
        }
        assert_eq!(b64(b"foobar"), "Zm9vYmFy");
        assert_eq!(b64(b"fo"), "Zm8=");
    }
}
