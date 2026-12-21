//! Keep the user's Quick CSS last. Dropping a handle never edits enabledThemes.
use super::*;
use evi_plugin::extensions::Look;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    RwLock,
};

static DIRTY: AtomicBool = AtomicBool::new(false);
static ACTIVE: RwLock<Vec<String>> = RwLock::new(Vec::new());

pub(crate) fn append(to: &mut Vec<String>) {
    if let Ok(sheets) = ACTIVE.read() {
        to.extend(sheets.iter().cloned());
    }
}

pub(crate) fn changed() {
    DIRTY.store(true, Ordering::Release);
    crate::render::wake();
}

pub(in crate::plugins) fn has_sheet(state: &crate::plugins::people::People) -> bool {
    state
        .registry
        .entries()
        .any(|(_, _, r)| matches!(r, Resource::Look(_) | Resource::ViewerZoom(_)))
}

// A plugin can change several handles inside one callback. Refresh once, after it returns.
pub(crate) fn flush(painter: &mut crate::paint::Painter) {
    if !DIRTY.swap(false, Ordering::AcqRel) {
        return;
    }
    let mut sheets = vec![];
    let mut families = None;
    let mut zoom = None;
    let mut native_fonts = None;
    {
        let Ok(loaded) = LOADED.read() else { return };
        for plugin in loaded.iter() {
            let Ok(state) = plugin.ctx.people.lock() else {
                continue;
            };
            for (_, _, r) in state.registry.entries() {
                match r {
                    Resource::Look(Look::Css(css)) => sheets.push(css.clone()),
                    Resource::Look(Look::Fonts { main, mono }) => {
                        families = Some([main.clone(), mono.clone()])
                    }
                    Resource::Look(Look::PhoenixFonts{main,mono})=>native_fonts=crate::native_ui::fonts::pair(main,mono),
                    Resource::ViewerZoom(z) => zoom = Some(*z),
                    _ => {}
                }
            }
        }
    }
    crate::native_ui::fonts::configure(native_fonts);
    crate::native_ui::viewer::configure(zoom);
    painter.set_families(families);
    let Ok(mut active) = ACTIVE.write() else {
        return;
    };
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
    if !meta.is_file() || meta.len() > 65536 {
        return Err(Error::Refused);
    }
    std::fs::read_to_string(path).map_err(|_| Error::Failed("can't read theme".into()))
}

pub(super) fn prepare(call: &mut Call) -> Result<(), Error> {
    let (Call::Probe(Resource::Look(look))
    | Call::Register {
        resource: Resource::Look(look),
        ..
    }
    | Call::Update {
        resource: Resource::Look(look),
        ..
    }) = call
    else {
        return Ok(());
    };
    if let Look::PhoenixFonts{main,mono}=look {
        if !crate::native_ui::fonts::available(){return Err(Error::Unsupported);}
        if crate::native_ui::fonts::pair(main,mono).is_none(){return Err(Error::Invalid("expected inline installed font families".into()));}
    }
    if let Look::Fonts { main, mono } | Look::PhoenixFonts {main,mono} = look {
        let names = fonts()?;
        return if names.contains(main) && names.contains(mono) {
            Ok(())
        } else {
            Err(Error::Missing)
        };
    }
    if let Look::Theme(name) = look {
        *look = Look::Css(installed(&crate::data::dir().join("themes"), name)?);
    }
    let Look::Css(css) = look else {
        return Err(Error::Unsupported);
    };
    if !crate::colours::plugin_sheet(css) {
        return Err(Error::Invalid("expected colour variables".into()));
    }
    Ok(())
}

pub(super) fn fonts() -> Result<Vec<String>, Error> {
    use windows::Win32::Graphics::DirectWrite::*;
    let fail = || Error::Failed("can't list installed fonts".into());
    let mut names = vec![];
    unsafe {
        let factory: IDWriteFactory =
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(|_| fail())?;
        let mut collection = None;
        factory
            .GetSystemFontCollection(&mut collection, false)
            .map_err(|_| fail())?;
        let collection = collection.ok_or_else(fail)?;
        for i in 0..collection.GetFontFamilyCount() {
            let Ok(family) = collection.GetFontFamily(i).and_then(|f| f.GetFamilyNames()) else {
                continue;
            };
            let mut buf = [0u16; 256];
            if family.GetString(0, &mut buf).is_ok() {
                if let Some(len) = buf.iter().position(|&c| c == 0).filter(|&n| n > 0) {
                    names.push(String::from_utf16_lossy(&buf[..len]));
                }
            }
        }
    }
    names.sort();
    names.dedup();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_themes() {
        let ctx = HostCtx::new("colours");
        let exchange = |call: Call| {
            serde_json::from_str::<Answer>(&super::exchange(
                &ctx,
                &serde_json::to_string(&call).unwrap(),
            ))
            .unwrap()
        };
        let register = |css: &str| {
            exchange(Call::Register {
                tag: 1,
                resource: Resource::Look(Look::Css(css.into())),
            })
        };
        let read = || {
            let sheets: Vec<_> = ctx
                .people
                .lock()
                .unwrap()
                .registry
                .entries()
                .filter_map(|(_, _, r)| {
                    if let Resource::Look(Look::Css(css)) = r {
                        Some(css.clone())
                    } else {
                        None
                    }
                })
                .collect();
            crate::colours::apply_css(&["text-normal".into()], &vec![vec![0]; 4], &sheets).0[0][0]
        };
        for bad in ["", "@media { :root { --x:red; }}", ":root {--a:var(--a);}"] {
            assert!(matches!(register(bad), Answer::Error(_)));
        }
        for bad in ["../a.css", "C:theme.css", "x.css:alt.css"] {
            assert_eq!(installed(Path::new("."), bad), Err(Error::Refused));
        }
        let Answer::Registered(a) = register(":root {--text-normal: #123456;}") else {
            panic!()
        };
        let Answer::Registered(b) = register(":root {--text-normal: #abcdef;}") else {
            panic!()
        };
        assert_eq!(read(), 0xabcdefff);
        assert_eq!(exchange(Call::Release(b)), Answer::Ok);
        assert_eq!(read(), 0x123456ff);
        assert_eq!(exchange(Call::Release(a)), Answer::Ok);
        assert_eq!(read(), 0);
    }
    #[test]
    fn font_list_is_sorted() {
        let names = fonts().unwrap();
        assert!(!names.is_empty());
        let call = |name: &str| Call::Register {
            tag: 7,
            resource: Resource::Look(Look::Fonts {
                main: name.into(),
                mono: names[0].clone(),
            }),
        };
        assert_eq!(prepare(&mut call(&names[0])), Ok(()));
        assert_eq!(prepare(&mut call("")), Err(Error::Missing));
        assert!(names.windows(2).all(|w| w[0] < w[1]));
    }
}
