<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import {
  listen,
  type Event as TauriEvent,
  type UnlistenFn,
} from "@tauri-apps/api/event";

type ResultKind = "app" | "command" | "file" | "clipboard" | "plugin";
type IconName = "app" | "command" | "file" | "clip" | "plugin";
type Scope = "all" | "apps" | "commands" | "files" | "clipboard" | "plugins";

interface SearchResult {
  id: string;
  kind: ResultKind;
  title: string;
  subtitle: string;
  hint: string;
  icon: string | null;
  score: number;
}

interface PluginSource {
  id: string;
  name: string;
  html: string;
}

interface PluginRequest {
  jsonrpc?: string;
  id?: string;
  method?: string;
  params?: Record<string, unknown>;
}

const kindLabels: Record<ResultKind, string> = {
  app: "应用",
  command: "命令",
  file: "文件",
  clipboard: "剪贴板",
  plugin: "插件",
};

const kindIcons: Record<ResultKind, IconName> = {
  app: "app",
  command: "command",
  file: "file",
  clipboard: "clip",
  plugin: "plugin",
};

function fileExtension(item: SearchResult): string {
  if (item.kind !== "file") return "";

  const dot = item.title.lastIndexOf(".");
  if (dot <= 0 || dot === item.title.length - 1) return "";

  const extension = item.title.slice(dot + 1).toLowerCase();
  return /^[a-z0-9]{1,5}$/.test(extension) ? extension : "";
}

const scopeLabels: Record<Scope, string> = {
  all: "全部",
  apps: "应用",
  commands: "命令",
  files: "文件",
  clipboard: "剪贴板",
  plugins: "插件",
};

const scopeOrder: Scope[] = [
  "all",
  "apps",
  "commands",
  "files",
  "clipboard",
  "plugins",
];

const query = ref("");
const scope = ref<Scope>("all");
const items = ref<SearchResult[]>([]);
const selected = ref(0);
const composing = ref(false);
const loading = ref(true);
const errorMessage = ref("");
const appCount = ref(0);
const inputEl = ref<HTMLInputElement | null>(null);
const resultsEl = ref<HTMLDivElement | null>(null);
const pluginView = ref<PluginSource | null>(null);
const pluginFrame = ref<HTMLIFrameElement | null>(null);
let pluginPort: MessagePort | undefined;
let pluginSequence = 0;
let pluginFrameInitialized = false;

let hoverTimer: ReturnType<typeof setTimeout> | undefined;
let searchTimer: ReturnType<typeof setTimeout> | undefined;
let searchSequence = 0;
let activating = false;
let disposed = false;
const unlisteners: UnlistenFn[] = [];

const placeholder = computed(() =>
  scope.value === "clipboard"
    ? "搜索剪贴板历史…"
    : "搜索应用、命令、文件…",
);

const filtered = computed(() => items.value);

const fileExtensions = computed(() => {
  const extensions = new Map<string, string>();
  for (const item of items.value) {
    const extension = fileExtension(item);
    if (extension) {
      extensions.set(item.id, extension);
    }
  }
  return extensions;
});

const displayScope = computed<Scope>(() => {
  const trimmed = query.value.trimStart();
  return trimmed.startsWith(">") || trimmed.startsWith("＞")
    ? "commands"
    : scope.value;
});

watch(query, () => {
  window.clearTimeout(hoverTimer);
  errorMessage.value = "";
  loading.value = true;
  selected.value = 0;
  if (!composing.value) {
    scheduleSearch();
  }
});

watch(filtered, (list) => {
  if (selected.value >= list.length) {
    selected.value = Math.max(0, list.length - 1);
  }
});

function focusInput() {
  inputEl.value?.focus();
}

function scheduleSearch() {
  window.clearTimeout(searchTimer);
  searchTimer = window.setTimeout(() => {
    void runSearch();
  }, 30);
}

async function runSearch() {
  window.clearTimeout(searchTimer);
  window.clearTimeout(hoverTimer);

  const sequence = ++searchSequence;
  const requestQuery = query.value;
  const requestScope = scope.value;
  loading.value = true;

  const isCurrentRequest = () =>
    sequence === searchSequence &&
    query.value === requestQuery &&
    scope.value === requestScope;

  try {
    const results = await invoke<SearchResult[]>("search", {
      query: requestQuery,
      scope: requestScope,
    });

    if (!isCurrentRequest()) return;
    items.value = results;
    selected.value = 0;
    errorMessage.value = "";
    void nextTick(() => {
      if (resultsEl.value) resultsEl.value.scrollTop = 0;
    });
  } catch (error) {
    if (!isCurrentRequest()) return;
    window.clearTimeout(hoverTimer);
    items.value = [];
    errorMessage.value = String(error);
  } finally {
    if (isCurrentRequest()) {
      loading.value = false;
    }
  }
}

