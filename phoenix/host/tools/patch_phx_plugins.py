import os
os.chdir(r'C:/Users/Public/evi-phoenix/evi_core/src')
def edit(path, pairs):
    s = open(path, encoding='utf-8').read()
    for a, b in pairs:
        assert a in s, (path, a[:70]); s = s.replace(a, b, 1)
    open(path, 'w', encoding='utf-8').write(s)
edit('data.rs', [
('''pub struct Plugin {''', '''/// Plugins Evi runs inside Phoenix (built into evi_core): (id, name, what it does on Phoenix, version).
/// Evi's other plugins are JavaScript for Discord's desktop app and don't show here.
pub const PHOENIX_PLUGINS: &[(&str, &str, &str, &str)] = &[(
    crate::logger::PLUGIN,
    "Message Logger",
    "Deleted messages stay in the chat, marked as deleted. Kept in memory only: nothing is saved, and it's all gone when Phoenix restarts.",
    "1.0.0",
)];

pub struct Plugin {'''),
('''        plugins.retain(|p| !p.id.is_empty());''', '''        plugins.retain(|p| !p.id.is_empty());
        // Only what runs in Phoenix: its built-in plugins, with the desktop copy's name, default and
        // settings when it's installed
        let desktop = std::mem::take(&mut plugins);
        for &(id, name, description, version) in PHOENIX_PLUGINS {
            let d = desktop.iter().find(|p| p.id == id);
            plugins.push(Plugin {
                id: id.to_string(),
                name: d.map_or(name.to_string(), |p| p.name.clone()),
                description: description.to_string(),
                version: version.to_string(),
                authors: vec!["Evi".to_string()],
                native: false,
                enabled_by_default: d.is_some_and(|p| p.enabled_by_default),
                has_settings: d.is_some_and(|p| p.has_settings),
                store: false,
                changelog: Vec::new(),
            });
        }'''),
])
old = r'Kind::Plugin => "Plugins don\u{2019}t run in Phoenix. What you install here runs in Evi on Discord\u{2019}s desktop app.",'
edit('tabs/store.rs', [
('''    let plugins = collect(Kind::Plugin, v.get("plugins"));''', '''    // On Phoenix, only plugins that run in it
    let mut plugins = collect(Kind::Plugin, v.get("plugins"));
    plugins.retain(|e| crate::data::PHOENIX_PLUGINS.iter().any(|p| p.0 == e.id));'''),
(old, 'Kind::Plugin => "These plugins run in Phoenix. More are on the way.",'),
])
print('ok')
