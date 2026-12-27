//! Keep the user's Quick CSS last. Dropping a handle never edits enabledThemes.
use super::*;
use evi_plugin::extensions::Look;
use std::sync::{atomic::{AtomicBool, Ordering}, Mutex, RwLock};

static DIRTY: AtomicBool = AtomicBool::new(false);
/// What Phoenix itself takes. Evi's window has it to itself here, and isn't drawn while it's closed
#[cfg(not(windows))]
static PHOENIX_DIRTY: AtomicBool = AtomicBool::new(false);
static ACTIVE: RwLock<Vec<String>> = RwLock::new(Vec::new());
static FONTS: Mutex<Option<Vec<String>>> = Mutex::new(None);

pub(crate) fn append(to: &mut Vec<String>) {
    if let Ok(sheets) = ACTIVE.read() { to.extend(sheets.iter().cloned()); }
}

pub(crate) fn changed() {
    DIRTY.store(true, Ordering::Release);
    #[cfg(not(windows))]
    {
        PHOENIX_DIRTY.store(true, Ordering::Release);
        crate::pages::wake();
    }
    crate::render::wake();
}

pub(in crate::plugins) fn has_sheet(state: &crate::plugins::people::People) -> bool {
    state.registry.entries().any(|(_, _, r)| matches!(r, Resource::Look(_) | Resource::ViewerZoom(_)))
}

/// What the plugins on ask for, the last one winning
#[derive(Default)]
struct Asked {
    sheets: Vec<String>,
    families: Option<[String; 2]>,
    zoom: Option<evi_plugin::extensions::ui::ViewerZoom>,
    native_fonts: Option<[[u8; 24]; 2]>,
}

fn asked() -> Option<Asked> {
    let mut a = Asked::default();
    {
        let loaded = LOADED.read().ok()?;
        for plugin in loaded.iter() {
            let Ok(state) = plugin.ctx.people.lock() else { continue };
            if !state.current() { continue; }
            for (_, _, r) in state.registry.entries() {
                match r {
                    Resource::Look(Look::Css(css)) => a.sheets.push(css.clone()),
                    Resource::Look(Look::Fonts { main, mono }) => a.families = Some([main.clone(), mono.clone()]),
                    Resource::Look(Look::PhoenixFonts { main, mono }) => a.native_fonts = crate::native_ui::fonts::pair(main, mono),
                    Resource::ViewerZoom(z) => a.zoom = Some(*z),
                    _ => {}
                }
            }
        }
    }
    Some(a)
}

// Refresh once after a plugin finishes mutating handles.
pub(crate) fn flush(painter: &mut crate::paint::Painter) {
    if !DIRTY.swap(false, Ordering::AcqRel) { return; }
    let Some(asked) = asked() else { return };
    painter.set_families(asked.families.clone());
    #[cfg(windows)]
    to_phoenix(asked);
}

/// The same for Phoenix, by the pages' worker
#[cfg(not(windows))]
pub(crate) fn flush_phoenix() {
    if PHOENIX_DIRTY.swap(false, Ordering::AcqRel) {
        if let Some(asked) = asked() { to_phoenix(asked); }
    }
}

fn to_phoenix(Asked { sheets, zoom, native_fonts, .. }: Asked) {
    crate::native_ui::fonts::configure(native_fonts);
    crate::native_ui::viewer::configure(zoom);
    let Ok(mut active) = ACTIVE.write() else { return };
    if *active != sheets {
        *active = sheets;
        drop(active);
        crate::colours::refresh();
    }
}

fn installed(dir: &Path, name: &str) -> Result<String, Error> {
    if !name.ends_with(".css") || name.contains(['/', '\\', ':', '\0']) || name.contains("..") {
        return Err(Error::Refused);
    }
    let path = dir.join(name);
    let meta = std::fs::symlink_metadata(&path).map_err(|_| Error::Missing)?;
    if !meta.is_file() || meta.len() > 65536 { return Err(Error::Refused); }
    std::fs::read_to_string(path).map_err(|_| Error::Failed("can't read theme".into()))
}

