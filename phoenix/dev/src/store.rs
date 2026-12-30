//! What evi.rest's store does with a plugin's source, with this PC's own toolchain: its rules for the files, its
//! lints and its wrapper, from phoenix/store-build. evi.rest builds for Windows on Linux, from vendored crates.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const PHOENIX: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
const MAX_SOURCE: usize = 512 * 1024;
const MAX_DLL: u64 = 8 * 1024 * 1024;

type Source = (String, String);

pub fn check(krate: &Path) -> Result<(), String> {
    let files = sources(krate)?;
    cargo(krate, &["test"])?;
    let build = lay_out(&files)?;
    cargo(&build, &["clippy", "--release", "--locked", "-p", "plugin"])?;
    let mut wrapper = Command::new("cargo");
    wrapper.args(["build", "--release", "--locked", "-p", "wrapper"]).current_dir(&build);
    store_flags(&mut wrapper);
    let dll = crate::built(wrapper)?.ok_or("it doesn't build as the store builds it")?;
    let size = fs::metadata(&dll).map_err(|e| said(&dll, e))?.len();
    if size > MAX_DLL {
        return Err(format!("the DLL has {size} bytes, more than the store's {MAX_DLL}"));
    }
    println!("It passes the store's rules, lints and build ({} KB)", size / 1024);
    Ok(())
}

fn said(path: &Path, e: std::io::Error) -> String {
    format!("{}: {e}", path.display())
}

fn store_flags(cargo: &mut Command) {
    cargo.env("CARGO_ENCODED_RUSTFLAGS", "--cfg\u{1f}evi_store_build\u{1f}--check-cfg\u{1f}cfg(evi_store_build)");
}

fn cargo(folder: &Path, args: &[&str]) -> Result<(), String> {
    let mut cargo = Command::new("cargo");
    cargo.args(args).current_dir(folder);
    if args[0] != "test" {
        store_flags(&mut cargo);
    }
    let status = cargo.status().map_err(|e| format!("couldn't run cargo: {e}"))?;
    status.success().then_some(()).ok_or_else(|| format!("cargo {} failed", args[0]))
}

fn plain_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn hidden(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// The files the store takes, as (path under src/, text)
fn sources(krate: &Path) -> Result<Vec<Source>, String> {
    let mut files = Vec::new();
    read(&krate.join("src"), "", &mut files)?;
    if !files.iter().any(|(path, _)| path == "lib.rs") {
        return Err("the store needs src/lib.rs".into());
    }
    let bytes: usize = files.iter().map(|(_, text)| text.len()).sum();
    if bytes > MAX_SOURCE {
        return Err(format!("the source has {bytes} bytes, more than the store's {MAX_SOURCE}"));
    }
    Ok(files)
}

fn read(folder: &Path, under: &str, files: &mut Vec<Source>) -> Result<(), String> {
    for entry in fs::read_dir(folder).map_err(|e| said(folder, e))? {
        let entry = entry.map_err(|e| said(folder, e))?;
        let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
        if entry.file_type().map_err(|e| said(&path, e))?.is_dir() && plain_name(&name) {
            read(&path, &format!("{under}{name}/"), files)?;
            continue;
        }
        if !name.strip_suffix(".rs").is_some_and(plain_name) {
            return Err(format!("src/{under}{name}: the store takes only snake_case .rs files"));
        }
        let text = String::from_utf8(fs::read(&path).map_err(|e| said(&path, e))?).map_err(|_| format!("src/{under}{name} isn't UTF-8 text"))?;
        if text.contains(['\0', '\u{fffd}']) {
            return Err(format!("src/{under}{name} isn't UTF-8 text"));
        }
        if let Some(line) = text.lines().position(|l| l.contains(hidden)) {
            return Err(format!("src/{under}{name} has an invisible character on line {}", line + 1));
        }
        files.push((format!("{under}{name}"), text));
    }
    Ok(())
}

/// A copy of store-build with the plugin in it, away from store-build's own .cargo: that one is evi.rest's
fn lay_out(files: &[Source]) -> Result<PathBuf, String> {
    let (from, to) = (Path::new(PHOENIX).join("store-build"), Path::new(PHOENIX).join("dev/target/store-check"));
    let sdk = Path::new(PHOENIX).join("evi_plugin").canonicalize().map_err(|e| said(Path::new(PHOENIX), e))?;
    let sdk = sdk.to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/");
    let write = |path: PathBuf, text: &str| {
        path.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::write(&path, text)).map_err(|e| said(&path, e))
    };
    for file in ["Cargo.toml", "Cargo.lock", "plugin/Cargo.toml", "plugin/clippy.toml", "wrapper/Cargo.toml", "wrapper/src/lib.rs"] {
        let path = from.join(file);
        write(to.join(file), &fs::read_to_string(&path).map_err(|e| said(&path, e))?.replace("../../evi_plugin", &sdk))?;
    }
    let src = to.join("plugin/src");
    if src.exists() {
        fs::remove_dir_all(&src).map_err(|e| said(&src, e))?;
    }
    for (path, text) in files {
        write(src.join(path), text)?;
    }
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_the_store_takes() {
        let krate = std::env::temp_dir().join(format!("evi-store-files-{}", std::process::id()));
        let put = |path: &str, bytes: &[u8]| {
            let path = krate.join("src").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        };
        let refused = |path: &str, bytes: &[u8], why: &str| {
            put(path, bytes);
            let e = sources(&krate).unwrap_err();
            assert!(e.contains(why), "{path}: {e}");
            fs::remove_file(krate.join("src").join(path)).unwrap();
        };
        refused("views.rs", b"", "src/lib.rs");
        put("lib.rs", b"mod views;");
        put("views/list.rs", b"");
        let mut paths: Vec<String> = sources(&krate).unwrap().into_iter().map(|f| f.0).collect();
        paths.sort();
        assert_eq!(paths, ["lib.rs", "views/list.rs"]);
        refused("notes.txt", b"", "snake_case");
        refused("Views.rs", b"", "snake_case");
        refused("a.rs", b"\xff", "UTF-8");
        refused("a.rs", "ok\nlet x\u{202e} = 1;".as_bytes(), "line 2");
        refused("a.rs", &vec![b' '; MAX_SOURCE], "bytes");
        fs::remove_dir_all(krate).unwrap();
    }
}
