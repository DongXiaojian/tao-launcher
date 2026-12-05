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
}

export interface PluginSource {
  id: string;
  name: string;
  html: string;
}

export interface BootstrapInfo {
  appCount: number;
  version: string;
}

export interface PasteOutcome {
  pasted: boolean;
}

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
