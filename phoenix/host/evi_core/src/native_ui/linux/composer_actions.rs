use super::*;

/// `Div::child(parent, child)`, in Windows' 2.0.101989
const DIV_CHILD_FN: usize = 0x0cf3_e800;
const COMPOSER: &str = "src/chat/composer.rs";

pub(in crate::native_ui) fn group() -> Group {
    Group { name: "native_composer_actions", active: &READY, texts: &["friend-row-item", "friend-row-extras", "friend-name"], files: &[COMPOSER], find }
}

/// The strip of buttons is the one thing of the composer's that five others may go into, one after the
/// other, before it's put into the composer itself
fn find(r: &Reader) -> Result<Found, String> {
    const BUTTONS: usize = 5;
    let child = crate::native_rows::arena_child(r)?;
    let mut found = Vec::new();
    for f in r.from_files(&[COMPOSER])? {
        let calls = r.calls(&f, 0, f.code.len());
        for (n, c) in calls.iter().enumerate().skip(BUTTONS) {
            let before = &calls[n - BUTTONS..n];
            if c.1 == child && before.iter().all(|b| b.1 == before[0].1 && b.1 != child) {
                found.push(f.still(c.0)?);
            }
        }
    }
    let site = one(found, || "the composer's buttons".into())?;
    Ok(Found { places: vec![(DIV_CHILD_FN, child)], offsets: vec![], sites: vec![Site::new(site, child, strip as *const ())] })
}

type DivChildFn = unsafe extern "C" fn(*mut Div, *mut Div, *mut Div) -> *mut Div;

/// The strip of buttons goes into the composer: Evi's are its last
unsafe extern "C" fn strip(out: *mut Div, parent: *mut Div, buttons: *mut Div) -> *mut Div {
    if available() && !buttons.is_null() {
        let _ = crate::cost::ui(crate::cost::Group::Views, || catch_unwind(AssertUnwindSafe(|| {
            if let Some(icons) = services::composer_icons() {
                append_icon_buttons(buttons, IconMount::ComposerActions, icons);
            }
        })));
    }
    let orig: DivChildFn = transmute(at(DIV_CHILD_FN));
    orig(out, parent, buttons)
}
