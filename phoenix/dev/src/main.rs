//! Builds a Phoenix plugin and installs it where the running Phoenix swaps it in, again on every save.
//!
//!   cargo run --manifest-path phoenix/dev/Cargo.toml -- plugins/last-seen
//!   cargo run --manifest-path phoenix/dev/Cargo.toml -- plugins/last-seen --once
//!
//! With --check it installs nothing: it runs the plugin's tests, then builds it by the store's rules.
//!
//!   cargo run --manifest-path phoenix/dev/Cargo.toml -- plugins/last-seen --check

mod store;

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};

const STORE_MARKER: &str = ".evi-store.json";
const POLL: Duration = Duration::from_millis(300);

struct Plugin {
    /// Holds manifest.json
    folder: PathBuf,
    /// Holds Cargo.toml: `folder`'s phoenix/, or `folder` itself
    krate: PathBuf,
}

impl Plugin {
    fn at(folder: &Path) -> Result<Plugin, String> {
        let krate = [folder.join("phoenix"), folder.to_path_buf()].into_iter().find(|k| k.join("Cargo.toml").is_file());
        let krate = krate.ok_or_else(|| format!("{} has no Phoenix part (no phoenix/Cargo.toml or Cargo.toml)", folder.display()))?;
        Ok(Plugin { folder: folder.to_path_buf(), krate })
    }

    fn manifest(&self) -> Result<(String, Value), String> {
        let path = self.folder.join("manifest.json");
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let manifest: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let id = manifest["id"].as_str().unwrap_or_default().to_string();
        if id.is_empty() || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_') {
            return Err(format!("{} needs an \"id\" of letters, digits and dashes", path.display()));
        }
        Ok((id, manifest))
    }

    fn build(&self) -> Result<PathBuf, String> {
        let mut cargo = Command::new("cargo");
        cargo.args(["build", "--release", "--lib"]).current_dir(&self.krate);
        built(cargo)?.ok_or_else(|| "it didn't build, the running one stays".into())
    }

    fn changed(&self) -> Option<SystemTime> {
        fn newest(dir: &Path) -> Option<SystemTime> {
            let entries = std::fs::read_dir(dir).ok()?.flatten();
            entries.filter_map(|e| if e.file_type().ok()?.is_dir() { newest(&e.path()) } else { e.metadata().ok()?.modified().ok() }).max()
        }
        let modified = |p: PathBuf| p.metadata().and_then(|m| m.modified()).ok();
        [newest(&self.krate.join("src")), modified(self.krate.join("Cargo.toml")), modified(self.folder.join("manifest.json"))].into_iter().flatten().max()
    }
}

/// Runs a `cargo build` and finds the DLL it made. None if it didn't build
fn built(mut cargo: Command) -> Result<Option<PathBuf>, String> {
    let out = cargo.arg("--message-format=json-render-diagnostics").stderr(Stdio::inherit()).output().map_err(|e| format!("couldn't run cargo: {e}"))?;
    if !out.status.success() {
        return Ok(None);
    }
    // Its dependencies are built first: the last cdylib is the plugin's own
    let dll = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|m| m["reason"] == "compiler-artifact" && m["target"]["crate_types"].as_array().is_some_and(|t| t.contains(&json!("cdylib"))))
        .flat_map(|m| m["filenames"].as_array().cloned().unwrap_or_default())
        .filter_map(|f| f.as_str().map(PathBuf::from))
        .rfind(|f| f.extension().is_some_and(|x| x == std::env::consts::DLL_EXTENSION));
    dll.map(Some).ok_or_else(|| "cargo made no DLL: the crate needs crate-type = [\"cdylib\"]".into())
}

/// The DLL gets a name of its own, since Windows locks the running one. The manifest is written last: that's
/// the change Evi swaps the plugin on
fn install(plugins: &Path, id: &str, mut manifest: Value, dll: &[u8]) -> Result<String, String> {
    let folder = plugins.join(id);
    if folder.join(STORE_MARKER).exists() {
        return Err(format!("{id} is installed from the store. Remove it in Evi first"));
    }
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut hash = std::hash::DefaultHasher::new();
    dll.hash(&mut hash);
    let file = format!("{id}-dev-{:016x}.dll", hash.finish());
    if !folder.join(&file).exists() {
        replace(&folder.join(&file), dll)?;
    }
    // A "+" version is one Evi never sends evi.rest crash reports about
    let version = manifest["version"].as_str().unwrap_or("0.0.0").to_string();
    manifest["version"] = json!(format!("{version}+dev"));
    manifest["dll"] = json!(file);
    replace(&folder.join("manifest.json"), format!("{manifest:#}").as_bytes())?;
    Ok(file)
}

fn replace(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("evi-tmp");
    std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path)).map_err(|e| format!("{}: {e}", path.display()))
}

fn build_and_install(plugin: &Plugin, plugins: &Path) -> Result<(), String> {
    let (id, manifest) = plugin.manifest()?;
    let built = plugin.build()?;
    let dll = std::fs::read(&built).map_err(|e| format!("{}: {e}", built.display()))?;
    let file = install(plugins, &id, manifest, &dll)?;
    println!("{id}: installed {file}. Phoenix swaps it in if it's running and the plugin is on");
    Ok(())
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let once = args.iter().any(|a| a == "--once");
    let folders: Vec<&String> = args.iter().filter(|a| !matches!(a.as_str(), "--once" | "--check")).collect();
    let [folder] = folders[..] else { return Err("usage: evi_dev <plugin folder> [--once | --check]".into()) };
    let plugin = Plugin::at(Path::new(folder))?;
    if args.iter().any(|a| a == "--check") {
        return store::check(&plugin.krate);
    }
    let appdata = std::env::var_os("APPDATA").ok_or("APPDATA isn't set")?;
    let plugins = PathBuf::from(appdata).join("Evi").join("phoenix-plugins");
    if once {
        return build_and_install(&plugin, &plugins);
    }
    loop {
        // Read before building: a save during the build is built next
        let built = plugin.changed();
        if let Err(e) = build_and_install(&plugin, &plugins) {
            eprintln!("{e}");
        }
        println!("Waiting for changes in {} (Ctrl+C stops)", plugin.folder.display());
        while plugin.changed() == built {
            std::thread::sleep(POLL);
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
