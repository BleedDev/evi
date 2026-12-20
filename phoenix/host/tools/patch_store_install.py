"""Phoenix Store tab: list plugins evi.rest built for Phoenix, install their DLL (sha256-checked), live."""
import pathlib, sys

p = pathlib.Path(r"C:\Users\Public\evi-phoenix\evi_core\src\tabs\store.rs")
s = p.read_text(encoding="utf-8")

def rep(old, new, count=1):
    global s
    n = s.count(old)
    if n != count:
        sys.exit(f"expected {count} of {old[:80]!r}, found {n}")
    s = s.replace(old, new)

rep('const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;\n',
    'const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;\n/// A Phoenix plugin\'s DLL, as evi.rest caps it\nconst MAX_DLL_BYTES: u64 = 8 * 1024 * 1024;\n')

rep('''    updated_at: Option<String>,
    changelog: Vec<(String, Vec<String>)>,
}

#[derive(Clone, Default)]
struct Fields {''', '''    updated_at: Option<String>,
    changelog: Vec<(String, Vec<String>)>,
    /// On Phoenix: the manifest.json Evi writes next to the plugin's DLL
    manifest: Option<Value>,
}

#[derive(Clone, Default)]
struct Fields {''')

# beta and main releases get manifest: None
rep('''            updated_at: b.get("updatedAt").and_then(|v| v.as_str()).map(String::from),
            changelog: changelog_of(b.get("changelog")),
        })''', '''            updated_at: b.get("updatedAt").and_then(|v| v.as_str()).map(String::from),
            changelog: changelog_of(b.get("changelog")),
            manifest: None,
        })''')
rep('''            updated_at: s("updatedAt"),
            changelog: changelog_of(e.get("changelog")),
        },
        beta,
        fields,
    })
}''', '''            updated_at: s("updatedAt"),
            changelog: changelog_of(e.get("changelog")),
            manifest: None,
        },
        beta,
        fields,
    })
}

/// The build evi.rest made for Phoenix: `"phoenix": {version, abi, size, file: {url, sha256}}`.
/// It stands in for the plugin's release, and there are no betas on Phoenix yet.
fn phoenix_of(e: &Value, mut entry: Entry) -> Option<Entry> {
    let p = e.get("phoenix")?;
    if p.get("abi")?.as_u64()? != evi_plugin::ABI as u64 {
        return None;
    }
    let version = p.get("version")?.as_str().filter(|v| is_version(v))?.to_string();
    let f = p.get("file")?;
    let url = https(f.get("url"))?;
    let sha = f.get("sha256")?.as_str()?;
    if sha.len() != 64 || !sha.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
        return None;
    }
    let manifest = json!({
        "id": entry.id,
        "name": entry.name,
        "description": entry.description,
        "version": version,
        "authors": entry.authors,
        "enabledByDefault": false,
        "changelog": e.get("changelog").filter(|c| c.is_array()).cloned().unwrap_or(json!([])),
    });
    entry.rel = Release {
        version,
        native: false,
        min_evi: None,
        files: vec![("phoenix.dll".into(), url, sha.to_string())],
        // A store build can't reach sites, messages or settings beyond what Evi hands it
        perms: Some(Perms::default()),
        updated_at: entry.rel.updated_at.take(),
        changelog: std::mem::take(&mut entry.rel.changelog),
        manifest: Some(manifest),
    };
    entry.beta = None;
    Some(entry)
}''')

rep('''    let mut collect = |kind: Kind, list: Option<&Value>| -> Vec<Entry> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for raw in list.and_then(|l| l.as_array()).map_or(&[][..], |a| a.as_slice()) {
            match entry_of(kind, raw) {''', '''    let mut collect = |kind: Kind, list: Option<&Value>| -> Vec<Entry> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for raw in list.and_then(|l| l.as_array()).map_or(&[][..], |a| a.as_slice()) {
            // On Phoenix, only plugins evi.rest built for it (the rest run on Discord's desktop app)
            if kind == Kind::Plugin && raw.get("phoenix").is_none() {
                continue;
            }
            let entry = entry_of(kind, raw);
            let entry = if kind == Kind::Plugin { entry.and_then(|e| phoenix_of(raw, e)) } else { entry };
            match entry {''')
rep('''    // On Phoenix, only plugins that run in it
    let mut plugins = collect(Kind::Plugin, v.get("plugins"));
    let installed = crate::plugins::installed_ids();
    plugins.retain(|e| installed.contains_key(&e.id));
''', '''    let plugins = collect(Kind::Plugin, v.get("plugins"));
''')

# installed plugins: Phoenix's folder
rep('''    let mut plugins = HashMap::new();
    if let Ok(entries) = std::fs::read_dir(dir.join("plugins")) {''', '''    let mut plugins = HashMap::new();
    if let Ok(entries) = std::fs::read_dir(crate::plugins::dir()) {''')

