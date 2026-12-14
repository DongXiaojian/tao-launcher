<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import AppGridTile from "./components/AppGridTile.vue";
import IconSprite from "./components/IconSprite.vue";
import PluginHost from "./components/PluginHost.vue";
import PluginStore from "./components/PluginStore.vue";
import ResultRow from "./components/ResultRow.vue";
import SettingsView from "./components/SettingsView.vue";
import {
  createEventRegistry,
  executeItem,
  fetchBootstrap,
  hideLauncherPanel,
  openPluginSession,
  pasteClipboardItem,
  searchItems,
  setPanelHeight,
} from "./lib/ipc";
import {
  GRID_COLS,
  KIND_LABELS,
  MAX_SEARCH_APP_GRID_ITEMS,
  SCOPE_LABELS,
  SCOPE_ORDER,
  hasCommandPrefix,
  stripCommandPrefix,
  type AppSettings,
  type PluginSessionInfo,
  type Scope,
  type SearchResult,
  type ThemeMode,
} from "./types";

const MAX_BODY_HEIGHT = 464;
const PLUGIN_PANEL_HEIGHT = 500;
const STORE_PANEL_HEIGHT = 560;
const SETTINGS_PANEL_HEIGHT = 560;

const query = ref("");
const scope = ref<Scope>("all");
const items = ref<SearchResult[]>([]);
const selected = ref(0);
const composing = ref(false);
const loading = ref(true);
const entering = ref(false);
const errorMessage = ref("");
const appCount = ref(0);

const headerEl = ref<HTMLElement | null>(null);
const errorEl = ref<HTMLElement | null>(null);
const inputEl = ref<HTMLInputElement | null>(null);
const resultsEl = ref<HTMLDivElement | null>(null);
const resultsContentEl = ref<HTMLDivElement | null>(null);
const footerEl = ref<HTMLElement | null>(null);
const pluginView = ref<PluginSessionInfo | null>(null);
const pluginInitialQuery = ref("");
const pluginMatchType = ref<string | null>(null);
const storeView = ref(false);
const settingsView = ref(false);
const themePreference = ref<ThemeMode>("system");
const idleAppRows = ref(4);
const systemPrefersLight = ref(
  typeof window !== "undefined" &&
    window.matchMedia("(prefers-color-scheme: light)").matches,
);

let themeMediaQuery: MediaQueryList | undefined;

let pluginSequence = 0;
let enterTimer: ReturnType<typeof setTimeout> | undefined;
let hoverTimer: ReturnType<typeof setTimeout> | undefined;
let searchTimer: ReturnType<typeof setTimeout> | undefined;
let searchSequence = 0;
let activating = false;
let lastMouseX = -1;
let lastMouseY = -1;
let lastPanelHeight = 0;
const events = createEventRegistry();

const isIdle = computed(() => query.value.trim().length === 0);

const placeholder = computed(() =>
  scope.value === "clipboard"
    ? "搜索剪贴板历史…"
    : "搜索应用、文件、剪贴板或插件…",
);

const displayScope = computed<Scope>(() =>
  hasCommandPrefix(query.value) ? "commands" : scope.value,
);

// Zone 1 (Top): Applications rendered as an 8-column icon grid
// (up to 4 rows / 32 apps when idle or in Apps scope; up to 2 rows / 16 apps during mixed search).
const resolvedTheme = computed<"light" | "dark">(() => {
  if (themePreference.value === "light" || themePreference.value === "dark") {
    return themePreference.value;
  }
  return systemPrefersLight.value ? "light" : "dark";
});

const maxAppGridItems = computed(() =>
  isIdle.value || displayScope.value === "apps"
    ? Math.min(Math.max(idleAppRows.value, 2), 4) * GRID_COLS
    : MAX_SEARCH_APP_GRID_ITEMS,
);

const appItems = computed(() =>
  items.value
    .filter((item) => item.kind === "app")
    .slice(0, maxAppGridItems.value),
);

// Zone 2a (Lower): Native plugins rendered in their own dedicated section.
const pluginItems = computed(() =>
  items.value.filter((item) => item.kind === "plugin"),
);

// Zone 2b (Lower): File results rendered row-by-row.
const fileItems = computed(() =>
  items.value.filter((item) => item.kind === "file"),
);

