"""gen_icons.py: Evi's icon set (src/renderer/ui/icons.tsx + the settings rows' icons) as evi_core/src/icons.rs."""
import os, re

# The Evi repo this is in (phoenix/host/tools)
EVI = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', '..', '..', 'src', 'renderer', 'ui') + os.sep
src = open(EVI + 'icons.tsx', encoding='utf-8').read()
body = src[src.index('const defs = {'):]
body = body[:body.index('\n} satisfies')]

rows = []
for m in re.finditer(r'^    (\w+): \{', body, re.M):
    depth, i = 0, m.end() - 1
    while True:
        depth += {'{': 1, '}': -1}.get(body[i], 0)
        if depth == 0: break
        i += 1
    inner = body[m.end():i]
    paths = re.findall(r'"([mM][^"]+)"', inner)
    if paths:
        rows.append((m.group(1), 'evenOdd: true' in inner, paths))

se = open(EVI + 'settingsEntry.tsx', encoding='utf-8').read()
for k, v in re.findall(r'^\s+(\w+): "(M[^"]+)"', se, re.M):
    rows.append(('row-' + k, False, [v]))

aliases = src[src.index('const aliases'):]
aliases = re.findall(r'^\s+(\w+): "(\w+)",', aliases[:aliases.index('}')], re.M)

out = [
    "//! Evi's icons, generated from src/renderer/ui/icons.tsx by tools/gen_icons.py. Do not edit.",
    '',
    '/// (name, even-odd fill, paths)',
    'pub const ICONS: &[(&str, bool, &[&str])] = &[',
]
for name, eo, paths in rows:
    out.append(f'    ("{name}", {"true" if eo else "false"}, &[' + ', '.join(f'"{p}"' for p in paths) + ']),')
out.append('];')
out.append('')
out.append('const ALIASES: &[(&str, &str)] = &[' + ', '.join(f'("{a}", "{b}")' for a, b in aliases) + '];')
out.append('''
pub fn get(name: &str) -> Option<(bool, &'static [&'static str])> {
    let name = ALIASES.iter().find(|a| a.0 == name).map_or(name, |a| a.1);
    ICONS.iter().find(|i| i.0 == name).map(|i| (i.1, i.2))
}''')
open(r'C:/Users/Public/evi-phoenix/evi_core/src/icons.rs', 'w', encoding='utf-8').write('\n'.join(out) + '\n')
print(len(rows), 'icons,', len(aliases), 'aliases:', ' '.join(r[0] for r in rows))
