<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import IconSprite from "./components/IconSprite.vue";
import PluginHost from "./components/PluginHost.vue";
import ResultRow from "./components/ResultRow.vue";
import {
  createEventRegistry,
  executeItem,
  fetchBootstrap,
  fetchPluginSource,
  hideLauncherPanel,
  pasteClipboardItem,
  searchItems,
} from "./lib/ipc";
import {
  SCOPE_LABELS,
  SCOPE_ORDER,
  hasCommandPrefix,
  stripCommandPrefix,
  type PluginSource,
  type Scope,
  type SearchResult,
} from "./types";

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

let pluginSequence = 0;
let hoverTimer: ReturnType<typeof setTimeout> | undefined;
let searchTimer: ReturnType<typeof setTimeout> | undefined;
let searchSequence = 0;
let activating = false;
const events = createEventRegistry();

const placeholder = computed(() =>
  scope.value === "clipboard"
    ? "搜索剪贴板历史…"
    : "搜索应用、命令、文件…",
);

const displayScope = computed<Scope>(() =>
  hasCommandPrefix(query.value) ? "commands" : scope.value,
);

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

watch(items, (list) => {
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
    const results = await searchItems(requestQuery, requestScope);
    if (!isCurrentRequest()) return;

    items.value = results;
    selected.value = 0;
    errorMessage.value = "";
    void nextTick(() => {
      if (resultsEl.value) resultsEl.value.scrollTop = 0;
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
  if (items.value.length === 0) return;

  window.clearTimeout(hoverTimer);
  selected.value =
    (selected.value + step + items.value.length) % items.value.length;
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

async function openPlugin(pluginId: string) {
  const sequence = ++pluginSequence;
  const source = await fetchPluginSource(pluginId);
  if (sequence !== pluginSequence) return;
  pluginView.value = source;
}

function teardownPlugin() {
  pluginSequence += 1;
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

  const item = items.value[index];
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
      const outcome = await pasteClipboardItem(item.id);
      if (!outcome.pasted) {
        await hideLauncherPanel();
      }
      return;
    }

    await executeItem(item.id);

    if (item.id === "cmd:reindex") {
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

  if (event.key === "Enter" && !event.repeat) {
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

  events.on("panel:shown", () => {
    nextTick(focusInput);
    void runSearch();
  });

  events.on<string>("panel:scope", (event) => {
    if (pluginView.value) {
      teardownPlugin();
    }
    if (event.payload === "clipboard") {
      scope.value = "clipboard";
      query.value = "";
    }
    nextTick(focusInput);
  });

  events.on("panel:hidden", teardownPlugin);

  events.on<number>("app-index:updated", (event) => {
    appCount.value = event.payload;
    if (!pluginView.value) {
      void runSearch();
    }
  });
});

onUnmounted(() => {
  window.removeEventListener("keydown", onKeydown);
  window.removeEventListener("focus", focusInput);
  window.clearTimeout(hoverTimer);
  window.clearTimeout(searchTimer);
  events.dispose();
  teardownPlugin();
});
</script>

<template>
  <div class="panel">
    <IconSprite />

    <template v-if="!pluginView">
      <header class="search-row" data-tauri-drag-region="deep">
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
          :aria-expanded="items.length > 0"
          :aria-activedescendant="
            items.length > 0 ? `result-${selected}` : undefined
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
          :aria-label="`搜索范围：${SCOPE_LABELS[displayScope]}，点击切换`"
          @click="cycleScope"
        >
          {{ SCOPE_LABELS[displayScope] }}
          <svg class="stroke-icon" aria-hidden="true">
            <use href="#i-caret" />
          </svg>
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
        <ResultRow
          v-for="(item, index) in items"
          :key="item.id"
          :item="item"
          :index="index"
          :selected="index === selected"
          @hover="onRowHover"
          @leave="clearRowHover"
          @activate="activateSelected"
        />

        <div v-if="items.length === 0" class="empty">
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
        <span class="count">{{ items.length }} 项 · {{ appCount }} 应用</span>
      </footer>
    </template>

    <PluginHost
      v-else
      :key="pluginView.id"
      :plugin="pluginView"
      @close="closePlugin"
    />
  </div>
</template>
