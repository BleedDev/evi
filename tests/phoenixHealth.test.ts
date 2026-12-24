import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "fs";
import { tmpdir } from "os";
import { join } from "path";

import { createApp } from "../server/src/app";
import { config as baseConfig } from "../server/src/config";
import { REBUILD_EVERY } from "../server/src/health";
import { parsePulled } from "../src/shared/pulls";

const dir = mkdtempSync(join(tmpdir(), "evi-phoenix-health-"));
const hash = "a".repeat(64);
const ADMIN = "test-admin-token";
const SITE = "https://site.evi.test";
const FOLDER = "abcdefabcdef";
const install = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, "0")}`;

const phoenixPart = (id: string, version: string) => ({
    version, abi: 2, size: 1234,
    file: { url: `https://evi.rest/store/plugins/${id}/${FOLDER}/phoenix.dll?v=1`, sha256: hash },
});
const entry = (id: string, extra: Record<string, unknown> = {}) => ({
    id, name: id, description: "", authors: ["Evi"], version: "2.0.0", native: false,
    files: { "manifest.json": { url: `https://evi.rest/store/plugins/${id}/manifest.json`, sha256: hash }, "index.js": { url: `https://evi.rest/store/plugins/${id}/index.js`, sha256: hash } },
    ...extra,
});

let clock = Date.UTC(2026, 11, 20, 12);
let app: ReturnType<typeof createApp>;

const call = (method: string, path: string, { headers = {}, body, ip = "127.0.0.1" }: { headers?: Record<string, string>; body?: unknown; ip?: string; } = {}) =>
    app.fetch(new Request(`https://api.evi.test${path}`, {
        method,
        headers: { ...headers, ...(body !== undefined && { "content-type": "application/json" }) },
        body: body === undefined ? undefined : JSON.stringify(body),
    }), ip);

const admin = { authorization: `Bearer ${ADMIN}` };
const report = (n: number, body: Record<string, unknown>, ip = "192.0.2.1") =>
    call("POST", "/v1/phoenix/health/reports", {
        headers: { "x-evi-install": install(n), "x-evi-version": "0.2.0" },
        ip,
        body: { plugin: "message-logger", version: "1.3.1", phoenixBuild: "2.0.101989", kind: "load", ...body },
    });
/** Five installs on four networks: enough to show as broken */
const NETWORKS = ["192.0.2.50", "192.0.2.51", "198.51.100.50", "203.0.113.50", "100.64.0.50"];
const phoenixHealth = async () => {
    // Reports only mark health dirty: it's worked out again at most every REBUILD_EVERY
    clock += REBUILD_EVERY + 1;
    return await (await call("GET", "/v1/phoenix/health")).json() as { plugins: Record<string, any>; pulled: unknown; };
};
const desktopPulled = async () => parsePulled(await (await call("GET", "/v1/health")).json());
const phoenixPulled = async () => parsePulled(await phoenixHealth());
const servedPlugins = async () => (await (await call("GET", "/registry.json")).json()).plugins as { id: string; phoenix?: unknown; }[];
const phoenixPull = (id: string, body: unknown, headers: Record<string, string> = admin) => call("POST", `/v1/admin/phoenix/plugins/${id}/pull`, { headers, body });
const phoenixLift = (id: string, version?: string) => call("DELETE", `/v1/admin/phoenix/plugins/${id}/pull${version ? `?version=${version}` : ""}`, { headers: admin });

beforeAll(() => {
    writeFileSync(join(dir, "registry.json"), JSON.stringify({
        schema: 1,
        plugins: [
            entry("message-logger", { phoenix: phoenixPart("message-logger", "1.3.1") }),
            entry("quiet-part", { phoenix: phoenixPart("quiet-part", "0.1.0") }),
            entry("desktop-only"),
        ],
        themes: [],
    }, null, 2));
    for (const id of ["message-logger", "quiet-part"]) {
        mkdirSync(join(dir, "store", "plugins", id, FOLDER), { recursive: true });
        writeFileSync(join(dir, "store", "plugins", id, FOLDER, "phoenix.dll"), "MZ");
        writeFileSync(join(dir, "store", "plugins", id, FOLDER, "index.js"), "start();");
    }
    app = createApp(
        {
            ...baseConfig, publicDir: dir, dbPath: ":memory:", badgeIconDir: join(dir, "badge-icons"), submissionsDir: join(dir, "submissions"),
            publicUrl: "https://api.evi.test", siteUrl: SITE, adminToken: ADMIN, adminIds: new Set(), discordClientId: "id", discordClientSecret: "secret",
            installsPerIpPerDay: 50, reportBurst: 50, reportRefillMs: 60_000, healthThreshold: 5, healthNetworks: 3, healthStarShare: 0.05,
        },
        undefined,
        undefined,
        () => clock,
    );
});

