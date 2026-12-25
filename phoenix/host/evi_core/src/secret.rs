//! Plugins' secret settings (`Opt::text(..).secret()`, an API key): kept in settings.json only as
//! `{"dpapi":"<base64>"}`, encrypted with Windows' data protection for the signed-in Windows user
//! (DPAPI, CryptProtectData), so the file never holds them as text and another Windows account or
//! machine can't read them. Evi decrypts them only in memory, to hand a plugin its settings and to
//! know how many dots to show. Never logged.

use serde_json::{json, Map, Value};

#[repr(C)]
struct Blob {
    len: u32,
    data: *mut u8,
}

#[link(name = "crypt32")]
extern "system" {
    fn CryptProtectData(input: *const Blob, desc: *const u16, entropy: *const Blob, reserved: *const u8, prompt: *const u8, flags: u32, out: *mut Blob) -> i32;
    fn CryptUnprotectData(input: *const Blob, desc: *mut *mut u16, entropy: *const Blob, reserved: *const u8, prompt: *const u8, flags: u32, out: *mut Blob) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(mem: *mut u8) -> *mut u8;
}

/// No UI, ever (a prompt would block whichever thread asked)
const UI_FORBIDDEN: u32 = 0x1;
/// Mixed in, so a blob some other program protected for this user doesn't decrypt as Evi's
const ENTROPY: &[u8] = b"Evi for Phoenix plugin setting";

fn run(f: unsafe extern "system" fn(*const Blob, *const Blob, *mut Blob) -> i32, data: &[u8]) -> Option<Vec<u8>> {
    let input = Blob { len: data.len() as u32, data: data.as_ptr() as *mut u8 };
    let entropy = Blob { len: ENTROPY.len() as u32, data: ENTROPY.as_ptr() as *mut u8 };
    let mut out = Blob { len: 0, data: std::ptr::null_mut() };
    unsafe {
        if f(&input, &entropy, &mut out) == 0 || out.data.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(out.data, out.len as usize).to_vec();
        // Wiped before it's freed: it may be the secret itself
        std::ptr::write_bytes(out.data, 0, out.len as usize);
        LocalFree(out.data);
        Some(v)
    }
}

unsafe extern "system" fn protect_raw(i: *const Blob, e: *const Blob, o: *mut Blob) -> i32 {
    CryptProtectData(i, std::ptr::null(), e, std::ptr::null(), std::ptr::null(), UI_FORBIDDEN, o)
}
unsafe extern "system" fn unprotect_raw(i: *const Blob, e: *const Blob, o: *mut Blob) -> i32 {
    CryptUnprotectData(i, std::ptr::null_mut(), e, std::ptr::null(), std::ptr::null(), UI_FORBIDDEN, o)
}

/// What settings.json keeps for a secret value; None when Windows won't protect it (then it isn't
/// saved at all, rather than saved as text)
pub fn protect(plain: &str) -> Option<Value> {
    if plain.is_empty() {
        return Some(json!(""));
    }
    run(protect_raw, plain.as_bytes()).map(|b| json!({ "dpapi": b64(&b) }))
}

/// A secret value as text: a protected one decrypted, a plain string as it is (from before it was
/// secret); None when it can't be read (another Windows user's, or damaged)
pub fn reveal(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => {
            let b = unb64(o.get("dpapi")?.as_str()?)?;
            String::from_utf8(run(unprotect_raw, &b)?).ok()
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
    fn round_trip_and_never_plain() {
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
    fn base64() {
        for s in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar"] {
            assert_eq!(unb64(&b64(s)).unwrap(), s);
        }
        assert_eq!(b64(b"foobar"), "Zm9vYmFy");
        assert_eq!(b64(b"fo"), "Zm8=");
    }
}