// Zone 2c (Lower): Commands and clipboard history rendered row-by-row.
const otherItems = computed(() =>
  items.value.filter(
    (item) =>
      item.kind !== "app" && item.kind !== "plugin" && item.kind !== "file",
  ),
);

const pluginOffset = computed(() => appItems.value.length);
const fileOffset = computed(
  () => pluginOffset.value + pluginItems.value.length,
);
const otherOffset = computed(() => fileOffset.value + fileItems.value.length);
const lowerItemCount = computed(
  () =>
    pluginItems.value.length + fileItems.value.length + otherItems.value.length,
);

const orderedItems = computed(() => [
  ...appItems.value,
  ...pluginItems.value,
  ...fileItems.value,
  ...otherItems.value,
]);

const pluginSectionTitle = computed(() =>
  pluginItems.value.length > 0 &&
  pluginItems.value.every((item) => Boolean(item.matchType))
    ? "推荐插件"
    : "插件",
);

const otherSectionTitle = computed(() => {
  if (otherItems.value.length === 0) return "";
  const firstKind = otherItems.value[0].kind;
  const sameKind = otherItems.value.every((item) => item.kind === firstKind);
  return sameKind ? KIND_LABELS[firstKind] : "功能与记录";
});

const inAppGrid = computed(
  () => appItems.value.length > 0 && selected.value < appItems.value.length,
);

const statusSummary = computed(() => {
  if (isIdle.value && (displayScope.value === "all" || displayScope.value === "apps")) {
    return `常用 ${appItems.value.length} 项 · 共 ${appCount.value} 应用`;
  }
  if (appItems.value.length > 0 && lowerItemCount.value > 0) {
    return `${appItems.value.length} 应用 · ${lowerItemCount.value} 条目`;
  }
  return `${orderedItems.value.length} 项 · 共 ${appCount.value} 应用`;
});

watch([query, scope], ([, nextScope], [, prevScope]) => {
  window.clearTimeout(hoverTimer);
  errorMessage.value = "";
  loading.value = true;
  selected.value = 0;
  if (composing.value) return;

  if (nextScope !== prevScope || query.value === "") {
    void runSearch();
  } else {
    scheduleSearch();
  }
});

watch(orderedItems, (list) => {
  if (selected.value >= list.length) {
    selected.value = Math.max(0, list.length - 1);
  }
  void nextTick(syncPanelHeight);
});

watch(themePreference, applyThemePreference, { immediate: true });

watch([pluginView, storeView, settingsView, errorMessage, loading], () => {
  void nextTick(syncPanelHeight);
});

function applyThemePreference(mode: ThemeMode) {
  if (mode === "light" || mode === "dark") {
    document.documentElement.dataset.theme = mode;
  } else {
    delete document.documentElement.dataset.theme;
  }
}

function onSystemThemeChange(event: MediaQueryListEvent) {
  systemPrefersLight.value = event.matches;
}

function syncPanelHeight() {
  let target: number;
  if (pluginView.value) {
    target = pluginView.value.requestedHeight ?? PLUGIN_PANEL_HEIGHT;
  } else if (storeView.value) {
    target = STORE_PANEL_HEIGHT;
  } else if (settingsView.value) {
    target = SETTINGS_PANEL_HEIGHT;
  } else {
    const headerH = headerEl.value?.offsetHeight ?? 60;
    const errorH = errorEl.value?.offsetHeight ?? 0;
    const contentH =
      resultsContentEl.value?.offsetHeight ??
      resultsEl.value?.scrollHeight ??
      180;
    const bodyH = Math.min(contentH, MAX_BODY_HEIGHT);
    const footerH = footerEl.value?.offsetHeight ?? 36;
    target = Math.ceil(headerH + errorH + bodyH + footerH);
  }

  if (Math.abs(target - lastPanelHeight) >= 1) {
    lastPanelHeight = target;
    void setPanelHeight(target).catch(() => {});
  }
}

function focusInput() {
  inputEl.value?.focus();
}

