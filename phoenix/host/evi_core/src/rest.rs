//! evi.rest's API, asked as this install, and what goes with its answers: versions, checksums, dates.

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;

const DEFAULT_API: &str = "https://evi.rest/v1";

pub(crate) fn store_config() -> Value {
    std::fs::read_to_string(crate::data::dir().join("store.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null)
}

pub(crate) fn api_base() -> &'static str {
    static BASE: OnceLock<String> = OnceLock::new();
    BASE.get_or_init(|| {
        store_config()
            .get("apiUrl")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| s.starts_with("https://"))
            .unwrap_or_else(|| DEFAULT_API.into())
    })
}

/// This install's id (%APPDATA%\Evi\install-id): what evi.rest links to an account
pub(crate) fn install_id() -> Option<String> {
    let s = std::fs::read_to_string(crate::data::dir().join("install-id")).ok()?;
    let s = s.trim().to_string();
    (s.len() >= 32 && s.len() <= 40 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')).then_some(s)
}

pub(crate) fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).user_agent("Evi-Phoenix").build()
}

pub(crate) fn describe(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, r) => {
            let text = r.into_string().unwrap_or_default();
            serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(|s| s.chars().take(200).collect()))
                .unwrap_or_else(|| format!("The server answered {code}"))
        }
        ureq::Error::Transport(t) => t.to_string(),
    }
}

pub(crate) fn read_capped(r: ureq::Response, max: u64) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(r.into_reader(), max + 1), &mut out).map_err(|e| e.to_string())?;
    if out.len() as u64 > max {
        return Err(format!("It's larger than {} MB", max / 1024 / 1024));
    }
    Ok(out)
}

/// A request to evi.rest's API (`path` starts with /), sent as this install like Evi's main process
pub(crate) fn api_request(method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    let mut r = agent().request(method, &format!("{}{path}", api_base())).set("Accept", "application/json");
    if let Some(id) = install_id() {
        r = r.set("X-Evi-Install", &id);
    }
    let resp = match body {
        Some(b) => r.send_json(b),
        None => r.call(),
    }
    .map_err(describe)?;
    let bytes = read_capped(resp, 8 * 1024 * 1024)?;
    serde_json::from_slice(&bytes).map_err(|_| "The API answered without JSON".to_string())
}

/// A request to evi.rest's API with raw bytes as its body (a badge's icon), as this install
pub(crate) fn api_request_raw(method: &str, path: &str, body: &[u8], content_type: &str) -> Result<Value, String> {
    let mut r = agent().request(method, &format!("{}{path}", api_base())).set("Accept", "application/json").set("Content-Type", content_type);
    if let Some(id) = install_id() {
        r = r.set("X-Evi-Install", &id);
    }
    let resp = r.send_bytes(body).map_err(describe)?;
    let bytes = read_capped(resp, 8 * 1024 * 1024)?;
    serde_json::from_slice(&bytes).map_err(|_| "The API answered without JSON".to_string())
}

pub(crate) fn is_version(s: &str) -> bool {
    let (core, pre) = s.split_once('-').map_or((s, None), |(a, b)| (a, Some(b)));
    let parts: Vec<&str> = core.split('.').collect();
    !parts.is_empty()
        && parts.len() <= 4
        && parts.iter().all(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|c| c.is_ascii_digit()))
        && pre.map_or(true, |p| !p.is_empty() && p.len() <= 32 && p.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-'))
}

pub(crate) fn sha256(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

pub(crate) fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

pub(crate) const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// A day (year, month, day) as "Nov 14, 2026"
pub(crate) fn format_day(day: (i32, u32, u32)) -> String {
    format!("{} {}, {}", MONTHS[(day.1.clamp(1, 12) - 1) as usize], day.2, day.0)
}

/// "3 hours ago", "yesterday", "just now" (Intl.RelativeTimeFormat, numeric: auto)
pub(crate) fn time_ago(at: f64) -> String {
    let seconds = ((at - now_ms()) / 1000.0).round();
    for (unit, size) in [("day", 86400.0), ("hour", 3600.0), ("minute", 60.0)] {
        if seconds.abs() >= size {
            let n = (seconds / size).round() as i64;
            if unit == "day" && n == -1 {
                return "yesterday".into();
            }
            if unit == "day" && n == 1 {
                return "tomorrow".into();
            }
            let k = n.unsigned_abs();
            let u = if k == 1 { unit.to_string() } else { format!("{unit}s") };
            return if n < 0 { format!("{k} {u} ago") } else { format!("in {k} {u}") };
        }
    }
    "just now".into()
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}