pub(super) fn prepare(call: &mut Call) -> Result<(), Error> {
    let (Call::Probe(Resource::Look(look)) | Call::Register { resource: Resource::Look(look), .. } | Call::Update { resource: Resource::Look(look), .. }) = call else {
        return Ok(());
    };
    if let Look::PhoenixFonts { main, mono } = look {
        if !crate::native_ui::fonts::available() { return Err(Error::Unsupported); }
        if crate::native_ui::fonts::pair(main, mono).is_none() {
            return Err(Error::Invalid("expected inline installed font families".into()));
        }
    }
    if let Look::Fonts { main, mono } | Look::PhoenixFonts { main, mono } = look {
        let names = fonts()?;
        return if names.contains(main) && names.contains(mono) { Ok(()) } else { Err(Error::Missing) };
    }
    if let Look::Theme(name) = look { *look = Look::Css(installed(&crate::data::dir().join("themes"), name)?); }
    let Look::Css(css) = look else { return Err(Error::Unsupported) };
    if !crate::colours::plugin_sheet(css) { return Err(Error::Invalid("expected colour variables".into())); }
    Ok(())
}

pub(super) fn fonts() -> Result<Vec<String>, Error> {
    if let Ok(cache) = FONTS.lock() {
        if let Some(names) = cache.as_ref() { return Ok(names.clone()); }
    }
    let mut names = crate::sys::font_families().ok_or_else(|| Error::Failed("can't list installed fonts".into()))?;
    names.sort();
    names.dedup();
    if let Ok(mut cache) = FONTS.lock() { *cache = Some(names.clone()); }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_themes() {
        let _alone = crate::discord::fixture_alone();
        let ctx = HostCtx::new("colours");
        let call = |c: Call| serde_json::from_str::<Answer>(&super::exchange(&ctx, &serde_json::to_string(&c).unwrap())).unwrap();
        let register = |css: &str| call(Call::Register { tag: 1, resource: Resource::Look(Look::Css(css.into())) });
        let read = || {
            let sheets: Vec<_> = ctx.people.lock().unwrap().registry.entries().filter_map(|(_, _, r)| match r {
                Resource::Look(Look::Css(css)) => Some(css.clone()),
                _ => None,
            }).collect();
            crate::colours::apply_css(&["text-normal".into()], &vec![vec![0]; 4], &sheets).0[0][0]
        };
        for bad in ["", "@media { :root { --x:red; }}", ":root {--a:var(--a);}"] { assert!(matches!(register(bad), Answer::Error(_))); }
        for bad in ["../a.css", "C:theme.css", "x.css:alt.css"] { assert_eq!(installed(Path::new("."), bad), Err(Error::Refused)); }
        let Answer::Registered(a) = register(":root {--text-normal: #123456;}") else { panic!() };
        let Answer::Registered(b) = register(":root {--text-normal: #abcdef;}") else { panic!() };
        assert_eq!(read(), 0xabcdefff);
        assert_eq!(call(Call::Release(b)), Answer::Ok);
        assert_eq!(read(), 0x123456ff);
        assert_eq!(call(Call::Release(a)), Answer::Ok);
        assert_eq!(read(), 0);
    }

    #[test]
    fn font_list_is_sorted() {
        let names = fonts().unwrap();
        assert!(!names.is_empty());
        let reg = |name: &str| Call::Register { tag: 7, resource: Resource::Look(Look::Fonts { main: name.into(), mono: names[0].clone() }) };
        assert_eq!(prepare(&mut reg(&names[0])), Ok(()));
        assert_eq!(prepare(&mut reg("")), Err(Error::Missing));
        assert!(names.windows(2).all(|w| w[0] < w[1]));
    }
}
