/** No webpack on Phoenix: every lookup comes back empty, every wait never fires. */
export type Filter = ((value: any) => boolean) & { $code?: any; $props?: any; };
export type CodeMatcher = string | RegExp;
export interface FoundExport<T = any> { id: PropertyKey; key: string; value: T; module: any; }

const make = (..._: any[]): Filter => () => false;
export const filters = { byProps: make, byCode: make, componentByCode: make, byStoreName: make };
const never = make();

export const functionSource = (fn: Function) => Function.prototype.toString.call(fn);
export const matchesAll = (source: string, code: CodeMatcher[]) =>
    code.every(c => typeof c === "string" ? source.includes(c) : c.test(source));
export const describeFilter = (_: Filter) => "filter";
export const hotfixFilter = (..._: any[]) => never;
export const findExport = (_: Filter): FoundExport | undefined => undefined;
export const findAllExports = (_: Filter): FoundExport[] => [];
export const find = (_: Filter): any => undefined;
export const findAll = (_: Filter): any[] => [];
export const findByProps = (..._: string[]): any => undefined;
export const findByCode = (..._: CodeMatcher[]): any => undefined;
export const findComponent = (..._: CodeMatcher[]): any => undefined;
export const findStore = (_: string): any => undefined;
export const listStores = (): string[] => [];
export const pendingWaiters = (): string[] => [];
export const waitFor = (..._: any[]) => () => { };
export const waitForExport = (_: Filter) => new Promise<FoundExport>(() => { });
const missing = (what: string): any => new Proxy({}, { get: (_, key) => key === "then" ? undefined : (() => { throw new Error(`${what} isn't on Phoenix`); })() });
export const findLazy = (_: Filter, description = "export") => missing(description);
export const findByPropsLazy = (...props: string[]) => missing(`props ${props.join(", ")}`);
export const findByCodeLazy = (...code: CodeMatcher[]) => missing(`code ${code.join(", ")}`);
export const findComponentLazy = (...code: CodeMatcher[]) => missing(`component ${code.join(", ")}`);
export const findStoreLazy = (name: string) => missing(`store ${name}`);
export const findModuleIds = (..._: CodeMatcher[]): PropertyKey[] => [];
export function requireModule(_: PropertyKey): any {
    throw new Error("No webpack modules on Phoenix");
}