afterAll(() => {
    app.close();
    rmSync(dir, { recursive: true, force: true });
});

describe("Phoenix health reports", () => {
    test("an install reports a plugin's Phoenix part; plugins without one are 404", async () => {
        const res = await report(1, { kind: "crash", detail: ["panicked at src/lib.rs: index out of bounds", ""] });
        expect(res.status).toBe(200);
        expect(await res.json()).toEqual({ ok: true });
        expect((await report(1, { plugin: "desktop-only" })).status).toBe(404);
        expect((await report(1, { plugin: "not-in-store" })).status).toBe(404);
    });

    test("bad reports are refused", async () => {
        expect((await call("POST", "/v1/phoenix/health/reports", { body: { plugin: "message-logger", version: "1.3.1", phoenixBuild: "2.0.1", kind: "load" } })).status).toBe(400);
        expect((await report(2, { kind: "patches" })).status).toBe(400);
        expect((await report(2, { phoenixBuild: "2.0 101989" })).status).toBe(400);
        expect((await report(2, { phoenixBuild: "1".repeat(41) })).status).toBe(400);
        expect((await report(2, { version: "one" })).status).toBe(400);
        expect((await report(2, { detail: Array(9).fill("x") })).status).toBe(400);
        expect((await report(2, { detail: ["x".repeat(301)] })).status).toBe(400);
        expect((await report(2, { detail: ["two\nlines"] })).status).toBe(400);
        expect((await report(2, { detail: "x" })).status).toBe(400);
    });

    test("broken once enough installs on enough networks report the Phoenix version the store has now", async () => {
        // An older Phoenix part being broken is why there's a new one
        for (const [i, ip] of NETWORKS.entries()) expect((await report(100 + i, { version: "1.3.0" }, ip)).status).toBe(200);
        expect((await phoenixHealth()).plugins["message-logger"]).toBeUndefined();

        // Four installs (with the first test's) on the store's version aren't enough
        for (const [i, ip] of NETWORKS.slice(0, 3).entries()) expect((await report(200 + i, { detail: ["load: missing export evi_plugin"] }, ip)).status).toBe(200);
        expect((await phoenixHealth()).plugins["message-logger"]).toBeUndefined();

        expect((await report(203, { phoenixBuild: "2.0.102001", detail: ["load: missing export evi_plugin"] }, NETWORKS[3])).status).toBe(200);
        const health = await phoenixHealth();
        expect(health.plugins["message-logger"]).toMatchObject({ state: "broken", version: "1.3.1", automatic: true, reports: 5 });
        expect(Object.keys(health.plugins)).toEqual(["message-logger"]);
        // The desktop app's health doesn't hear about Phoenix parts
        const desktop = await (await call("GET", "/v1/health")).json();
        expect(desktop.plugins["message-logger"]).toBeUndefined();
    });

    test("cached like GET /v1/health", async () => {
        const res = await call("GET", "/v1/phoenix/health");
        expect(res.headers.get("cache-control")).toBe("no-cache");
        expect((await call("GET", "/v1/phoenix/health", { headers: { "if-none-match": res.headers.get("etag")! } })).status).toBe(304);
    });
});