# install / uninstall
start = s.index('fn install_plugin(id: String, rel: Release, registry_url: String)')
end = s.index('fn install_theme(id: String, rel: Release)')
s = s[:start] + r'''fn install_plugin(id: String, rel: Release, registry_url: String) -> Result<(String, bool), String> {
    let key = op_key(Kind::Plugin, &id);
    let (Some((_, url, sha)), Some(manifest)) = (rel.files.iter().find(|f| f.0 == "phoenix.dll"), rel.manifest.as_ref()) else {
        return Err(format!("{id} has no build for Phoenix"));
    };
    let dir = crate::plugins::dir().join(&id);
    let existing = dir.join("manifest.json").exists();
    if existing && read_json(&dir.join(STORE_MARKER)).and_then(|m| m.get("id").and_then(|v| v.as_str()).map(String::from)).as_deref() != Some(&id) {
        return Err(format!("A plugin named {id} is already there and wasn't installed from the store. Remove it to install this one."));
    }
    // Download and check it in memory first: a failure leaves the disk untouched
    set_op(&key, Op::Busy("Downloading\u{2026}".into()), After::Nothing);
    let dll = download_verified("phoenix.dll", url, sha, MAX_DLL_BYTES)?;
    set_op(&key, Op::Busy("Checking files\u{2026}".into()), After::Nothing);
    if !dll.starts_with(b"MZ") {
        return Err("The download isn't a Windows DLL. Nothing was installed.".into());
    }

    set_op(&key, Op::Busy("Installing\u{2026}".into()), After::Nothing);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // A new file per build: the running one stays loaded (and locked) until Evi swaps it, and the
    // manifest names the new one last, so a failure part way keeps the old version working
    let file = format!("{id}-{}-{}.dll", rel.version, &sha[..8]);
    let path = dir.join(&file);
    if !path.exists() {
        let tmp = dir.join(format!("{file}.tmp"));
        std::fs::write(&tmp, &dll).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    }
    let mut manifest = manifest.clone();
    manifest["dll"] = json!(file);
    let marker = json!({ "id": id, "version": rel.version, "registryUrl": registry_url, "files": { "phoenix.dll": sha } });
    write_atomic(&dir.join(STORE_MARKER), pretty4(&marker).as_bytes())?;
    write_atomic(&dir.join("manifest.json"), pretty4(&manifest).as_bytes())?;
    set_removed(&id, false);
    crate::log(&format!("pages: store {} {id} {} for Phoenix", if existing { "updated" } else { "installed" }, rel.version));
    Ok((rel.version, !existing))
}

fn uninstall_plugin(id: String) -> Result<(), String> {
    let key = op_key(Kind::Plugin, &id);
    let dir = crate::plugins::dir().join(&id);
    if !dir.exists() {
        return Err(format!("{id} isn't installed"));
    }
    set_op(&key, Op::Busy("Removing\u{2026}".into()), After::Nothing);
    // Its DLL can't be deleted while it's loaded: stop it first, and keep it from starting again
    std::fs::remove_file(dir.join("manifest.json")).map_err(|e| e.to_string())?;
    crate::plugins::unload(&id);
    std::fs::create_dir_all(data::dir().join("store-staging")).map_err(|e| e.to_string())?;
    let trash = temp_name(&id, "removed");
    std::fs::rename(&dir, &trash).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&trash);
    set_removed(&id, true);
    crate::log(&format!("pages: store removed {id} from Phoenix"));
    Ok(())
}

''' + s[end:]

rep('''            Ok((_, true)) => (Op::Done("Installed. It runs in Evi on Discord\\u{2019}s desktop app".into()), After::PluginIn { id, fresh: true }, true),''',
    '''            Ok((_, true)) => (Op::Done("Installed and turned on".into()), After::PluginIn { id, fresh: true }, true),''')

# store_ask_install: Phoenix plugins have no full-access part or permissions to grow
rep('''        let rel = e.eff(&ctx.betas).0;
        if kind == Kind::Plugin {
            let dir = data::dir().join("plugins").join(id);''', '''        let rel = e.eff(&ctx.betas).0;
        if kind == Kind::Plugin && rel.manifest.is_none() {
            let dir = data::dir().join("plugins").join(id);''')
rep('''            let dir = data::dir().join("plugins").join(id);
            let name = ctx.reg.find(kind, id).map_or(id.to_string(), |e| e.name.clone());''', '''            let dir = crate::plugins::dir().join(id);
            let name = ctx.reg.find(kind, id).map_or(id.to_string(), |e| e.name.clone());''')

p.write_text(s, encoding="utf-8")
print("ok")
