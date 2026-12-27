//! Evi into a Discord and out again. One file of the app changes, Contents/MacOS/Discord, and always
//! by a rename: a Discord that's open keeps the one it started with.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use crate::app::{self, App, TEAM};
use crate::macho::{Head, Result, Signature};
use crate::sign::{self, Parts};
use crate::store::Store;

/// Apple's own look at an app, which only a Mac has
pub struct Judge<'a> {
    /// Nobody changed it since Discord signed it
    pub discords: &'a dyn Fn(&Path) -> Result<()>,
    /// Its signatures and its files belong together
    pub whole: &'a dyn Fn(&Path) -> Result<()>,
}

#[derive(Debug, PartialEq)]
pub enum Done {
    PutIn,
    Already,
    TakenOut,
    WasOut,
}

/// The error put_in and take_out give when macOS keeps Evi from changing apps
pub const NOT_ALLOWED: &str = "macOS doesn't let Evi change Discord yet.";

/// The name of the new program until it's in its place. Left behind by a Mac that was switched off,
/// it's taken away by the next run
const NEW: &str = ".evi-new";

fn failed(what: &str, e: std::io::Error) -> String {
    match e.kind() {
        // (EPERM: App Management. EACCES: another user's app)
        ErrorKind::PermissionDenied if e.raw_os_error() != Some(13) => NOT_ALLOWED.into(),
        ErrorKind::PermissionDenied => format!("{what}: this app belongs to another user of this Mac. Its owner has to install Evi."),
        _ => format!("{what}: {e}"),
    }
}

/// Whether the app can be changed at all, before minutes of work
fn may_change(app: &App) -> Result<()> {
    let new = app.program.with_file_name(NEW);
    fs::write(&new, b"").and_then(|()| fs::remove_file(&new)).map_err(|e| failed("Discord can't be changed", e))
}

/// `from` as the app's program. macOS keeps what it knows of a program with the file, so it's always a
/// new file, never new contents
fn place(from: &Path, app: &App) -> Result<()> {
    let new = app.program.with_file_name(NEW);
    // (fs::copy takes the rights along, and on a Mac's disk no space)
    let r = fs::copy(from, &new).and_then(|_| fs::rename(&new, &app.program));
    if r.is_err() {
        let _ = fs::remove_file(&new);
    }
    r.map_err(|e| failed("Discord's program can't be replaced", e))
}

pub fn put_in(app: &App, store: &Store, library: &Path, hardened: bool, judge: &Judge) -> Result<Done> {
    let library = library.to_str().ok_or("the folder's name can't be used")?;
    let head = app.head()?;
    if let Some(there) = head.evi() {
        if there == library {
            return Ok(Done::Already);
        }
        take_out(app, store)?;
    }
    let uuid = app.head()?.uuid.ok_or("this Discord has no build id")?;
    may_change(app)?;
    (judge.discords)(&app.path)?;
    let read = |p: &Path| fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let (program, info, resources) = (read(&app.program)?, read(&app.info())?, read(&app.resources())?);
    if Signature::read(&program)?.team.as_deref() != Some(TEAM) {
        return Err("this Discord wasn't signed by Discord, so Evi leaves it alone".into());
    }
    let changed = sign::with_evi(&program, library, &Parts { info: &info, resources: &resources, hardened })?;
    let kept = store.original(&uuid);
    let (original, new) = (kept.join("Discord"), kept.join("with-evi"));
    fs::create_dir_all(&kept).map_err(|e| format!("{}: {e}", kept.display()))?;
    // The original is written from what was read: the app can be updated meanwhile
    store.write(&original, &program, 0o755)?;
    drop(program);
    store.write(&kept.join("app"), app.path.to_string_lossy().as_bytes(), 0o600)?;
    store.write(&new, &changed, 0o755)?;
    drop(changed);
    let placed = match app.head()?.uuid == Some(uuid) {
        true => place(&new, app),
        false => Err("Discord was updated meanwhile".into()),
    };
    let _ = fs::remove_file(&new);
    if let Err(e) = placed {
        let _ = fs::remove_dir_all(&kept);
        return Err(e);
    }
    if let Err(e) = (judge.whole)(&app.path) {
        take_out(app, store)?;
        return Err(format!("macOS doesn't accept the changed Discord, so it's as it was before: {e}"));
    }
    Ok(Done::PutIn)
}

pub fn take_out(app: &App, store: &Store) -> Result<Done> {
    let head = app.head()?;
    if head.evi().is_none() {
        return Ok(Done::WasOut);
    }
    let reinstall = "Discord's own program isn't kept here any more. Download Discord again from discord.com: that removes Evi from it, and your messages and settings stay.";
    let kept = store.original(&head.uuid.ok_or(reinstall)?);
    let original = kept.join("Discord");
    // The same build, without Evi, and whole
    let good = |p: &Path| -> Result<bool> {
        let b = fs::read(p).map_err(|e| e.to_string())?;
        let h = Head::read(&b)?;
        Ok(h.uuid == head.uuid && h.evi().is_none() && Signature::read(&b)?.team.as_deref() == Some(TEAM))
    };
    if !good(&original).unwrap_or(false) {
        return Err(reinstall.into());
    }
    place(&original, app)?;
    let _ = fs::remove_dir_all(&kept);
    Ok(Done::TakenOut)
}

/// Originals nobody needs any more: Discord updated itself, or that app is gone
pub fn sweep(store: &Store) {
    for e in fs::read_dir(store.0.join("originals")).into_iter().flatten().flatten() {
        let Ok(app) = fs::read_to_string(e.path().join("app")) else { continue };
        let needed = match App::at(Path::new(&app)) {
            Some(a) => app::head(&a.program).map_or(true, |h| h.evi().is_some() && h.uuid.is_some_and(|u| store.original(&u) == e.path())),
            // (a disk that isn't connected now)
            None => !Path::new(&app).parent().is_some_and(Path::is_dir),
        };
        if !needed {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}
