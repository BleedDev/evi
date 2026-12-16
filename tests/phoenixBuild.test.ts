/**
 * evi.rest's Phoenix builds (server/src/phoenixBuild.ts): what it takes from an upload, the sandbox's
 * command line, reading a build's exit and log, checking the DLL, and a build with the spawn mocked
 * (bwrap and the toolchain only exist on the server).
 */
import { describe, expect, test } from "bun:test";
import { createHash } from "crypto";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "fs";
import { tmpdir } from "os";
import { join, posix } from "path";

import {
    buildPhoenix, bwrapArgs, cleanLog, dllExports, failureNote, LOCK_BUSY, MAX_BUILD_LOG, MAX_PHOENIX_DLL_BYTES, MAX_PHOENIX_FILES,
    MAX_PHOENIX_SOURCE_BYTES, type PhoenixBuildConfig, phoenixBuildConfig, readPhoenixField, readStep, type Runner, SANDBOX, scopeArgs, selfTest,
    sizeBytes, stepCommand, stepEnv, STEPS, validatePhoenixFiles, whyNotDll,
} from "../server/src/phoenixBuild";
import { fakeDll } from "./fixtures/phoenixDll";

function config(dir: string, extra: Partial<PhoenixBuildConfig> = {}): PhoenixBuildConfig {
    return {
        ...phoenixBuildConfig({ EVI_PHOENIX_BUILD: "on", EVI_PHOENIX_MIN_AVAILABLE: "0" }, dir),
        dir: posix.join(dir, "phoenix-build"),
        template: posix.join(dir, "release", "phoenix", "store-build"),
        eviPlugin: posix.join(dir, "release", "phoenix", "evi_plugin"),
        toolchain: posix.join(dir, "rust"),
        runtimeDir: "/run/user/1000",
        ...extra,
    };
}

/** A release's store-build as phoenix/store-build has it, with a local build's leftovers that must not be copied */
function release(dir: string) {
    const t = join(dir, "release", "phoenix", "store-build");
    for (const d of ["plugin/src", "wrapper/src", ".cargo", "vendor/serde", "target/release"]) mkdirSync(join(t, d), { recursive: true });
    writeFileSync(join(t, "Cargo.toml"), "[workspace]\n");
    writeFileSync(join(t, "Cargo.lock"), "# lock\n");
    writeFileSync(join(t, ".cargo", "config.toml"), "[build]\n");
    writeFileSync(join(t, "plugin", "Cargo.toml"), "[package]\nname = \"plugin\"\n");
    writeFileSync(join(t, "plugin", "clippy.toml"), "disallowed-types = []\n");
    writeFileSync(join(t, "plugin", "src", "lib.rs"), "// placeholder\n");
    writeFileSync(join(t, "wrapper", "src", "lib.rs"), "// wrapper\n");
    writeFileSync(join(t, "vendor", "serde", "lib.rs"), "// a local vendor\n");
    writeFileSync(join(t, "target", "release", "junk"), "x");
    mkdirSync(join(dir, "release", "phoenix", "evi_plugin", "src"), { recursive: true });
    mkdirSync(join(dir, "rust", "bin"), { recursive: true });
    mkdirSync(join(dir, "phoenix-build", "vendor"), { recursive: true });
}

const LIB = "use evi_plugin::*;\nstruct Hello;\nimpl Plugin for Hello { fn new(_: Evi) -> Self { Hello } }\nexport!(Hello);\n";

