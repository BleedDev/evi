"""tokens.py <Discord.exe> <out.css>: Phoenix's colour tokens as Discord CSS variables, per theme class."""
import mmap, re, sys, json
exe, out = sys.argv[1], sys.argv[2]
f = open(exe, 'rb'); m = mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ)
marker = m.find(b'"generated": "mana-gpui/tools/gen_tokens.py')
start = m.rfind(b'{\n  "name": "Mana"', 0, marker)
depth = 0; i = start
while True:
    c = m[i]
    if c == 0x7b: depth += 1
    elif c == 0x7d:
        depth -= 1
        if depth == 0: break
    i += 1
doc = json.loads(m[start:i+1].decode())
css = []
for theme in doc.get('themes', []):
    tid = theme.get('id') or theme.get('name', '').lower()
    cols = {}
    def walk(o):
        if isinstance(o, dict):
            for k, v in o.items():
                if isinstance(v, str) and re.fullmatch(r'#[0-9a-fA-F]{8}', v): cols.setdefault(k, v)
                else: walk(v)
        elif isinstance(o, list):
            for v in o: walk(v)
    walk(theme)
    sel = f'.theme-{tid}'
    css.append(sel + ' {\n' + ''.join(f'  --{k}: {v};\n' for k, v in sorted(cols.items())) + '}\n')
    print(tid, len(cols))
open(out, 'w').write('\n'.join(css))
