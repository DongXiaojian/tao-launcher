<script setup lang="ts">
import { onMounted, onUnmounted, ref } from "vue";
import { callPluginBridge, closePluginSession } from "../lib/ipc";
import type { PluginSessionInfo } from "../types";

interface PluginRequest {
  jsonrpc?: string;
  id?: string;
  method?: string;
  params?: Record<string, unknown>;
}

const HANDSHAKE_TIMEOUT_MS = 5_000;

const props = defineProps<{
  plugin: PluginSessionInfo;
  initialQuery: string;
}>();

const emit = defineEmits<{
  close: [];
  resize: [height: number];
}>();

const frameEl = ref<HTMLIFrameElement | null>(null);
const frameReloadKey = ref(0);
const headerIconFailed = ref(false);
const handshakeReady = ref(false);
const timedOut = ref(false);
const toastMessage = ref("");

let port: MessagePort | undefined;
let initialized = false;
let unmounted = false;
let handshakeTimer: ReturnType<typeof setTimeout> | undefined;
let toastTimer: ReturnType<typeof setTimeout> | undefined;
let mediaQuery: MediaQueryList | undefined;

function currentTheme(): "light" | "dark" {
  return window.matchMedia("(prefers-color-scheme: light)").matches
    ? "light"
    : "dark";
}

function startHandshakeWatchdog() {
  window.clearTimeout(handshakeTimer);
  handshakeReady.value = false;
  timedOut.value = false;
  handshakeTimer = window.setTimeout(() => {
    if (!unmounted && !handshakeReady.value) {
      timedOut.value = true;
    }
  }, HANDSHAKE_TIMEOUT_MS);
}

function markHandshakeReady() {
  if (handshakeReady.value) return;
  handshakeReady.value = true;
  timedOut.value = false;
  window.clearTimeout(handshakeTimer);
}

function showToast(rawText: string, rawDuration?: unknown) {
  const text = rawText.trim();
  if (!text) return;
  const duration =
    typeof rawDuration === "number"
      ? Math.min(Math.max(rawDuration, 600), 6_000)
      : 1_800;

  window.clearTimeout(toastTimer);
  toastMessage.value = text;
  toastTimer = window.setTimeout(() => {
    toastMessage.value = "";
  }, duration);
}

function reloadPluginFrame() {
  port?.close();
  port = undefined;
  initialized = false;
  toastMessage.value = "";
  frameReloadKey.value += 1;
  startHandshakeWatchdog();
}

function onThemeMediaChange() {
  if (!port || unmounted) return;
  port.postMessage({
    jsonrpc: "2.0",
    method: "host.themeChanged",
    params: { theme: currentTheme() },
  });
}

function onFrameLoad() {
  const targetWindow = frameEl.value?.contentWindow;
  if (!targetWindow || initialized) return;

  // Same-frame navigation inside the plugin fires `load` again; only bind once.
  initialized = true;
  port?.close();
  const channel = new MessageChannel();
  port = channel.port1;
  channel.port1.onmessage = (event) => {
    void handleMessage(event.data, channel.port1);
  };

  targetWindow.postMessage(
    {
      type: "tao:init",
      pluginId: props.plugin.id,
      apiVersion: 1,
      theme: currentTheme(),
      initialQuery: props.initialQuery,
    },
    "*",
    [channel.port2],
  );
}

async function handleMessage(raw: unknown, activePort: MessagePort) {
  const message = raw as PluginRequest | null;
  if (!message || message.jsonrpc !== "2.0" || !message.method) return;

  markHandshakeReady();

  if (message.method === "ready") return;
  if (!message.id) return;

  const isCurrent = () => !unmounted && port === activePort;
  const respond = (result: unknown) => {
    if (isCurrent()) {
      activePort.postMessage({ jsonrpc: "2.0", id: message.id, result });
    }
  };
  const fail = (error: unknown) => {
    if (isCurrent()) {
      activePort.postMessage({
        jsonrpc: "2.0",
        id: message.id,
        error: { code: "PLUGIN_ERROR", message: String(error) },
      });
    }
  };

  try {
    if (message.method === "ui.close") {
      respond({});
      emit("close");
      return;
    }

    if (message.method === "ui.toast") {
      const text =
        typeof message.params?.message === "string"
          ? message.params.message
          : "";
      showToast(text, message.params?.durationMs);
      respond({});
      return;
    }

    const result = await callPluginBridge(
      props.plugin.id,
      message.method,
      message.params ?? {},
    );

    if (
      message.method === "ui.setHeight" &&
      result &&
      typeof (result as { height?: unknown }).height === "number"
    ) {
      emit("resize", (result as { height: number }).height);
    }

    respond(result ?? {});
  } catch (error) {
    fail(error);
  }
}

onMounted(() => {
  startHandshakeWatchdog();
  mediaQuery = window.matchMedia("(prefers-color-scheme: light)");
  mediaQuery.addEventListener("change", onThemeMediaChange);
});

onUnmounted(() => {
  unmounted = true;
  window.clearTimeout(handshakeTimer);
  window.clearTimeout(toastTimer);
  mediaQuery?.removeEventListener("change", onThemeMediaChange);
  port?.close();
  port = undefined;
  void closePluginSession(props.plugin.id).catch(() => {});
});
</script>

<template>
  <section class="plugin-view">
    <header class="plugin-header" data-tauri-drag-region="deep">
      <button
        class="plugin-back"
        type="button"
        aria-label="返回搜索"
        @click="emit('close')"
      >
        <svg class="stroke-icon" aria-hidden="true">
          <use href="#i-back" />
        </svg>
      </button>
      <img
        v-if="plugin.iconUrl && !headerIconFailed"
        class="plugin-header-icon"
        :src="plugin.iconUrl"
        alt=""
        aria-hidden="true"
        @error="headerIconFailed = true"
      />
      <span class="plugin-name">{{ plugin.name }}</span>
      <span class="plugin-meta">
        <span>插件</span>
        <kbd>⎋</kbd>
      </span>
    </header>

    <div class="plugin-stage">
      <iframe
        :key="frameReloadKey"
        ref="frameEl"
        class="plugin-frame"
        sandbox="allow-scripts"
        referrerpolicy="no-referrer"
        :src="plugin.entryUrl"
        title="插件"
        @load="onFrameLoad"
      ></iframe>

      <div v-if="timedOut" class="plugin-timeout" role="alert">
        <p class="plugin-timeout-title">插件响应超时</p>
        <p class="plugin-timeout-desc">
          「{{ plugin.name }}」未在 5 秒内完成初始化握手，请检查入口文件或脚本错误。
        </p>
        <div class="plugin-timeout-actions">
          <button
            class="plugin-action-btn"
            type="button"
            @click="reloadPluginFrame"
          >
            重新加载
          </button>
          <button
            class="plugin-action-btn"
            type="button"
            @click="emit('close')"
          >
            返回搜索
          </button>
        </div>
      </div>

      <Transition name="toast-fade">
        <div v-if="toastMessage" class="plugin-toast" role="status">
          {{ toastMessage }}
        </div>
      </Transition>
    </div>
  </section>
</template>
