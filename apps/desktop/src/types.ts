export type ResultKind = "app" | "command" | "file" | "clipboard" | "plugin";
export type IconName = "app" | "command" | "file" | "clip" | "plugin";
export type Scope =
  | "all"
  | "apps"
  | "commands"
  | "files"
  | "clipboard"
  | "plugins";

export interface SearchResult {
  id: string;
  kind: ResultKind;
  title: string;
  subtitle: string;
  hint: string;
  icon: string | null;
  score: number;
  matchType?: string | null;
}

export interface PluginSessionInfo {
  id: string;
  name: string;
  entryUrl: string;
  iconUrl: string | null;
  requestedHeight: number;
}

export type StorePluginStatus =
  | "not_installed"
  | "installed"
  | "update_available"
  | "incompatible";

export interface StorePluginItem {
  id: string;
  name: string;
  version: string;
  installedVersion: string | null;
  status: StorePluginStatus;
  compatible: boolean;
  incompatibleReason: string | null;
  isUserInstalled: boolean;
  isBuiltin: boolean;
  description: string;
  author: string;
  category: string;
  homepage: string | null;
  keywords: string[];
  permissions: string[];
  permissionReasons: Record<string, string>;
  networkAllow: string[];
  iconUrl: string | null;
  downloadUrl: string;
  sha256: string;
  sizeBytes: number;
}

export interface StoreConfig {
  registryUrl: string;
  defaultRegistryUrl: string;
}

export interface StoreCatalogResponse {
  registryUrl: string;
  defaultRegistryUrl: string;
  updatedAt: string | null;
  fromCache: boolean;
  items: StorePluginItem[];
}

export type ThemeMode = "system" | "dark" | "light";

export interface BootstrapInfo {
  appCount: number;
  version: string;
  theme: ThemeMode;
  idleAppRows: number;
}

export interface AppSettings {
  launcherHotkey: string;
  clipboardHotkey: string;
  theme: ThemeMode;
  idleAppRows: number;
  hideOnBlur: boolean;
  smartPluginInference: boolean;
  clipboardEnabled: boolean;
  clipboardRetentionDays: number;
  clipboardMaxItems: number;
}

export interface SettingsPatch {
  launcherHotkey?: string;
  clipboardHotkey?: string;
  theme?: ThemeMode;
  idleAppRows?: number;
  hideOnBlur?: boolean;
  smartPluginInference?: boolean;
  clipboardEnabled?: boolean;
  clipboardRetentionDays?: number;
  clipboardMaxItems?: number;
  launchAtLogin?: boolean;
  registryUrl?: string;
}

export interface SettingsSnapshot {
  settings: AppSettings;
  launchAtLogin: boolean;
  registryUrl: string;
  defaultRegistryUrl: string;
  accessibilityGranted: boolean;
  launcherHotkeyError: string | null;
  clipboardHotkeyError: string | null;
  appCount: number;
  pluginCount: number;
  clipboardCount: number;
  version: string;
}

export interface PasteOutcome {
  pasted: boolean;
}

export interface HighlightSegment {
  text: string;
  matched: boolean;
}

export const GRID_COLS = 8;
export const MAX_IDLE_APP_GRID_ITEMS = GRID_COLS * 4;
export const MAX_SEARCH_APP_GRID_ITEMS = GRID_COLS * 2;

export const KIND_LABELS: Record<ResultKind, string> = {
  app: "应用",
  command: "命令",
  file: "文件",
  clipboard: "剪贴板",
  plugin: "插件",
};

export const KIND_ICONS: Record<ResultKind, IconName> = {
  app: "app",
  command: "command",
  file: "file",
  clipboard: "clip",
  plugin: "plugin",
};

export const SCOPE_LABELS: Record<Scope, string> = {
  all: "全部",
  apps: "应用",
  commands: "命令",
  files: "文件",
  clipboard: "剪贴板",
  plugins: "插件",
};

export const SCOPE_ORDER: readonly Scope[] = [
  "all",
  "apps",
  "commands",
  "files",
  "clipboard",
  "plugins",
];

const COMMAND_PREFIX_RE = /^\s*[>＞]\s*/;

export function hasCommandPrefix(query: string): boolean {
  return COMMAND_PREFIX_RE.test(query);
}

export function stripCommandPrefix(query: string): string {
  return query.replace(COMMAND_PREFIX_RE, "");
}

export function getFileExtension(item: SearchResult): string {
  if (item.kind !== "file") return "";

  const dot = item.title.lastIndexOf(".");
  if (dot <= 0 || dot === item.title.length - 1) return "";

  const extension = item.title.slice(dot + 1).toLowerCase();
  return /^[a-z0-9]{1,5}$/.test(extension) ? extension : "";
}

export function splitHighlight(
  text: string,
  rawQuery: string,
): HighlightSegment[] {
  const query = stripCommandPrefix(rawQuery).trim();
  if (!query || !text) {
    return [{ text, matched: false }];
  }

  const index = text.toLowerCase().indexOf(query.toLowerCase());
  if (index === -1) {
    return [{ text, matched: false }];
  }

  const end = index + query.length;
  const parts: HighlightSegment[] = [];
  if (index > 0) {
    parts.push({ text: text.slice(0, index), matched: false });
  }
  parts.push({ text: text.slice(index, end), matched: true });
  if (end < text.length) {
    parts.push({ text: text.slice(end), matched: false });
  }
  return parts;
}
