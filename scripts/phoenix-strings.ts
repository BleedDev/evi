/**
 * Writes a plugin's desktop translations (`strings.ts`) as Rust for its Phoenix part, so both say the same.
 *     bun scripts/phoenix-strings.ts read-all timezones …
 *     bun scripts/phoenix-strings.ts --check read-all …      fails when a file isn't up to date
 */
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

type Plural = Partial<Record<"zero" | "one" | "two" | "few" | "many", string>> & { other: string; };
type Catalogs = Record<string, Record<string, string | Plural>>;

const root = resolve(import.meta.dir, "..");
const args = process.argv.slice(2);
const check = args.includes("--check");
const ids = args.filter(a => a !== "--check");
if (!ids.length) throw new Error("Which plugins? For example: bun scripts/phoenix-strings.ts read-all");

let found: Catalogs = {};
Bun.plugin({
    name: "evi-api",
    setup(build) {
        build.module("@evi/api", () => ({ loader: "object", exports: { defineStrings: (catalogs: Catalogs) => (found = catalogs) } }));
    },
});

/** A Rust string literal: escapes only what must be */
const lit = (s: string) => `"${s.replace(/[\\"]/g, "\\$&").replace(/\n/g, "\\n").replace(/\r/g, "\\r").replace(/\t/g, "\\t")}"`;

function message(m: string | Plural) {
    if (typeof m === "string") return `Text(${lit(m)})`;
    const forms = Object.entries(m).filter(([form]) => form !== "other").map(([form, text]) => `(${lit(form)}, ${lit(text as string)})`);
    return `Count(&[${forms.join(", ")}], ${lit(m.other)})`;
}

const HEAD = `//! Written by scripts/phoenix-strings.ts from the desktop plugin's strings.ts: change that one.
#![allow(dead_code)]

use evi_plugin::extensions::stores::{StoreKind, UserSettings};
use std::sync::atomic::{AtomicUsize, Ordering};

enum Message {
    Text(&'static str),
    /// The forms for a count by CLDR's names, and the one for every other
    Count(&'static [(&'static str, &'static str)], &'static str),
}
use Message::{Count, Text};

/// Which of \`LANGUAGES\` is Discord's; 0 is English
static LANGUAGE: AtomicUsize = AtomicUsize::new(0);

/// Takes on Discord's language, on this PC as Evi knows it. Whether it's another one than before
pub fn follow(evi: evi_plugin::Evi) -> bool {
    let settings = evi.store_snapshot::<UserSettings>(StoreKind::UserSettings);
    let Some(tag) = settings.ok().and_then(|s| s.locale) else { return false };
    set(&tag)
}

/// The same tag, else the same language in any region, else English
pub fn set(tag: &str) -> bool {
    let want = tag.trim().replace('_', "-").to_lowercase();
    let base = want.split('-').next().unwrap_or_default();
    let place = |f: &dyn Fn(String) -> bool| LANGUAGES.iter().position(|(l, _)| f(l.to_lowercase()));
    let now = place(&|l| l == want).or_else(|| place(&|l| l == base)).or_else(|| place(&|l| l.split('-').next() == Some(base))).unwrap_or(0);
    LANGUAGE.swap(now, Ordering::Relaxed) != now
}

/// Such as "de" or "pt-BR"
pub fn language() -> &'static str {
    LANGUAGES[LANGUAGE.load(Ordering::Relaxed)].0
}

fn message(key: &str) -> Option<(&'static str, &'static Message)> {
    let of = |n: usize| LANGUAGES[n].1.iter().find(|(k, _)| *k == key).map(|(_, m)| (LANGUAGES[n].0, m));
    of(LANGUAGE.load(Ordering::Relaxed)).or_else(|| of(0))
}

/// CLDR's plural form of a whole number, for the languages Evi speaks
fn form(language: &str, n: u64) -> &'static str {
    let (tens, hundreds) = (n % 10, n % 100);
    let few = (2..=4).contains(&tens) && !(12..=14).contains(&hundreds);
    match language.split('-').next().unwrap_or_default() {
        "ja" => "other",
        "fr" | "pt" if n < 2 => "one",
        "ru" if tens == 1 && hundreds != 11 => "one",
        "ru" if few => "few",
        "ru" => "many",
        "pl" if n == 1 => "one",
        "pl" if few => "few",
        "pl" => "many",
        "fr" | "pt" => "other",
        _ if n == 1 => "one",
        _ => "other",
    }
}

/// The text of \`key\`; one nobody has is the key itself, so it's noticed
pub fn t(key: &'static str) -> &'static str {
    match message(key) {
        Some((_, Text(text) | Count(_, text))) => *text,
        None => key,
    }
}

/// \`t\` with its \`{name}\`s filled in; unknown ones stay as written. A \`count\` picks the plural form
pub fn tv(key: &'static str, vars: &[(&str, &str)]) -> String {
    let count = || vars.iter().find(|(name, _)| *name == "count").and_then(|(_, n)| n.parse().ok()).unwrap_or(0);
    let mut rest = match message(key) {
        Some((_, Text(text))) => *text,
        Some((language, Count(forms, other))) => {
            let form = form(language, count());
            forms.iter().find(|(name, _)| *name == form).map_or(*other, |(_, text)| *text)
        }
        None => key,
    };
    let mut out = String::with_capacity(rest.len() + 16);
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let filled = rest.find('}').and_then(|end| vars.iter().find(|(name, _)| *name == &rest[1..end]).map(|(_, value)| (end, value)));
        match filled {
            Some((end, value)) => {
                out.push_str(value);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// \`tv\` for a count
pub fn tc(key: &'static str, count: u64) -> String {
    tv(key, &[("count", &count.to_string())])
}
`;

for (const id of ids) {
    const source = join(root, "plugins", id, "strings.ts");
    const out = join(root, "plugins", id, "phoenix", "src", "strings.rs");
    found = {};
    await import(source);
    const languages = ["en", ...Object.keys(found).filter(l => l !== "en").sort()];
    const tables = languages.map(l => `    (${lit(l)}, &[\n${Object.entries(found[l]).map(([k, m]) => `        (${lit(k)}, ${message(m)}),`).join("\n")}\n    ]),`);
    const text = `${HEAD}\nstatic LANGUAGES: &[(&str, &[(&str, Message)])] = &[\n${tables.join("\n")}\n];\n`;
    const before = existsSync(out) ? readFileSync(out, "utf8") : "";
    if (before === text) continue;
    if (check) throw new Error(`plugins/${id}/phoenix/src/strings.rs isn't what strings.ts says: run bun scripts/phoenix-strings.ts ${id}`);
    writeFileSync(out, text);
    console.log(`wrote ${out}`);
}
