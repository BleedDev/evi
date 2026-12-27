use super::*;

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
    Ok(Found { places: vec![(DIV_CHILD_FN, child)], offsets: vec![], sites: vec![Site::new(site, child, detour as *const ())] })
}
