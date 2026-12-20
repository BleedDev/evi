//! The CSS Evi applies on Discord's desktop app, for Phoenix: the enabled themes from Evi's data
//! folder, then Quick CSS when it's on (so it wins), as Evi orders them in <head>.

use std::path::PathBuf;

pub fn data_dir() -> PathBuf {
    std::env::var_os("EVI_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Evi"))
}

/// (css, what it came from). None when no theme is on and Quick CSS is off or empty.
pub fn css() -> Option<(String, Vec<String>)> {
    let dir = data_dir();
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("settings.json")).ok()?).ok()?;
    let mut css = String::new();
    let mut from = Vec::new();
    for file in settings.get("enabledThemes").and_then(|t| t.as_array()).into_iter().flatten() {
        let Some(file) = file.as_str() else { continue };
        if file.contains(['/', '\\']) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("themes").join(file)) {
            css.push_str(&text);
            css.push('\n');
            from.push(file.to_string());
        }
    }
    if settings.get("quickCss").and_then(|q| q.as_bool()).unwrap_or(true) {
        if let Ok(text) = std::fs::read_to_string(dir.join("quick.css")) {
            if !text.trim().is_empty() {
                css.push_str(&text);
                from.push("Quick CSS".into());
            }
        }
    }
    (!from.is_empty()).then_some((css, from))
}
