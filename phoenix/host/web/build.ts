/** bun build.ts [--watch]: Evi's settings pages for Phoenix, from the Evi repo's sources, into dist/ */
import type { BunPlugin } from "bun";
import { cpSync, mkdirSync, readFileSync } from "fs";
import { join, resolve } from "path";

// The Evi repo this is in (phoenix/host/web)
const HERE = import.meta.dir;
const EVI = process.env.EVI_REPO ?? resolve(HERE, "../../..");
const pkg = JSON.parse(readFileSync(join(EVI, "package.json"), "utf8"));
const mod = (name: string) => require.resolve(name, { paths: [HERE] });

const phoenix: BunPlugin = {
    name: "evi-phoenix",
    setup(build) {
        build.onResolve({ filter: /^react(-dom)?(\/.*)?$/ }, args => ({ path: mod(args.path) }));
        build.onResolve({ filter: /^@evi-src\// }, args => ({ path: resolveTs(join(EVI, "src", args.path.slice(9))) }));
        build.onResolve({ filter: /^@shared\// }, args => ({ path: resolveTs(join(EVI, "src/shared", args.path.slice(8))) }));
        build.onResolve({ filter: /^@evi\/api(\/.*)?$/ }, args => ({ path: resolveTs(join(EVI, "src/api", args.path.slice(9) || "index")) }));
        build.onResolve({ filter: /\/webpack\/(common|find)$/ }, args => ({ path: join(HERE, "src/shims", args.path.endsWith("common") ? "common.ts" : "find.ts") }));
    },
};

function resolveTs(base: string) {
    for (const ext of ["", ".ts", ".tsx", "/index.ts", "/index.tsx"]) {
        try {
            if (Bun.file(base + ext).size >= 0 && require("fs").statSync(base + ext).isFile()) return base + ext;
        } catch { }
    }
    return base;
}

mkdirSync(join(HERE, "dist"), { recursive: true });
const result = await Bun.build({
    entrypoints: [join(HERE, "src/main.tsx")],
    outdir: join(HERE, "dist"),
    naming: "evi-pages.js",
    target: "browser",
    format: "iife",
    minify: !process.argv.includes("--dev"),
    define: {
        EVI_VERSION: JSON.stringify(pkg.version),
        "process.env.NODE_ENV": JSON.stringify("production"),
    },
    plugins: [phoenix],
});
if (!result.success) {
    for (const log of result.logs) console.error(log);
    process.exit(1);
}
cpSync(join(HERE, "src/index.html"), join(HERE, "dist/index.html"));
console.log(`built ${result.outputs.map(o => o.path).join(", ")}`);
