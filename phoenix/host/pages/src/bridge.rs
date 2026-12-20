//! What Evi's Electron main process answers for the settings pages, answered from Evi's own data
//! folder (%APPDATA%\Evi), so Evi on Phoenix and Evi on Discord's desktop app share plugins,
//! themes and settings.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

pub fn data_dir() -> PathBuf {
    std::env::var_os("EVI_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Evi"))
}

fn read(p: &Path) -> Option<String> {
    std::fs::read_to_string(p).ok()
}

/// Written next to the target and renamed over it, so a crash never leaves half a file.
fn write_atomic(p: &Path, text: &str) -> Result<(), String> {
    let tmp = p.with_extension("phoenix-tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, p).map_err(|e| e.to_string())
}

pub fn boot(page: &str) -> Value {
    let dir = data_dir();
    let settings: Value = read(&dir.join("settings.json")).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({}));
    let mut plugins = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir.join("plugins")) {
        let mut entries: Vec<_> = entries.flatten().filter(|e| e.path().is_dir()).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let Some(manifest) = read(&p.join("manifest.json")).and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { continue };
            let main = manifest.get("main").and_then(|m| m.as_str()).unwrap_or("index.js").to_string();
            let source = if p.join(".store").exists() { "store" } else { "user" };
            plugins.push(json!({ "manifest": manifest, "source": source, "code": read(&p.join(main)) }));
        }
    }
    let mut themes = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir.join("themes")) {
        let mut files: Vec<_> = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|f| f.ends_with(".css"))
            .collect();
        files.sort();
        for f in files {
            if let Some(css) = read(&dir.join("themes").join(&f)) {
                themes.push(json!({ "file": f, "css": css }));
            }
        }
    }
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "dataDir": dir.to_string_lossy(),
        "settings": settings,
        "plugins": plugins,
        "themes": themes,
        "quickCss": read(&dir.join("quick.css")).unwrap_or_default(),
        "page": page,
    })
}

fn open(target: &str) {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    unsafe {
        ShellExecuteW(None, &HSTRING::from("open"), &HSTRING::from(target), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// Answers one call from the page. `None`: not something Phoenix does yet (the page shows that calmly).
pub fn call(method: &str, args: &[Value]) -> Option<Value> {
    let dir = data_dir();
    let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
    match method {
        "saveSettings" => {
            let text = serde_json::to_string_pretty(&arg(0)).ok()?;
            Some(match write_atomic(&dir.join("settings.json"), &text) {
                Ok(()) => json!({ "refused": [] }),
                Err(e) => {
                    eprintln!("evi_pages: save settings: {e}");
                    json!({ "refused": [] })
                }
            })
        }
        "saveQuickCss" => {
            let _ = write_atomic(&dir.join("quick.css"), arg(0).as_str().unwrap_or(""));
            Some(Value::Null)
        }
        "openPath" => {
            let p = match arg(0).as_str() {
                Some("plugins") => dir.join("plugins"),
                Some("themes") => dir.join("themes"),
                Some("quickCss") => dir.join("quick.css"),
                _ => dir.clone(),
            };
            open(&p.to_string_lossy());
            Some(Value::Null)
        }
        "openUrl" | "openExternal" => {
            let url = arg(0).as_str().unwrap_or("").to_string();
            if url.starts_with("https://") {
                open(&url);
            }
            Some(Value::Null)
        }
        "deleteTheme" => {
            let file = arg(0).as_str().unwrap_or("").to_string();
            if file.is_empty() || file.contains(['/', '\\']) || !file.ends_with(".css") {
                return Some(json!({ "ok": false, "error": "Not a theme file" }));
            }
            Some(match std::fs::remove_file(dir.join("themes").join(&file)) {
                Ok(()) => json!({ "ok": true }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            })
        }
        _ => None,
    }
}
