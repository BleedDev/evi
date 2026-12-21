//! Portable outbound gateway `IDENTIFY` (`op: 2`) frame serializer hook.
//!
//! Phoenix serializes outbound gateway `IDENTIFY` payloads as uncompressed UTF-8 JSON via one
//! monomorphized function (`serialize_identify_frame`, RVA `0xf178920` on 2.0.101989) whose sole
//! caller (`build_identify_action`, `0xf1c7ed0`) immediately inspects the returned JSON buffer for
//! `,"d":` and queues it as a WebSocket Text frame. Discovered dynamically through `scans.rs` so
//! it survives Phoenix updates without hardcoded RVAs.
use super::*;
use retour::GenericDetour;
use serde_json::Value;
use std::{
    collections::HashSet,
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
    ptr,
};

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
type DeallocFn = unsafe extern "C" fn(*mut u8, usize, usize);

static HOOK: OnceLock<GenericDetour<SerializeIdentifyFn>> = OnceLock::new();
static DEALLOC: OnceLock<DeallocFn> = OnceLock::new();
static READY: AtomicBool = AtomicBool::new(false);

pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire)
}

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

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    let (func_addr, dealloc_addr) = find(img)?;
    if let Some(d) = dealloc_addr {
        let _ = DEALLOC.set(std::mem::transmute::<usize, DeallocFn>(d));
    }
    let detour = GenericDetour::<SerializeIdentifyFn>::new(
        std::mem::transmute::<usize, SerializeIdentifyFn>(func_addr),
        serialize_identify_hook,
    )
    .map_err(|e| format!("identify hook: {e}"))?;
    HOOK.set(detour).map_err(|_| "identify hook already installed")?;
    HOOK.get().unwrap().enable().map_err(|e| e.to_string())?;
    READY.store(true, Ordering::Release);
    Ok(())
}

/// Rewrites `d.properties.{browser, os, device}` on an outbound `op: 2` (`IDENTIFY`) JSON payload,
/// preserving every other field verbatim and keeping Phoenix's top-level envelope key order
/// (`{"op":2,...,"d":{...}}`) so `build_identify_action`'s `,"d":` scan + trailing `}` strip match.
/// Returns `None` when nothing should change.
pub(crate) fn rewrite_identify_json(
    raw: &[u8],
    browser: Option<&str>,
    os: Option<&str>,
    device: Option<&str>,
) -> Option<Vec<u8>> {
    if browser.is_none() && os.is_none() && device.is_none() {
        return None;
    }
    let mut root: Value = serde_json::from_slice(raw).ok()?;
    let obj = root.as_object_mut()?;
    if obj.get("op").and_then(Value::as_u64) != Some(2) {
        return None;
    }
    let d_val = obj.get_mut("d")?;
    let props = d_val.get_mut("properties")?.as_object_mut()?;
    let mut changed = false;
    for (key, replacement) in [("browser", browser), ("os", os), ("device", device)] {
        let Some(val) = replacement else { continue };
        if props.get(key).and_then(Value::as_str) != Some(val) {
            props.insert(key.into(), Value::String(val.into()));
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    let d_obj = obj.remove("d")?;
    if !d_obj.is_object() {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len() + 32);
    out.extend_from_slice(br#"{"op":2"#);
    for (k, v) in obj.iter() {
        if k == "op" {
            continue;
        }
        out.push(b',');
        serde_json::to_writer(&mut out, k).ok()?;
        out.push(b':');
        serde_json::to_writer(&mut out, v).ok()?;
    }
    out.extend_from_slice(br#","d":"#);
    serde_json::to_writer(&mut out, &d_obj).ok()?;
    out.push(b'}');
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
        frame.len = rewritten.len();
        return;
    }
    // Only grow when both Phoenix's allocator and verified __rust_dealloc are available.
    if !super::menu::available() {
        return;
    }
    let Some(&dealloc) = DEALLOC.get() else {
        return;
    };
    let new_ptr = super::menu::allocate_aligned(rewritten.len(), 1);
    if new_ptr.is_null() {
        return;
    }
    ptr::copy_nonoverlapping(rewritten.as_ptr(), new_ptr, rewritten.len());
    let (old_ptr, old_cap) = (frame.ptr, frame.cap);
    frame.cap = rewritten.len();
    frame.ptr = new_ptr;
    frame.len = rewritten.len();
    dealloc(old_ptr, old_cap, 1);
}

unsafe extern "C" fn serialize_identify_hook(
    out: *mut OutboundFrame,
    op: u8,
    payload: *const c_void,
) -> *mut OutboundFrame {
    let res = HOOK.get().unwrap().call(out, op, payload);
    if op == 2 && !res.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| apply_rewrite(&mut *res)));
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rewrites_selected_identify_properties_and_preserves_other_fields() {
        let sample = json!({
            "op": 2,
            "d": {
                "token": "secret-token",
                "capabilities": 30717,
                "properties": {
                    "os": "Windows",
                    "browser": "Discord Client",
                    "device": "",
                    "release_channel": "stable",
                    "client_build_number": 101989
                },
                "presence": { "status": "online", "since": 0, "activities": [], "afk": false },
                "compress": false,
                "client_state": { "guild_versions": {} },
                "qos_token": "qt"
            }
        });
        let raw = serde_json::to_vec(&sample).unwrap();

        let out = rewrite_identify_json(&raw, Some("Discord iOS"), None, None).unwrap();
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
            &raw,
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
        assert!(rewrite_identify_json(&raw, Some("Discord Client"), None, None).is_none());
        assert!(rewrite_identify_json(&raw, None, None, None).is_none());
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
