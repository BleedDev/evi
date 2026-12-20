"""Removing a Phoenix plugin from the Installed tab: from phoenix-plugins, stopped first."""
import pathlib, sys

root = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core")

def patch(path, a, b):
    p = root / path
    s = p.read_text(encoding="utf-8")
    if s.count(a) != 1:
        sys.exit("miss in " + path + ": " + a[:60])
    p.write_text(s.replace(a, b), encoding="utf-8")

patch("src/plugins.rs", r"""/// Follows Evi's settings:""", r"""/// Removes an installed plugin: stopped first, since Windows keeps a loaded DLL's file locked
pub fn remove(id: &str) -> Result<(), String> {
    if id.is_empty() || id.contains(['/', '\\', '.']) {
        return Err("that isn't a plugin id".into());
    }
    let folder = dir().join(id);
    if !folder.exists() {
        return Err(format!("{id} isn't installed"));
    }
    // Without its manifest it isn't installed, so nothing starts it again meanwhile
    let _ = std::fs::remove_file(folder.join("manifest.json"));
    unload(id);
    // One rename takes it all away at once, then the leftovers are deleted
    let staging = crate::data::dir().join("store-staging");
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let trash = staging.join(format!("{id}-removed-{n:x}"));
    std::fs::rename(&folder, &trash).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&trash);
    log(&format!("plugins: removed {id}"));
    Ok(())
}

/// Follows Evi's settings:""")

patch("src/ui.rs", r"""        let dir = data::dir().join("plugins").join(id);
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {""", r"""        match crate::plugins::remove(id) {
            Ok(()) => {""")

patch("src/tabs/store.rs", r"""    // Its DLL can't be deleted while it's loaded: stop it first, and keep it from starting again
    std::fs::remove_file(dir.join("manifest.json")).map_err(|e| e.to_string())?;
    crate::plugins::unload(&id);
    std::fs::create_dir_all(data::dir().join("store-staging")).map_err(|e| e.to_string())?;
    let trash = temp_name(&id, "removed");
    std::fs::rename(&dir, &trash).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&trash);
""", r"""    crate::plugins::remove(&id)?;
""")
print("ok")