describe("Phoenix pulls", () => {
    test("admins only", async () => {
        expect((await phoenixPull("message-logger", { reason: "Crashes Phoenix", remove: false }, {})).status).toBe(401);
        expect((await call("DELETE", "/v1/admin/phoenix/plugins/message-logger/pull")).status).toBe(401);
        expect((await call("GET", "/v1/admin/phoenix/health")).status).toBe(401);
        expect((await phoenixPull("Not An Id", { reason: "x", remove: false })).status).toBe(404);
        expect((await phoenixPull("message-logger", { reason: "", remove: false })).status).toBe(400);
        expect((await phoenixPull("message-logger", { version: "one", reason: "x", remove: false })).status).toBe(400);
    });

    test("a Phoenix pull is in /v1/phoenix/health only, a desktop pull in /v1/health only", async () => {
        const res = await phoenixPull("message-logger", { version: "1.3.1", reason: "Crashes Phoenix on open", remove: false });
        expect(res.status).toBe(200);
        expect(await res.json()).toEqual({ plugin: "message-logger", pulled: { versions: ["1.3.1"], reason: "Crashes Phoenix on open", at: clock, removed: false } });
        expect((await phoenixPulled())["message-logger"]).toMatchObject({ versions: ["1.3.1"], removed: false });
        expect(await desktopPulled()).toEqual({});

        expect((await call("POST", "/v1/admin/plugins/desktop-only/pull", { headers: admin, body: { reason: "Steals tokens", remove: false } })).status).toBe(200);
        expect(Object.keys(await desktopPulled())).toEqual(["desktop-only"]);
        expect(Object.keys(await phoenixPulled())).toEqual(["message-logger"]);
        expect((await call("DELETE", "/v1/admin/plugins/desktop-only/pull", { headers: admin })).status).toBe(200);
        expect(await desktopPulled()).toEqual({});

        // Without a version every version is pulled; a version's lift is then refused
        expect((await phoenixPull("message-logger", { reason: "Crashes Phoenix", remove: false })).status).toBe(200);
        expect((await phoenixPulled())["message-logger"].versions).toBe("all");
        expect((await phoenixLift("message-logger", "1.3.1")).status).toBe(409);
    });

    test("remove takes only the Phoenix part out of the store", async () => {
        expect((await phoenixPull("message-logger", { reason: "Crashes Phoenix", remove: true })).status).toBe(200);
        const served = await servedPlugins();
        expect(served.map(p => p.id)).toEqual(["message-logger", "quiet-part", "desktop-only"]);
        expect(served.find(p => p.id === "message-logger")!.phoenix).toBeUndefined();
        expect(served.find(p => p.id === "quiet-part")!.phoenix).toMatchObject({ version: "0.1.0" });
        expect((await call("GET", `/store/plugins/message-logger/${FOLDER}/phoenix.dll`)).status).toBe(410);
        expect((await call("GET", `/store/plugins/message-logger/${FOLDER}/index.js`)).status).toBe(200);
        expect((await call("GET", `/store/plugins/quiet-part/${FOLDER}/phoenix.dll`)).status).toBe(200);
        // The desktop plugin isn't pulled, and its Phoenix part's reports still come in
        expect(await desktopPulled()).toEqual({});
        expect((await report(300, {})).status).toBe(200);
    });

    test("lifting puts it back", async () => {
        expect((await phoenixLift("message-logger")).status).toBe(200);
        expect(await phoenixPulled()).toEqual({});
        expect((await servedPlugins()).find(p => p.id === "message-logger")!.phoenix).toMatchObject({ version: "1.3.1", abi: 2 });
        expect((await call("GET", `/store/plugins/message-logger/${FOLDER}/phoenix.dll`)).status).toBe(200);
        expect((await phoenixLift("message-logger")).status).toBe(404);
        expect((await phoenixLift("message-logger", "1.3.1")).status).toBe(404);
    });

    test("pulling and lifting tell running installs: phoenix-pulls", async () => {
        const stream = await call("GET", "/v1/badges/events");
        const reader = stream.body!.getReader();
        await reader.read();
        const next = async () => new TextDecoder().decode((await reader.read()).value);

        expect((await phoenixPull("quiet-part", { reason: "Crashes Phoenix", remove: false })).status).toBe(200);
        const pulled = await next();
        expect(pulled).toContain("event: phoenix-pulls");
        expect(pulled).not.toContain("event: pulls");
        expect((await phoenixLift("quiet-part")).status).toBe(200);
        expect(await next()).toContain("event: phoenix-pulls");
        await reader.cancel();
    });
});