describe("what an upload's Phoenix part may be", () => {
    test("Rust files under src/, with src/lib.rs", () => {
        const ok = validatePhoenixFiles({ "src/lib.rs": LIB, "src/net_log/mod.rs": "", "src/a_1.rs": "// ü 日本" });
        expect(ok).toEqual({ files: { "src/a_1.rs": "// ü 日本", "src/lib.rs": LIB, "src/net_log/mod.rs": "" } });
    });

    test("anything else is refused, with why", () => {
        const why = (raw: unknown) => {
            const r = validatePhoenixFiles(raw);
            return "error" in r ? r.error : "";
        };
        expect(why(null)).toContain("phoenix must be");
        expect(why(["src/lib.rs"])).toContain("phoenix must be");
        for (const path of ["../lib.rs", "src/../lib.rs", "src/Lib.rs", "src/lib.txt", "lib.rs", "src/lib", "src//lib.rs", "src/my-mod.rs", "Cargo.toml", "src/lib.rs/", "/src/lib.rs", "src\\lib.rs", "build.rs"]) {
            expect(why({ "src/lib.rs": LIB, [path]: "" })).toContain("isn't one of its source files");
        }
        expect(why({ "src/main.rs": LIB })).toBe("phoenix needs src/lib.rs");
        expect(why({ "src/lib.rs": 5 })).toContain("must be text");
        expect(why({ "src/lib.rs": "a\uD800b" })).toContain("UTF-8");
        expect(why({ "src/lib.rs": "a\0b" })).toContain("UTF-8");
        expect(why(Object.fromEntries([["src/lib.rs", ""], ...Array.from({ length: MAX_PHOENIX_FILES }, (_, i) => [`src/m${i}.rs`, ""])]))).toContain(`at most ${MAX_PHOENIX_FILES} files`);
        expect(why({ "src/lib.rs": "x".repeat(MAX_PHOENIX_SOURCE_BYTES), "src/more.rs": "x" })).toContain("512 KB of source");
        expect(why({ "src/lib.rs": "x".repeat(MAX_PHOENIX_SOURCE_BYTES) })).toBe("");
    });

    test("a registry entry's phoenix field, checked", () => {
        const good = { version: "1.1.0", abi: 1, size: 1234, file: { url: "https://evi.rest/store/plugins/x/phoenix.dll?v=abc", sha256: "a".repeat(64) } };
        expect(readPhoenixField(good)).toEqual(good);
        expect(readPhoenixField({ ...good, extra: 1 })).toEqual(good);
        expect(readPhoenixField({ ...good, file: { ...good.file, url: "http://evi.rest/x" } })).toBeUndefined();
        expect(readPhoenixField({ ...good, file: { ...good.file, sha256: "A".repeat(64) } })).toBeUndefined();
        expect(readPhoenixField({ ...good, size: 0 })).toBeUndefined();
        expect(readPhoenixField({ ...good, version: "1.1" })).toBeUndefined();
        expect(readPhoenixField(undefined)).toBeUndefined();
    });
});

