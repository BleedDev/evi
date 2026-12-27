//! What Phoenix asks Discord's gateway for in voice: the op 4 payload (`{guild_id, channel_id,
//! self_mute, self_deaf, self_video, flags, preferred_region}`) as Phoenix serializes it to send.
//! Found by its field names: one function names both `self_mute` and `preferred_region`. Read only.
use super::*;
use retour::GenericDetour;
use std::{
    ffi::c_void,
    panic::{catch_unwind, AssertUnwindSafe},
};

/// `(&VoiceStateUpdate, &mut Serializer) -> error or null`
type SerializeFn = unsafe extern "C" fn(*const u8, *mut c_void) -> *mut c_void;
static HOOK: OnceLock<GenericDetour<SerializeFn>> = OnceLock::new();

/// `channel_id: Option<Id>` in the payload: its tag, then the id
const CHANNEL: usize = 0x10;

pub(crate) fn find(img: &Image) -> Result<usize, String> {
    let what = "the op 4 serializer";
    img.memo_one("voice:asks1", what, |f| img.function_start(f) == Some(f) && channel_at(img, f), || {
        let mut found: Vec<usize> = img.fns_referencing(b"self_mute").intersection(&img.fns_referencing(b"preferred_region")).copied().collect();
        found.retain(|&f| channel_at(img, f));
        match found[..] {
            [f] => Ok(f),
            _ => Err(format!("{what}: {} candidates", found.len())),
        }
    })
}

/// `lea r9, [rsi+CHANNEL]; lea rdx, "channel_id"`: the field's address and name, for one serde call
fn channel_at(img: &Image, f: usize) -> bool {
    const FIELD: [u8; 7] = [0x4c, 0x8d, 0x4e, CHANNEL as u8, 0x48, 0x8d, 0x15];
    let Some((start, end)) = img.function_bounds(f) else { return false };
    let code = unsafe { std::slice::from_raw_parts(start as *const u8, end - start) };
    code.windows(FIELD.len() + 4).enumerate().any(|(i, w)| {
        let name = b"channel_id";
        w.starts_with(&FIELD) && {
            let at = img.rel32_target(start + i + FIELD.len());
            img.rdata_left(at) >= name.len() && unsafe { std::slice::from_raw_parts(at as *const u8, name.len()) } == name
        }
    })
}

pub(crate) unsafe fn install(img: &Image) -> Result<(), String> {
    crate::hook::install(&HOOK, std::mem::transmute::<usize, SerializeFn>(find(img)?), serialize as SerializeFn)?;
    crate::stores::hears_voice_asks();
    Ok(())
}

unsafe extern "C" fn serialize(payload: *const u8, out: *mut c_void) -> *mut c_void {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !payload.is_null() {
            let (tag, id) = payload.add(CHANNEL).cast::<(u64, u64)>().read();
            crate::stores::voice_asks((tag == 1).then_some(id));
        }
    }));
    HOOK.get().unwrap().call(payload, out)
}
