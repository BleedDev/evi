/**
 * window.EviNative for Phoenix. Evi's Electron preload answers these from main; here the Phoenix
 * host (evi_pages.exe) does, over WebView2's message channel. What the host doesn't do yet gets a
 * calm "not on Phoenix yet" answer instead of a hang.
 */
import type { BootData } from "@shared/ipc";
import { parseThemeMeta } from "@shared/themes";

interface RawBoot {
    version: string;
    dataDir: string;
    settings: any;
    plugins: { manifest: any; source: string; }[];
    themes: { file: string; css: string; }[];
    quickCss: string;
    locale?: string;
    page?: string;
}

declare global {
    interface Window {
        chrome?: { webview?: { postMessage(m: unknown): void; addEventListener(t: "message", cb: (e: { data: any; }) => void): void; }; };
        __eviPhoenixBoot?: RawBoot;
        __eviPhoenix?: { show(page: string): void; };
        __eviPhoenixReply?: (msg: any) => void;
        /** wry's channel to evi_pages.exe */
        ipc?: { postMessage(m: string): void; };
    }
}

const post = window.ipc ? (m: string) => window.ipc!.postMessage(m) : window.chrome?.webview ? (m: string) => window.chrome!.webview!.postMessage(m) : undefined;
let nextId = 1;
const pending = new Map<number, (value: unknown) => void>();
const listeners = new Map<string, Set<(...args: any[]) => void>>();

function receive(data: any) {
    if (typeof data === "string") data = JSON.parse(data);
    if (data.id != null) {
        pending.get(data.id)?.(data.result);
        pending.delete(data.id);
    } else if (data.event) {
        for (const cb of listeners.get(data.event) ?? []) cb(...(data.args ?? []));
    }
}
window.__eviPhoenixReply = receive;
window.chrome?.webview?.addEventListener("message", ({ data }) => receive(data));

export function call<T = any>(method: string, ...args: unknown[]): Promise<T> {
    if (!post) return Promise.resolve(notHere(method) as T);
    const id = nextId++;
    return new Promise(resolve => {
        pending.set(id, resolve as any);
        post(JSON.stringify({ id, method, args }));
    });
}

export function on(event: string, cb: (...args: any[]) => void) {
    let set = listeners.get(event);
    if (!set) listeners.set(event, set = new Set());
    set.add(cb);
    return () => void set!.delete(cb);
}

const NOT_HERE = "This isn't on Evi for Phoenix yet";
function notHere(_method: string) {
    return { ok: false, error: NOT_HERE, reason: "phoenix" };
}

const raw: RawBoot = window.__eviPhoenixBoot ?? { version: EVI_VERSION, dataDir: "", settings: {}, plugins: [], themes: [], quickCss: "" };

function boot(): BootData {
    return {
        version: raw.version,
        dataDir: raw.dataDir,
        settings: raw.settings,
        plugins: raw.plugins as any,
        quickCss: raw.quickCss,
        themes: raw.themes.map(t => ({ ...parseThemeMeta(t.css, t.file), css: t.css })),
        locales: false,
    };
}

/** Methods the host answers. Everything else: subscriptions are kept for host events, calls get notHere. */
const HOSTED = new Set([
    "saveSettings", "saveQuickCss", "addThemeFromUrl", "deleteTheme", "saveTheme", "storeList", "storeInstall",
    "storeUninstall", "storeInstallTheme", "storeUninstallTheme", "storeImage", "storePreview", "storeHome", "storeRatings",
    "pluginPage", "getStars", "getAuthors", "getHealth", "openPath", "openUrl", "checkForUpdate", "accountStatus",
    "linkAccount", "openDashboard", "pickWallpaper", "readWallpaper", "removeWallpaper", "exportBackup", "openBackup",
    "applyBackup", "inbox", "markInboxRead", "announcements", "storePreviewMedia", "memoryUsage", "relaunch",
]);

const fixed: Record<string, unknown> = {
    boot,
    setLocale: () => { },
    localeCatalog: () => null,
    pluginCode: () => null,
    saveSettingsSync: (s: unknown) => void call("saveSettings", s),
    saveQuickCssSync: (css: string) => void call("saveQuickCss", css),
    reportBootOk: () => { },
    sendCrashBreadcrumb: () => { },
    markCrashSeen: () => { },
    reportIdle: () => { },
    saveFindCache: () => { },
    onBattery: async () => false,
    getCrashRecord: async () => undefined,
};

window.EviNative = new Proxy(fixed, {
    get(target, key) {
        if (typeof key !== "string") return undefined;
        if (key in target) return target[key];
        if (/^on[A-Z]/.test(key)) return (cb: (...args: any[]) => void) => on(key.slice(2, 3).toLowerCase() + key.slice(3), cb);
        if (HOSTED.has(key)) return (...args: unknown[]) => call(key, ...args);
        return async () => notHere(key);
    },
}) as any;

export const startPage = raw.page;