describe("the sandbox's command line", () => {
    const cfg = config("/srv/data");
    const job = "/srv/data/phoenix-build/jobs/1-ab";
    const argv = stepCommand(cfg, job, "clippy");

    test("one at a time, in a cgroup of its own, time-limited, the first to go when memory runs out, niced, in bwrap", () => {
        expect(argv.slice(0, 6)).toEqual(["/usr/bin/flock", "-E", String(LOCK_BUSY), "-w", "900", "/srv/data/phoenix-build/build.lock"]);
        const scope = argv.slice(6, argv.indexOf("--") + 1);
        expect(scope).toEqual([
            "/usr/bin/systemd-run", "--user", "--scope", "--quiet", "--collect",
            "-p", "MemoryMax=768M", "-p", "MemoryHigh=640M", "-p", "MemorySwapMax=0", "-p", "CPUQuota=200%", "-p", "TasksMax=256", "--",
        ]);
        const after = argv.slice(argv.indexOf("--") + 1);
        expect(after.slice(0, 11)).toEqual(["/usr/bin/timeout", "-k", "10", "300", "/usr/bin/choom", "-n", "1000", "--", "/usr/bin/nice", "-n", "19"]);
        expect(after[11]).toBe("/usr/bin/bwrap");
        expect(argv.slice(-3)).toEqual(["/usr/bin/sh", "-c", STEPS.clippy]);
        expect(stepCommand(cfg, job, "build").at(-1)).toBe(STEPS.build);
    });

    test("bwrap: no network, nothing of the host's environment, only what a build needs", () => {
        const args = bwrapArgs(cfg, job);
        expect(args.slice(0, 4)).toEqual(["--unshare-all", "--die-with-parent", "--new-session", "--clearenv"]);
        expect(args).not.toContain("--share-net");
        // What it may write: the job's own folder and the deps cache, nothing else
        const pairs = (flag: string) => args.flatMap((a, i) => a === flag ? [[args[i + 1], args[i + 2]]] : []);
        expect(pairs("--bind")).toEqual([[`${job}/store-build`, SANDBOX.storeBuild], ["/srv/data/phoenix-build/target", SANDBOX.target]]);
        expect(pairs("--ro-bind")).toEqual([
            ["/usr", "/usr"],
            [cfg.toolchain, SANDBOX.rust],
            ["/srv/data/phoenix-build/vendor", `${SANDBOX.storeBuild}/vendor`],
            [cfg.eviPlugin, SANDBOX.eviPlugin],
        ]);
        expect(pairs("--ro-bind-try")).toEqual([["/etc/alternatives", "/etc/alternatives"], ["/etc/ld.so.cache", "/etc/ld.so.cache"]]);
        // evi_plugin where plugin/Cargo.toml expects it (../../evi_plugin)
        expect(posix.normalize(`${SANDBOX.storeBuild}/plugin/../../evi_plugin`)).toBe(SANDBOX.eviPlugin);
        const env = Object.fromEntries(args.flatMap((a, i) => a === "--setenv" ? [[args[i + 1], args[i + 2]]] : []));
        expect(env).toEqual({
            PATH: `${SANDBOX.rust}/bin:/usr/bin:/bin`, HOME: "/tmp", TMPDIR: "/tmp", CARGO_HOME: "/tmp/cargo", CARGO_TARGET_DIR: SANDBOX.target,
            CARGO_BUILD_JOBS: "2", CARGO_INCREMENTAL: "0", CARGO_TERM_COLOR: "never", LANG: "C.UTF-8",
        });
        expect(args).toContain("--tmpfs");
        expect(args[args.indexOf("--chdir") + 1]).toBe(SANDBOX.storeBuild);
    });

    test("the steps: clippy with the store's rules, then the wrapper's DLL copied out of the shared cache", () => {
        expect(STEPS.clippy).toContain("cargo clippy --release --frozen --offline -p plugin");
        expect(STEPS.build).toContain("cargo build --release --frozen --offline -p wrapper");
        expect(STEPS.build).toMatch(/^exec 2>&1; rm -f .*wrapper\.dll" && cargo build .* && cp .*wrapper\.dll" \/build\/store-build\/phoenix\.dll$/);
    });

    test("the outer commands get none of evi-rest's environment", () => {
        process.env.ANTHROPIC_API_KEY = "sk-test-not-a-real-key";
        expect(stepEnv(cfg)).toEqual({ PATH: "/usr/bin:/bin", XDG_RUNTIME_DIR: "/run/user/1000", LANG: "C.UTF-8" });
        delete process.env.ANTHROPIC_API_KEY;
    });

    test("limits and paths come from the environment", () => {
        const c = phoenixBuildConfig({ EVI_PHOENIX_BUILD: "off", EVI_PHOENIX_MEMORY_MAX: "900M", EVI_PHOENIX_TIMEOUT: "120", EVI_PHOENIX_JOBS: "1", EVI_BWRAP: "/opt/bwrap", EVI_SYSTEMD_RUN: "", EVI_PHOENIX_BUILDS_PER_AUTHOR: "5" }, "/data");
        expect(c).toMatchObject({ enabled: false, memoryMax: "900M", timeoutSeconds: 120, jobs: 1, bwrap: "/opt/bwrap", systemdRun: "", perAuthorPerDay: 5 });
        expect(c.dir.replace(/\\/g, "/")).toEndWith("/data/phoenix-build");
        expect(scopeArgs(c)).toEqual([]);
        expect(phoenixBuildConfig({}, "/data")).toMatchObject({ perAuthorPerDay: 20, memoryMax: "768M", minAvailable: "1000M" });
        expect([sizeBytes("768M"), sizeBytes("1G"), sizeBytes("512K"), sizeBytes("0"), sizeBytes("lots")]).toEqual([768 * 1048576, 1073741824, 524288, 0, NaN]);
    });
});