function triggerEntrance() {
  window.clearTimeout(enterTimer);
  entering.value = true;
  enterTimer = window.setTimeout(() => {
    entering.value = false;
  }, 140);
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
    const results = await searchItems(requestQuery, requestScope);
    if (!isCurrentRequest()) return;

    items.value = results;
    selected.value = 0;
    errorMessage.value = "";
    void nextTick(() => {
      if (resultsEl.value) resultsEl.value.scrollTop = 0;
      syncPanelHeight();
    });
  } catch (error) {
    if (!isCurrentRequest()) return;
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
    const info = await fetchBootstrap();
    appCount.value = info.appCount;
    themePreference.value = info.theme;
    idleAppRows.value = info.idleAppRows;
  } catch {
    // Diagnostics failure must not break the launcher panel.
  }
}

function onCompositionStart() {
  composing.value = true;
}

function onCompositionEnd() {
  composing.value = false;
  scheduleSearch();
}

function onItemHover(index: number, event: MouseEvent) {
  if (event.clientX === lastMouseX && event.clientY === lastMouseY) return;
  lastMouseX = event.clientX;
  lastMouseY = event.clientY;

  if (selected.value === index) return;
  window.clearTimeout(hoverTimer);
  hoverTimer = window.setTimeout(() => {
    selected.value = index;
  }, 60);
}

function clearItemHover() {
  window.clearTimeout(hoverTimer);
}

function scrollSelectedIntoView() {
  const container = resultsEl.value;
  const active = container?.querySelector<HTMLElement>(
    `#result-${selected.value}`,
  );
  if (!container || !active) return;

  const containerRect = container.getBoundingClientRect();
  const activeRect = active.getBoundingClientRect();
  const padding = 8;

  if (activeRect.top < containerRect.top + padding) {
    container.scrollTop -= containerRect.top + padding - activeRect.top;
  } else if (activeRect.bottom > containerRect.bottom - padding) {
    container.scrollTop += activeRect.bottom - (containerRect.bottom - padding);
  }
}

function selectIndex(nextIndex: number) {
  window.clearTimeout(hoverTimer);
  selected.value = nextIndex;
  void nextTick(scrollSelectedIntoView);
}

function cycleScope() {
  if (hasCommandPrefix(query.value)) {
    query.value = stripCommandPrefix(query.value);
  }
  const current = SCOPE_ORDER.indexOf(scope.value);
  scope.value = SCOPE_ORDER[(current + 1) % SCOPE_ORDER.length];
  nextTick(focusInput);
}

function clearQuery() {
  query.value = "";
  nextTick(focusInput);
}

async function openPlugin(
  pluginId: string,
  initialQuery = "",
  matchType: string | null = null,
) {
  const sequence = ++pluginSequence;
  const session = await openPluginSession(pluginId);
  if (sequence !== pluginSequence) return;
  storeView.value = false;
  settingsView.value = false;
  pluginInitialQuery.value = initialQuery;
  pluginMatchType.value = matchType;
  lastPanelHeight = session.requestedHeight;
  pluginView.value = session;
}

function openStore() {
  teardownPlugin();
  settingsView.value = false;
  errorMessage.value = "";
  storeView.value = true;
}

function closeStore() {
  storeView.value = false;
  nextTick(() => {
    void runSearch();
    focusInput();
  });
}

function openSettings() {
  teardownPlugin();
  storeView.value = false;
  errorMessage.value = "";
  settingsView.value = true;
}

function closeSettings() {
  settingsView.value = false;
  nextTick(() => {
    void runSearch();
    void loadBootstrap();
    focusInput();
  });
}

async function openPluginFromStore(pluginId: string) {
  try {
    await openPlugin(pluginId);
  } catch (error) {
    storeView.value = false;
    errorMessage.value = String(error);
  }
}

function onPluginResize(height: number) {
  if (pluginView.value) {
    pluginView.value.requestedHeight = height;
  }
  lastPanelHeight = height;
}

function teardownPlugin() {
  pluginSequence += 1;
  pluginView.value = null;
  pluginInitialQuery.value = "";
  pluginMatchType.value = null;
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

  const item = orderedItems.value[index];
  if (!item) return;

  window.clearTimeout(hoverTimer);
  selected.value = index;
  activating = true;

  try {
    if (item.id === "cmd:settings") {
      openSettings();
      return;
    }

    if (item.id === "cmd:plugin-store") {
      openStore();
      return;
    }

    if (item.kind === "plugin") {
      const pluginId = item.id.startsWith("plugin:")
        ? item.id.slice("plugin:".length)
        : item.id;
      const inferredMatchType = item.matchType ?? null;
      const payload = inferredMatchType
        ? stripCommandPrefix(query.value).trim()
        : "";
      await openPlugin(pluginId, payload, inferredMatchType);
      return;
    }

    if (item.kind === "clipboard") {
      const outcome = await pasteClipboardItem(item.id);
      if (!outcome.pasted) {
        await hideLauncherPanel();
      }
      return;
    }

    await executeItem(item.id);

    if (item.id === "cmd:reindex" || item.id === "cmd:reload-plugins") {
      await runSearch();
      await loadBootstrap();
      return;
    }

    await hideLauncherPanel();
  } catch (error) {
    errorMessage.value = String(error);
  } finally {
    activating = false;
  }
}

