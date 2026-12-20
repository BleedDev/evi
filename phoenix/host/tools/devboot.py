"""devboot.py: dist/dev-boot.js from the real %APPDATA%\Evi (what evi_pages.exe hands the page)."""
import json, os
d = os.path.expandvars(r'%APPDATA%\Evi')
s = json.load(open(os.path.join(d, 'settings.json'), encoding='utf-8'))
plugins = []
for e in sorted(os.listdir(os.path.join(d, 'plugins'))):
    p = os.path.join(d, 'plugins', e)
    mf = os.path.join(p, 'manifest.json')
    if not os.path.isfile(mf): continue
    m = json.load(open(mf, encoding='utf-8'))
    code_file = os.path.join(p, m.get('main', 'index.js'))
    code = open(code_file, encoding='utf-8').read() if os.path.isfile(code_file) else None
    src = 'store' if os.path.exists(os.path.join(p, '.store')) else 'user'
    plugins.append({'manifest': m, 'source': src, 'code': code})
themes = [{'file': f, 'css': open(os.path.join(d, 'themes', f), encoding='utf-8').read()} for f in sorted(os.listdir(os.path.join(d, 'themes'))) if f.endswith('.css')]
q = os.path.join(d, 'quick.css')
boot = {'version': '3.4.0', 'dataDir': d, 'settings': s, 'plugins': plugins, 'themes': themes, 'quickCss': open(q, encoding='utf-8').read() if os.path.isfile(q) else ''}
open(r'C:/Users/Public/evi-phoenix/web/dist/dev-boot.js', 'w', encoding='utf-8').write('window.__eviPhoenixBoot=' + json.dumps(boot) + ';')
print(len(plugins), 'plugins')