describe("reading a build", () => {
    const limits = { timeoutSeconds: 300, memoryMax: "1200M" };
    test("what each exit means", () => {
        expect(readStep("clippy", { code: 0, output: "", ms: 10 }, limits)).toEqual({ ok: true });
        expect(readStep("clippy", { code: 101, output: "error: use of a disallowed method", ms: 10 }, limits)).toMatchObject({ ok: false, kind: "code", why: expect.stringContaining("store's rules") });
        expect(readStep("build", { code: 101, output: "error[E0425]", ms: 10 }, limits)).toMatchObject({ ok: false, kind: "code", why: expect.stringContaining("doesn't compile") });
        expect(readStep("build", { code: 124, output: "", ms: 300_000 }, limits)).toMatchObject({ kind: "limit", why: expect.stringContaining("300 seconds") });
        expect(readStep("build", { code: 137, output: "", ms: 300_500 }, limits)).toMatchObject({ kind: "limit", why: expect.stringContaining("seconds") });
        expect(readStep("build", { code: 137, output: "", ms: 20_000 }, limits)).toMatchObject({ kind: "limit", why: expect.stringContaining("out of memory (the store allows 1200M)") });
        expect(readStep("build", { code: 101, output: "process didn't exit successfully (signal: 9, SIGKILL: kill)", ms: 20_000 }, limits)).toMatchObject({ kind: "limit", why: expect.stringContaining("memory") });
        expect(readStep("build", { code: null, output: "", ms: 0 }, limits)).toMatchObject({ kind: "server" });
        expect(readStep("build", { code: LOCK_BUSY, output: "", ms: 0 }, limits)).toMatchObject({ kind: "server", why: "Another build took too long" });
        expect(readStep("build", { code: 1, output: "Failed to start transient scope unit", ms: 0 }, limits)).toMatchObject({ kind: "server" });
    });

    test("the log has no server paths or escapes, and at most MAX_BUILD_LOG", () => {
        const cfg = config("/home/ubuntu/apps/evi-rest/data", { toolchain: "/home/ubuntu/.rustup/toolchains/stable-x86_64-unknown-linux-gnu" });
        const log = cleanLog(`\x1b[1m   Compiling\x1b[0m plugin v0.0.0 (/build/store-build/plugin)\nerror: use of a disallowed method\n --> /build/store-build/plugin/src/lib.rs:3:5\n  vendor at /build/store-build/vendor/serde\n  ${cfg.dir}/jobs/x and /opt/rust/lib and /build/evi_plugin/src/lib.rs and /build/target/x and ${cfg.toolchain}/bin`, cfg);
        expect(log).toBe("Compiling plugin v0.0.0 (plugin)\nerror: use of a disallowed method\n --> plugin/src/lib.rs:3:5\n  vendor at vendor/serde\n  build/jobs/x and rust/lib and evi_plugin/src/lib.rs and target/x and rust/bin");
        const long = cleanLog(`first line\n${"x".repeat(100_000)}\nlast line`, cfg);
        expect(Buffer.byteLength(long)).toBeLessThanOrEqual(MAX_BUILD_LOG + 100);
        expect(long).toStartWith("first line");
        expect(long).toEndWith("last line");
        expect(long).toContain("KB left out");
    });

    test("the note its author gets starts at the first error", () => {
        const note = failureNote({ ok: false, kind: "code", why: "It doesn't pass the store's rules (cargo clippy): see the errors below", log: "$ cargo clippy\n   Compiling serde\nerror: use of a disallowed method `std::fs::read`\n --> plugin/src/lib.rs:3:5\nerror: could not compile `plugin`" });
        expect(note).toStartWith("The Phoenix part didn't build, so this version wasn't reviewed. It doesn't pass the store's rules");
        expect(note).toContain("error: use of a disallowed method `std::fs::read`\n --> plugin/src/lib.rs:3:5");
        expect(note).not.toContain("Compiling serde");
    });
});