function handleNavigationKey(event: KeyboardEvent): boolean {
  const appsLen = appItems.value.length;
  const rowsLen = lowerItemCount.value;
  const totalLen = appsLen + rowsLen;
  if (totalLen === 0) return false;

  const idx = selected.value;

  // 2D Grid navigation when selection is in the top App Icon Grid
  if (appsLen > 0 && idx < appsLen) {
    const input = inputEl.value;
    const atInputEnd =
      !input ||
      (input.selectionStart === query.value.length &&
        input.selectionEnd === query.value.length);

    if (event.key === "ArrowRight" && (!query.value || atInputEnd)) {
      event.preventDefault();
      if (idx + 1 < appsLen) {
        selectIndex(idx + 1);
      } else if (rowsLen > 0) {
        selectIndex(appsLen);
      }
      return true;
    }

    if (event.key === "ArrowLeft" && (!query.value || idx > 0)) {
      if (idx > 0) {
        event.preventDefault();
        selectIndex(idx - 1);
        return true;
      }
      return false;
    }

    if (event.key === "ArrowDown") {
      event.preventDefault();
      const currentRow = Math.floor(idx / GRID_COLS);
      const lastGridRow = Math.floor((appsLen - 1) / GRID_COLS);

      if (currentRow < lastGridRow) {
        selectIndex(Math.min(idx + GRID_COLS, appsLen - 1));
      } else if (rowsLen > 0) {
        selectIndex(appsLen);
      } else {
        selectIndex(idx % GRID_COLS);
      }
      return true;
    }

    if (event.key === "ArrowUp") {
      event.preventDefault();
      if (idx >= GRID_COLS) {
        selectIndex(idx - GRID_COLS);
      } else if (rowsLen > 0) {
        selectIndex(totalLen - 1);
      } else if (appsLen > GRID_COLS) {
        const lastRowStart =
          Math.floor((appsLen - 1) / GRID_COLS) * GRID_COLS;
        selectIndex(Math.min(lastRowStart + (idx % GRID_COLS), appsLen - 1));
      }
      return true;
    }

    return false;
  }

  // 1D Row navigation when selection is in the lower File / Item list
  if (rowsLen > 0) {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      if (idx + 1 < totalLen) {
        selectIndex(idx + 1);
      } else {
        selectIndex(0);
      }
      return true;
    }

    if (event.key === "ArrowUp") {
      event.preventDefault();
      if (idx > appsLen) {
        selectIndex(idx - 1);
      } else if (appsLen > 0) {
        const lastRowStart =
          Math.floor((appsLen - 1) / GRID_COLS) * GRID_COLS;
        selectIndex(lastRowStart);
      } else {
        selectIndex(totalLen - 1);
      }
      return true;
    }
  }

  return false;
}

async function onKeydown(event: KeyboardEvent) {
  if (event.isComposing || composing.value) return;

  if (storeView.value || settingsView.value) {
    return;
  }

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
    return;
  }

  if (event.metaKey && event.key === ",") {
    event.preventDefault();
    openSettings();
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
      await hideLauncherPanel();
    }
    return;
  }

  if (handleNavigationKey(event)) {
    return;
  }

  if (event.key === "Enter" && !event.repeat) {
    event.preventDefault();
    await activateSelected();
  }
}

