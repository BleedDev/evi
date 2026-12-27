// Turns a box of a page into the tree `Widget::Styled` draws, from the styles the browser computed: what the
// CSS says about sizes, not how large things came out, so the host has to lay it out itself.
(() => {
  const round = v => Math.round(v * 1000) / 1000;
  const px = v => parseFloat(v) || 0;
  const probe = document.body.appendChild(document.createElement("i"));
  const colour = c => {
    probe.style.color = `color(from ${c} srgb r g b / alpha)`;
    const m = getComputedStyle(probe).color.match(/color\(srgb ([\d.e+-]+) ([\d.e+-]+) ([\d.e+-]+)(?: \/ ([\d.e+-]+))?\)/);
    if (!m) throw new Error("colour " + c);
    const [r, g, b, a] = [m[1], m[2], m[3], m[4] ?? 1].map(v => Math.max(0, Math.min(255, Math.round(v * 255))));
    return { argb: ((a << 24) | (r << 16) | (g << 8) | b) >>> 0 };
  };
  const seen = c => c.argb >>> 24;
  const edges = (cs, name, tail = "") => ({ top: px(cs[`${name}Top${tail}`]), right: px(cs[`${name}Right${tail}`]), bottom: px(cs[`${name}Bottom${tail}`]), left: px(cs[`${name}Left${tail}`]) });
  const any = e => e.top || e.right || e.bottom || e.left;
  const size = (map, name) => {
    const v = map.get(name);
    if (!v || v instanceof CSSKeywordValue) return undefined;
    if (v instanceof CSSUnitValue) return v.unit === "px" ? { px: round(v.value) } : v.unit === "percent" ? { part: v.value / 100 } : undefined;
    return "used";
  };
  const notes = new Set();
  const lineOf = cs => cs.lineHeight === "normal" ? round(px(cs.fontSize) * 1.27) : px(cs.lineHeight);

  function font(cs, around) {
    const f = {};
    const set = (k, v, was) => { if (v !== was) f[k] = v; };
    set("size", px(cs.fontSize), around && px(around.fontSize));
    set("weight", +cs.fontWeight, around && +around.fontWeight);
    set("line", lineOf(cs), around && lineOf(around));
    if (!around || cs.color !== around.color) f.colour = colour(cs.color);
    const align = c => ({ center: "center", end: "end", right: "end" })[c.textAlign] ?? "start";
    if (align(cs) !== (around ? align(around) : "start")) f.align = align(cs);
    if (cs.fontStyle === "italic" && around?.fontStyle !== "italic") f.italic = true;
    if (/tabular/.test(cs.fontVariantNumeric) && !/tabular/.test(around?.fontVariantNumeric ?? "")) f.tabular = true;
    if (/mono|Consolas/i.test(cs.fontFamily.split(",")[0]) && around && cs.fontFamily !== around.fontFamily) f.mono = true;
    for (const wrap of ["balance", "pretty"]) if (cs.textWrapStyle === wrap && around?.textWrapStyle !== wrap) f[wrap] = true;
    if (px(cs.letterSpacing) !== px(around?.letterSpacing)) f.spacing = px(cs.letterSpacing);
    if (/underline/.test(cs.textDecorationLine)) f.underline = true;
    return f;
  }

  function style(e, cs, around, root, pseudo) {
    const s = {};
    const map = pseudo ? null : e.computedStyleMap();
    const used = pseudo ? cs : e.getBoundingClientRect();
    if (pseudo) { if (cs.width !== "auto") s.width = { px: px(cs.width) }; if (cs.height !== "auto") s.height = { px: px(cs.height) }; }
    else for (const [k, css, fallback] of [["width", "width", "width"], ["height", "height", "height"], ["min_width", "min-width"], ["min_height", "min-height"], ["max_width", "max-width"], ["max_height", "max-height"]]) {
      let v = size(map, css);
      if (v === "used") v = fallback ? { px: round(used[fallback]) } : { px: px(cs.getPropertyValue(css)) };
      if (v && !(k.startsWith("min_") && v.px === 0 && cs.overflow !== "visible")) s[k] = v;
    }
    if (root) { s.width = { px: round(used.width) }; if (s.height) s.height = { px: round(used.height) }; }
    const contentBox = cs.boxSizing === "content-box" && !["BUTTON", "INPUT"].includes(e.tagName);
    const pad = edges(cs, "padding"), border = edges(cs, "border", "Width"), margin = edges(cs, "margin");
    if (contentBox) for (const [k, a, b] of ["", "min_", "max_"].flatMap(m => [[m + "width", "left", "right"], [m + "height", "top", "bottom"]])) if (s[k]?.px !== undefined) s[k].px = round(s[k].px + pad[a] + pad[b] + border[a] + border[b]);
    if (+cs.flexGrow) s.grow = +cs.flexGrow;
    if (+cs.flexShrink === 0) s.rigid = true;
    if (!root && any(margin)) s.margin = margin;
    if (any(pad)) s.padding = pad;
    const self = { center: "center", "flex-start": "start", start: "start", "flex-end": "end", end: "end", stretch: "stretch" }[cs.alignSelf];
    if (self) s.align_self = self;
    if (!root && cs.position === "absolute") { s.pin = { left: px(cs.left), top: px(cs.top) }; s.width = { px: round(parseFloat(used.width)) }; s.height = { px: round(parseFloat(used.height)) }; delete s.margin; }
    if (cs.overflowY === "auto" || cs.overflowY === "scroll") s.scroll = "down";
    else if (cs.overflowX === "auto") s.scroll = "across";
    else if (cs.overflow !== "visible" && e.tagName !== "INPUT") s.clip = true;
    const bg = colour(cs.backgroundColor);
    if (seen(bg)) s.background = bg;
    if (any(border)) {
      const side = ["Top", "Right", "Bottom", "Left"].find(d => px(cs[`border${d}Width`]));
      s.border = { colour: colour(cs[`border${side}Color`]), width: border };
      if (cs[`border${side}Style`] === "dashed") s.border.dashed = true;
    }
    const corners = Object.fromEntries(["TopLeft", "TopRight", "BottomRight", "BottomLeft"].map(c => [c, cs[`border${c}Radius`]]).map(([c, v]) => [c.replace(/(?<=.)[A-Z]/, "_$&").toLowerCase(), v.endsWith("%") && px(v) ? 999 : Math.min(999, px(v))]));
    if (Object.values(corners).some(v => v)) s.radius = corners;
    if (cs.boxShadow !== "none") {
      const m = cs.boxShadow.match(/(-?[\d.]+)px (-?[\d.]+)px ([\d.]+)px ([\d.]+)px/);
      if (+m[3] >= 24) s.shadow = "high"; else if (+m[3] === 4 && +m[2] === 1) s.shadow = "low";
      else if (+m[3] === 0) s.shadow = { ring: { width: +m[4], colour: colour(cs.boxShadow.slice(0, m.index).trim()) } };
      else notes.add("shadow " + cs.boxShadow);
    }
    if (+cs.opacity !== 1) s.opacity = +cs.opacity;
    if (cs.objectFit === "cover") s.cover = true;
    const f = font(cs, around);
    if (Object.keys(f).length) s.font = f;
    return s;
  }

  let tag = 0;
  const styled = (style, widget, children = []) => ({ tag: ++tag, widget: { styled: { style, widget } }, children });
  const stack = (horizontal, gap, align, wrap) => ({ stack: { horizontal, gap: Math.round(gap), align, wrap: !!wrap } });
  const inline = n => n.nodeType === 3 || n.nodeType === 1 && getComputedStyle(n).display === "inline" && [...n.childNodes].every(inline) && n.tagName !== "svg";
  const rects = [];
  const note = (e, what) => { const r = e.getBoundingClientRect(); rects.push([what, r.x, r.y, r.width, r.height].map(v => typeof v === "number" ? round(v) : v)); };

  function clamp(s, cs) {
    const lines = parseInt(cs.webkitLineClamp) || (cs.whiteSpace.includes("nowrap") && cs.textOverflow === "ellipsis" ? 1 : 0);
    if (lines) (s.font ??= {}).lines = lines;
    if (lines) delete s.clip;
  }
  const upper = (t, cs) => cs.textTransform === "uppercase" ? t.toUpperCase() : t;

  function paragraph(nodes, cs, s) {
    const runs = [];
    const add = (n, at) => {
      if (n.nodeType === 1) return n.childNodes.forEach(c => add(c, getComputedStyle(n)));
      const text = upper(n.data, cs).replace(/\s+/g, " ");
      if (!text) return;
      const run = { text };
      if (at.fontWeight !== cs.fontWeight) run.weight = +at.fontWeight;
      if (at.color !== cs.color) run.colour = colour(at.color);
      if (at.fontStyle !== cs.fontStyle) run.italic = true;
      runs.push(run);
    };
    nodes.forEach(n => add(n, cs));
    if (!runs.length) return;
    runs[0].text = runs[0].text.trimStart();
    runs[runs.length - 1].text = runs[runs.length - 1].text.trimEnd();
    clamp(s, cs);
    return runs.length === 1 && Object.keys(runs[0]).length === 1 ? { text: { value: runs[0].text, style: "body", rgb: null } } : { runs };
  }

  function box(e, around, root = false) {
    const cs = getComputedStyle(e);
    if (cs.display === "none" || cs.visibility === "hidden") return;
    const s = style(e, cs, around, root);
    const at = rects.length;
    note(e, e.tagName + "." + [...e.classList].map(c => c.replace(/^evi-|_\w{6}$/g, "")).join("."));
    if (e.tagName === "svg") {
      for (const k of ["width", "height"]) s[k] ??= { px: round(e.getBoundingClientRect()[k]) };
      if (s.clip) delete s.clip;
      const copy = e.cloneNode(true);
      copy.setAttribute("xmlns", "http://www.w3.org/2000/svg");
      ["class", "style", "aria-hidden"].forEach(a => copy.removeAttribute(a));
      return styled(s, { icon: { svg: copy.outerHTML } });
    }
    if (e.tagName === "IMG") return styled(s, { image: { image: { url: e.currentSrc || e.src }, width: e.naturalWidth || 1, height: e.naturalHeight || 1 } });
    if (e.tagName === "INPUT") {
      if (s.font?.align) delete s.font.align;
      return styled(s, { input: { value: e.value, placeholder: e.placeholder, search: false, multiline: false } });
    }
    const check = e.querySelector(":scope > input[type=checkbox]");
    if (check && /check/.test(e.className)) return styled({ rigid: true, ...(check.disabled ? { disabled: true } : {}) }, { checkbox: { label: "", checked: check.checked } });

    const kids = [...e.childNodes].filter(n => n.nodeType === 1 && getComputedStyle(n).display !== "none" && !(getComputedStyle(n).position === "absolute" && +getComputedStyle(n).opacity === 0) || n.nodeType === 3 && n.data.trim());
    const flex = /flex/.test(cs.display), grid = /grid/.test(cs.display);
    const out = [];
    if (!flex && !grid && kids.length && kids.every(inline)) {
      const words = paragraph([...e.childNodes], cs, s);
      const pseudo = after(e, cs);
      if (words && !pseudo.length) return styled(s, words);
      out.push(...pseudo);
      if (words) { note(e, "words"); out.unshift(styled({ font: { lines: s.font?.lines ?? 0 } }, words)); }
      return styled(s, stack(false, 0, "stretch"), out);
    }
    for (const n of kids) {
      if (n.nodeType === 3) {
        const range = document.createRange(); range.selectNodeContents(n);
        note(range, "words");
        out.push(styled({}, { text: { value: upper(n.data.replace(/\s+/g, " ").trim(), cs), style: "body", rgb: null } }));
      } else {
        const b = n.tagName === "BR" ? undefined : box(n, cs);
        if (b) out.push(b);
      }
    }
    out.push(...after(e, cs));
    const names = { center: "center", "flex-start": "start", "flow-start": "start", start: "start", "flex-end": "end", "flow-end": "end", end: "end", baseline: "center" };
    const between = { center: "center", "flex-end": "end", "flow-end": "end", end: "end", right: "end", "space-between": "between", normal: "", "flex-start": "", "flow-start": "", start: "" };
    if (between[cs.justifyContent] === undefined) notes.add(`justify-content ${cs.justifyContent} in ${e.className}`);
    if (flex) {
      const across = !cs.flexDirection.startsWith("column");
      const [gap, line] = across ? [px(cs.columnGap), px(cs.rowGap)] : [px(cs.rowGap), 0];
      if (between[cs.justifyContent]) s.justify = between[cs.justifyContent];
      const wraps = cs.flexWrap === "wrap";
      if (wraps && line !== gap) s.line_gap = line;
      return styled(s, stack(across, gap, names[cs.alignItems] ?? "stretch", wraps), out);
    }
    if (grid) {
      const tracks = cs.gridTemplateColumns.split(" ").filter(t => t.endsWith("px"));
      if (tracks.length > 1) notes.add(`grid of ${tracks.length} columns in ${e.className}`);
      const middle = [cs.alignItems, cs.alignContent].includes("center");
      if (middle) s.justify = "center";
      return styled(s, stack(false, px(cs.rowGap), names[cs.justifyItems] ?? (names[cs.justifyContent] || "stretch"), false), out);
    }
    if (kids.some(n => inline(n) || /inline/.test(n.nodeType === 1 ? getComputedStyle(n).display : ""))) return styled(s, stack(true, 0, "center", false), out);
    return styled(s, stack(false, 0, "stretch", false), out);
  }

  function after(e, around) {
    return ["::before", "::after"].flatMap(which => {
      const cs = getComputedStyle(e, which);
      if (["none", "normal"].includes(cs.content) || cs.display === "none") return [];
      const s = style(e, cs, around, false, true);
      const r = e.getBoundingClientRect();
      rects.push([which, round(r.x + px(around.borderLeftWidth) + px(cs.left)), round(r.y + px(around.borderTopWidth) + px(cs.top)), px(cs.width), px(cs.height)]);
      return [styled(s, stack(false, 0, "stretch", false))];
    });
  }

  document.getAnimations().forEach(a => { try { a.finish(); } catch { a.cancel(); } });
  const e = document.querySelector(window.TWIN);
  const root = box(e, undefined, true);
  probe.remove();
  const r = e.getBoundingClientRect();
  const out = document.createElement("pre");
  out.id = "twin";
  out.textContent = JSON.stringify({ root, rects, at: [r.x, r.y], notes: [...notes] });
  document.body.append(out);
})();
