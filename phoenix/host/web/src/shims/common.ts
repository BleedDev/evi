/**
 * Phoenix has no webpack and no React of its own on the page: Evi's UI gets a bundled React here,
 * where in Discord it gets Discord's.
 */
import * as ReactNS from "react";
import * as ReactDOMNS from "react-dom";
import { createRoot as reactCreateRoot } from "react-dom/client";
import * as Jsx from "react/jsx-runtime";

export const React = ReactNS;
export const ReactDOM = ReactDOMNS;
export const createRoot = reactCreateRoot;
export const JsxRuntime = Jsx;
export const onCreateRootReady = (callback: () => void) => callback();
export const onCommonReady = (callback: () => void) => callback();

export interface FluxAction {
    type: string;
    [key: string]: any;
}
export interface FluxDispatcher {
    dispatch(action: FluxAction): Promise<void>;
    subscribe(type: string, handler: (action: FluxAction) => void): void;
    unsubscribe(type: string, handler: (action: FluxAction) => void): void;
}
export const Dispatcher: FluxDispatcher = {
    dispatch: async () => { },
    subscribe: () => { },
    unsubscribe: () => { },
};

/** Discord's stores don't exist on Phoenix: callers already handle a store that isn't there */
export function getStore<T = any>(name: string): T {
    throw new Error(`Evi: could not find store ${name} (not on Phoenix)`);
}
