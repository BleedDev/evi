//! The fonts installed, from fontconfig: every desktop has it, and Phoenix asks it too.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::time::Duration;

/// `FcFontSet`
#[repr(C)]
struct Set {
    count: c_int,
    _room: c_int,
    fonts: *mut *mut c_void,
}

/// The font families installed, in no order
pub(crate) fn font_families() -> Option<Vec<String>> {
    unsafe { listed() }.or_else(printed)
}

unsafe fn listed() -> Option<Vec<String>> {
    type New = unsafe extern "C" fn() -> *mut c_void;
    type Add = unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int;
    type List = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut Set;
    type Text = unsafe extern "C" fn(*const c_void, *const c_char, c_int, *mut *const c_char) -> c_int;
    type Free = unsafe extern "C" fn(*mut c_void);
    let lib = super::Lib::open(c"libfontconfig.so.1")?;
    let (pattern, objects, add) = (lib.get::<New>(c"FcPatternCreate")?, lib.get::<New>(c"FcObjectSetCreate")?, lib.get::<Add>(c"FcObjectSetAdd")?);
    let (list, text) = (lib.get::<List>(c"FcFontList")?, lib.get::<Text>(c"FcPatternGetString")?);
    let (free_pattern, free_objects, free_set) = (lib.get::<Free>(c"FcPatternDestroy")?, lib.get::<Free>(c"FcObjectSetDestroy")?, lib.get::<Free>(c"FcFontSetDestroy")?);
    let (all, what) = (pattern(), objects());
    let mut names = None;
    if !all.is_null() && !what.is_null() && add(what, c"family".as_ptr()) != 0 {
        // (null: the settings the PC has)
        let set = list(std::ptr::null_mut(), all, what);
        if !set.is_null() {
            let mut found = Vec::new();
            for i in 0..usize::try_from((*set).count).unwrap_or(0) {
                let mut name = std::ptr::null();
                // The first name of a family is the one it's asked for by
                if text(*(*set).fonts.add(i), c"family".as_ptr(), 0, &mut name) == 0 && !name.is_null() {
                    found.extend(CStr::from_ptr(name).to_str().ok().map(String::from));
                }
            }
            free_set(set.cast());
            names = Some(found);
        }
    }
    if !what.is_null() {
        free_objects(what);
    }
    if !all.is_null() {
        free_pattern(all);
    }
    tidy(names?)
}

/// The same from fontconfig's own program
fn printed() -> Option<Vec<String>> {
    let mut c = super::program("fc-list");
    c.args(["-f", "%{family[0]}\n"]);
    let (_, out) = super::run_tool(c, Duration::from_secs(10)).filter(|(code, _)| *code == 0)?;
    tidy(String::from_utf8_lossy(&out).lines().map(String::from).collect())
}

/// None when there are none: something is wrong with the list then, not with the PC
fn tidy(mut names: Vec<String>) -> Option<Vec<String>> {
    // (one that starts with a dot is the system's own)
    names.retain(|n| !n.trim().is_empty() && !n.starts_with('.'));
    names.sort();
    names.dedup();
    (!names.is_empty()).then_some(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ways_list_the_same() {
        let (Some(a), Some(b)) = (unsafe { listed() }, printed()) else { return eprintln!("no fontconfig or no fonts here") };
        assert_eq!(a, b);
    }
}