onMounted(() => {
  window.addEventListener("keydown", onKeydown);
  window.addEventListener("focus", focusInput);
  themeMediaQuery = window.matchMedia("(prefers-color-scheme: light)");
  themeMediaQuery.addEventListener("change", onSystemThemeChange);
  nextTick(() => {
    focusInput();
    syncPanelHeight();
  });

  void loadBootstrap();
  void runSearch();

  events.on("panel:shown", () => {
    triggerEntrance();
    nextTick(() => {
      focusInput();
      syncPanelHeight();
    });
    void runSearch();
  });

  events.on<string>("panel:scope", (event) => {
    if (pluginView.value) {
      teardownPlugin();
    }
    storeView.value = false;
    settingsView.value = false;
    if (event.payload === "clipboard") {
      scope.value = "clipboard";
      query.value = "";
    }
    nextTick(focusInput);
  });

  events.on("panel:store", () => {
    openStore();
  });

  events.on("panel:settings", () => {
    openSettings();
  });

  events.on<AppSettings>("settings:updated", (event) => {
    themePreference.value = event.payload.theme;
    idleAppRows.value = event.payload.idleAppRows;
    if (!pluginView.value && !storeView.value && !settingsView.value) {
      void runSearch();
    }
  });

  events.on("panel:hidden", () => {
    teardownPlugin();
    storeView.value = false;
    settingsView.value = false;
  });

  events.on("plugins:updated", () => {
    if (!pluginView.value && !storeView.value && !settingsView.value) {
      void runSearch();
    }
  });

  events.on<number>("app-index:updated", (event) => {
    appCount.value = event.payload;
    if (!pluginView.value && !storeView.value && !settingsView.value) {
      void runSearch();
    }
  });
});

onUnmounted(() => {
  window.removeEventListener("keydown", onKeydown);
  window.removeEventListener("focus", focusInput);
  themeMediaQuery?.removeEventListener("change", onSystemThemeChange);
  window.clearTimeout(enterTimer);
  window.clearTimeout(hoverTimer);
  window.clearTimeout(searchTimer);
  events.dispose();
  teardownPlugin();
});
</script>