async function loadBootstrap() {
  try {
    const info = await invoke<{ appCount: number; version: string }>("bootstrap");
    appCount.value = info.appCount;
  } catch {
    // The panel remains usable even if diagnostics fail.
  }
}

function subscribe<T>(
  eventName: string,
  handler: (event: TauriEvent<T>) => void,
) {
  void listen<T>(eventName, handler)
    .then((unlisten) => {
      if (disposed) {
        unlisten();
      } else {
        unlisteners.push(unlisten);
      }
    })
    .catch(() => {
      // Event registration failure should not break the launcher.
    });
}

function onCompositionStart() {
  composing.value = true;
}

function onCompositionEnd() {
  composing.value = false;
  scheduleSearch();
}

function onRowHover(index: number) {
  window.clearTimeout(hoverTimer);
  hoverTimer = window.setTimeout(() => {
    selected.value = index;
  }, 120);
}

function clearRowHover() {
  window.clearTimeout(hoverTimer);
}

function scrollSelectedIntoView() {
  const container = resultsEl.value;
  const row = container?.querySelector<HTMLElement>(".row.selected");
  if (!container || !row) return;

  const containerRect = container.getBoundingClientRect();
  const rowRect = row.getBoundingClientRect();
  const padding = 6;

  if (rowRect.top < containerRect.top + padding) {
    container.scrollTop -= containerRect.top + padding - rowRect.top;
  } else if (rowRect.bottom > containerRect.bottom - padding) {
    container.scrollTop += rowRect.bottom - (containerRect.bottom - padding);
  }
}

function moveSelection(step: number) {
  if (filtered.value.length === 0) return;

  window.clearTimeout(hoverTimer);
  selected.value =
    (selected.value + step + filtered.value.length) % filtered.value.length;
  void nextTick(scrollSelectedIntoView);
}

function cycleScope() {
  const commandPrefix = query.value.match(/^\s*[>＞]\s*/);
  if (commandPrefix) {
    query.value = query.value.slice(commandPrefix[0].length);
  }

  const current = scopeOrder.indexOf(scope.value);
  scope.value = scopeOrder[(current + 1) % scopeOrder.length];
  selected.value = 0;
  void runSearch();
  nextTick(focusInput);
}

async function hidePanel() {
  await invoke("hide_panel");
}

async function openPlugin(pluginId: string) {
  const sequence = ++pluginSequence;
  const source = await invoke<PluginSource>("plugin_source", { id: pluginId });
  if (sequence !== pluginSequence) return;

  pluginFrameInitialized = false;
  pluginView.value = source;
  await nextTick();
}

function onPluginFrameLoad() {
  const frame = pluginFrame.value;
  const plugin = pluginView.value;
  if (!frame?.contentWindow || !plugin || pluginFrameInitialized) return;

  // A plugin can trigger same-frame navigation, which fires another `load`.
  // Only the first load gets a bridge port.
  pluginFrameInitialized = true;
  pluginPort?.close();
  const channel = new MessageChannel();
  pluginPort = channel.port1;
  channel.port1.onmessage = (event) => {
    void handlePluginMessage(event.data);
  };

  frame.contentWindow.postMessage(
    {
      type: "tao:init",
      pluginId: plugin.id,
      apiVersion: 1,
    },
    "*",
    [channel.port2],
  );
}

async function handlePluginMessage(raw: unknown) {
  const message = raw as PluginRequest;
  if (!message || message.jsonrpc !== "2.0" || !message.id) return;
  if (message.method === "ready") return;

  const port = pluginPort;
  const plugin = pluginView.value;
  if (!port || !plugin) return;

  const pluginId = plugin.id;
  const isCurrent = () => pluginPort === port && pluginView.value?.id === pluginId;
  const respond = (result: unknown) => {
    if (isCurrent()) {
      port.postMessage({ jsonrpc: "2.0", id: message.id, result });
    }
  };
  const fail = (error: unknown) => {
    if (isCurrent()) {
      port.postMessage({
        jsonrpc: "2.0",
        id: message.id,
        error: { code: "PLUGIN_ERROR", message: String(error) },
      });
    }
  };

  const key = typeof message.params?.key === "string" ? message.params.key : "";
  const value =
    typeof message.params?.value === "string" ? message.params.value : "";

  try {
    switch (message.method) {
      case "storage.get": {
        const stored = await invoke<string | null>("plugin_storage_get", {
          pluginId,
          key,
        });
        respond({ value: stored });
        return;
      }
      case "storage.set": {
        await invoke("plugin_storage_set", {
          pluginId,
          key,
          value,
        });
        respond({});
        return;
      }
      case "ui.close": {
        closePlugin();
        return;
      }
      default:
        fail(`unknown method: ${message.method}`);
    }
  } catch (error) {
    fail(error);
  }
}