describe("the DLL", () => {
    test("an x86-64 DLL exporting evi_plugin, within the size", () => {
        expect(dllExports(fakeDll(["evi_plugin", "other"]))).toEqual({ names: ["evi_plugin", "other"] });
        expect(whyNotDll(fakeDll())).toBeUndefined();
        expect(whyNotDll(fakeDll(["something_else"]))).toContain("doesn't export evi_plugin");
        expect(whyNotDll(fakeDll(["evi_plugin"], { machine: 0x14c }))).toContain("not built for x86-64");
        expect(whyNotDll(fakeDll(["evi_plugin"], { dll: false }))).toContain("not a DLL");
        expect(whyNotDll(new TextEncoder().encode("#!/bin/sh\necho hi"))).toContain("no MZ header");
        expect(whyNotDll(fakeDll().slice(0, 0x210))).toContain("not a readable PE file");
        expect(whyNotDll(fakeDll(["evi_plugin"], { pad: MAX_PHOENIX_DLL_BYTES }))).toContain("at most 8 MB");
    });
});

describe("a build, with the spawn mocked", () => {
    test("the job is the template with the author's files as plugin/src; the DLL comes back; the job goes", async () => {
        const dir = mkdtempSync(join(tmpdir(), "evi-phoenix-"));
        try {
            release(dir);
            const cfg = config(dir);
            const steps: string[] = [];
            const dll = fakeDll();
            const run: Runner = async (argv, { env }) => {
                expect(env).toEqual(stepEnv(cfg));
                const job = argv[argv.indexOf("--bind") + 1];
                steps.push(argv.at(-1)!);
                // What the sandbox sees as /build/store-build
                expect(readFileSync(join(job, "plugin", "src", "lib.rs"), "utf8")).toBe(LIB);
                expect(readFileSync(join(job, "plugin", "src", "util", "mod.rs"), "utf8")).toBe("pub fn x() {}");
                expect(readdirSync(join(job, "plugin", "src")).sort()).toEqual(["lib.rs", "util"]);
                expect(existsSync(join(job, "plugin", "clippy.toml"))).toBe(true);
                expect(existsSync(join(job, ".cargo", "config.toml"))).toBe(true);
                expect(existsSync(join(job, "Cargo.lock"))).toBe(true);
                // The template's own vendor/ and target/ aren't copied: the mounted ones are used
                expect(readdirSync(join(job, "vendor"))).toEqual([]);
                expect(existsSync(join(job, "target"))).toBe(false);
                if (argv.at(-1) === STEPS.build) writeFileSync(join(job, "phoenix.dll"), dll);
                return { code: 0, output: "   Compiling plugin v0.0.0 (/build/store-build/plugin)\n    Finished `release`", ms: 1000 };
            };
            const result = await buildPhoenix({ "src/lib.rs": LIB, "src/util/mod.rs": "pub fn x() {}" }, cfg, run);
            expect(steps).toEqual([STEPS.clippy, STEPS.build]);
            expect(result).toMatchObject({ ok: true, size: dll.length, sha256: createHash("sha256").update(dll).digest("hex") });
            expect(result.ok && result.log).toContain("Compiling plugin v0.0.0 (plugin)");
            expect(readdirSync(join(cfg.dir, "jobs"))).toEqual([]);
            expect(existsSync(join(cfg.dir, "target"))).toBe(true);
        } finally {
            rmSync(dir, { recursive: true, force: true });
        }
    });

    test("code that doesn't pass clippy stops there, with the log; the job still goes", async () => {
        const dir = mkdtempSync(join(tmpdir(), "evi-phoenix-"));
        try {
            release(dir);
            const cfg = config(dir);
            let calls = 0;
            const result = await buildPhoenix({ "src/lib.rs": "fn x() { std::fs::read(\"/etc/passwd\"); }" }, cfg, async () => {
                calls++;
                return { code: 101, output: "error: use of a disallowed method `std::fs::read`\n --> /build/store-build/plugin/src/lib.rs:1:10", ms: 500 };
            });
            expect(calls).toBe(1);
            expect(result).toMatchObject({ ok: false, kind: "code" });
            expect(!result.ok && result.log).toContain("--> plugin/src/lib.rs:1:10");
            expect(readdirSync(join(cfg.dir, "jobs"))).toEqual([]);
        } finally {
            rmSync(dir, { recursive: true, force: true });
        }
    });

    test("a DLL that isn't one, a missing DLL, a build that can't start, and no setup are each told apart", async () => {
        const dir = mkdtempSync(join(tmpdir(), "evi-phoenix-"));
        try {
            release(dir);
            const cfg = config(dir);
            const files = { "src/lib.rs": LIB };
            const writes = (bytes: Uint8Array | null): Runner => async argv => {
                if (bytes && argv.at(-1) === STEPS.build) writeFileSync(join(argv[argv.indexOf("--bind") + 1], "phoenix.dll"), bytes);
                return { code: 0, output: "", ms: 1 };
            };
            expect(await buildPhoenix(files, cfg, writes(fakeDll(["nope"])))).toMatchObject({ ok: false, kind: "code", why: expect.stringContaining("doesn't export evi_plugin") });
            expect(await buildPhoenix(files, cfg, writes(null))).toMatchObject({ ok: false, kind: "server", why: "The build finished without a DLL" });
            expect(await buildPhoenix(files, cfg, async () => ({ code: null, output: "Couldn't start flock", ms: 0 }))).toMatchObject({ ok: false, kind: "server" });
            expect(await buildPhoenix(files, { ...cfg, enabled: false }, writes(fakeDll()))).toMatchObject({ ok: false, kind: "server", why: "Phoenix builds are off on this server" });
            // Short on memory: not started, so it's built again later (and it isn't the author's fault)
            let ran = 0;
            const counting: Runner = async (argv, options) => (ran++, writes(fakeDll())(argv, options));
            const low = { ...cfg, minAvailable: "1000M" };
            const short = await buildPhoenix(files, low, counting, () => 600 * 1048576);
            expect(short).toMatchObject({ ok: false, kind: "server", why: "evi.rest is short on memory right now", log: expect.stringContaining("MemAvailable 600M, a build starts at 1000M") });
            expect(ran).toBe(0);
            expect(await buildPhoenix(files, low, counting, () => 2000 * 1048576)).toMatchObject({ ok: true });
            expect(await buildPhoenix(files, low, counting, () => undefined)).toMatchObject({ ok: true });
            rmSync(join(cfg.dir, "vendor"), { recursive: true });
            expect(await buildPhoenix(files, cfg, writes(fakeDll()))).toMatchObject({ ok: false, kind: "server", why: "The Phoenix build isn't set up on this server" });
        } finally {
            rmSync(dir, { recursive: true, force: true });
        }
    });

    test("the self-test fails loudly when the cap or the sandbox doesn't hold", async () => {
        const dir = mkdtempSync(join(tmpdir(), "evi-phoenix-"));
        try {
            release(dir);
            const cfg = config(dir);
            // A machine where the cap works and the sandbox is sealed
            const good: Runner = async argv => argv.includes("/usr/bin/bash")
                ? { code: 0, output: "TARGETW\nuid=1000\nmingw: x86_64-w64-mingw32-gcc (GCC) 10-win32\ncargo: cargo 1.97.0\nclippy: clippy 0.1.97\nWINTARGET\nVENDORED", ms: 1 }
                : { code: 137, output: "67108864\nKilled", ms: 1 };
            expect((await selfTest(cfg, good)).ok).toBe(true);
            // No cap (the scope didn't apply), and the network reachable
            const bad: Runner = async argv => argv.includes("/usr/bin/bash")
                ? { code: 0, output: "NET\nTARGETW\nmingw: x86_64-w64-mingw32-gcc\ncargo: cargo 1\nclippy: clippy 0\nWINTARGET\nVENDORED", ms: 1 }
                : { code: 0, output: "max\nsurvived", ms: 1 };
            const { ok, lines } = await selfTest(cfg, bad);
            expect(ok).toBe(false);
            expect(lines.filter(l => l.startsWith("FAIL"))).toEqual([
                `FAIL the build's cgroup gets its own memory.max (read "max")`,
                "FAIL going over the memory cap is killed (exit 0)",
                "FAIL no network inside (the internet and evi-rest's own port are unreachable)",
            ]);
            expect(readdirSync(join(cfg.dir, "jobs"))).toEqual([]);
        } finally {
            rmSync(dir, { recursive: true, force: true });
        }
    });
});
