//! Portable outbound gateway `IDENTIFY` (`op: 2`) frame serializer hook.
//!
//! Phoenix serializes outbound gateway `IDENTIFY` payloads as uncompressed UTF-8 JSON via one
//! monomorphized function (`serialize_identify_frame`, RVA `0xf178920` on 2.0.101989) whose sole
//! caller (`build_identify_action`, `0xf1c7ed0`) immediately inspects the returned JSON buffer for
//! `,"d":` and queues it as a WebSocket Text frame. Discovered dynamically through `scans.rs` so
//! it survives Phoenix updates without hardcoded RVAs. On Linux (phoenix/views.rs) it takes, gives back
//! and lays out the same.
use crate::scan::Image;
#[cfg(windows)]
use retour::GenericDetour;
use serde_json::Value;
#[cfg(windows)]
use std::collections::HashSet;
use std::{
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
};

#[cfg(windows)]
use super::menu as memory;
#[cfg(target_os = "linux")]
use crate::phoenix::memory;

/// Return slot of `serialize_identify_frame(out, op, payload) -> out`:
/// Rust `Vec<u8>` (`cap`, `ptr`, `len`) plus the 1-byte opcode class (`2` for `IDENTIFY`, `0xff` on error).
#[repr(C)]
struct OutboundFrame {
    cap: usize,
    ptr: *mut u8,
    len: usize,
    op_class: u8,
    _pad: [u8; 7],
}

type SerializeIdentifyFn =
    unsafe extern "C" fn(*mut OutboundFrame, u8, *const c_void) -> *mut OutboundFrame;
#[cfg(windows)]
type DeallocFn = unsafe extern "C" fn(*mut u8, usize, usize);

#[cfg(windows)]
static HOOK: OnceLock<GenericDetour<SerializeIdentifyFn>> = OnceLock::new();
#[cfg(target_os = "linux")]
static HOOK: OnceLock<SerializeIdentifyFn> = OnceLock::new();
#[cfg(windows)]
static DEALLOC: OnceLock<DeallocFn> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire)
}

#[cfg(windows)]
fn unique_callers(img: &Image, callee: usize) -> Vec<usize> {
    let mut out: Vec<usize> = img
        .find_calls(callee)
        .into_iter()
        .filter_map(|site| img.function_start(site))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    out.sort_unstable();
    out
}

#[cfg(windows)]
fn scan_serialize_identify(img: &Image) -> Result<usize, String> {
    let qos_fns = img.fns_referencing(b"qos_token");
    if qos_fns.is_empty() {
        return Err("IDENTIFY serializer anchor \"qos_token\" not found".into());
    }
    let d_fns = img.fns_referencing(b",\"d\":");
    if d_fns.is_empty() {
        return Err("IDENTIFY builder anchor \",\\\"d\\\":\" not found".into());
    }

    let mut matches = Vec::new();
    for payload_ser in qos_fns {
        let env_callers = unique_callers(img, payload_ser);
        let [env_ser] = env_callers.as_slice() else { continue };
        let frame_callers = unique_callers(img, *env_ser);
        let [frame_ser] = frame_callers.as_slice() else { continue };
        let builders = unique_callers(img, *frame_ser);
        if matches!(builders.as_slice(), [builder] if d_fns.contains(builder)) {
            matches.push(*frame_ser);
        }
    }
    matches.sort_unstable();
    matches.dedup();
    match matches.as_slice() {
        [one] => Ok(*one),
        [] => Err("gateway IDENTIFY frame serializer not found".into()),
        many => Err(format!("gateway IDENTIFY frame serializer ambiguous ({} candidates)", many.len())),
    }
}