describe("Evi's own hooks", () => {
    const hooks = async () => (await phoenixHealth() as unknown as { hooks: unknown; }).hooks;

    test("turned off by pulling their name, apart from plugins", async () => {
        expect(await hooks()).toEqual([]);
        expect((await phoenixPull("evi-hook-tint", { reason: "x", remove: false }, {})).status).toBe(401);
        expect((await phoenixPull("evi-hook-native-menu-tree", { version: "0.4.0", reason: "Menus crash Discord", remove: false })).status).toBe(200);
        expect((await phoenixPull("evi-hook-tint-on-2-0-102170", { reason: "Wrong rows", remove: false })).status).toBe(200);
        expect((await phoenixPull("evi-hook-tint-on-078b3d5495255e1e", { reason: "Wrong rows", remove: false })).status).toBe(200);
        expect(await hooks()).toEqual([
            { id: "native-menu-tree", builds: "all", evi: ["0.4.0"], reason: "Menus crash Discord", at: clock - REBUILD_EVERY - 1 },
            { id: "tint", builds: ["078b3d5495255e1e"], evi: "all", reason: "Wrong rows", at: clock - REBUILD_EVERY - 1 },
            { id: "tint", builds: ["2.0.102170"], evi: "all", reason: "Wrong rows", at: clock - REBUILD_EVERY - 1 },
        ]);
        // Evis from before this only read `pulled`: nothing new in there
        expect(await phoenixPulled()).toEqual({});
        for (const id of ["evi-hook-native-menu-tree", "evi-hook-tint-on-2-0-102170", "evi-hook-tint-on-078b3d5495255e1e"]) expect((await phoenixLift(id)).status).toBe(200);
        expect(await hooks()).toEqual([]);
    });

    test("an install says which didn't go in, by build and Evi version", async () => {
        const sent = { plugin: "evi-hooks", version: "0.4.0", phoenixBuild: "2.0.103000", detail: ["tint: off", "native-gif-picker: off"] };
        expect((await report(500, sent)).status).toBe(200);
        expect((await report(501, sent, "198.51.100.9")).status).toBe(200);
        const body = await (await call("GET", "/v1/admin/phoenix/health", { headers: admin })).json();
        expect(body.plugins.find((p: { id: string; }) => p.id === "evi-hooks")).toMatchObject({
            installsReporting: 2, phoenixBuilds: ["2.0.103000"],
            problems: [{ kind: "load", detail: "native-gif-picker: off", installs: 2 }, { kind: "load", detail: "tint: off", installs: 2 }],
        });
        expect((await phoenixHealth()).plugins["evi-hooks"]).toBeUndefined();
        app.db.query("DELETE FROM phoenix_health_reports WHERE plugin_id = 'evi-hooks'").run();
    });
});

describe("the admin's Phoenix health", () => {
    test("every plugin with a Phoenix part, reported or not, and pulls", async () => {
        expect((await phoenixPull("message-logger", { version: "1.3.1", reason: "Crashes Phoenix", remove: false })).status).toBe(200);
        // Reported this week, but the store no longer has its Phoenix part
        app.db.query("INSERT INTO phoenix_health_reports (plugin_id, version, phoenix_build, install, kind, ip_hash, at, detail) VALUES (?, ?, ?, ?, ?, ?, ?, ?)")
            .run("gone-plugin", "0.9.0", "2.0.100000", install(400), "start", "x", clock, "[]");

        const res = await call("GET", "/v1/admin/phoenix/health", { headers: admin });
        expect(res.status).toBe(200);
        expect(res.headers.get("cache-control")).toBe("no-store");
        const body = await res.json();
        expect(body.plugins.map((p: { id: string; }) => p.id)).toEqual(["message-logger", "gone-plugin", "quiet-part"]);
        const [logger, gone, quiet] = body.plugins;
        // The first install's crash and installs 200-203 and 300 on 1.3.1; 1.3.0's reports don't count
        expect(logger).toMatchObject({ id: "message-logger", name: "message-logger", version: "1.3.1", abi: 2, installsReporting: 6, state: "broken" });
        expect(logger.phoenixBuilds).toEqual(["2.0.102001", "2.0.101989"]);
        expect(logger.problems).toEqual([
            { kind: "load", detail: "load: missing export evi_plugin", installs: 4 },
            { kind: "crash", detail: "panicked at src/lib.rs: index out of bounds", installs: 1 },
        ]);
        expect(typeof logger.lastReportAt).toBe("number");
        expect(gone).toEqual({ id: "gone-plugin", name: "gone-plugin", version: null, abi: null, installsReporting: 1, lastReportAt: clock, phoenixBuilds: ["2.0.100000"], problems: [] });
        expect(quiet).toEqual({ id: "quiet-part", name: "quiet-part", version: "0.1.0", abi: 2, installsReporting: 0, lastReportAt: null, phoenixBuilds: [], problems: [] });

        expect(body.pulls.pulled).toEqual({ "message-logger": { versions: ["1.3.1"], reason: "Crashes Phoenix", at: clock, removed: false } });
        expect(body.pulls.details["message-logger"]).toEqual([{ version: "1.3.1", at: clock, pulledBy: "token", user: null }]);
        // The desktop admin view doesn't list Phoenix pulls
        expect((await (await call("GET", "/v1/admin/pulls", { headers: admin })).json()).pulled).toEqual({});
    });
});