function teardownPlugin() {
  pluginSequence += 1;
  pluginFrameInitialized = false;
  pluginPort?.close();
  pluginPort = undefined;
  pluginView.value = null;
}

function closePlugin() {
  teardownPlugin();
  nextTick(() => {
    void runSearch();
    focusInput();
  });
}

async function activateSelected(index = selected.value) {
  if (activating || loading.value) return;

  const item = filtered.value[index];
  if (!item) return;

  window.clearTimeout(hoverTimer);
  selected.value = index;
  activating = true;

  try {
    if (item.kind === "plugin") {
      const pluginId = item.id.startsWith("plugin:")
        ? item.id.slice("plugin:".length)
        : item.id;
      await openPlugin(pluginId);
      return;
    }

    if (item.kind === "clipboard") {
      const outcome = await invoke<{ pasted: boolean }>("clipboard_paste", {
        itemId: item.id,
      });
      // The backend hides the panel itself after a successful paste.
      if (!outcome.pasted) {
        await hidePanel();
      }
      return;
    }

    await invoke("execute", { itemId: item.id });

    if (item.id === "cmd:reindex") {
      await runSearch();
      await loadBootstrap();
      return;
    }

    await hidePanel();
  } catch (error) {
    errorMessage.value = String(error);
  } finally {
    activating = false;
  }
}

async function onKeydown(event: KeyboardEvent) {
  if (event.isComposing || composing.value) return;

  if (pluginView.value) {
    if (event.key === "Escape") {
      event.preventDefault();
      closePlugin();
    }
    return;
  }

  const target = event.target;
  if (
    target instanceof HTMLElement &&
    target.closest("button") &&
    (event.key === "Enter" || event.key === " ")
  ) {
    // Let the focused button handle its own activation.
    return;
  }

  if (event.metaKey && event.key === "/") {
    event.preventDefault();
    cycleScope();
    return;
  }

  if (event.key === "Escape") {
    event.preventDefault();
    if (query.value) {
      query.value = "";
      await nextTick();
      focusInput();
    } else {
      await hidePanel();
    }
    return;
  }

  if (event.key === "ArrowDown") {
    event.preventDefault();
    moveSelection(1);
    return;
  }

  if (event.key === "ArrowUp") {
    event.preventDefault();
    moveSelection(-1);
    return;
  }

  if (event.key === "Enter") {
    if (event.repeat) return;
    event.preventDefault();
    await activateSelected();
  }
}

onMounted(() => {
  window.addEventListener("keydown", onKeydown);
  window.addEventListener("focus", focusInput);
  nextTick(focusInput);

  void loadBootstrap();
  void runSearch();

  subscribe("panel:shown", () => {
    nextTick(focusInput);
    // Re-run after background index refreshes so newly installed apps are
    // visible the next time the panel opens.
    void runSearch();
  });

  subscribe<string>("panel:scope", (event) => {
    if (pluginView.value) {
      teardownPlugin();
    }
    if (event.payload === "clipboard") {
      scope.value = "clipboard";
      query.value = "";
      selected.value = 0;
      void runSearch();
    }
    nextTick(focusInput);
  });

  subscribe("panel:hidden", () => {
    teardownPlugin();
  });

  subscribe<number>("app-index:updated", (event) => {
    appCount.value = event.payload;
  });
});

onUnmounted(() => {
  window.removeEventListener("keydown", onKeydown);
  window.removeEventListener("focus", focusInput);
  window.clearTimeout(hoverTimer);
  window.clearTimeout(searchTimer);
  disposed = true;
  for (const unlisten of unlisteners) {
    unlisten();
  }
  unlisteners.length = 0;
  teardownPlugin();
});
</script>

