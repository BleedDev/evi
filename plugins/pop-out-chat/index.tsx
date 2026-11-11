import { Components, definePlugin, filters, find, findMenuGroup, getStore, Menu, React, useLocale } from "@evi/api";
import type { Filter, PluginContext } from "@evi/api";
import type { ComponentType, ReactNode } from "react";

import { CALL_CHAT_PATCH, canPopOut, channelOfKey, chatTitle, DM, mainWindowOnly, windowKey } from "./chat";
import type { ChatChannel } from "./chat";
import { t } from "./strings";

/**
 * A chat in its own window, through Discord's popout windows (the ones a popped-out call uses).
 * Dispatching POPOUT_WINDOW_OPEN with a key and a render function makes PopoutWindowStore open
 * /popout and render it there with its own React root; Discord keeps each key's size and position.
 * What's rendered is what the call popout renders: Discord's PopoutWindow (title bar, theme, layers)
 * around ChannelChat, the message list and chat bar, with the chat input type of a call's chat.
 *
 * Discord only copies <link> stylesheets into its windows, and Evi's themes, Quick CSS and plugin
 * CSS are <style> elements, so each window mirrors those from the main window while it's open.
 *
 * The window's own title bar holds the chat's name: Discord's title bar component (the window buttons
 * and a centred title) rendered here with one, in place of PopoutWindow's, which never gets a title.
 * One bar instead of a title bar with a chat header under it. Without that component, both as before.
 *
 * Keeping a window on top is Discord's own, as on a popped-out call tile: POPOUT_WINDOW_SET_ALWAYS_ON_TOP
 * with the window key, read back from PopoutWindowStore.getIsAlwaysOnTop. Desktop app only. The store
 * keeps it with each key's size and position, so a pinned chat opens pinned the next time.
 *
 * The header button comes from an export hook on HeaderBarContainer (the main chat header, which gets
 * the channel id) and a source patch on a call's chat (CallChatSidebar, the X in its header). That
 * one is code Discord fetches only when a call's chat first opens: as a lookup it counted as missing
 * until then, while a patch waiting for its module is normal. Checked October 2026.
 */

/** Discord's PopoutWindow, which asserts the window exists */
const popoutWindowFilter = filters.componentByCode("Missing guestWindow reference");
/** The message list and chat bar of a channel, { channel, guild, chatInputType } */
const channelChatFilter = filters.componentByCode("location:\"ChannelChat\"");
/** The chat input configurations, { NORMAL, SIDEBAR, OVERLAY, ... } */
const inputTypesFilter = filters.byProps("SIDEBAR", "OVERLAY_INLINE_REPLY");
/** Dropping files on the chat, { channel, draftType } */
const uploadAreaFilter = filters.componentByCode(/\{className:[\w$]+,style:[\w$]+,channel:[\w$]+,draftType:[\w$]+\}=/, "ATTACH_FILES");
/** The window title bar: { windowKey, title, leading, trailing, className }, the window buttons on its end */
const titleBarFilter = filters.componentByCode("\"data-window-chrome\":\"true\"");
/** The page header: { channelId, guildId, toolbar, ... }, with Icon, ChannelIcon and Title as statics */
const headerFilter = filters.componentByCode("isAuthenticated", "HEADER_BAR");

const WINDOW_SIZE = { defaultWidth: 440, defaultHeight: 720 };
/** DraftType.ChannelMessage */
const CHANNEL_MESSAGE_DRAFT = 0;

type Settings = typeof settings;
const settings = {
    headerButton: {
        type: "boolean",
        get label() { return t("settings.headerButton"); },
        get description() { return t("settings.headerButton.description"); },
        default: true,
    },
    shortcut: {
        type: "keybind",
        get label() { return t("settings.shortcut"); },
        get description() { return t("settings.shortcut.description"); },
        default: "",
    },
} as const;

let context: PluginContext<Settings> | undefined;
let header: any;

/** A webpack lookup kept once found; a miss is searched again at most every 10 seconds */
function lookup<T>(filter: Filter): () => T | undefined {
    let value: T | undefined;
    let missedAt = -Infinity;
    return () => {
        if (value !== undefined || performance.now() - missedAt < 10_000) return value;
        value = find<T>(filter);
        if (value === undefined) missedAt = performance.now();
        return value;
    };
}

