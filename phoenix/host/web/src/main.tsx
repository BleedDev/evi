/**
 * Evi's settings pages inside Discord Phoenix: the same PageView, tabs and components as Evi on
 * Discord's Electron app, over Phoenix's settings content when an Evi row is selected.
 */
import { startPage } from "./bridge";
// Same evaluation order as Evi's renderer entry, which its circular imports rely on
import "@evi-src/renderer/ui/index";
import "@evi/api";

import { createRoot } from "react-dom/client";
import { useEffect, useState } from "react";

import { Native } from "@evi-src/renderer/native";
import { PluginManager } from "@evi-src/renderer/plugins/manager";
import { Settings } from "@evi-src/renderer/settings";
import { QuickCss } from "@evi-src/renderer/styles";
import { Themes } from "@evi-src/renderer/themes";
import { installLayerStyles } from "@evi-src/renderer/toolkit/layer";
import { ErrorBoundary } from "@evi-src/renderer/ui/components";
import { ensureStyles } from "@evi-src/renderer/ui/stylesheet";
import { pages, PageView } from "@evi-src/renderer/ui/pages";

const data = Native.boot();
Settings.init(data.settings);
installLayerStyles();
Themes.init(data.themes);
QuickCss.init(data.quickCss);
// Listed with their switches; Phoenix doesn't run plugins, so none start
PluginManager.boot(data.plugins);
ensureStyles();

let show: (page: string) => void = () => { };
window.__eviPhoenix = { show: page => show(page) };

function App() {
    const [id, setId] = useState(location.hash.slice(1) || startPage || "plugins");
    useEffect(() => {
        show = setId;
        const onHash = () => setId(location.hash.slice(1));
        addEventListener("hashchange", onHash);
        return () => removeEventListener("hashchange", onHash);
    }, []);
    const page = pages.find(p => p.id === id) ?? pages[0];
    return (
        <div className="dl-root dl-embedded evi-phoenix">
            <ErrorBoundary resetKey={page.id}><PageView page={page} /></ErrorBoundary>
        </div>
    );
}

const host = document.getElementById("app")!;
createRoot(host).render(<App />);
