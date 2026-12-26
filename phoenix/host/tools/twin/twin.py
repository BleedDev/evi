"""Holds the host's drawing against Chromium's: takes a box of a page as the browser computed it, draws the
same tree with preview.exe, and says where they differ.

  python -I twin.py <reference folder> <page.html> <selector> <out folder> [--picture page.png] [--size 1280x900] [--popout | --card]

The reference folder has page.py, which puts Discord's stylesheets around a piece of a page. PREVIEW and TREE
name preview.exe and the example plugin tree.dll, LOCALAPPDATA a folder with Discord\\phoenix-*\\Discord.exe."""
import argparse, base64, html, json, os, re, subprocess, sys, tempfile
from pathlib import Path
from urllib.parse import unquote, urlparse

EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
a = argparse.ArgumentParser()
a.add_argument("reference", type=Path)
a.add_argument("page", type=Path)
a.add_argument("selector")
a.add_argument("out", type=Path)
a.add_argument("--picture", type=Path)
a.add_argument("--size", default="1280x900")
a.add_argument("--theme", default="darker")
a.add_argument("--popout", action="store_true")
a.add_argument("--card", action="store_true")
a.add_argument("--all", action="store_true", help="every box, not only those that are off")
a = a.parse_args()
sys.stdout.reconfigure(encoding="utf8")
a.out.mkdir(parents=True, exist_ok=True)
name = a.page.stem
w, h = map(int, a.size.split("x"))

page = a.out / f"{name}.page.html"
subprocess.run([sys.executable, "-I", str(a.reference / "page.py"), str(a.page), str(page), "--size", a.size], check=True, stdout=subprocess.DEVNULL)
tree = (Path(__file__).parent / "tree.js").read_text("utf8")
light = a.theme == "light"
text = page.read_text("utf8")
if light:
    text = text.replace("theme-dark theme-darker", "theme-light")
page.write_text(text + f"<script>window.TWIN={json.dumps(a.selector)};addEventListener('load',()=>document.fonts.ready.then(()=>{{{tree}}}))</script>", "utf8")
with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as profile:
    said = subprocess.run([EDGE, "--headless=new", "--disable-gpu", "--no-first-run", "--allow-file-access-from-files", f"--user-data-dir={profile}",
                           f"--window-size={w + 200},{h + 200}", "--virtual-time-budget=8000", "--dump-dom", page.resolve().as_uri()], capture_output=True, timeout=60).stdout.decode("utf8", "replace")
found = re.search(r'<pre id="twin">(.*?)</pre>', said, re.S)
if not found:
    sys.exit(f"{name}: the page gave no tree (is there a {a.selector}?)")
twin = json.loads(html.unescape(found[1]))


def inline(node):
    image = node["widget"]["styled"]["widget"].get("image")
    if image and image["image"]["url"].startswith("file:"):
        f = Path(unquote(urlparse(image["image"]["url"]).path.lstrip("/")))
        kind = {"jpg": "jpeg"}.get(f.suffix[1:], f.suffix[1:])
        image["image"]["url"] = f"data:image/{kind};base64," + base64.b64encode(f.read_bytes()).decode()
    for child in node["children"]:
        inline(child)


inline(twin["root"])
settings = a.out / f"{name}.json"
settings.write_text(json.dumps({"popout": a.popout, **({"card": 5000} if a.card else {}), "root": twin["root"]}), "utf8")
mine = a.out / f"{name}.png"
args = [os.environ["PREVIEW"], str(mine.resolve()), "window", os.environ["TREE"], "tree", "--size", a.size, "--theme", a.theme, "--backdrop", "ffffff" if light else "1f1f23", "--settings", str(settings.resolve()), "--measure"]
x, y = twin["at"]
r = twin["rects"][0]
if a.popout:
    args += ["--icon-at", f"{r[1] + r[3] - 32},{r[2] - 40}"]
run = subprocess.run(args, capture_output=True, timeout=120)
lines = [l for l in run.stdout.decode("utf8").splitlines() if l.startswith("#")]
if run.returncode or not lines:
    sys.exit(f"{name}: " + run.stderr.decode("utf8", "replace"))
boxes = [[float(v) for v in l.split(" | ")[1].split()] for l in lines]
off, worst = 0, 0.0
left, top = boxes[0][0], boxes[0][1]
for n, (theirs, ours) in enumerate(zip(twin["rects"], boxes)):
    d = [ours[0] - left - (theirs[1] - r[1]), ours[1] - top - (theirs[2] - r[2]), ours[2] - theirs[3], ours[3] - theirs[4]]
    # The browser's box of words is as high as its letters, not as its line
    words = theirs[0] == "words"
    d = [v for k, v in enumerate(d) if not (words and k in (1, 3))]
    far = max(map(abs, d))
    worst = max(worst, far)
    off += far > 0.5
    if far > 0.5 or a.all:
        print(f"  {theirs[0][:44]:44} {' '.join(f'{v:g}' for v in theirs[1:])}  ours {' '.join(f'{v:g}' for v in ours)}  off {' '.join(f'{v:+.2f}' for v in d)}")
if len(twin["rects"]) != len(boxes):
    print(f"  {len(twin['rects'])} boxes there, {len(boxes)} here")
for note in twin["notes"]:
    print("  not converted:", note)
print(f"{name}: {len(boxes)} boxes, {off} off by more than 0.5 px, the most {worst:.2f} px")

if a.picture:
    import numpy as np
    from PIL import Image
    A, B = (Image.open(p).convert("RGB") for p in (a.picture, mine))
    rx, ry = (r[1], r[2]) if a.popout else (w - 16 - r[3], h - 24 - r[4]) if a.card else ((w - r[3]) / 2, (h - r[4]) / 2)
    rw, rh = round(r[3]), round(r[4])
    A = A.crop((round(rx), round(ry), round(rx) + rw, round(ry) + rh))
    B = B.crop((round(left), round(top), round(left) + rw, round(top) + rh))
    d = np.abs(np.asarray(A).astype(int) - np.asarray(B).astype(int)).max(2)
    side = Image.new("RGB", (rw * 3 + 20, rh), (255, 0, 255))
    for k, im in enumerate((A, B, Image.fromarray(np.clip(d * 3, 0, 255).astype("uint8")).convert("RGB"))):
        side.paste(im, (k * (rw + 10), 0))
    side.save(a.out / f"{name}.side.png")
    print(f"{name}: pixels differ by {d.mean():.2f} of 255 on average, {100 * (d > 48).mean():.2f}% by more than 48")