const getPopoutWindow = lookup<ComponentType<any>>(popoutWindowFilter);
const getChannelChat = lookup<ComponentType<any>>(channelChatFilter);
const getInputTypes = lookup<Record<string, unknown>>(inputTypesFilter);
const getUploadArea = lookup<ComponentType<any>>(uploadAreaFilter);
const getTitleBar = lookup<ComponentType<any>>(titleBarFilter);

function svgIcon(paths: string[]) {
    // Called like Discord's icons: { width, height, color, className, colorClass, ... }
    return function Icon({ width = 24, height = 24, color, className, colorClass }: any) {
        const fill = typeof color === "string" ? color : color?.css ?? "currentColor";
        return (
            <svg width={width} height={height} viewBox="0 0 24 24" fill="none" className={className} aria-hidden="true">
                {paths.map(d => <path key={d} d={d} fill={fill} className={colorClass} />)}
            </svg>
        );
    };
}

// Discord's WindowLaunchIcon and ChatIcon
const PopOutIcon = svgIcon([
    "M15 2a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v6a1 1 0 1 1-2 0V4.41l-4.3 4.3a1 1 0 1 1-1.4-1.42L19.58 3H16a1 1 0 0 1-1-1Z",
    "M5 2a3 3 0 0 0-3 3v14a3 3 0 0 0 3 3h14a3 3 0 0 0 3-3v-6a1 1 0 1 0-2 0v6a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1h6a1 1 0 1 0 0-2H5Z",
]);
// Discord's PinUprightIcon and PinUprightSlashIcon, as on a popped-out call tile's stay on top button
const PinIcon = svgIcon(["M16.91 5C18.61 5 20 3.48 20 1.6v-.1a.5.5 0 0 0-.5-.5h-15a.5.5 0 0 0-.5.5v.1C4 3.49 5.38 5 7.09 5H8v4.35l-3.39 3.26A2 2 0 0 0 4 14.05V15a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-.95a2 2 0 0 0-.61-1.44L16 9.35V5h.91ZM13.37 17.25c.33 0 .56.3.5.61l-1.08 4.75a.5.5 0 0 1-.49.39h-.6a.5.5 0 0 1-.49-.39l-1.07-4.75a.5.5 0 0 1 .49-.61h2.74Z"]);
const UnpinIcon = svgIcon(["M22.7 2.7a1 1 0 0 0-1.4-1.4l-20 20a1 1 0 1 0 1.4 1.4l20-20ZM4.5 1h13.17a.5.5 0 0 1 .36.85L4.62 15.25c-.2.22-.56.2-.6-.1A1 1 0 0 1 4 15v-.95a2 2 0 0 1 .61-1.44L8 9.35V5h-.91C5.39 5 4 3.48 4 1.6v-.1c0-.28.22-.5.5-.5ZM17.77 11.05a.5.5 0 0 0-.7 0l-4.1 4.1a.5.5 0 0 0 .36.85H19a1 1 0 0 0 1-1v-.95a2 2 0 0 0-.61-1.44l-1.62-1.56ZM11.08 17.25a.5.5 0 0 0-.36.15l-.36.37a.5.5 0 0 0-.14.46l.99 4.38a.5.5 0 0 0 .49.39h.6a.5.5 0 0 0 .49-.39l1.07-4.75a.5.5 0 0 0-.49-.61h-2.3Z"]);
const ChatIcon = svgIcon(["M12 22a10 10 0 1 0-8.45-4.64c.13.19.11.44-.04.61l-2.06 2.37A1 1 0 0 0 2.2 22H12Z"]);

/** A value read from a Flux store, re-read when the store changes */
function useStore<T>(name: string, read: (store: any) => T): T {
    const subscribe = React.useCallback((onChange: () => void) => {
        const store = getStore(name);
        store?.addChangeListener?.(onChange);
        return () => store?.removeChangeListener?.(onChange);
    }, [name]);
    return React.useSyncExternalStore(subscribe, () => read(getStore(name)));
}

const getChannel = (id: string): any => getStore("ChannelStore")?.getChannel?.(id);
const titleOf = (channel: ChatChannel) => chatTitle(channel, id => getStore("UserStore")?.getUser?.(id));

