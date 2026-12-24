import { afterAll, describe, expect, test } from "bun:test";
import { mkdtempSync, readFileSync, rmSync } from "fs";
import { tmpdir } from "os";
import { join } from "path";

import { completeFor, MAX_SCANS_BYTES, parseScans, putScans } from "../server/src/phoenixScans";

const dir = mkdtempSync(join(tmpdir(), "evi-phoenix-scans-"));
afterAll(() => rmSync(dir, { recursive: true, force: true }));

const BUILD = "078b3d5495255e1e";
const put = async (text: string, build = BUILD) => {
    const res = putScans(dir, build, text);
    return { status: res.status, body: await res.json() };
};
const served = (build = BUILD) => readFileSync(join(dir, "store", "phoenix-scans", `${build}.txt`), "utf8");

/** One line of each kind an Evi for Phoenix 0.4.0 keeps, from a real Phoenix 2.0.102170 */
const REAL = `# by 0.4.0
${BUILD} bars:batches1 cf7a6a0
${BUILD} calls:!7ff6 5
${BUILD} cmd:cat1 17f697a8,11,bf13460,113382f8,6140bfa
${BUILD} fonts1 14503646,17920,175a8bd4,17920
${BUILD} history-readers:4 d529a55,d52d071
${BUILD} inject:send1 f244ac0
${BUILD} menus:to_leyline1 8d4bd06
${BUILD} qw:17e8ddb9 -
${BUILD} rdata:7b0a2020226e616d65 17fee370
${BUILD} stand_in:request_new1 e367802
${BUILD} thex:48_8b_95_??_??_00_00 7646d92
${BUILD} under:dm1 98056c7,15adb31
# complete ${BUILD} 0.4.0
`;

describe("Phoenix scan answers", () => {
    test("every line Evi keeps is taken, and served so it needs no searching", async () => {
        expect(await put(REAL)).toEqual({ status: 200, body: { build: BUILD, answers: 12, added: 12 } });
        const text = served();
        // What today's Evi checks: whole (ends in a new line), and complete for its version
        expect(text.endsWith("\n")).toBe(true);
        expect(completeFor(BUILD, text)).toEqual(["0.4.0"]);
        // What older Evis read: `<build> <query> <answers>` lines; the rest isn't for them
        const answers = text.trimEnd().split("\n").filter(l => !l.startsWith("#"));
        expect(answers).toEqual(REAL.trimEnd().split("\n").filter(l => !l.startsWith("#")).sort());
    });

    test("an older Evi's upload adds to it, and its \"not there\" doesn't take a place away", async () => {
        expect(await put(`${BUILD} inject:send1 -\n${BUILD} bars:batches1 1\n${BUILD} frame:2 -\n`)).toEqual({ status: 200, body: { build: BUILD, answers: 13, added: 1 } });
        const text = served();
        expect(text).toContain(`${BUILD} inject:send1 f244ac0\n`);
        expect(text).toContain(`${BUILD} bars:batches1 1\n`);
        expect(completeFor(BUILD, text)).toEqual(["0.4.0"]);
        await put(`${BUILD} qw:17e8ddb9 9\n# complete ${BUILD} 0.4.1\n# complete 12b90a00ca396af2 0.4.2\n`);
        expect(served()).toContain(`${BUILD} qw:17e8ddb9 9\n`);
        expect(completeFor(BUILD, served())).toEqual(["0.4.0", "0.4.1"]);
    });

    test("what isn't answers for the build is refused, and nothing changes", async () => {
        const before = served();
        for (const bad of [`${BUILD} inject:send1 xyz`, `${BUILD} In:x 1`, `${BUILD} _x:1 1`, `${BUILD} a:b:c 1`, "12b90a00ca396af2 inject:send1 1", "# nothing", ""]) expect((await put(bad)).status).toBe(400);
        expect((await put(`${BUILD} calls:1 1\n`, "nope")).status).toBe(404);
        expect((await put("x".repeat(MAX_SCANS_BYTES + 1))).status).toBe(413);
        // Two uploads that fit alone but not together: Evi wouldn't take the file
        const long = (key: string) => `${BUILD} calls:${key} ${Array(75_000).fill("1234567").join(",")}\n`;
        expect((await put(long("a"), BUILD)).status).toBe(200);
        expect((await put(long("b"), BUILD)).status).toBe(413);
        expect(served()).toContain(before.split("\n")[0]);
        expect(served()).not.toContain("calls:b");
    });

    /** EVI_SCANS_FILES=<file>;<file>: answers of a real Evi, or evi_core/scans.txt (every build in it) */
    test("real files", async () => {
        for (const file of (process.env.EVI_SCANS_FILES ?? "").split(";").filter(Boolean)) {
            const lines = readFileSync(file, "utf8").split("\n").filter(Boolean);
            const builds = new Set(lines.filter(l => !l.startsWith("#")).map(l => l.slice(0, 16)));
            expect(builds.size).toBeGreaterThan(0);
            for (const build of builds) {
                const own = lines.filter(l => l.startsWith(`${build} `) || l.startsWith(`# complete ${build} `)).join("\n") + "\n";
                const parsed = parseScans(build, own);
                expect(typeof parsed === "string" ? parsed : parsed.size).toBe(new Set(own.trimEnd().split("\n").filter(l => !l.startsWith("#")).map(l => l.split(" ")[1])).size);
            }
        }
    });
});