<template>
  <div class="panel" :class="{ 'is-entering': entering }">
    <IconSprite />

    <template v-if="!pluginView && !storeView && !settingsView">
      <header ref="headerEl" class="search-row" data-tauri-drag-region="deep">
        <svg class="search-icon stroke-icon" aria-hidden="true">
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
          :aria-expanded="orderedItems.length > 0"
          :aria-activedescendant="
            orderedItems.length > 0 ? `result-${selected}` : undefined
          "
          :aria-label="placeholder"
          :placeholder="placeholder"
          autocomplete="off"
          spellcheck="false"
          @compositionstart="onCompositionStart"
          @compositionend="onCompositionEnd"
        />
        <button
          v-if="query"
          class="clear-btn"
          type="button"
          aria-label="清空搜索"
          @click="clearQuery"
        >
          ×
        </button>
        <button
          class="scope-pill"
          type="button"
          :aria-label="`搜索范围：${SCOPE_LABELS[displayScope]}，点击切换`"
          @click="cycleScope"
        >
          {{ SCOPE_LABELS[displayScope] }}
          <svg class="stroke-icon" aria-hidden="true">
            <use href="#i-caret" />
          </svg>
        </button>
      </header>

      <div v-if="errorMessage" ref="errorEl" class="error-banner" role="alert">
        {{ errorMessage }}
      </div>

      <div
        id="search-results"
        ref="resultsEl"
        class="panel-body"
        role="listbox"
        aria-label="搜索结果"
        :aria-busy="loading"
      >
        <div ref="resultsContentEl" class="panel-body-inner">
        <!-- Top Level: App Icon Grid (8×4 idle / 8×2 search) -->
        <section
          v-if="appItems.length > 0"
          class="section-block"
          :aria-label="isIdle ? '常用应用' : '应用'"
        >
          <div class="section-header">
            <span class="section-title">{{ isIdle ? "常用应用" : "应用" }}</span>
            <span v-if="!isIdle" class="section-count">{{ appItems.length }} 项</span>
          </div>
          <div class="app-grid">
            <AppGridTile
              v-for="(item, idx) in appItems"
              :key="item.id"
              :item="item"
              :index="idx"
              :selected="idx === selected"
              :query="query"
              @hover="onItemHover"
              @leave="clearItemHover"
              @activate="activateSelected"
            />
          </div>
        </section>

        <!-- Lower Level: Native Plugins (Dedicated Section) -->
        <section
          v-if="pluginItems.length > 0"
          class="section-block"
          aria-label="插件"
        >
          <div class="section-header">
            <span class="section-title">{{ pluginSectionTitle }}</span>
            <span class="section-header-right">
              <button
                class="section-action"
                type="button"
                @click="openStore"
              >
                插件商店 →
              </button>
              <span class="section-count">{{ pluginItems.length }} 项</span>
            </span>
          </div>
          <div class="row-list">
            <ResultRow
              v-for="(item, idx) in pluginItems"
              :key="item.id"
              :item="item"
              :index="pluginOffset + idx"
              :selected="pluginOffset + idx === selected"
              :query="query"
              @hover="onItemHover"
              @leave="clearItemHover"
              @activate="activateSelected"
            />
          </div>
        </section>

        <!-- Lower Level: File Results (Row by Row) -->
        <section
          v-if="fileItems.length > 0"
          class="section-block"
          aria-label="文件"
        >
          <div class="section-header">
            <span class="section-title">文件</span>
            <span class="section-count">{{ fileItems.length }} 项</span>
          </div>
          <div class="row-list">
            <ResultRow
              v-for="(item, idx) in fileItems"
              :key="item.id"
              :item="item"
              :index="fileOffset + idx"
              :selected="fileOffset + idx === selected"
              :query="query"
              @hover="onItemHover"
              @leave="clearItemHover"
              @activate="activateSelected"
            />
          </div>
        </section>

        <!-- Lower Level: Plugins, Commands & Clipboard (Row by Row) -->
        <section
          v-if="otherItems.length > 0"
          class="section-block"
          :aria-label="otherSectionTitle"
        >
          <div class="section-header">
            <span class="section-title">{{ otherSectionTitle }}</span>
            <span class="section-count">{{ otherItems.length }} 项</span>
          </div>
          <div class="row-list">
            <ResultRow
              v-for="(item, idx) in otherItems"
              :key="item.id"
              :item="item"
              :index="otherOffset + idx"
              :selected="otherOffset + idx === selected"
              :query="query"
              @hover="onItemHover"
              @leave="clearItemHover"
              @activate="activateSelected"
            />
          </div>
        </section>

        <div v-if="orderedItems.length === 0" class="empty">
          <template v-if="loading">正在索引应用…</template>
          <template v-else-if="!errorMessage && isIdle && displayScope === 'files'">
            输入文件名关键词开始检索…
          </template>
          <template v-else-if="!errorMessage && isIdle && displayScope === 'clipboard'">
            暂无剪贴板记录
          </template>
          <template v-else-if="!errorMessage && isIdle && displayScope === 'plugins'">
            <span>暂无已安装插件</span>
            <button
              class="inline-action-btn"
              type="button"
              @click="openStore"
            >
              前往插件商店
            </button>
          </template>
          <template v-else-if="!errorMessage && query">
            没有找到匹配项 · 试试应用名、拼音首字母或输入 <kbd>&gt;</kbd> 运行命令
          </template>
          <template v-else-if="!errorMessage">
            应用索引为空 · 试试「重新索引应用」
          </template>
        </div>
        </div>
      </div>

      <footer ref="footerEl" class="footer" data-tauri-drag-region="deep">
        <div class="keys">
          <span v-if="inAppGrid">
            <kbd>←</kbd><kbd>→</kbd><kbd>↑</kbd><kbd>↓</kbd>选择应用
          </span>
          <span v-else><kbd>↑</kbd><kbd>↓</kbd>选择</span>
          <span><kbd>↩</kbd>打开</span>
          <span><kbd>⌘/</kbd>范围</span>
          <span><kbd>⌘,</kbd>设置</span>
          <span><kbd>⎋</kbd>{{ query ? "清空" : "关闭" }}</span>
        </div>
        <span class="count">{{ statusSummary }}</span>
      </footer>
    </template>

    <SettingsView
      v-else-if="settingsView"
      @close="closeSettings"
      @open-store="openStore"
    />

    <PluginStore
      v-else-if="storeView"
      @close="closeStore"
      @open-plugin="openPluginFromStore"
    />

    <PluginHost
      v-else-if="pluginView"
      :key="pluginView.id"
      :plugin="pluginView"
      :initial-query="pluginInitialQuery"
      :match-type="pluginMatchType"
      :theme="resolvedTheme"
      @close="closePlugin"
      @resize="onPluginResize"
    />
  </div>
</template>