<template>
  <div class="panel">
    <svg width="0" height="0" style="position: absolute" aria-hidden="true">
      <defs>
        <symbol id="i-search" viewBox="0 0 24 24">
          <circle cx="10.8" cy="10.8" r="6.4" />
          <path d="M15.6 15.6 20.5 20.5" />
        </symbol>
        <symbol id="i-app" viewBox="0 0 24 24">
          <rect x="3.5" y="4.5" width="17" height="15" rx="3" />
          <path d="M3.5 8.5h17" />
          <circle cx="6.6" cy="6.5" r=".7" fill="currentColor" stroke="none" />
        </symbol>
        <symbol id="i-command" viewBox="0 0 24 24">
          <rect x="3" y="4.5" width="18" height="15" rx="3" />
          <path d="M7 9l3.4 3L7 15" />
          <path d="M12.5 15H17" />
        </symbol>
        <symbol id="i-file" viewBox="0 0 24 24">
          <path d="M6 3.5h7l5 5v12H6z" />
          <path d="M13 3.5V9h5" />
          <path d="M9 13h6M9 16.5h4" />
        </symbol>
        <symbol id="i-clip" viewBox="0 0 24 24">
          <rect x="5" y="4.5" width="14" height="16" rx="2.5" />
          <path d="M9 3h6v3H9z" />
          <path d="M9 11h6M9 14.5h4" />
        </symbol>
        <symbol id="i-plugin" viewBox="0 0 24 24">
          <path d="M5 4h5v3h4V4h5v16H5z" />
        </symbol>
        <symbol id="i-caret" viewBox="0 0 24 24">
          <path d="M8 10l4 4 4-4" />
        </symbol>
      </defs>
    </svg>

    <template v-if="!pluginView">
    <header class="search-row" data-tauri-drag-region="deep">
      <svg class="search-icon" aria-hidden="true">
        <use href="#i-search" />
      </svg>
      <input
        ref="inputEl"
        v-model="query"
        class="search-input"
        type="text"
        role="combobox"
        aria-autocomplete="list"
        aria-controls="search-results"
        :aria-expanded="filtered.length > 0"
        :aria-activedescendant="
          filtered.length > 0 ? `result-${selected}` : undefined
        "
        :aria-label="placeholder"
        :placeholder="placeholder"
        autocomplete="off"
        spellcheck="false"
        @compositionstart="onCompositionStart"
        @compositionend="onCompositionEnd"
      />
      <button
        class="scope-pill"
        type="button"
        :aria-label="`搜索范围：${scopeLabels[displayScope]}，点击切换`"
        @click="cycleScope"
      >
        {{ scopeLabels[displayScope] }}
        <svg aria-hidden="true"><use href="#i-caret" /></svg>
      </button>
    </header>

    <div v-if="errorMessage" class="error-banner" role="alert">
      {{ errorMessage }}
    </div>

    <div
      id="search-results"
      ref="resultsEl"
      class="results"
      role="listbox"
      aria-label="搜索结果"
      :aria-busy="loading"
    >
      <button
        v-for="(item, index) in filtered"
        :id="`result-${index}`"
        :key="item.id"
        class="row"
        :class="{ selected: index === selected }"
        type="button"
        role="option"
        tabindex="-1"
        :aria-selected="index === selected"
        @mouseenter="onRowHover(index)"
        @mouseleave="clearRowHover"
        @click="activateSelected(index)"
      >
        <img v-if="item.icon" class="app-icon" :src="item.icon" alt="" />
        <span
          v-else-if="fileExtensions.get(item.id)"
          class="file-type-icon"
          :class="{ 'is-long': (fileExtensions.get(item.id)?.length ?? 0) > 3 }"
          aria-hidden="true"
        >
          {{ fileExtensions.get(item.id) }}
        </span>
        <svg v-else class="ti" aria-hidden="true">
          <use :href="`#i-${kindIcons[item.kind]}`" />
        </svg>
        <span class="row-main">
          <span class="title">{{ item.title }}</span>
          <span v-if="item.subtitle" class="subtitle">{{ item.subtitle }}</span>
        </span>
        <span class="meta">
          <span class="type">{{ kindLabels[item.kind] }}</span>
          <span class="hint">{{ item.hint }}</span>
        </span>
      </button>

      <div v-if="filtered.length === 0" class="empty">
        <template v-if="loading">正在索引应用…</template>
        <template v-else-if="!errorMessage && query">
          没有找到 · 试试输入应用名、拼音首字母或命令
        </template>
        <template v-else-if="!errorMessage">
          应用索引为空 · 试试「重新索引应用」
        </template>
      </div>
    </div>

    <footer class="footer" data-tauri-drag-region="deep">
      <div class="keys">
        <span><kbd>↑</kbd><kbd>↓</kbd>选择</span>
        <span><kbd>↵</kbd>打开</span>
        <span><kbd>⌘/</kbd>范围</span>
        <span><kbd>esc</kbd>关闭</span>
      </div>
      <span class="count">{{ filtered.length }} 项 · {{ appCount }} 应用</span>
    </footer>
    </template>

    <section v-else class="plugin-view">
      <header class="plugin-header" data-tauri-drag-region="deep">
        <button
          class="plugin-back"
          type="button"
          aria-label="返回搜索"
          @click="closePlugin"
        >
          ‹
        </button>
        <span class="plugin-name">{{ pluginView?.name }}</span>
        <span class="plugin-meta">插件</span>
      </header>
      <iframe
        ref="pluginFrame"
        class="plugin-frame"
        sandbox="allow-scripts"
        :srcdoc="pluginView?.html"
        title="插件"
        @load="onPluginFrameLoad"
      ></iframe>
    </section>
  </div>
</template>