/// Extracts Phoenix's `__rust_dealloc(ptr, size, align)` from `mov r8d, 1; call rel32` inside `func`.
#[cfg(windows)]
unsafe fn find_dealloc_in(img: &Image, func: usize) -> Option<usize> {
    const PATTERN: [u8; 7] = [0x41, 0xb8, 0x01, 0x00, 0x00, 0x00, 0xe8];
    let (start, end) = img.function_bounds(func)?;
    let (ts, tn) = img.text;
    if start < ts || end > ts + tn || end.saturating_sub(start) < PATTERN.len() + 4 {
        return None;
    }
    let body = std::slice::from_raw_parts(start as *const u8, end - start);
    let mut found = Vec::new();
    for i in 0..=body.len().saturating_sub(PATTERN.len() + 4) {
        if body[i..i + PATTERN.len()] == PATTERN {
            let target = img.rel32_target(start + i + PATTERN.len());
            if target >= ts && target < ts + tn {
                found.push(target);
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    match found.as_slice() {
        [one] => Some(*one),
        _ => None,
    }
}

#[cfg(windows)]
pub(crate) fn find(img: &Image) -> Result<(usize, Option<usize>), String> {
    let mut err = String::new();
    let found = img.memo_found(
        "identify:serialize1",
        |f| img.function_start(f) == Some(f),
        || match scan_serialize_identify(img) {
            Ok(f) => vec![f],
            Err(e) => {
                err = e;
                Vec::new()
            }
        },
    );
    let [func] = found.as_slice() else {
        return Err(if err.is_empty() {
            "gateway IDENTIFY frame serializer not found".into()
        } else {
            err
        });
    };
    let dealloc = unsafe { find_dealloc_in(img, *func) };
    Ok((*func, dealloc))
}

#[cfg(windows)]
pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let (func_addr, dealloc_addr) = find(img)?;
    if let Some(d) = dealloc_addr {
        let _ = DEALLOC.set(std::mem::transmute::<usize, DeallocFn>(d));
    }
    let target = std::mem::transmute::<usize, SerializeIdentifyFn>(func_addr);
    crate::hook::install(&HOOK, target, serialize_identify_hook as SerializeIdentifyFn).map_err(|e| format!("identify {e}"))?;
    READY.store(true, Ordering::Release);
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    put_in(img, crate::phoenix::views::identify(img)?)
}

#[cfg(target_os = "linux")]
unsafe fn put_in(img: &Image, f: usize) -> Result<(), String> {
    crate::hook::install(&HOOK, img, f, serialize_identify_hook as SerializeIdentifyFn).map_err(|e| format!("identify {e}"))?;
    READY.store(true, Ordering::Release);
    Ok(())
}

/// What gives a buffer of Phoenix's back (where it is, its size). Nothing may take a buffer's place
/// while that isn't known
#[cfg(windows)]
unsafe fn frees() -> Option<impl Fn(*mut u8, usize)> {
    let dealloc = *DEALLOC.get()?;
    Some(move |p, cap| dealloc(p, cap, 1))
}
#[cfg(target_os = "linux")]
unsafe fn frees() -> Option<impl Fn(*mut u8, usize)> {
    memory::available().then_some(|p, cap| memory::release(p, cap, 1))
}

fn skip_ws(raw: &[u8], mut i: usize) -> usize {
    while i < raw.len() && matches!(raw[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

fn scan_string(raw: &[u8], start: usize) -> Option<usize> {
    if raw.get(start).copied() != Some(b'"') {
        return None;
    }
    let mut i = start + 1;
    while i < raw.len() {
        match raw[i] {
            b'"' => return Some(i + 1),
            b'\\' => {
                i += 2;
                if i > raw.len() {
                    return None;
                }
            }
            0x00..=0x1f => return None,
            _ => i += 1,
        }
    }
    None
}

fn scan_value(raw: &[u8], start: usize, depth: usize) -> Option<usize> {
    if depth > 32 {
        return None;
    }
    let i = skip_ws(raw, start);
    let b = *raw.get(i)?;
    match b {
        b'"' => scan_string(raw, i),
        b'{' => {
            let mut pos = skip_ws(raw, i + 1);
            if raw.get(pos).copied() == Some(b'}') {
                return Some(pos + 1);
            }
            loop {
                pos = scan_string(raw, pos)?;
                pos = skip_ws(raw, pos);
                if raw.get(pos).copied() != Some(b':') {
                    return None;
                }
                pos = scan_value(raw, pos + 1, depth + 1)?;
                pos = skip_ws(raw, pos);
                match raw.get(pos).copied() {
                    Some(b',') => pos = skip_ws(raw, pos + 1),
                    Some(b'}') => return Some(pos + 1),
                    _ => return None,
                }
            }
        }
        b'[' => {
            let mut pos = skip_ws(raw, i + 1);
            if raw.get(pos).copied() == Some(b']') {
                return Some(pos + 1);
            }
            loop {
                pos = scan_value(raw, pos, depth + 1)?;
                pos = skip_ws(raw, pos);
                match raw.get(pos).copied() {
                    Some(b',') => pos = skip_ws(raw, pos + 1),
                    Some(b']') => return Some(pos + 1),
                    _ => return None,
                }
            }
        }
        b't' if raw[i..].starts_with(b"true") => Some(i + 4),
        b'f' if raw[i..].starts_with(b"false") => Some(i + 5),
        b'n' if raw[i..].starts_with(b"null") => Some(i + 4),
        b'-' | b'0'..=b'9' => {
            let mut pos = i;
            while pos < raw.len()
                && matches!(raw[pos], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
            {
                pos += 1;
            }
            Some(pos)
        }
        _ => None,
    }
}

/// Scans direct key/value byte spans of a JSON object starting at `obj_start` (`{`).
/// Returns `((key_decoded, val_start, val_end), ...)` and the object's closing `}` index.
fn scan_object_fields(raw: &[u8], obj_start: usize) -> Option<(Vec<(String, usize, usize)>, usize)> {
    let start = skip_ws(raw, obj_start);
    if raw.get(start).copied() != Some(b'{') {
        return None;
    }
    let mut fields = Vec::new();
    let mut pos = skip_ws(raw, start + 1);
    if raw.get(pos).copied() == Some(b'}') {
        return Some((fields, pos));
    }
    loop {
        let key_end = scan_string(raw, pos)?;
        let key: String = serde_json::from_slice(&raw[pos..key_end]).ok()?;
        pos = skip_ws(raw, key_end);
        if raw.get(pos).copied() != Some(b':') {
            return None;
        }
        let val_start = skip_ws(raw, pos + 1);
        let val_end = scan_value(raw, val_start, 0)?;
        fields.push((key, val_start, val_end));
        pos = skip_ws(raw, val_end);
        match raw.get(pos).copied() {
            Some(b',') => pos = skip_ws(raw, pos + 1),
            Some(b'}') => return Some((fields, pos)),
            _ => return None,
        }
    }
}

/// Surgically rewrites `d.properties.{browser, os, device}` on an outbound `op: 2` (`IDENTIFY`)
/// JSON payload in-place without re-serializing or reordering any other keys or bytes.
/// Returns `None` when nothing should change or the payload is not a valid `IDENTIFY` object.
pub(crate) fn rewrite_identify_json(
    raw: &[u8],
    browser: Option<&str>,
    os: Option<&str>,
    device: Option<&str>,
) -> Option<Vec<u8>> {
    if browser.is_none() && os.is_none() && device.is_none() {
        return None;
    }
    let (top_fields, _) = scan_object_fields(raw, 0)?;
    let (_, op_start, op_end) = top_fields.iter().find(|(k, _, _)| k == "op")?;
    if raw[*op_start..*op_end].trim_ascii() != b"2" {
        return None;
    }
    let (_, d_start, _) = top_fields.iter().find(|(k, _, _)| k == "d")?;
    let (d_fields, _) = scan_object_fields(raw, *d_start)?;
    let (_, props_start, _) = d_fields.iter().find(|(k, _, _)| k == "properties")?;
    let (props_fields, props_close) = scan_object_fields(raw, *props_start)?;

    let mut edits: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    let mut inserts: Vec<(&str, Vec<u8>)> = Vec::new();
    for (key, replacement) in [("browser", browser), ("os", os), ("device", device)] {
        let Some(val) = replacement else { continue };
        let encoded = serde_json::to_vec(val).ok()?;
        if let Some((_, v_start, v_end)) = props_fields.iter().find(|(k, _, _)| k == key) {
            let existing: Option<String> = serde_json::from_slice(&raw[*v_start..*v_end]).ok();
            if existing.as_deref() != Some(val) {
                edits.push((*v_start, *v_end, encoded));
            }
        } else {
            inserts.push((key, encoded));
        }
    }
    if edits.is_empty() && inserts.is_empty() {
        return None;
    }
    if !inserts.is_empty() {
        let mut suffix = Vec::new();
        let mut need_comma = !props_fields.is_empty();
        for (key, encoded) in inserts {
            if need_comma {
                suffix.push(b',');
            }
            serde_json::to_writer(&mut suffix, key).ok()?;
            suffix.push(b':');
            suffix.extend_from_slice(&encoded);
            need_comma = true;
        }
        edits.push((props_close, props_close, suffix));
    }
    edits.sort_by_key(|(start, _, _)| *start);

    let mut out = Vec::with_capacity(raw.len() + 48);
    let mut cursor = 0;
    for (start, end, replacement) in edits {
        if start < cursor || end < start || end > raw.len() {
            return None;
        }
        out.extend_from_slice(&raw[cursor..start]);
        out.extend_from_slice(&replacement);
        cursor = end;
    }
    out.extend_from_slice(&raw[cursor..]);

    // Sanity-check that the spliced frame is valid JSON with op == 2.
    let parsed: Value = serde_json::from_slice(&out).ok()?;
    if parsed.get("op").and_then(Value::as_u64) != Some(2) {
        return None;
    }
    Some(out)
}

unsafe fn apply_rewrite(frame: &mut OutboundFrame) {
    if frame.op_class != 2
        || frame.ptr.is_null()
        || frame.cap == 0
        || frame.len == 0
        || frame.len > frame.cap
        || frame.cap > isize::MAX as usize
    {
        return;
    }
    let Some((browser, os, device)) = crate::plugins::services::identify_properties() else {
        return;
    };
    let slice = std::slice::from_raw_parts(frame.ptr, frame.len);
    let Some(rewritten) =
        rewrite_identify_json(slice, browser.as_deref(), os.as_deref(), device.as_deref())
    else {
        return;
    };
    if rewritten.len() <= frame.cap {
        ptr::copy_nonoverlapping(rewritten.as_ptr(), frame.ptr, rewritten.len());
        let old_len = frame.len;
        frame.len = rewritten.len();
        crate::log(&format!(
            "identify: rewrote IDENTIFY browser={:?} ({old_len} -> {} bytes, in_place=true)",
            browser,
            rewritten.len()
        ));
        return;
    }
    // Only grow when both Phoenix's allocator and verified __rust_dealloc are available.
    if !memory::available() {
        return;
    }
    let Some(free) = frees() else {
        return;
    };
    let new_ptr = memory::allocate_aligned(rewritten.len(), 1);
    if new_ptr.is_null() {
        return;
    }
    ptr::copy_nonoverlapping(rewritten.as_ptr(), new_ptr, rewritten.len());
    let (old_ptr, old_cap, old_len) = (frame.ptr, frame.cap, frame.len);
    frame.cap = rewritten.len();
    frame.ptr = new_ptr;
    frame.len = rewritten.len();
    free(old_ptr, old_cap);
    crate::log(&format!(
        "identify: rewrote IDENTIFY browser={:?} ({old_len} -> {} bytes, in_place=false)",
        browser,
        rewritten.len()
    ));
}

unsafe extern "C" fn serialize_identify_hook(
    out: *mut OutboundFrame,
    op: u8,
    payload: *const c_void,
) -> *mut OutboundFrame {
    let Some(orig) = HOOK.get() else { return out };
    #[cfg(windows)]
    let res = orig.call(out, op, payload);
    #[cfg(target_os = "linux")]
    let res = orig(out, op, payload);
    if op == 2 && !res.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| apply_rewrite(&mut *res)));
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// From a plugin to the frame Phoenix sends, its function called through a pointer
    #[cfg(target_os = "linux")]
    #[test]
    fn what_a_plugin_says_is_what_discord_hears() {
        use crate::plugins::{services::exchange, tests::with_plugin};
        use evi_plugin::extensions::{Answer, Call, Resource};

        /// `payload`: the text, and how much more room its buffer has
        #[inline(never)]
        unsafe extern "C" fn phoenix(out: *mut OutboundFrame, op: u8, payload: *const c_void) -> *mut OutboundFrame {
            let (text, more) = *payload.cast::<(&str, usize)>();
            let to = memory::allocate_aligned(text.len() + more, 1);
            to.copy_from_nonoverlapping(text.as_ptr(), text.len());
            out.write(OutboundFrame { cap: text.len() + more, ptr: to, len: text.len(), op_class: op, _pad: [0; 7] });
            out
        }
        static THROUGH: [SerializeIdentifyFn; 1] = [phoenix];
        struct Quiet;
        impl evi_plugin::Plugin for Quiet {
            fn new(_: evi_plugin::Evi) -> Self { Self }
        }
        fn frame(op: u8, browser: &str, more: usize) -> String {
            let text = format!(r#"{{"op":{op},"d":{{"token":"t","properties":{{"os":"Linux","browser":"{browser}"}}}}}}"#);
            let payload = (text.as_str(), more);
            unsafe {
                let mut out = std::mem::MaybeUninit::<OutboundFrame>::uninit();
                let through = std::ptr::read_volatile(&THROUGH[0]);
                assert_eq!(through(out.as_mut_ptr(), op, (&raw const payload).cast()), out.as_mut_ptr());
                let out = out.assume_init();
                assert_eq!(out.op_class, op);
                let said = String::from_utf8(std::slice::from_raw_parts(out.ptr, out.len).to_vec()).unwrap();
                memory::release(out.ptr, out.cap, 1);
                said
            }
        }

        let _env = crate::data::TEST_APPDATA.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("evi-identify-test-{}", std::process::id()));
        std::env::set_var(crate::sys::EVI_LOCAL_VAR, &root);
        memory::for_tests();
        unsafe { put_in(&Image::current().unwrap(), std::ptr::read_volatile(&THROUGH[0]) as usize) }.unwrap();
        assert!(frame(2, "Discord Client", 0).contains(r#""browser":"Discord Client""#), "no plugin");
        unsafe {
            with_plugin::<Quiet>("identify-test", "", |ctx| {
                let says = |browser: &str| {
                    let call = Call::Register { tag: 1, resource: Resource::IdentifyProperties { browser: Some(browser.into()), os: None, device: None } };
                    let Answer::Registered(id) = serde_json::from_str(&exchange(ctx, &serde_json::to_string(&call).unwrap())).unwrap() else { panic!() };
                    id
                };
                // Shorter, longer with room for it, longer than its buffer
                for (browser, more) in [("Discord iOS", 0), ("Discord Embedded", 64), ("Discord Embedded", 0)] {
                    let id = says(browser);
                    assert_eq!(frame(2, "Discord Client", more), format!(r#"{{"op":2,"d":{{"token":"t","properties":{{"os":"Linux","browser":"{browser}"}}}}}}"#));
                    assert!(frame(6, "Discord Client", more).contains("Discord Client"), "another kind of message");
                    exchange(ctx, &serde_json::to_string(&Call::Release(id)).unwrap());
                }
            });
        }
        assert!(frame(2, "Discord Client", 0).contains("Discord Client"), "stopped");
        READY.store(false, Ordering::Release);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rewrites_selected_identify_properties_and_preserves_other_fields() {
        let raw = br#"{"op":2,"d":{"token":"secret-token","capabilities":30717,"properties":{"os":"Windows","browser":"Discord Client","device":"","release_channel":"stable","client_build_number":101989},"presence":{"status":"online","since":0,"activities":[],"afk":false},"compress":false,"client_state":{"guild_versions":{}},"qos_token":"qt"}}"#;

        let out = rewrite_identify_json(raw, Some("Discord iOS"), None, None).unwrap();
        assert!(out.starts_with(br#"{"op":2,"d":{"#), "envelope must keep op before d: {}", String::from_utf8_lossy(&out));
        assert!(out.ends_with(b"}}"), "envelope must end with d object + closing brace: {}", String::from_utf8_lossy(&out));
        let parsed: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(parsed["op"], 2);
        assert_eq!(parsed["d"]["token"], "secret-token");
        assert_eq!(parsed["d"]["capabilities"], 30717);
        assert_eq!(parsed["d"]["compress"], false);
        assert_eq!(parsed["d"]["qos_token"], "qt");
        assert_eq!(parsed["d"]["presence"]["status"], "online");
        assert_eq!(parsed["d"]["client_state"], json!({ "guild_versions": {} }));
        assert_eq!(parsed["d"]["properties"]["browser"], "Discord iOS");
        assert_eq!(parsed["d"]["properties"]["os"], "Windows");
        assert_eq!(parsed["d"]["properties"]["device"], "");
        assert_eq!(parsed["d"]["properties"]["client_build_number"], 101989);

        let all = rewrite_identify_json(
            raw,
            Some("Discord Embedded"),
            Some("PlayStation"),
            Some("PS5"),
        )
        .unwrap();
        assert!(all.starts_with(br#"{"op":2,"d":{"#));
        assert!(all.ends_with(b"}}"));
        let parsed_all: Value = serde_json::from_slice(&all).unwrap();
        assert_eq!(parsed_all["d"]["properties"]["browser"], "Discord Embedded");
        assert_eq!(parsed_all["d"]["properties"]["os"], "PlayStation");
        assert_eq!(parsed_all["d"]["properties"]["device"], "PS5");
        assert_eq!(parsed_all["d"]["properties"]["release_channel"], "stable");

        // Extra top-level keys stay between "op" and "d", preserving `,"d":{...}}`.
        let extra = br#"{"op":2,"x":1,"d":{"properties":{"browser":"Discord Client"}}}"#;
        let extra_out = rewrite_identify_json(extra, Some("Discord VR"), None, None).unwrap();
        assert_eq!(
            extra_out,
            br#"{"op":2,"x":1,"d":{"properties":{"browser":"Discord VR"}}}"#
        );

        // No-op when values already match or all overrides are None.
        assert!(rewrite_identify_json(raw, Some("Discord Client"), None, None).is_none());
        assert!(rewrite_identify_json(raw, None, None, None).is_none());
    }

    #[test]
    fn preserves_exact_phoenix_key_order_and_bytes() {
        // Non-alphabetical Phoenix IdentifyPayload struct order:
        // token -> capabilities -> properties (os, browser, device, release_channel) -> presence -> compress -> client_state -> qos_token.
        let phoenix_raw = br#"{"op":2,"d":{"token":"tok\"123","capabilities":30717,"properties":{"os":"Windows","browser":"Discord Client","device":"","release_channel":"stable"},"presence":{"status":"online","since":0,"activities":[],"afk":false},"compress":false,"client_state":{"guild_versions":{}},"qos_token":"qt"}}"#;
        let out = rewrite_identify_json(phoenix_raw, Some("Discord iOS"), None, None).unwrap();
        let expected = br#"{"op":2,"d":{"token":"tok\"123","capabilities":30717,"properties":{"os":"Windows","browser":"Discord iOS","device":"","release_channel":"stable"},"presence":{"status":"online","since":0,"activities":[],"afk":false},"compress":false,"client_state":{"guild_versions":{}},"qos_token":"qt"}}"#;
        assert_eq!(
            String::from_utf8_lossy(&out),
            String::from_utf8_lossy(expected),
            "only the browser string literal bytes should change"
        );

        // Missing keys are appended inside properties without reordering existing keys.
        let minimal = br#"{"op":2,"d":{"token":"t","properties":{"os":"Windows"}}}"#;
        let inserted = rewrite_identify_json(minimal, Some("Discord Android"), None, None).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&inserted),
            r#"{"op":2,"d":{"token":"t","properties":{"os":"Windows","browser":"Discord Android"}}}"#
        );
    }

    #[test]
    fn ignores_non_identify_and_malformed_payloads() {
        let heartbeat = br#"{"op":1,"d":42}"#;
        assert!(rewrite_identify_json(heartbeat, Some("Discord iOS"), None, None).is_none());

        let resume = br#"{"op":6,"d":{"token":"t","session_id":"s","seq":1,"properties":{"browser":"Discord Client"}}}"#;
        assert!(rewrite_identify_json(resume, Some("Discord iOS"), None, None).is_none());

        let missing_props = br#"{"op":2,"d":{"token":"t"}}"#;
        assert!(rewrite_identify_json(missing_props, Some("Discord iOS"), None, None).is_none());

        let non_object_props = br#"{"op":2,"d":{"token":"t","properties":"bad"}}"#;
        assert!(rewrite_identify_json(non_object_props, Some("Discord iOS"), None, None).is_none());

        assert!(rewrite_identify_json(b"not-json", Some("Discord iOS"), None, None).is_none());
        assert_eq!(std::mem::size_of::<OutboundFrame>(), 32);
    }
}