function closeWindow(key: string) {
    context?.flux.dispatch({ type: "POPOUT_WINDOW_CLOSE", key });
}

function popOut(channel: ChatChannel) {
    if (!context) return;
    if (!getPopoutWindow() || !getChannelChat() || !getInputTypes()) {
        context.toast(t("toast.unavailable"), { type: "failure" });
        return;
    }
    const channelId = channel.id;
    // An open window is brought to the front instead
    context.flux.dispatch({
        type: "POPOUT_WINDOW_OPEN",
        key: windowKey(channelId),
        features: { menubar: false, toolbar: false, location: false, directories: false, ...WINDOW_SIZE },
        render: (key: string) => <ChatWindow windowKey={key} channelId={channelId} />,
    });
}

function popOutSelected() {
    const channel = getChannel(getStore("SelectedChannelStore")?.getChannelId?.() ?? "");
    if (canPopOut(channel)) popOut(channel);
    else context?.toast(t("toast.noChat"));
}

/**
 * Keeps copies of the main window's <style> elements (all but the wallpaper's) at the end of the
 * popout's <head>, in the same order, updated as themes, Quick CSS and plugins change them.
 */
function mirrorStyles(win: Window) {
    const copies = new Map<HTMLStyleElement, HTMLStyleElement>();
    let order: HTMLStyleElement[] = [];

    const sync = () => {
        const head = win.document?.head;
        if (!head) return;
        const next = Array.from(document.head.querySelectorAll("style")).filter(style => !mainWindowOnly(style.id)).map(style => {
            let copy = copies.get(style);
            if (!copy) copies.set(style, copy = win.document.createElement("style"));
            if (copy.textContent !== style.textContent) copy.textContent = style.textContent;
            if (copy.media !== style.media) copy.media = style.media;
            return copy;
        });
        const kept = new Set(next);
        for (const [style, copy] of copies) {
            if (kept.has(copy)) continue;
            copy.remove();
            copies.delete(style);
        }
        // Moving a stylesheet restyles the window, so only when one came or the order changed
        if (next.length !== order.length || next.some((copy, i) => copy !== order[i] || !copy.isConnected)) head.append(...next);
        order = next;
    };

    sync();
    const observer = new MutationObserver(sync);
    observer.observe(document.head, { childList: true, subtree: true, characterData: true });
    return () => {
        observer.disconnect();
        for (const copy of copies.values()) copy.remove();
        copies.clear();
    };
}

/** Only the desktop app can keep a window above the others */
const canKeepOnTop = () => typeof (window as any).DiscordNative?.window?.setAlwaysOnTop === "function";

/** Whether the window stays above other windows, and a way to switch that */
function useOnTop(key: string) {
    const onTop = useStore("PopoutWindowStore", store => !!store?.getIsAlwaysOnTop?.(key));
    const toggle = () => context?.flux.dispatch({ type: "POPOUT_WINDOW_SET_ALWAYS_ON_TOP", key, alwaysOnTop: !onTop });
    return { onTop, toggle, label: t(onTop ? "button.unpin" : "button.pin") };
}

/** In the title bar, before the window buttons: lit while the window is kept on top */
function PinButton({ windowKey: key }: { windowKey: string; }) {
    const { onTop, toggle, label } = useOnTop(key);
    const button = (
        <button
            type="button"
            className={"evi-pop-out-chat-pin" + (onTop ? " evi-pop-out-chat-pinned" : "")}
            aria-label={label}
            aria-pressed={onTop}
            onClick={toggle}
            // The bar maximizes the window on a double click
            onDoubleClick={e => e.stopPropagation()}
        >
            {onTop ? <UnpinIcon width={18} height={18} /> : <PinIcon width={18} height={18} />}
        </button>
    );
    const Tooltip = Components.Tooltip;
    return Tooltip ? <Tooltip text={label} position="bottom">{button}</Tooltip> : button;
}

/** The same in a chat header, when Discord has no title bar component to put it in */
function HeaderPinButton({ windowKey: key }: { windowKey: string; }) {
    const { onTop, toggle, label } = useOnTop(key);
    const Icon = header?.Icon;
    if (!Icon) return null;
    return <Icon icon={onTop ? UnpinIcon : PinIcon} tooltip={label} aria-label={label} selected={onTop} onClick={toggle} />;
}

