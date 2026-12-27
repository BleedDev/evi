//! Discord's apps on this Mac: in Applications, and the ones its launcher keeps in the user's Library.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::macho::{self, Head, Result};

const IDS: [&str; 4] = ["com.hnc.Discord", "com.hnc.DiscordPTB", "com.hnc.DiscordCanary", "com.hnc.DiscordDevelopment"];
/// Discord's folders in ~/Library/Application Support
pub const FOLDERS: [&str; 4] = ["discord", "discordptb", "discordcanary", "discorddevelopment"];
/// Who signs Discord
pub const TEAM: &str = "53Q6R32WPB";

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub path: PathBuf,
    pub id: String,
    pub version: String,
    /// Contents/MacOS/<its name>
    pub program: PathBuf,
}

impl App {
    /// None: no app, or not Discord Phoenix (the classic app has its code in an app.asar)
    pub fn at(path: &Path) -> Option<App> {
        let contents = path.join("Contents");
        let info: plist::Dictionary = plist::from_file(contents.join("Info.plist")).ok()?;
        let of = |k: &str| info.get(k).and_then(|v| v.as_string()).map(str::to_owned);
        let (id, name) = (of("CFBundleIdentifier")?, of("CFBundleExecutable")?);
        if !IDS.contains(&id.as_str()) || name.contains('/') || contents.join("Resources/app.asar").exists() {
            return None;
        }
        let phoenix = std::fs::read_dir(contents.join("Helpers")).ok()?.flatten().any(|e| e.file_name().to_string_lossy().ends_with("(Crash Handler).app"));
        let program = contents.join("MacOS").join(name);
        (phoenix && program.is_file()).then(|| App { path: path.to_owned(), id, version: of("CFBundleShortVersionString").unwrap_or_default(), program })
    }

    pub fn info(&self) -> PathBuf {
        self.path.join("Contents/Info.plist")
    }

    pub fn resources(&self) -> PathBuf {
        self.path.join("Contents/_CodeSignature/CodeResources")
    }

    pub fn head(&self) -> Result<Head> {
        head(&self.program)
    }
}

/// Only the start of the file: this is asked each time something near Discord changes
pub fn head(program: &Path) -> Result<Head> {
    let mut b = Vec::new();
    let f = std::fs::File::open(program).map_err(|e| format!("{}: {e}", program.display()))?;
    f.take(macho::HEAD as u64).read_to_end(&mut b).map_err(|e| e.to_string())?;
    Head::read(&b)
}

/// Where Discord's apps can be. The launcher keeps a build in discord/<build>/, some deeper: three
/// levels are looked at
pub fn places(home: &Path) -> Vec<(PathBuf, u32)> {
    let mut all = vec![(PathBuf::from("/Applications"), 0), (home.join("Applications"), 0)];
    all.extend(FOLDERS.map(|f| (home.join("Library/Application Support").join(f), 3)));
    all
}

pub fn find(places: &[(PathBuf, u32)]) -> Vec<App> {
    let mut found = Vec::new();
    for (dir, depth) in places {
        look(dir, *depth, &mut found);
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

fn look(dir: &Path, depth: u32, found: &mut Vec<App>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = e.path();
        // (links aren't followed: the same app would be there twice)
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        if path.extension().is_some_and(|x| x == "app") {
            found.extend(App::at(&path));
        } else if depth > 0 {
            look(&path, depth - 1, found);
        }
    }
}