function ChatWindow({ windowKey: key, channelId }: { windowKey: string; channelId: string; }) {
    useLocale();
    const channel = useStore("ChannelStore", store => store?.getChannel?.(channelId));
    // PopoutWindow leaves its title bar out in fullscreen; so does this one
    const fullScreen = useStore("PopoutWindowStore", store => !!store?.isWindowFullScreen?.(key));
    const guild = useStore("GuildStore", store => channel?.guild_id ? store?.getGuild?.(channel.guild_id) ?? null : null);

    React.useLayoutEffect(() => {
        const win: Window | undefined = getStore("PopoutWindowStore")?.getWindow?.(key);
        return win ? mirrorStyles(win) : undefined;
    }, [key]);

    // Deleted, or no longer visible to you
    const gone = !canPopOut(channel);
    React.useEffect(() => void (gone && closeWindow(key)), [gone, key]);

    const PopoutWindow = getPopoutWindow();
    const ChannelChat = getChannelChat();
    const UploadArea = getUploadArea();
    // Only the desktop app's windows have a title bar, as in PopoutWindow
    const TitleBar = (window as any).DiscordNative ? getTitleBar() : undefined;
    const Header = header;
    if (gone || !PopoutWindow || !ChannelChat) return null;

    const title = titleOf(channel);
    const keepOnTop = canKeepOnTop();
    return (
        <PopoutWindow windowKey={key} title={title} channelId={channel.id} withTitleBar={!TitleBar}>
            <div className="evi-pop-out-chat">
                {UploadArea && <UploadArea channel={channel} draftType={CHANNEL_MESSAGE_DRAFT} />}
                {TitleBar ? !fullScreen && (
                    <TitleBar
                        windowKey={key}
                        className="evi-pop-out-chat-title-bar"
                        trailing={keepOnTop ? <PinButton windowKey={key} /> : undefined}
                        title={<span className="evi-pop-out-chat-title"><ChatIcon width={20} height={20} /><span>{title}</span></span>}
                    />
                ) : Header && (
                    <Header aria-label={title} toolbar={keepOnTop ? <HeaderPinButton windowKey={key} /> : undefined}>
                        <Header.ChannelIcon icon={ChatIcon} aria-hidden />
                        <Header.Title>{title}</Header.Title>
                    </Header>
                )}
                <div className="evi-pop-out-chat-body">
                    <ChannelChat key={channel.id} channel={channel} guild={guild} chatInputType={getInputTypes()?.SIDEBAR} />
                </div>
            </div>
        </PopoutWindow>
    );
}

/** Lit while the chat's window is open; clicking it then brings the window to the front */
function PopOutButton({ channel }: { channel: ChatChannel; }) {
    useLocale();
    const key = windowKey(channel.id);
    const open = useStore("PopoutWindowStore", store => !!store?.getWindowOpen?.(key));
    const Icon = header?.Icon;
    if (!Icon) return null;
    const label = t(open ? "button.show" : "button.popOut");
    return <Icon icon={PopOutIcon} tooltip={label} aria-label={label} selected={open} onClick={() => popOut(channel)} />;
}

function menuItem(channel: ChatChannel) {
    // iconLeft: the icon before the label, like Pin's and Add to Favorites'. Discord's menu item takes it;
    // Evi's MenuItemProps doesn't list it, and Menu.Item hands every prop to Discord's as it is
    const iconLeft = { iconLeft: PopOutIcon };
    return <Menu.Item id="evi-pop-out-chat" label={t("menu.popOut")} action={() => popOut(channel)} {...iconLeft} />;
}

/** Next to Discord's own read and pin items, when the menu has them */
function addMenuItem(children: ReactNode[], channel: ChatChannel) {
    const group = ["mark-channel-read", "mark-read", "pin-dm", "pin-channel", "pin-thread", "close-dm"]
        .map(id => findMenuGroup(children, id))
        .find(Boolean);
    (group ?? children).push(menuItem(channel));
}

export default definePlugin({
    settings,

    patches: [CALL_CHAT_PATCH],

    /** Called by the patched call chat: its header's toolbar, with the button first */
    callChatToolbar(channel: unknown, toolbar: ReactNode) {
        if (!context?.settings.get("headerButton") || !canPopOut(channel as ChatChannel | undefined)) return toolbar;
        return <><PopOutButton channel={channel as ChatChannel} />{toolbar}</>;
    },

    // PopoutWindow's content is a centred column (align-items: center): without stretching, the chat
    // shrinks to its widest line and messages wrap a word or two at a time
    css: `
        .evi-pop-out-chat { display: flex; flex: 1 1 auto; flex-direction: column; align-self: stretch; width: 100%; height: 100%; min-height: 0; min-width: 0; position: relative;
            background: var(--background-gradient-chat, var(--background-base-lowest)); }
        /* Discord's tallest top bar: its window buttons are sized by the same variable, so they fill it */
        .evi-pop-out-chat-title-bar { flex: none; --custom-app-top-bar-height: 40px; border-bottom: 1px solid var(--border-subtle);
            background: var(--background-gradient-app-frame, var(--background-base-lowest)); }
        /* The title slot centres its content: the auto margin puts the name at the start, as in a chat header */
        .evi-pop-out-chat-title { display: flex; align-items: center; gap: 8px; min-width: 0; max-width: calc(100% - 196px);
            margin-inline-end: auto; padding-inline-start: 16px;
            color: var(--header-primary, var(--text-strong)); font-size: 16px; font-weight: 600; line-height: 20px; }
        .evi-pop-out-chat-title > svg { flex: none; color: var(--channel-icon, var(--icon-muted)); }
        .evi-pop-out-chat-title > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
        .evi-pop-out-chat-pin { display: flex; align-items: center; justify-content: center; flex: none; width: 28px; height: 28px; margin-inline: 4px 8px; padding: 0;
            border: 0; border-radius: 8px; background: none; color: var(--interactive-icon-default, var(--interactive-normal)); cursor: pointer;
            -webkit-app-region: no-drag; transition: background-color 0.15s ease, color 0.15s ease; }
        .evi-pop-out-chat-pin:hover { background: var(--background-modifier-hover, var(--background-mod-subtle)); color: var(--interactive-icon-hover, var(--interactive-hover)); }
        .evi-pop-out-chat-pin:active { transform: translateY(1px); }
        .evi-pop-out-chat-pin:focus-visible { outline: 2px solid var(--focus-primary, var(--brand-500)); outline-offset: 1px; }
        .evi-pop-out-chat-pinned, .evi-pop-out-chat-pinned:hover { background: var(--background-modifier-selected, var(--background-mod-strong)); color: var(--interactive-icon-active, var(--interactive-active)); }
        @media (prefers-reduced-motion: reduce) { .evi-pop-out-chat-pin { transition: none; } .evi-pop-out-chat-pin:active { transform: none; } }
        .evi-pop-out-chat-body { display: flex; flex: 1 1 auto; flex-direction: column; min-height: 0; min-width: 0; position: relative; }
    `,

    start(ctx) {
        context = ctx;
        ctx.onDispose(() => {
            // The windows render this plugin's components: they close with it
            for (const key of getStore("PopoutWindowStore")?.getWindowKeys?.() ?? []) {
                if (channelOfKey(key)) closeWindow(key);
            }
            context = undefined;
            header = undefined;
        });

        ctx.waitFor(headerFilter, value => void (header = value));

        // The chat header: Discord's buttons, then this one, then the search bar
        ctx.hookExport("before", headerFilter, call => {
            const props = call.args[0];
            if (!props?.channelId || props.toolbar == null || !ctx.settings.get("headerButton")) return;
            const channel = getChannel(props.channelId);
            if (!canPopOut(channel)) return;
            call.args[0] = { ...props, toolbar: <>{props.toolbar}<PopOutButton channel={channel} /></> };
        });

        ctx.contextMenu(["channel-context", "thread-context", "gdm-context"], (children, props) => {
            if (canPopOut(props.channel)) addMenuItem(children, props.channel);
        });
        // A DM in the list or its header: the menu is the other person's, with the DM as its channel
        ctx.contextMenu("user-context", (children, props) => {
            if (props.channel?.type === DM && canPopOut(props.channel)) addMenuItem(children, props.channel);
        });

        ctx.keybind("shortcut", popOutSelected);
    },

    popOut,
});
